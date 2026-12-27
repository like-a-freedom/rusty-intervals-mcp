/// Intent-driven architecture layer
pub mod error;
pub mod handlers;
pub mod idempotency;
pub(crate) mod journal;
pub(crate) mod preview;
pub mod prompts;
pub mod router;
pub(crate) mod schema;
pub mod types;

pub use error::ErrorGuidance;
pub use idempotency::IdempotencyMiddleware;
pub use router::IntentRouter;
pub use types::{
    ContentBlock, IdempotencyCache, IntentError, IntentHandler, IntentOutput, OutputMetadata,
    ToolAnnotationsSpec, ToolDefinition, intent_error_to_call_tool_result,
    intent_error_to_error_data, intent_output_to_call_tool_result,
    intent_output_to_call_tool_result_with_fallback,
};
