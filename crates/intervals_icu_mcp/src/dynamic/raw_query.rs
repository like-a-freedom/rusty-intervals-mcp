//! Read-only dynamic OpenAPI query seam (`discover_raw_data` & `query_raw_data`).
//!
//! Exposes a strictly `GET`-only, JSON-only, credential-redacted, size-capped
//! query capability over the runtime OpenAPI registry without exposing any
//! write endpoints or binary/file downloads.

pub mod discover;
pub mod execute;
pub mod policy;

pub use discover::{
    DiscoverRawDataInput, DiscoverRawDataOutput, discover_raw_data_tool, execute_discover_raw_data,
};
pub use execute::{
    QueryRawDataInput, QueryRawDataOutput, RawQueryOutcome, RawQueryTelemetry,
    execute_query_raw_data, query_raw_data_tool,
};
pub use policy::{
    BINARY_DOWNLOAD_DENYLIST, MAX_RAW_RESPONSE_BYTES, RawQueryDenial, is_eligible_read_operation,
    redact_sensitive_fields, validate_query_params,
};
