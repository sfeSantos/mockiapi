use serde::{Deserialize, Serialize};

/// The answer a gRPC mock was registered with.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GrpcMockResponse {
    pub output: serde_json::Value,
    pub delay_ms: Option<u64>,
    pub status: Option<u16>,
}
