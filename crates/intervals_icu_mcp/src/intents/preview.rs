//! Bind a short-lived preview to the authenticated caller, request and live evidence.
//! Restart invalidates open previews. Completed writes replay from the durable journal.
use super::{IntentError, IntentOutput};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::sync::LazyLock;

const TTL: i64 = 900;
static KEY: LazyLock<Result<[u8; 32], getrandom::Error>> = LazyLock::new(|| {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key)?;
    Ok(key)
});
tokio::task_local! {pub(super) static SCOPE: Value;}

/// Call once with the exact selected records and proposed writes, just before dispatch.
/// Only a matching apply returns None. Never derive new targets after this check.
pub(crate) fn guard(
    input: &Value,
    snapshot: &Value,
    mut output: IntentOutput,
) -> Result<Option<IntentOutput>, IntentError> {
    let now = chrono::Utc::now().timestamp();
    let dry = input.get("dry_run").and_then(Value::as_bool) == Some(true);
    let mut args = input.clone();
    let fields = args
        .as_object_mut()
        .ok_or_else(|| IntentError::validation("Expected object arguments"))?;
    fields.remove("dry_run");
    let supplied = fields.remove("preview_id");
    let sign = |expires: i64| -> Result<Hmac<Sha256>, IntentError> {
        let mut mac = Hmac::<Sha256>::new_from_slice(
            KEY.as_ref()
                .map_err(|_| IntentError::internal("Preview key unavailable"))?,
        )
        .map_err(|_| IntentError::internal("Preview key unavailable"))?;
        let scope = SCOPE.try_with(Clone::clone).unwrap_or_default();
        let data = serde_json::to_vec(&(scope, &args, snapshot, expires))
            .map_err(|_| IntentError::internal("Could not encode preview"))?;
        mac.update(&data);
        Ok(mac)
    };
    if !dry {
        let id=supplied.as_ref().and_then(Value::as_str).ok_or_else(||IntentError::validation(
            "Preview required. Repeat with dry_run=true, review the changes, then pass preview_id and the same arguments with dry_run=false."))?;
        if let Some((stamp, tag)) = id.split_once('.')
            && tag.len() == 64
            && let Ok(expiry) = stamp.parse::<i64>()
            && (now + 1..=now + TTL).contains(&expiry)
            && let Ok(bytes) = hex::decode(tag)
            && sign(expiry)?.verify_slice(&bytes).is_ok()
        {
            return Ok(None);
        }
        output.next_actions=vec!["The selection, request, caller or expiry changed. Start a new dry_run with a fresh idempotency_token and review it before applying.".into()];
        output.content.insert(
            0,
            super::ContentBlock::markdown("Stale preview. No writes sent."),
        );
    } else {
        output.next_actions.insert(0,"Show the exact changes to the athlete. Stop and wait for a separate reply approving this preview. A preview_id alone is not consent.".into());
        let expiry = now + TTL;
        let signature = hex::encode(sign(expiry)?.finalize().into_bytes());
        output
            .metadata
            .extra
            .insert("preview_id".into(), json!(format!("{expiry}.{signature}")));
        output
            .metadata
            .extra
            .insert("expires_at_unix".into(), json!(expiry));
    }
    output.metadata.extra.insert(
        "status".into(),
        json!(if dry { "preview" } else { "stale_preview" }),
    );
    output.metadata.extra.insert("writes".into(), json!(0));
    Ok(Some(output))
}
