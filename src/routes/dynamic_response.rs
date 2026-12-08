use std::sync::Arc;
use std::time::Instant;
use bytes::Bytes;
use warp::http::header::{HeaderMap, CONTENT_TYPE};
use warp::http::{Method, Response};
use warp::path::FullPath;
use crate::handlers::{graphql, grpc, rest};
use crate::middlewares::grpc_registry::GrpcRegistry;
use crate::models::{Endpoints, MockBody, MockError};
use crate::request_log::{Answered, Exchange, RequestLog};
use crate::routing::Route;
use crate::utils::add_possible_delay;

/// What the catch-all needs to answer a request, handed to it as one value.
#[derive(Clone)]
pub struct Mocks {
    pub endpoints: Endpoints,
    pub grpc_registry: Arc<GrpcRegistry>,
    pub log: RequestLog,
}

/// A response, and the route that gave it when the request reached one.
struct Answer {
    route: Option<Arc<Route>>,
    response: Response<Bytes>,
}

impl Answer {
    fn refused(reason: MockError) -> Self {
        Self { route: None, response: reason.into_response() }
    }
}

/// Answers any request with the mock registered for its path, or with the reason it
/// could not be served.
///
/// `headers` is only given when the request log is on. The request is then written to it
/// with its answer.
pub async fn serve_dynamic_response(
    method: Method,
    path: FullPath,
    query: String,
    auth_header: Option<String>,
    headers: Option<HeaderMap>,
    body: Result<Bytes, MockError>,
    mocks: Mocks,
) -> Response<Bytes> {
    let Some(headers) = headers else {
        return answer(&method, path.as_str(), &query, auth_header.as_deref(), body, &mocks)
            .await
            .response;
    };
    let started = Instant::now();
    // Shares the bytes with the request. A body that was refused has none to show.
    let request_body = body
        .clone()
        .unwrap_or_default();
    let Answer { route, response } = answer(&method, path.as_str(), &query, auth_header.as_deref(), body, &mocks).await;

    mocks.log.record(Exchange {
        method,
        path: path.as_str().to_string(),
        query,
        headers,
        request_body,
        status: response.status(),
        content_type: response.headers().get(CONTENT_TYPE).cloned(),
        response_body: response.body().clone(),
        elapsed: started.elapsed(),
        endpoint: route.map(|route| Answered { id: route.id, kind: route.endpoint.body.kind() }),
    });

    response
}

/// Refuses a body that could not be taken, before anything else is looked at, then
/// looks for the route.
async fn answer(
    method: &Method,
    path: &str,
    query: &str,
    auth_header: Option<&str>,
    body: Result<Bytes, MockError>,
    mocks: &Mocks,
) -> Answer {
    let body = match body {
        Ok(body) => body,
        Err(reason) => return Answer::refused(reason),
    };
    let route = match mocks.endpoints.find(path, query, method) {
        Ok(route) => route,
        Err(miss) => return Answer::refused(miss.into()),
    };
    let response = respond(&route, method, path, query, auth_header, &body, &mocks.grpc_registry)
        .await
        .unwrap_or_else(MockError::into_response);

    Answer { route: Some(route), response }
}

async fn respond(
    route: &Route,
    method: &Method,
    path: &str,
    query: &str,
    auth_header: Option<&str>,
    body: &[u8],
    grpc_registry: &GrpcRegistry,
) -> Result<Response<Bytes>, MockError> {
    let endpoint = &route.endpoint;

    if let Some(credentials) = &route.credentials
        && !credentials.accepts(auth_header)
    {
        return Err(MockError::Unauthorized);
    }

    // The limit belongs to the registered route, whatever values fill its placeholders.
    if let Some(limiter) = &route.limiter
        && !limiter.try_acquire(method)
    {
        return Err(MockError::RateLimited);
    }

    // The protocol is known since registration, so the body is never sniffed.
    match &endpoint.body {
        MockBody::Raw(content) => {
            add_possible_delay(endpoint).await;

            Ok(rest::respond(route, content, path, query, body))
        }
        MockBody::GraphQl(mock) => {
            add_possible_delay(endpoint).await;

            graphql::respond(endpoint.status(), mock, body)
        }
        // A gRPC mock carries its own delay, which the gRPC handler applies.
        MockBody::Grpc { .. } => grpc::respond(body, grpc_registry).await,
        // A request that asks for the upgrade never gets here: the WebSocket routes answer it first.
        MockBody::WebSocket(_) => Err(MockError::UpgradeRequired),
    }
}
