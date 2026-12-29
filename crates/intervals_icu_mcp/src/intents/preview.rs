//! Bind a short-lived preview to the authenticated caller, request and live evidence.
//! Restart invalidates open previews. Completed writes replay from the durable journal.
use super::{IntentError, IntentHandler, IntentOutput};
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
    output: IntentOutput,
) -> Result<Option<IntentOutput>, IntentError> {
    check_preview(input, snapshot, output).map_err(super::idempotency::rejected_before_dispatch)
}

fn check_preview(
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

/// Only the original router can resolve a short apply. The expanded request
/// still traverses normal validation, journal reservation and live preview guard.
#[derive(Default)]
pub(super) struct PlanDrafts(std::sync::Mutex<std::collections::VecDeque<PlanDraft>>);

struct PlanDraft {
    scope: Value,
    receipt: String,
    expires: i64,
    request: Vec<u8>,
}

/// An expanded preview request retained only after successful preview execution.
pub(super) struct PendingPlanDraft {
    scope: Value,
    input: Value,
}

impl PlanDrafts {
    pub(super) fn prepare(
        &self,
        handler: &dyn IntentHandler,
        scope: &Value,
        input: Value,
    ) -> Result<(Value, Option<PendingPlanDraft>), IntentError> {
        if handler.name() != "plan_training" {
            return Ok((input, None));
        }
        let input = if input["action"] == "apply" {
            self.resolve(scope, &input)?
        } else {
            super::handlers::PlanTrainingHandler::with_session_day(input)
        };
        let pending = handler.is_preview(&input).then(|| PendingPlanDraft {
            scope: scope.clone(),
            input: input.clone(),
        });
        Ok((input, pending))
    }

    pub(super) fn remember(&self, pending: Option<PendingPlanDraft>, out: &mut IntentOutput) {
        let Some(PendingPlanDraft { scope, input }) = pending else {
            return;
        };
        let meta = &mut out.metadata.extra;
        if meta.get("status").and_then(Value::as_str) != Some("preview") {
            return;
        }
        let (Some(id), Some(expires), Ok(request)) = (
            meta.get("preview_id").and_then(Value::as_str),
            meta.get("expires_at_unix").and_then(Value::as_i64),
            serde_json::to_vec(&input),
        ) else {
            return;
        };
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        if request.len() > 256 * 1024 {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        entries.retain(|d| d.expires > now && d.receipt != id);
        if entries.len() >= 64 {
            entries.pop_front();
        }
        entries.push_back(PlanDraft {
            scope,
            receipt: id.into(),
            expires,
            request,
        });
        meta.insert("apply".into(),json!({"action":"apply","preview_id":id,"idempotency_token":input["idempotency_token"]}));
        out.next_actions.push("After separate approval send only metadata.apply to plan_training. Never regenerate sessions.".into());
    }

    fn resolve(&self, scope: &Value, short: &Value) -> Result<Value, IntentError> {
        if !short.as_object().is_some_and(|o| {
            o.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "action" | "idempotency_token" | "preview_id" | "dry_run"
                )
            })
        }) || short.get("dry_run").is_some_and(|v| v != false)
        {
            return Err(IntentError::validation(
                "Use only action=apply, preview_id and the original idempotency_token.",
            ));
        }
        let expired = || {
            IntentError::validation(
                "Draft unavailable. Check operation_status for an earlier write before preparing a fresh preview.",
            )
        };
        let id = short["preview_id"].as_str().ok_or_else(expired)?;
        let entries = self.0.lock().map_err(|_| expired())?;
        let now = chrono::Utc::now().timestamp();
        let draft = entries
            .iter()
            .find(|e| e.receipt == id && e.scope == *scope && e.expires > now)
            .ok_or_else(expired)?;
        let mut input: Value = serde_json::from_slice(&draft.request).map_err(|_| expired())?;
        if input["idempotency_token"] != short["idempotency_token"] {
            return Err(expired());
        }
        input["dry_run"] = json!(false);
        input["preview_id"] = json!(id);
        Ok(input)
    }
}
