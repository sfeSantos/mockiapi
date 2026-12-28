use std::convert::Infallible;
use std::sync::Arc;
use bytes::Bytes;
use warp::filters::BoxedFilter;
use warp::http::header::{HeaderMap, AUTHORIZATION, CONTENT_LENGTH};
use warp::{Filter, Rejection, Reply};
use crate::middlewares::grpc_registry::GrpcRegistry;
use crate::models::{Endpoints, MockError};
use crate::routes::body::read_limited;
use crate::request_log::RequestLog;
use crate::routes::dynamic_response::{serve_dynamic_response, Mocks};
use crate::routes::guard::{answer_refused, own_requests};
use crate::routes::endpoints::{delete_endpoint, endpoint_content, list_endpoint, register_endpoint};
use crate::routes::import::import_mocks;

mod body;
mod guard;
pub mod endpoints;
pub mod import;
pub mod dashboard;
pub mod dynamic_response;
pub mod logs;
pub mod websocket;

pub use dashboard::dashboard_routes;
pub use guard::{AllowedHosts, InvalidHost};
pub use logs::log_routes;
pub use websocket::websocket_routes;

const MAX_UPLOAD_BYTES: u64 = 5_000_000;

/// Routes the dashboard uses to register, import, list, read and delete mock endpoints.
///
/// A request another website sent is answered with `403`: see [`AllowedHosts`].
pub fn admin_routes(
    endpoints: Endpoints,
    grpc_registry: Arc<GrpcRegistry>,
    hosts: AllowedHosts,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    let register = warp::post()
        .and(warp::path!("register"))
        .and(own_requests(hosts.clone()))
        .and(warp::multipart::form().max_length(MAX_UPLOAD_BYTES))
        .and(with(endpoints.clone()))
        .and(with(Arc::clone(&grpc_registry)))
        .then(register_endpoint);
    let import = warp::post()
        .and(warp::path!("import"))
        .and(own_requests(hosts.clone()))
        .and(warp::multipart::form().max_length(MAX_UPLOAD_BYTES))
        .and(with(endpoints.clone()))
        .and(with(Arc::clone(&grpc_registry)))
        .then(import_mocks);
    let list = warp::get()
        .and(warp::path!("list"))
        .and(own_requests(hosts.clone()))
        .and(with(endpoints.clone()))
        .then(list_endpoint);
    let content = warp::get()
        .and(warp::path!("content" / String))
        .and(own_requests(hosts.clone()))
        .and(with(endpoints.clone()))
        .then(endpoint_content);
    let delete = warp::delete()
        .and(warp::path!("delete" / String))
        .and(own_requests(hosts))
        .and(with(endpoints))
        .and(with(grpc_registry))
        .then(delete_endpoint);

    register
        .or(import)
        .or(list)
        .or(content)
        .or(delete)
        .recover(answer_refused)
}

/// Catch-all filter that answers every registered mock endpoint.
///
/// It always produces a response, including for a path nobody registered, so it has to
/// be the last route. A request body over `body_limit` bytes is answered with `413`.
/// Every request it answers is written to `log`, unless the log is off.
pub fn mock_routes(
    endpoints: Endpoints,
    grpc_registry: Arc<GrpcRegistry>,
    body_limit: u64,
    log: RequestLog,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    warp::method()
        .and(warp::path::full())
        .and(raw_query())
        .and(warp::header::optional::<String>(AUTHORIZATION.as_str()))
        .and(request_headers(log.is_on()))
        .and(limited_body(body_limit))
        .and(with(Mocks { endpoints, grpc_registry, log }))
        .then(serve_dynamic_response)
}

/// The query string as it was sent, or an empty one.
fn raw_query() -> impl Filter<Extract = (String,), Error = Infallible> + Clone {
    warp::query::raw()
        .or(warp::any().map(String::new))
        .unify()
}

/// The request headers, for the request log. When they are not wanted nothing is copied.
fn request_headers(wanted: bool) -> BoxedFilter<(Option<HeaderMap>,)> {
    if wanted {
        warp::header::headers_cloned()
            .map(Some)
            .boxed()
    } else {
        warp::any()
            .map(|| None)
            .boxed()
    }
}

/// Extracts the request body, or the reason it was not taken. It never rejects for the
/// size, so the catch-all keeps answering by itself.
///
/// `warp::body::content_length_limit` is not used: it refuses a request with no
/// `Content-Length`, which is every GET without a body.
fn limited_body(limit: u64) -> impl Filter<Extract = (Result<Bytes, MockError>,), Error = Rejection> + Clone {
    warp::header::optional::<u64>(CONTENT_LENGTH.as_str())
        .and(warp::body::stream())
        .then(move |declared, stream| read_limited(stream, declared, limit))
}

/// Hands a clone of shared state to a handler.
fn with<T: Clone + Send>(state: T) -> impl Filter<Extract = (T,), Error = Infallible> + Clone {
    warp::any().map(move || state.clone())
}
