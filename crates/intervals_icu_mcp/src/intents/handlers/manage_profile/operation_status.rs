use super::ManageProfileHandler;
use crate::intents::journal::{OperationStatus, PartialWrite};
use crate::intents::{IntentError, IntentOutput};
use serde_json::Value;

impl ManageProfileHandler {
    pub(in crate::intents) fn operation_status_token(input: &Value) -> Result<&str, IntentError> {
        input["idempotency_token"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| {
                IntentError::validation("Use the original idempotency_token for operation_status")
            })
    }

    pub(in crate::intents) fn render_operation_status(
        key: String,
        state: Option<OperationStatus>,
    ) -> IntentOutput {
        let status = state.as_ref().map_or("unavailable", |s| s.state.as_str());
        let mut out = IntentOutput::markdown(format!(
            "Operation journal: {status}. Check upstream state before any new write. Completion records a response, not independent verification."
        ));
        out.metadata
            .extra
            .insert("state".into(), Value::from(status));
        if state.is_some() {
            out.metadata
                .extra
                .insert("operation_id".into(), Value::from(key));
        }
        let partial = state.as_ref().and_then(|s| s.partial.as_ref());
        if let Some(PartialWrite::CalendarV1 {
            accepted,
            unknown,
            not_sent,
        }) = &partial
        {
            let fields = &mut out.metadata.extra;
            fields.insert(
                "steps".into(),
                serde_json::json!({"accepted":accepted,"unknown":unknown,"not_sent":not_sent}),
            );
            fields.insert("retryable".into(), Value::Bool(false));
            out.next_actions.push(
                "Check the listed calendar events. Do not retry the batch automatically.".into(),
            );
        }
        if let Some(PartialWrite::Annotation(id)) = &partial {
            let fields = &mut out.metadata.extra;
            fields.insert("activity_id".into(), serde_json::json!(id));
            fields.insert(
                "steps".into(),
                serde_json::json!({"activity":"accepted","comment":"unknown"}),
            );
            fields.insert("retryable".into(), Value::Bool(false));
            out.next_actions.push("Check the description and comment separately. Never resend either write automatically.".into());
            if crate::read_only_query_enabled() {
                out.next_actions.insert(0,"Run both metadata.read_checks directly via query_raw_data without discovery. If a read fails or is incomplete, report that step as unknown.".into());
                fields.insert("read_checks".into(),serde_json::json!([
                {"name":"query_raw_data","arguments":{"operation_id":"getActivity","params":{"id":id},"fields":["id","description"]}},
                {"name":"query_raw_data","arguments":{"operation_id":"listActivityMessages","params":{"id":id},"limit":20}}
                ]));
            }
        }
        tracing::info!(state = status, "Operation status inspected");
        out
    }
}
