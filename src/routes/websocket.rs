//! The requests that open a WebSocket on a mock endpoint.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::{Duration, Instant};
use bytes::Bytes;
use warp::http::header::{HeaderMap, AUTHORIZATION};
use warp::http::{Method, StatusCode};
use warp::path::FullPath;
use warp::reply::Response;
use warp::ws::Ws;
use warp::{Filter, Rejection, Reply};
use crate::handlers::websocket::{run, Session};
use crate::middlewares::authentication::Credentials;
use crate::middlewares::dynamic_vars::Variables;
use crate::models::{Endpoints, MockError, WebSocketScript};
use crate::request_log::{Answered, Exchange, RequestLog, ACCESS_TOKEN};
use crate::routes::{raw_query, request_headers, with};
use crate::routing::{Connections, Route};

/// Answers an upgrade request for a path a WebSocket endpoint is registered on.
///
/// Any other request is rejected, so it moves on to the mocks. That includes an upgrade
/// request for a path no WebSocket endpoint answers, which gets what it got before there
/// were any. A request that is not an upgrade is turned away on its headers alone.
///
/// An upgrade it answers is written to `log`, unless the log is off. The messages of the
/// connection are not.
pub fn websocket_routes(
    endpoints: Endpoints,
    log: RequestLog,
) -> impl Filter<Extract = (Response,), Error = Rejection> + Clone {
    warp::ws()
        .and(warp::path::full())
        .and(raw_query())
        .and(warp::header::optional::<String>(AUTHORIZATION.as_str()))
        .and(request_headers(log.is_on()))
        .and(with(endpoints))
        .and(with(log))
        .and_then(upgrade)
}

async fn upgrade(
    ws: Ws,
    path: FullPath,
    query: String,
    auth_header: Option<String>,
    headers: Option<HeaderMap>,
    endpoints: Endpoints,
    log: RequestLog,
) -> Result<Response, Rejection> {
    let started = Instant::now();
    let Ok(route) = endpoints.find(path.as_str(), &query, &Method::GET) else {
        return Err(warp::reject::not_found());
    };

    let (Some(script), Some(connections)) = (route.endpoint.websocket_script(), &route.connections) else {
        return Err(warp::reject::not_found());
    };

    let admitted = admit(&route, script, connections, path.as_str(), &query, auth_header.as_deref());

    if let Some(headers) = headers {
        let (status, response_body) = match &admitted {
            Ok(_) => (StatusCode::SWITCHING_PROTOCOLS, Bytes::new()),
            Err(refusal) => (refusal.status(), Bytes::from_static(refusal.message().as_bytes())),
        };

        log.record(Exchange {
            method: Method::GET,
            path: path.as_str().to_string(),
            query,
            headers,
            request_body: Bytes::new(),
            status,
            content_type: None,
            response_body,
            elapsed: started.elapsed(),
            endpoint: Some(Answered { id: route.id, kind: route.endpoint.body.kind() }),
        });
    }

    Ok(match admitted {
        Ok(session) => ws.on_upgrade(move |socket| run(socket, session)).into_response(),
        Err(refusal) => Reply::into_response(refusal.into_response()),
    })
}

/// Lets a client in, or says why not.
///
/// The credentials are checked before a slot is taken, so a client that is refused for
/// them never holds one.
fn admit(
    route: &Route,
    script: &Arc<WebSocketScript>,
    connections: &Connections,
    path: &str,
    query: &str,
    auth_header: Option<&str>,
) -> Result<Session, MockError> {
    let endpoint = &route.endpoint;

    if let Some(credentials) = &route.credentials
        && !authorized(credentials, auth_header, query)
    {
        return Err(MockError::Unauthorized);
    }

    let connection = connections.try_open().ok_or(MockError::TooManyConnections)?;
    let variables = endpoint.with_dynamic_vars
        .unwrap_or(false)
        .then(|| request_variables(route, path, query));

    Ok(Session {
        script: Arc::clone(script),
        connection,
        delay: endpoint.delay.map(Duration::from_millis),
        variables,
    })
}

fn authorized(credentials: &Credentials, auth_header: Option<&str>, query: &str) -> bool {
    credentials.accepts(auth_header)
        || access_token(query).is_some_and(|token| credentials.accepts_token(&token))
}

fn access_token(query: &str) -> Option<Cow<'_, str>> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == ACCESS_TOKEN)
        .map(|(_, token)| token)
}

/// The values the messages of a connection can refer to: the path placeholders and the
/// query parameters of the request that opened it.
///
/// They are copied out of the request, which is gone long before the connection is. The
/// token a client sent in the query is left out, so no message can echo a credential.
fn request_variables(route: &Route, path: &str, query: &str) -> Variables<'static> {
    let mut variables = Variables::new();
    route.pattern.capture(path, query, &mut variables);
    variables.remove(ACCESS_TOKEN);

    variables
        .into_iter()
        .map(|(name, value)| (Cow::Owned(name.into_owned()), Cow::Owned(value.into_owned())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_read_from_the_query_wherever_it_sits() {
        assert_eq!(access_token("access_token=secret").as_deref(), Some("secret"));
        assert_eq!(access_token("room=1&access_token=a%20b").as_deref(), Some("a b"));
        assert_eq!(access_token("token=secret"), None);
        assert_eq!(access_token(""), None);
    }
}
