use std::error::Error;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use bytes::Bytes;
use serde::{Deserialize, Serialize, Serializer};
use warp::http::{Method, StatusCode};
use crate::models::{AuthData, GraphQlMock, WebSocketScript};

/// Protocol an endpoint was registered for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndpointKind {
    #[serde(rename = "REST")]
    Rest,
    #[serde(rename = "GraphQL")]
    GraphQl,
    #[serde(rename = "gRPC")]
    Grpc,
    WebSocket,
}

impl EndpointKind {
    /// Reads the name `GET /list` gives a kind, such as `GraphQL`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "REST" => Some(EndpointKind::Rest),
            "GraphQL" => Some(EndpointKind::GraphQl),
            "gRPC" => Some(EndpointKind::Grpc),
            "WebSocket" => Some(EndpointKind::WebSocket),
            _ => None,
        }
    }
}

/// What an endpoint answers with, prepared once at registration so that serving a
/// request reads no file and parses no mock.
#[derive(Debug, Clone)]
pub enum MockBody {
    /// REST: the uploaded file, sent as it is or used as a template for dynamic variables.
    Raw(Bytes),
    /// GraphQL: the uploaded mock document, parsed or kept as templates to fill.
    GraphQl(GraphQlMock),
    /// gRPC: the answers live in the gRPC registry, keyed by service and method. The two
    /// names are kept here so the mock can be registered again after a restart.
    Grpc { service: String, rpc: String },
    /// WebSocket: the messages to send to each client. Shared with every open connection.
    WebSocket(Arc<WebSocketScript>),
}

impl MockBody {
    pub fn kind(&self) -> EndpointKind {
        match self {
            MockBody::Raw(_) => EndpointKind::Rest,
            MockBody::GraphQl(_) => EndpointKind::GraphQl,
            MockBody::Grpc { .. } => EndpointKind::Grpc,
            MockBody::WebSocket(_) => EndpointKind::WebSocket,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Endpoint {
    /// Listed as the endpoint type. The content itself is never sent to the dashboard.
    #[serde(rename = "type", serialize_with = "serialize_kind")]
    pub body: MockBody,
    /// The methods the endpoint answers, listed by their names.
    #[serde(serialize_with = "serialize_methods")]
    pub method: Vec<Method>,
    /// Free label the dashboard sorts endpoints under, such as `users` or `orders`.
    pub group: Option<String>,
    /// Path of the uploaded file on disk, kept so it can be removed with the endpoint.
    pub file: String,
    pub status_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication: Option<AuthData>,
    pub delay: Option<u64>,
    pub rate_limit: Option<RateLimit>,
    pub with_dynamic_vars: Option<bool>,
}

impl Endpoint {
    pub fn kind(&self) -> EndpointKind {
        self.body.kind()
    }

    /// The service and the RPC a gRPC endpoint answers for.
    pub fn grpc_target(&self) -> Option<(&str, &str)> {
        match &self.body {
            MockBody::Grpc { service, rpc } => Some((service, rpc)),
            MockBody::Raw(_) | MockBody::GraphQl(_) | MockBody::WebSocket(_) => None,
        }
    }

    /// The script a WebSocket endpoint plays to its clients.
    pub fn websocket_script(&self) -> Option<&Arc<WebSocketScript>> {
        match &self.body {
            MockBody::WebSocket(script) => Some(script),
            MockBody::Raw(_) | MockBody::GraphQl(_) | MockBody::Grpc { .. } => None,
        }
    }

    pub fn allows(&self, method: &Method) -> bool {
        self.method.contains(method)
    }

    /// The status to answer with. Registration only stores codes that are valid.
    pub fn status(&self) -> StatusCode {
        self.status_code
            .and_then(|code| StatusCode::from_u16(code).ok())
            .unwrap_or(StatusCode::OK)
    }
}

fn serialize_kind<S: Serializer>(body: &MockBody, serializer: S) -> Result<S::Ok, S::Error> {
    body.kind().serialize(serializer)
}

fn serialize_methods<S: Serializer>(methods: &[Method], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(methods.iter().map(Method::as_str))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimit {
    pub requests: usize,
    pub window_ms: u64,
}

/// Reads `<requests>/<window in ms>`, such as `10/1000`.
impl FromStr for RateLimit {
    type Err = InvalidRateLimit;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (requests, window_ms) = text.split_once('/').ok_or(InvalidRateLimit)?;
        let requests = requests.trim().parse().map_err(|_| InvalidRateLimit)?;
        let window_ms = window_ms.trim().parse().map_err(|_| InvalidRateLimit)?;

        Ok(Self { requests, window_ms })
    }
}

/// The text is not a rate limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidRateLimit;

impl InvalidRateLimit {
    pub const REASON: &'static str = "rate_limit must be <requests>/<window in ms>, for example 10/1000";
}

impl fmt::Display for InvalidRateLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(Self::REASON)
    }
}

impl Error for InvalidRateLimit {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_is_read_as_requests_per_window() {
        assert_eq!("10/1000".parse(), Ok(RateLimit { requests: 10, window_ms: 1000 }));
        assert_eq!(" 2 / 500 ".parse(), Ok(RateLimit { requests: 2, window_ms: 500 }));
    }

    #[test]
    fn text_that_is_not_a_rate_limit_is_refused() {
        for text in ["", "10", "ten/1000", "10/second", "-1/1000", "10/1000/5"] {
            assert_eq!(text.parse::<RateLimit>(), Err(InvalidRateLimit), "{text}");
        }
    }

    #[test]
    fn kind_is_read_from_the_name_it_is_listed_with() {
        for kind in [EndpointKind::Rest, EndpointKind::GraphQl, EndpointKind::Grpc, EndpointKind::WebSocket] {
            let listed = serde_json::to_value(kind).unwrap();

            assert_eq!(EndpointKind::from_name(listed.as_str().unwrap()), Some(kind));
        }

        assert_eq!(EndpointKind::from_name("websocket"), None);
    }

    #[test]
    fn methods_are_listed_by_name() {
        let endpoint = Endpoint {
            body: MockBody::Raw(Bytes::new()),
            method: vec![Method::GET, Method::POST],
            group: None,
            file: String::new(),
            status_code: None,
            authentication: None,
            delay: None,
            rate_limit: None,
            with_dynamic_vars: None,
        };

        let listed = serde_json::to_value(&endpoint).unwrap();

        assert_eq!(listed["method"], serde_json::json!(["GET", "POST"]));
        assert!(endpoint.allows(&Method::POST));
        assert!(!endpoint.allows(&Method::PUT));
    }
}
