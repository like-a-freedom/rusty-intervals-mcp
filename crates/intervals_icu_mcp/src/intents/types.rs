/// Intent layer types and contracts
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local};
use intervals_icu_client::IntervalsClient;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;

pub use crate::content::{ContentBlock, ExecutionContext, IntentError, OutputMetadata};

/// Output from intent execution
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentOutput {
    pub content: Vec<ContentBlock>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub suggestions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub next_actions: Vec<String>,
    #[serde(skip_serializing_if = "OutputMetadata::is_empty", default)]
    pub metadata: OutputMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl IntentOutput {
    pub fn new(content: Vec<ContentBlock>) -> Self {
        Self {
            content,
            suggestions: Vec::new(),
            next_actions: Vec::new(),
            metadata: OutputMetadata::default(),
            note: None,
        }
    }
    pub fn with_suggestions(mut self, suggestions: Vec<String>) -> Self {
        self.suggestions = suggestions;
        self
    }
    pub fn with_next_actions(mut self, next_actions: Vec<String>) -> Self {
        self.next_actions = next_actions;
        self
    }
    pub fn with_metadata(mut self, metadata: OutputMetadata) -> Self {
        self.metadata = metadata;
        self
    }
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
    pub fn markdown(markdown: impl Into<String>) -> Self {
        Self::new(vec![ContentBlock::markdown(markdown)])
    }
}

/// Idempotency cache entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdempotencyEntry {
    pub result: IntentOutput,
    pub created_at: DateTime<Local>,
    pub expires_at: DateTime<Local>,
}

impl IdempotencyEntry {
    pub fn new(result: IntentOutput, ttl: Duration) -> Self {
        let now = Local::now();
        let expires_at =
            now + chrono::Duration::from_std(ttl).unwrap_or_else(|_| chrono::Duration::days(1));
        Self {
            result,
            created_at: now,
            expires_at,
        }
    }
    pub fn is_expired(&self) -> bool {
        Local::now() > self.expires_at
    }
}

/// In-memory idempotency cache with TTL
#[derive(Debug, Clone)]
pub struct IdempotencyCache {
    cache: Arc<RwLock<HashMap<String, IdempotencyEntry>>>,
    default_ttl: Duration,
}

impl IdempotencyCache {
    pub fn new(default_ttl: Duration) -> Self {
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            default_ttl,
        }
    }
    pub async fn get(&self, token: &str) -> Option<IntentOutput> {
        let mut cache = self.cache.write().await;
        if let Some(entry) = cache.get(token) {
            if entry.is_expired() {
                cache.remove(token);
                None
            } else {
                Some(entry.result.clone())
            }
        } else {
            None
        }
    }
    pub async fn set(&self, token: &str, result: &IntentOutput) {
        self.set_with_ttl(token, result, self.default_ttl).await;
    }
    pub async fn set_with_ttl(&self, token: &str, result: &IntentOutput, ttl: Duration) {
        let mut cache = self.cache.write().await;
        let entry = IdempotencyEntry::new(result.clone(), ttl);
        cache.insert(token.to_string(), entry);
    }
}

impl Default for IdempotencyCache {
    fn default() -> Self {
        Self::new(Duration::from_hours(24))
    }
}

/// Protocol-agnostic tool behavior hints mapped to MCP `ToolAnnotations` at the
/// transport boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolAnnotationsSpec {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
}

impl ToolAnnotationsSpec {
    #[must_use]
    pub const fn new(
        read_only: bool,
        destructive: bool,
        idempotent: bool,
        open_world: bool,
    ) -> Self {
        Self {
            read_only,
            destructive,
            idempotent,
            open_world,
        }
    }

    /// Preset for read-only coaching analysis intents.
    #[must_use]
    pub const fn read_only_open_world() -> Self {
        Self::new(true, false, true, true)
    }

    /// Preset for additive writes that remain idempotent beyond any replay window.
    #[must_use]
    pub const fn additive_idempotent_open_world() -> Self {
        Self::new(false, false, true, true)
    }

    /// Preset for mutating intents that can modify/delete/retire upstream data.
    #[must_use]
    pub const fn destructive_open_world() -> Self {
        Self::new(false, true, false, true)
    }
}

/// Intent handler trait
#[async_trait::async_trait]
pub trait IntentHandler: Send + Sync {
    fn name(&self) -> &'static str;
    fn title(&self) -> &'static str {
        self.name()
    }
    fn description(&self) -> &'static str;
    fn annotations(&self) -> ToolAnnotationsSpec {
        ToolAnnotationsSpec::read_only_open_world()
    }
    fn input_schema(&self) -> serde_json::Value;
    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        idempotency_cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError>;
    async fn execute_with_context(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        idempotency_cache: Option<&IdempotencyCache>,
        _ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        self.execute(input, client, idempotency_cache).await
    }
    fn requires_idempotency_token(&self) -> bool {
        false
    }
    /// Polymorphic OCP hook: whether a specific invocation requires an
    /// idempotency token and OperationJournal protection. Defaults to
    /// [`Self::requires_idempotency_token`].
    fn requires_idempotency_for(&self, _input: &Value) -> bool {
        self.requires_idempotency_token()
    }
    /// True only when this invocation is guaranteed to perform no writes.
    fn is_preview(&self, _input: &Value) -> bool {
        false
    }
    /// Polymorphic OCP hook: local validation run before reserving an
    /// OperationJournal entry for mutating intents.
    fn validate_before_write(&self, _input: &Value) -> Result<(), IntentError> {
        Ok(())
    }
    /// Polymorphic OCP hook: enrich successful output after core execution
    /// (for example, attaching read-only live assignment context on replay).
    async fn enrich_output(&self, _output: &mut IntentOutput, _client: &dyn IntervalsClient) {}
    fn extract_idempotency_token(&self, input: &Value) -> Option<String> {
        input
            .get("idempotency_token")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    }
}

/// Tool definition for MCP registration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub annotations: Option<ToolAnnotationsSpec>,
}

impl ToolDefinition {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            title: None,
            description: description.into(),
            input_schema,
            output_schema: None,
            annotations: None,
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn with_output_schema(mut self, output_schema: Value) -> Self {
        self.output_schema = Some(output_schema);
        self
    }

    pub fn with_annotations(mut self, annotations: ToolAnnotationsSpec) -> Self {
        self.annotations = Some(annotations);
        self
    }
}

/// Generate standard output schema for all intents
/// Matches the IntentOutput structure for consistent validation
pub fn standard_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "content": {
                "type": "array",
                "description": "Main content blocks (Markdown, tables, text)",
                "items": {
                    "type": "object",
                    "properties": {
                        "type": {
                            "type": "string",
                            "enum": ["text", "markdown", "table"],
                            "description": "Content block type"
                        },
                        "text": {
                            "type": "string",
                            "description": "Plain text content"
                        },
                        "markdown": {
                            "type": "string",
                            "description": "Markdown formatted content"
                        },
                        "headers": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Table headers"
                        },
                        "rows": {
                            "type": "array",
                            "items": {
                                "type": "array",
                                "items": {"type": "string"}
                            },
                            "description": "Table rows"
                        }
                    },
                    "required": ["type"]
                }
            },
            "suggestions": {
                "type": "array",
                "description": "Analytical insights and recommendations",
                "items": {"type": "string"}
            },
            "next_actions": {
                "type": "array",
                "description": "Suggested next actions (with intent names)",
                "items": {"type": "string"}
            },
            "metadata": {
                "type": "object",
                "description": "Pagination and aggregation metadata",
                "properties": {
                    "has_more": {
                        "type": "boolean",
                        "description": "Whether more results are available"
                    },
                    "next_offset": {
                        "type": "string",
                        "description": "Offset for next page"
                    },
                    "total_count": {
                        "type": "integer",
                        "description": "Total count of items"
                    },
                    "events_created": {
                        "type": "integer",
                        "description": "Number of events created"
                    },
                    "events_modified": {
                        "type": "integer",
                        "description": "Number of events modified"
                    },
                    "events_deleted": {
                        "type": "integer",
                        "description": "Number of events deleted"
                    }
                }
            },
            "note": {
                "type": "string",
                "description": "Optional note (e.g., 'Cached result')"
            }
        },
        "required": ["content"]
    })
}

/// Convert IntentOutput to MCP CallToolResult (structuredContent only by default).
pub fn intent_output_to_call_tool_result(
    output: &IntentOutput,
) -> Result<rmcp::model::CallToolResult, serde_json::Error> {
    intent_output_to_call_tool_result_with_fallback(output, false)
}

/// Convert IntentOutput to MCP CallToolResult, optionally populating a single
/// compact text block in `content` for legacy MCP clients that ignore
/// `structuredContent`.
pub fn intent_output_to_call_tool_result_with_fallback(
    output: &IntentOutput,
    include_text_fallback: bool,
) -> Result<rmcp::model::CallToolResult, serde_json::Error> {
    use rmcp::model::{CallToolResult, ContentBlock as McpContent};

    let content = if include_text_fallback {
        let summary = render_text_fallback(output);
        if summary.is_empty() {
            Vec::new()
        } else {
            vec![McpContent::text(summary)]
        }
    } else {
        Vec::new()
    };

    let mut result = CallToolResult::success(content);
    result.structured_content = Some(serde_json::to_value(output)?);
    Ok(result)
}

fn render_text_fallback(output: &IntentOutput) -> String {
    let mut parts = Vec::new();
    for block in &output.content {
        match block {
            ContentBlock::Text { text } if !text.trim().is_empty() => {
                parts.push(text.trim().to_string());
            }
            ContentBlock::Markdown { markdown } if !markdown.trim().is_empty() => {
                parts.push(markdown.trim().to_string());
            }
            ContentBlock::Table { headers, rows } if !headers.is_empty() => {
                let mut lines = vec![headers.join(" | ")];
                for row in rows {
                    lines.push(row.join(" | "));
                }
                parts.push(lines.join("\n"));
            }
            _ => {}
        }
    }
    for key in [
        "status",
        "preview_id",
        "expires_at_unix",
        "verification",
        "warnings",
        "coverage",
        "replayed",
        "changes",
    ] {
        if let Some(value) = output.metadata.extra.get(key) {
            parts.push(format!("{key}: {value}"));
        }
    }
    parts.extend(output.note.iter().chain(&output.next_actions).cloned());
    parts.join("\n\n")
}

/// Convert upstream `IntentError::ApiClientError` into a sanitized
/// `CallToolResult` with `isError: true` and `structuredContent`.
///
/// Protocol, validation, idempotency, cancellation, and internal errors return
/// `None` so the transport layer maps them to JSON-RPC `ErrorData`.
pub fn intent_error_to_call_tool_result(
    error: &IntentError,
) -> Option<rmcp::model::CallToolResult> {
    if let IntentError::PartialAnnotation { activity_id, .. } = error {
        return Some(rmcp::model::CallToolResult::structured_error(json!({
            "error":"partial_annotation","activity_id":activity_id,
            "steps":{"activity":"accepted","comment":"unknown"},"retryable":false,
            "message":"Inspect the activity and its messages separately. Do not repeat the activity update or retry the comment automatically."
        })));
    }
    let IntentError::ApiClientError(msg) = error else {
        return None;
    };
    let (code, message, retryable) = upstream_error_details(msg);
    Some(rmcp::model::CallToolResult::structured_error(json!({
        "error": code,
        "message": message,
        "retryable": retryable
    })))
}

fn upstream_error_details(message: &str) -> (&'static str, &'static str, bool) {
    let lower = message.to_ascii_lowercase();
    if lower.contains("status 429") || lower.contains("rate limit") {
        (
            "rate_limited",
            "Rate limit exceeded. Please wait and try again.",
            true,
        )
    } else {
        (
            "upstream_error",
            "API request failed. Check the request and upstream availability.",
            false,
        )
    }
}

/// Byte size of the serialized `structuredContent` payload — the budget an
/// agent actually carries. Observability only; measured after conversion.
pub fn structured_response_bytes(result: &rmcp::model::CallToolResult) -> usize {
    result
        .structured_content
        .as_ref()
        .and_then(|content| serde_json::to_string(content).ok())
        .unwrap_or_default()
        .len()
}

/// Convert IntentError to MCP ErrorData
pub fn intent_error_to_error_data(error: &IntentError) -> rmcp::ErrorData {
    match error {
        IntentError::UnknownIntent(name) => {
            rmcp::ErrorData::invalid_params(format!("Unknown intent '{name}'"), None)
        }
        IntentError::ValidationError(msg) => {
            rmcp::ErrorData::invalid_params(format!("Invalid input: {msg}"), None)
        }
        IntentError::IdempotencyConflict(_msg) => {
            rmcp::ErrorData::invalid_request("This request has already been processed.", None)
        }
        IntentError::PartialAnnotation { .. } => rmcp::ErrorData::internal_error(
            "Activity accepted, comment outcome unknown. Inspect both before continuing.",
            None,
        ),
        IntentError::ApiClientError(msg) => {
            let (_, message, _) = upstream_error_details(msg);
            rmcp::ErrorData::internal_error(message, None)
        }
        IntentError::Cancelled(msg) => {
            rmcp::ErrorData::internal_error(format!("Request cancelled: {msg}"), None)
        }
        IntentError::InternalError(msg) => {
            rmcp::ErrorData::internal_error(format!("Something went wrong: {msg}"), None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // ContentBlock Tests
    // ========================================================================

    #[test]
    fn test_content_block_text() {
        let block = ContentBlock::text("Hello, World!");
        match block {
            ContentBlock::Text { text } => assert_eq!(text, "Hello, World!"),
            _ => panic!("Expected Text variant"),
        }
    }

    #[test]
    fn test_content_block_markdown() {
        let block = ContentBlock::markdown("# Header\n\nContent");
        match block {
            ContentBlock::Markdown { markdown } => {
                assert_eq!(markdown, "# Header\n\nContent")
            }
            _ => panic!("Expected Markdown variant"),
        }
    }

    #[test]
    fn test_content_block_table() {
        let headers = vec!["Name".into(), "Value".into()];
        let rows = vec![vec!["A".into(), "1".into()], vec!["B".into(), "2".into()]];
        let block = ContentBlock::table(headers.clone(), rows.clone());

        match block {
            ContentBlock::Table {
                headers: h,
                rows: r,
            } => {
                assert_eq!(h, headers);
                assert_eq!(r, rows);
            }
            _ => panic!("Expected Table variant"),
        }
    }

    #[test]
    fn test_content_block_from_str() {
        let block = ContentBlock::markdown("test");
        std::assert_matches!(block, ContentBlock::Markdown { .. });
    }

    // ========================================================================
    // OutputMetadata Tests
    // ========================================================================

    #[test]
    fn test_output_metadata_default() {
        let meta = OutputMetadata::default();
        assert!(meta.is_empty());
        assert!(meta.has_more.is_none());
        assert!(meta.next_offset.is_none());
        assert!(meta.total_count.is_none());
    }

    #[test]
    fn test_output_metadata_not_empty() {
        let meta = OutputMetadata {
            total_count: Some(10),
            ..Default::default()
        };
        assert!(!meta.is_empty());
    }

    #[test]
    fn test_output_metadata_has_more() {
        let meta = OutputMetadata {
            has_more: Some(true),
            next_offset: Some("offset_10".into()),
            ..Default::default()
        };
        assert!(!meta.is_empty());
    }

    #[test]
    fn test_output_metadata_events_created() {
        let meta = OutputMetadata {
            events_created: Some(5),
            ..Default::default()
        };
        assert!(!meta.is_empty());
        assert_eq!(meta.events_created, Some(5));
    }

    #[test]
    fn test_output_metadata_events_modified() {
        let meta = OutputMetadata {
            events_modified: Some(3),
            ..Default::default()
        };
        assert!(!meta.is_empty());
        assert_eq!(meta.events_modified, Some(3));
    }

    #[test]
    fn test_output_metadata_events_deleted() {
        let meta = OutputMetadata {
            events_deleted: Some(1),
            ..Default::default()
        };
        assert!(!meta.is_empty());
        assert_eq!(meta.events_deleted, Some(1));
    }

    #[test]
    fn test_output_metadata_extra_fields() {
        let mut meta = OutputMetadata::default();
        meta.extra.insert("custom".into(), json!("value"));
        assert!(!meta.is_empty());
    }

    // ========================================================================
    // IntentOutput Tests
    // ========================================================================

    #[test]
    fn test_intent_output_new() {
        let content = vec![ContentBlock::text("test")];
        let output = IntentOutput::new(content.clone());
        assert_eq!(output.content.len(), 1);
        assert!(output.suggestions.is_empty());
        assert!(output.next_actions.is_empty());
        assert!(output.metadata.is_empty());
        assert!(output.note.is_none());
    }

    #[test]
    fn test_intent_output_markdown() {
        let output = IntentOutput::markdown("# Test");
        assert_eq!(output.content.len(), 1);
        std::assert_matches!(
            &output.content[0],
            ContentBlock::Markdown { markdown } if markdown == "# Test"
        );
    }

    #[test]
    fn test_intent_output_with_suggestions() {
        let output = IntentOutput::markdown("Test")
            .with_suggestions(vec!["Suggestion 1".into(), "Suggestion 2".into()]);
        assert_eq!(output.suggestions.len(), 2);
        assert_eq!(output.suggestions[0], "Suggestion 1");
    }

    #[test]
    fn test_intent_output_with_next_actions() {
        let output = IntentOutput::markdown("Test")
            .with_next_actions(vec!["Action 1".into(), "Action 2".into()]);
        assert_eq!(output.next_actions.len(), 2);
        assert_eq!(output.next_actions[0], "Action 1");
    }

    #[test]
    fn test_intent_output_with_metadata() {
        let meta = OutputMetadata {
            total_count: Some(10),
            ..Default::default()
        };
        let output = IntentOutput::markdown("Test").with_metadata(meta);
        assert_eq!(output.metadata.total_count, Some(10));
    }

    #[test]
    fn test_intent_output_with_note() {
        let output = IntentOutput::markdown("Test").with_note("This is a note");
        assert_eq!(output.note, Some("This is a note".into()));
    }

    #[test]
    fn test_intent_output_chained_builders() {
        let meta = OutputMetadata {
            events_created: Some(5),
            ..Default::default()
        };

        let output = IntentOutput::markdown("# Report")
            .with_suggestions(vec!["Try this".into()])
            .with_next_actions(vec!["Do that".into()])
            .with_metadata(meta)
            .with_note("Additional info");

        assert_eq!(output.content.len(), 1);
        assert_eq!(output.suggestions.len(), 1);
        assert_eq!(output.next_actions.len(), 1);
        assert_eq!(output.metadata.events_created, Some(5));
        assert_eq!(output.note, Some("Additional info".into()));
    }

    // ========================================================================
    // IntentError Tests
    // ========================================================================

    #[test]
    fn test_intent_error_validation() {
        let err = IntentError::validation("Missing field");
        std::assert_matches!(err, IntentError::ValidationError(_));
        assert!(err.to_string().contains("Missing field"));
    }

    #[test]
    fn test_intent_error_api() {
        let err = IntentError::api("Connection failed");
        std::assert_matches!(err, IntentError::ApiClientError(_));
        assert!(err.to_string().contains("Connection failed"));
    }

    #[test]
    fn test_intent_error_internal() {
        let err = IntentError::internal("Unexpected state");
        std::assert_matches!(err, IntentError::InternalError(_));
        assert!(err.to_string().contains("Unexpected state"));
    }

    #[test]
    fn test_intent_error_unknown_intent() {
        let err = IntentError::UnknownIntent("fake_intent".into());
        assert!(err.to_string().contains("fake_intent"));
    }

    #[test]
    fn test_intent_error_idempotency_conflict() {
        let err = IntentError::IdempotencyConflict("Token already used".into());
        assert!(err.to_string().contains("Token already used"));
    }

    // ========================================================================
    // intent_error_to_error_data Tests
    // ========================================================================

    #[test]
    fn test_intent_error_to_error_data_unknown_intent() {
        let err = IntentError::UnknownIntent("test".into());
        let error_data = intent_error_to_error_data(&err);
        assert!(error_data.message.contains("Unknown intent"));
        assert!(error_data.message.contains("test"));
    }

    #[test]
    fn test_intent_error_to_error_data_validation() {
        let err = IntentError::validation("Invalid date");
        let error_data = intent_error_to_error_data(&err);
        assert!(error_data.message.contains("Invalid input"));
        assert!(error_data.message.contains("Invalid date"));
    }

    #[test]
    fn test_intent_error_to_error_data_idempotency() {
        let err = IntentError::IdempotencyConflict("Duplicate token".into());
        let error_data = intent_error_to_error_data(&err);
        assert!(error_data.message.contains("already been processed"));
    }

    #[test]
    fn test_intent_error_to_error_data_api() {
        let err = IntentError::api("Network error");
        let error_data = intent_error_to_error_data(&err);
        assert!(error_data.message.contains("request failed"));
    }

    #[test]
    fn test_intent_error_to_error_data_rate_limit() {
        let err =
            IntentError::api("Failed to fetch upcoming workouts: API error: status 429, message: ");
        let error_data = intent_error_to_error_data(&err);
        assert!(error_data.message.contains("Rate limit"));
        assert!(error_data.message.contains("try again"));
    }

    #[test]
    fn test_intent_error_to_error_data_internal() {
        let err = IntentError::internal("Crash");
        let error_data = intent_error_to_error_data(&err);
        assert!(error_data.message.contains("Something went wrong"));
        assert!(error_data.message.contains("Crash"));
    }

    #[test]
    fn test_intent_output_builder() {
        let output = IntentOutput::markdown("# Test")
            .with_suggestions(vec!["Suggestion".into()])
            .with_next_actions(vec!["Action".into()]);
        assert_eq!(output.content.len(), 1);
        assert_eq!(output.suggestions.len(), 1);
    }

    #[tokio::test]
    async fn test_idempotency_cache() {
        let output = IntentOutput::markdown("Test");
        // Round-trip: with a generous default TTL the set->get read cannot race
        // expiry, so a freshly set entry is always retrievable.
        let fresh_cache = IdempotencyCache::new(Duration::from_mins(1));
        fresh_cache.set("test", &output).await;
        assert!(fresh_cache.get("test").await.is_some());
        // Expiry: with a short default TTL the entry is gone once the TTL
        // elapses; the sleep guarantees the elapsed time exceeds the TTL.
        let cache = IdempotencyCache::new(Duration::from_millis(50));
        cache.set("test", &output).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(cache.get("test").await.is_none());
    }

    // ========================================================================
    // IdempotencyEntry Tests
    // ========================================================================

    #[test]
    fn test_idempotency_entry_new() {
        let output = IntentOutput::markdown("Test");
        let ttl = Duration::from_hours(1);
        let entry = IdempotencyEntry::new(output.clone(), ttl);

        assert_eq!(entry.result.content.len(), output.content.len());
        assert!(entry.created_at <= Local::now());
        assert!(entry.expires_at > Local::now());
    }

    #[test]
    fn test_idempotency_entry_is_expired() {
        let output = IntentOutput::markdown("Test");
        // A long-TTL entry is not expired on creation; the long window keeps the
        // immediate assertion from racing expiry under scheduling jitter.
        let fresh = IdempotencyEntry::new(output.clone(), Duration::from_mins(1));
        assert!(!fresh.is_expired());
        // A short-TTL entry expires once its TTL elapses; the sleep guarantees
        // the elapsed time exceeds the TTL.
        let entry = IdempotencyEntry::new(output, Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(150));
        assert!(entry.is_expired());
    }

    #[test]
    fn test_idempotency_entry_clone() {
        let output = IntentOutput::markdown("Test");
        let entry = IdempotencyEntry::new(output, Duration::from_mins(1));
        let cloned = entry.clone();

        assert_eq!(cloned.result.content.len(), entry.result.content.len());
        assert_eq!(cloned.created_at, entry.created_at);
        assert_eq!(cloned.expires_at, entry.expires_at);
    }

    // ========================================================================
    // IdempotencyCache Tests
    // ========================================================================

    #[tokio::test]
    async fn test_idempotency_cache_default() {
        let cache = IdempotencyCache::default();
        let output = IntentOutput::markdown("Test");
        cache.set("default_key", &output).await;
        assert!(cache.get("default_key").await.is_some());
    }

    #[tokio::test]
    async fn test_idempotency_cache_get_missing() {
        let cache = IdempotencyCache::new(Duration::from_mins(1));
        assert!(cache.get("nonexistent").await.is_none());
    }

    #[tokio::test]
    async fn test_idempotency_cache_set_with_ttl() {
        let cache = IdempotencyCache::new(Duration::from_secs(1));
        let output = IntentOutput::markdown("Test");
        cache
            .set_with_ttl("custom_ttl", &output, Duration::from_mins(1))
            .await;
        assert!(cache.get("custom_ttl").await.is_some());
    }

    #[tokio::test]
    async fn test_idempotency_cache_overwrite() {
        let cache = IdempotencyCache::new(Duration::from_mins(1));
        let output1 = IntentOutput::markdown("First");
        let output2 = IntentOutput::markdown("Second");

        cache.set("key", &output1).await;
        cache.set("key", &output2).await;

        let result = cache.get("key").await.unwrap();
        assert_eq!(result.content.len(), 1);
    }

    #[tokio::test]
    async fn test_idempotency_cache_concurrent_access() {
        let cache = Arc::new(IdempotencyCache::new(Duration::from_mins(1)));
        let mut handles = vec![];

        for i in 0..5 {
            let cache_clone = Arc::clone(&cache);
            let handle = tokio::spawn(async move {
                let output = IntentOutput::markdown(format!("Test {}", i));
                cache_clone.set(&format!("key_{}", i), &output).await;
                cache_clone.get(&format!("key_{}", i)).await
            });
            handles.push(handle);
        }

        for handle in handles {
            let result = handle.await.unwrap();
            assert!(result.is_some());
        }
    }

    // ========================================================================
    // ToolDefinition Tests
    // ========================================================================

    #[test]
    fn test_tool_definition_new() {
        let schema = json!({"type": "object"});
        let tool = ToolDefinition::new("test_tool", "Test description", schema.clone());

        assert_eq!(tool.name, "test_tool");
        assert_eq!(tool.description, "Test description");
        assert_eq!(tool.input_schema, schema);
        assert!(tool.output_schema.is_none());
    }

    #[test]
    fn test_tool_definition_with_output_schema() {
        let input_schema = json!({"type": "object"});
        let output_schema = json!({"type": "array"});
        let tool =
            ToolDefinition::new("test", "desc", input_schema).with_output_schema(output_schema);

        assert!(tool.output_schema.is_some());
        assert_eq!(tool.output_schema.unwrap(), json!({"type": "array"}));
    }

    // ========================================================================
    // standard_output_schema() Tests
    // ========================================================================

    #[test]
    fn test_standard_output_schema_structure() {
        let schema = standard_output_schema();

        assert!(schema.is_object());
        let obj = schema.as_object().unwrap();

        assert!(obj.contains_key("type"));
        assert!(obj.contains_key("properties"));
        assert_eq!(obj.get("type").unwrap().as_str(), Some("object"));
    }

    #[test]
    fn test_standard_output_schema_content_property() {
        let schema = standard_output_schema();
        let props = schema.get("properties").unwrap().as_object().unwrap();
        let content = props.get("content").unwrap();

        assert_eq!(content.get("type").unwrap().as_str(), Some("array"));
        assert!(content.get("description").is_some());
    }

    #[test]
    fn test_standard_output_schema_content_items() {
        let schema = standard_output_schema();
        let props = schema.get("properties").unwrap().as_object().unwrap();
        let content = props.get("content").unwrap();
        let items = content.get("items").unwrap();

        let item_props = items.as_object().unwrap();
        assert!(item_props.contains_key("properties"));
        assert!(item_props.contains_key("required"));

        let required = item_props.get("required").unwrap().as_array().unwrap();
        assert!(required.iter().any(|v| v.as_str() == Some("type")));
    }

    #[test]
    fn test_standard_output_schema_suggestions() {
        let schema = standard_output_schema();
        let props = schema.get("properties").unwrap().as_object().unwrap();
        let suggestions = props.get("suggestions").unwrap();

        assert_eq!(suggestions.get("type").unwrap().as_str(), Some("array"));
        assert!(suggestions.get("description").is_some());
    }

    #[test]
    fn test_standard_output_schema_next_actions() {
        let schema = standard_output_schema();
        let props = schema.get("properties").unwrap().as_object().unwrap();
        let next_actions = props.get("next_actions").unwrap();

        assert_eq!(next_actions.get("type").unwrap().as_str(), Some("array"));
    }

    #[test]
    fn test_standard_output_schema_metadata() {
        let schema = standard_output_schema();
        let props = schema.get("properties").unwrap().as_object().unwrap();
        let metadata = props.get("metadata").unwrap();

        assert_eq!(metadata.get("type").unwrap().as_str(), Some("object"));
        let meta_props = metadata.get("properties").unwrap().as_object().unwrap();

        assert!(meta_props.contains_key("has_more"));
        assert!(meta_props.contains_key("next_offset"));
        assert!(meta_props.contains_key("total_count"));
        assert!(meta_props.contains_key("events_created"));
        assert!(meta_props.contains_key("events_modified"));
        assert!(meta_props.contains_key("events_deleted"));
    }

    #[test]
    fn test_standard_output_schema_note() {
        let schema = standard_output_schema();
        let props = schema.get("properties").unwrap().as_object().unwrap();
        let note = props.get("note").unwrap();

        assert_eq!(note.get("type").unwrap().as_str(), Some("string"));
    }

    #[test]
    fn test_standard_output_schema_required_fields() {
        let schema = standard_output_schema();
        let obj = schema.as_object().unwrap();
        let required = obj.get("required").unwrap().as_array().unwrap();

        assert!(required.iter().any(|v| v.as_str() == Some("content")));
    }

    #[test]
    fn test_standard_output_schema_serialization() {
        let schema = standard_output_schema();
        let serialized = serde_json::to_string(&schema);
        assert!(serialized.is_ok());

        let deserialized: Value = serde_json::from_str(&serialized.unwrap()).unwrap();
        assert_eq!(deserialized, schema);
    }

    // ========================================================================
    // intent_output_to_call_tool_result() Tests
    // ========================================================================

    #[test]
    fn test_intent_output_to_call_tool_result_text() {
        let output = IntentOutput::new(vec![ContentBlock::text("Hello")]);
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        assert_eq!(result.is_error, Some(false));
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("content"))
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }

    // ========================================================================
    // structured_response_bytes() Tests
    // ========================================================================

    #[test]
    fn structured_response_bytes_counts_serialized_structured_content() {
        use rmcp::model::CallToolResult;

        let mut result = CallToolResult::success(Vec::new());
        assert_eq!(structured_response_bytes(&result), 0);

        result.structured_content = Some(serde_json::json!({"a": 1}));
        // `{"a":1}` is exactly 7 bytes
        assert_eq!(structured_response_bytes(&result), 7);
    }

    #[test]
    fn test_intent_output_to_call_tool_result_markdown() {
        let output = IntentOutput::markdown("# Header");
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("content"))
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_table() {
        let headers = vec!["A".into(), "B".into()];
        let rows = vec![vec!["1".into(), "2".into()]];
        let output = IntentOutput::new(vec![ContentBlock::table(headers, rows)]);
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        let table = result
            .structured_content
            .as_ref()
            .and_then(|value| value.get("content"))
            .and_then(Value::as_array)
            .and_then(|content| content.first())
            .expect("structured table block is present");
        assert_eq!(table.get("type").and_then(Value::as_str), Some("table"));
    }

    #[test]
    fn test_intent_output_to_call_tool_result_with_suggestions() {
        let output = IntentOutput::markdown("Test").with_suggestions(vec!["Suggestion 1".into()]);
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("suggestions"))
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_with_next_actions() {
        let output = IntentOutput::markdown("Test").with_next_actions(vec!["Action 1".into()]);
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("next_actions"))
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_with_note() {
        let output = IntentOutput::markdown("Test").with_note("Test note");
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("note"))
                .and_then(Value::as_str),
            Some("Test note")
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_multiple_content_blocks() {
        let output = IntentOutput::new(vec![
            ContentBlock::text("Text"),
            ContentBlock::markdown("**Bold**"),
            ContentBlock::table(vec!["H1".into()], vec![vec!["R1".into()]]),
        ]);
        let result = intent_output_to_call_tool_result(&output);

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.content.is_empty());
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("content"))
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(3)
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_complex_output() {
        let meta = OutputMetadata {
            events_created: Some(5),
            total_count: Some(10),
            ..Default::default()
        };

        let output = IntentOutput::markdown("# Report")
            .with_suggestions(vec!["Try this".into()])
            .with_next_actions(vec!["Do that".into()])
            .with_metadata(meta)
            .with_note("Cached");

        let result = intent_output_to_call_tool_result(&output);
        assert!(result.is_ok());
        let result = result.unwrap();

        assert!(result.content.is_empty());
        assert!(result.structured_content.is_some());
    }

    #[test]
    fn test_intent_output_to_call_tool_result_includes_structured_content() {
        let output = IntentOutput::new(vec![
            ContentBlock::markdown("# Analysis: Recovery Run"),
            ContentBlock::table(
                vec!["Metric".into(), "Value".into()],
                vec![vec!["Distance".into(), "7.04 km".into()]],
            ),
        ])
        .with_suggestions(vec!["Average heart rate held steady.".into()])
        .with_next_actions(vec![
            "To compare with similar workouts: compare_periods".into(),
        ]);

        let result = intent_output_to_call_tool_result(&output).expect("conversion succeeds");
        let json = serde_json::to_value(&result).expect("result serializes");

        let structured = json
            .get("structuredContent")
            .and_then(Value::as_object)
            .expect("tool result should include structuredContent when output schema is published");

        let content = structured
            .get("content")
            .and_then(Value::as_array)
            .expect("structuredContent should expose content blocks");
        assert_eq!(content.len(), 2);
        assert_eq!(
            structured
                .get("suggestions")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            structured
                .get("next_actions")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_structured_content_preserves_metadata() {
        let output = IntentOutput::markdown("## Period Analysis")
            .with_metadata(OutputMetadata {
                has_more: Some(true),
                next_offset: Some("page-2".into()),
                total_count: Some(42),
                ..Default::default()
            })
            .with_note("Cached result");

        let result = intent_output_to_call_tool_result(&output).expect("conversion succeeds");
        let json = serde_json::to_value(&result).expect("result serializes");
        let structured = json
            .get("structuredContent")
            .and_then(Value::as_object)
            .expect("tool result should expose structuredContent");
        let metadata = structured
            .get("metadata")
            .and_then(Value::as_object)
            .expect("structuredContent should preserve metadata");

        assert_eq!(
            metadata.get("has_more").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            metadata.get("next_offset").and_then(Value::as_str),
            Some("page-2")
        );
        assert_eq!(
            metadata.get("total_count").and_then(Value::as_u64),
            Some(42)
        );
        assert_eq!(
            structured.get("note").and_then(Value::as_str),
            Some("Cached result")
        );
    }

    #[test]
    fn test_intent_output_to_call_tool_result_uses_schema_only_payload() {
        let output = IntentOutput::new(vec![ContentBlock::text("compact structured result")]);

        let result = intent_output_to_call_tool_result(&output).expect("conversion succeeds");

        assert!(
            result.content.is_empty(),
            "intent tool results should avoid duplicate text content and rely on structuredContent only"
        );
        assert!(result.structured_content.is_some());
        assert_eq!(result.is_error, Some(false));
    }

    // ========================================================================
    // IntentHandler Trait Tests (via mock implementation)
    // ========================================================================

    struct MockIntentHandler {
        name: &'static str,
        description: &'static str,
        schema: Value,
    }

    #[async_trait::async_trait]
    impl IntentHandler for MockIntentHandler {
        fn name(&self) -> &'static str {
            self.name
        }

        fn description(&self) -> &'static str {
            self.description
        }

        fn input_schema(&self) -> Value {
            self.schema.clone()
        }

        async fn execute(
            &self,
            _input: Value,
            _client: Arc<dyn IntervalsClient>,
            _idempotency_cache: Option<&IdempotencyCache>,
        ) -> Result<IntentOutput, IntentError> {
            Ok(IntentOutput::markdown("Mock result"))
        }

        fn requires_idempotency_token(&self) -> bool {
            true
        }
    }

    #[test]
    fn test_intent_handler_trait_methods() {
        let handler = MockIntentHandler {
            name: "mock_handler",
            description: "Mock handler for testing",
            schema: json!({"type": "object"}),
        };

        assert_eq!(handler.name(), "mock_handler");
        assert_eq!(handler.description(), "Mock handler for testing");
        assert_eq!(handler.input_schema(), json!({"type": "object"}));
        assert!(handler.requires_idempotency_token());
    }

    #[tokio::test]
    async fn test_intent_handler_execute() {
        let handler = MockIntentHandler {
            name: "mock",
            description: "test",
            schema: json!({}),
        };

        // Note: We can't easily test execute() without a real client mock
        // This test verifies the trait compiles correctly
        assert_eq!(handler.name(), "mock");
    }

    #[test]
    fn test_extract_token_present() {
        let handler = MockIntentHandler {
            name: "test",
            description: "test",
            schema: json!({}),
        };

        let input = json!({"idempotency_token": "abc123"});
        let token = handler.extract_idempotency_token(&input);
        assert_eq!(token, Some("abc123".to_string()));
    }

    #[test]
    fn test_extract_token_missing() {
        let handler = MockIntentHandler {
            name: "test",
            description: "test",
            schema: json!({}),
        };

        let input = json!({"other": "value"});
        let token = handler.extract_idempotency_token(&input);
        assert_eq!(token, None);
    }

    #[test]
    fn test_extract_token_null() {
        let handler = MockIntentHandler {
            name: "test",
            description: "test",
            schema: json!({}),
        };

        let input = json!({"idempotency_token": null});
        let token = handler.extract_idempotency_token(&input);
        assert_eq!(token, None);
    }

    #[test]
    fn test_intent_handler_extract_idempotency_token_non_string() {
        let handler = MockIntentHandler {
            name: "test",
            description: "test",
            schema: json!({}),
        };

        let input_number_token = json!({"idempotency_token": 123});
        let token = handler.extract_idempotency_token(&input_number_token);
        assert_eq!(token, None);
    }

    #[test]
    fn intent_error_to_call_tool_result_converts_api_client_errors_only() {
        let rate_err = IntentError::api("Failed: API error: status 429, message: secret-detail");
        let result = intent_error_to_call_tool_result(&rate_err)
            .expect("ApiClientError must convert to structured_error CallToolResult");
        assert_eq!(result.is_error, Some(true));
        let structured = result
            .structured_content
            .expect("structured_error must set structured_content");
        assert_eq!(structured["error"], "rate_limited");
        assert_eq!(structured["retryable"], true);
        assert!(!structured.to_string().contains("secret-detail"));

        let api_err = IntentError::api("upstream 500 internal-secret");
        let result = intent_error_to_call_tool_result(&api_err).expect("ApiClientError converts");
        assert_eq!(result.is_error, Some(true));
        let structured = result.structured_content.unwrap();
        assert_eq!(structured["error"], "upstream_error");
        assert_eq!(structured["retryable"], false);
        assert!(!structured.to_string().contains("internal-secret"));

        // Non-upstream errors remain JSON-RPC ErrorData (return None).
        assert!(
            intent_error_to_call_tool_result(&IntentError::UnknownIntent("x".into())).is_none()
        );
        assert!(intent_error_to_call_tool_result(&IntentError::validation("bad")).is_none());
        assert!(
            intent_error_to_call_tool_result(&IntentError::IdempotencyConflict("dup".into()))
                .is_none()
        );
        assert!(intent_error_to_call_tool_result(&IntentError::cancelled("stop")).is_none());
        assert!(intent_error_to_call_tool_result(&IntentError::internal("oops")).is_none());
    }

    #[test]
    fn intent_output_to_call_tool_result_supports_optional_text_fallback() {
        let mut output = IntentOutput::new(vec![
            ContentBlock::markdown("# Recovery Summary\nReady to train."),
            ContentBlock::text("All clear."),
        ]);

        output
            .metadata
            .extra
            .insert("preview_id".into(), serde_json::json!("p1"));
        output
            .metadata
            .extra
            .insert("warnings".into(), serde_json::json!(["Unknown source"]));
        output.next_actions.push("Check activity identity".into());
        let default_res = intent_output_to_call_tool_result_with_fallback(&output, false).unwrap();
        assert!(default_res.content.is_empty());
        assert!(default_res.structured_content.is_some());

        let fallback_res = intent_output_to_call_tool_result_with_fallback(&output, true).unwrap();
        assert_eq!(fallback_res.content.len(), 1);
        assert!(fallback_res.structured_content.is_some());
        let text = fallback_res.content[0]
            .as_text()
            .expect("text fallback block")
            .text
            .as_str();
        assert!(text.contains("Recovery Summary"), "{text}");
        assert!(text.contains("All clear."), "{text}");
        for fact in ["p1", "Unknown source", "Check activity identity"] {
            assert!(text.contains(fact), "{text}");
        }
    }
}
