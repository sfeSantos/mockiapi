use std::error::Error;
use std::fmt;
use warp::http::header::{HeaderValue, CONNECTION, UPGRADE};
use warp::http::{Response, StatusCode};
use bytes::Bytes;
use crate::models::InvalidRateLimit;
use crate::routing::Miss;

/// Why a mock endpoint did not answer with its registered response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockError {
    NotFound,
    MethodNotAllowed,
    Unauthorized,
    RateLimited,
    /// The request body is larger than the server accepts.
    PayloadTooLarge,
    /// The request body stopped arriving before its end.
    UnreadableBody,
    InvalidGraphQLRequest,
    InvalidGrpcRequest,
    /// A GraphQL mock with dynamic variables did not come out as JSON for this request.
    InvalidMockTemplate,
    /// A plain HTTP request reached an endpoint that only speaks WebSocket.
    UpgradeRequired,
    /// A WebSocket endpoint already holds as many clients as its script allows.
    TooManyConnections,
}

impl MockError {
    pub fn status(self) -> StatusCode {
        match self {
            MockError::NotFound => StatusCode::NOT_FOUND,
            MockError::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            MockError::Unauthorized => StatusCode::UNAUTHORIZED,
            MockError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            MockError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            MockError::UnreadableBody | MockError::InvalidGraphQLRequest | MockError::InvalidGrpcRequest => {
                StatusCode::BAD_REQUEST
            }
            MockError::InvalidMockTemplate => StatusCode::INTERNAL_SERVER_ERROR,
            MockError::UpgradeRequired => StatusCode::UPGRADE_REQUIRED,
            MockError::TooManyConnections => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            MockError::NotFound => "Resource not found\n",
            MockError::MethodNotAllowed => "Method not allowed\n",
            MockError::Unauthorized => "Unauthorized\n",
            MockError::RateLimited => "Rate limit exceeded\n",
            MockError::PayloadTooLarge => "Request body too large\n",
            MockError::UnreadableBody => "Request body could not be read\n",
            MockError::InvalidGraphQLRequest => "Invalid GraphQL request\n",
            MockError::InvalidGrpcRequest => "Invalid gRPC request\n",
            MockError::InvalidMockTemplate => "The mock is not valid JSON once its placeholders are filled\n",
            MockError::UpgradeRequired => "This is a WebSocket endpoint: connect with a WebSocket client\n",
            MockError::TooManyConnections => "Too many open connections\n",
        }
    }

    pub fn into_response(self) -> Response<Bytes> {
        let mut response = Response::new(Bytes::from_static(self.message().as_bytes()));
        *response.status_mut() = self.status();

        // A 426 has to name the protocol it asks for.
        if self == MockError::UpgradeRequired {
            let headers = response.headers_mut();
            headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
            headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        }

        response
    }
}

impl fmt::Display for MockError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message().trim_end())
    }
}

impl Error for MockError {}

impl From<Miss> for MockError {
    fn from(miss: Miss) -> Self {
        match miss {
            Miss::NoRoute => MockError::NotFound,
            Miss::MethodNotAllowed => MockError::MethodNotAllowed,
        }
    }
}

/// Why an endpoint could not be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationError {
    /// A form field is missing or malformed. The text is shown to the client.
    Invalid(&'static str),
    /// The uploaded file could not be written to disk.
    Storage,
}

impl RegistrationError {
    pub fn status(self) -> StatusCode {
        match self {
            RegistrationError::Invalid(_) => StatusCode::BAD_REQUEST,
            RegistrationError::Storage => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            RegistrationError::Invalid(reason) => reason,
            RegistrationError::Storage => "the response file could not be stored",
        }
    }
}

impl From<InvalidRateLimit> for RegistrationError {
    fn from(_: InvalidRateLimit) -> Self {
        RegistrationError::Invalid(InvalidRateLimit::REASON)
    }
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.reason())
    }
}

impl Error for RegistrationError {}
