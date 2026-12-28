//! The request log as a client of the server sees it: requests go to the mocks, and
//! `GET /logs` tells what was asked and what was answered.

use std::sync::Arc;
use bytes::Bytes;
use serde_json::{json, Value};
use warp::http::StatusCode;
use warp::test::request;
use warp::filters::BoxedFilter;
use warp::reply::Response;
use warp::{Filter, Reply};
use mockiapi::middlewares::grpc_registry::GrpcRegistry;
use mockiapi::models::{AuthData, Endpoint, Endpoints, MockBody, WebSocketScript};
use mockiapi::request_log::{RequestLog, BODY_LIMIT};
use mockiapi::routes::{admin_routes, dashboard_routes, log_routes, mock_routes, websocket_routes, AllowedHosts};

/// Above every body these tests send but one.
const REQUEST_BODY_LIMIT: u64 = 1024 * 1024;

fn endpoint(body: MockBody, method: &str) -> Endpoint {
    Endpoint {
        body,
        method: vec![method.parse().expect("the method is an HTTP method")],
        group: None,
        file: String::new(),
        status_code: Some(200),
        rate_limit: None,
        authentication: None,
        delay: None,
        with_dynamic_vars: None,
    }
}

fn rest(content: &'static str, method: &str) -> Endpoint {
    endpoint(MockBody::Raw(Bytes::from_static(content.as_bytes())), method)
}

fn credentials(json: &str) -> AuthData {
    serde_json::from_str(json).expect("credentials are not valid JSON")
}

/// The endpoints every test starts with. Their ids are the order they are listed in.
fn endpoints() -> Endpoints {
    let endpoints = Endpoints::default();
    let mut private = rest(r#"{"secret":true}"#, "GET");
    private.authentication = Some(credentials(r#"{"tokenData": "SOME_LONG_TOKEN"}"#));
    let script = WebSocketScript::parse(br#"{ "onConnect": ["hello"], "maxConnections": 1 }"#).expect("the script is valid");
    let mut private_socket = endpoint(MockBody::WebSocket(Arc::new(script.clone())), "GET");
    private_socket.authentication = Some(credentials(r#"{"tokenData": "SOME_LONG_TOKEN"}"#));

    endpoints.insert("/api/users".to_string(), rest(r#"{"users":[]}"#, "GET"), None);
    endpoints.insert("/api/users".to_string(), rest(r#"{"created":true}"#, "POST"), None);
    endpoints.insert("/api/private".to_string(), private, None);
    endpoints.insert("/ws/prices".to_string(), endpoint(MockBody::WebSocket(Arc::new(script)), "GET"), None);
    endpoints.insert("/ws/private".to_string(), private_socket, None);

    endpoints
}

/// The filter chain of the server, in the order `main` puts it together.
fn routes(endpoints: Endpoints, log: RequestLog) -> BoxedFilter<(Response,)> {
    let registry = Arc::new(GrpcRegistry::new());

    admin_routes(endpoints.clone(), Arc::clone(&registry), AllowedHosts::default())
        .or(log_routes(log.clone(), AllowedHosts::default()))
        .or(dashboard_routes())
        .or(websocket_routes(endpoints.clone(), log.clone()))
        .or(mock_routes(endpoints, registry, REQUEST_BODY_LIMIT, log))
        .map(Reply::into_response)
        .boxed()
}

/// A server with the usual endpoints and a log that keeps `capacity` requests.
struct Server {
    endpoints: Endpoints,
    log: RequestLog,
}

impl Server {

    fn keeping(capacity: usize) -> Self {
        Self { endpoints: endpoints(), log: RequestLog::new(capacity) }
    }

    fn routes(&self) -> BoxedFilter<(Response,)> {
        routes(self.endpoints.clone(), self.log.clone())
    }

    async fn get(&self, path: &str) -> StatusCode {
        request()
            .method("GET")
            .path(path)
            .reply(&self.routes())
            .await
            .status()
    }

    async fn logs(&self, query: &str) -> Value {
        let response = request()
            .method("GET")
            .path(&format!("/logs{query}"))
            .reply(&self.routes())
            .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/json");

        serde_json::from_slice(response.body()).expect("GET /logs answers JSON")
    }

    async fn entries(&self) -> Vec<Value> {
        self.logs("").await["entries"]
            .as_array()
            .expect("entries is a list")
            .clone()
    }
}

fn paths(entries: &[Value]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry["path"].as_str().expect("an entry has a path"))
        .collect()
}

#[tokio::test]
async fn request_to_a_mock_is_listed_with_what_was_asked_and_answered() {
    let server = Server::keeping(10);
    let response = request()
        .method("POST")
        .path("/api/users?notify=true")
        .header("content-type", "application/json")
        .header("x-request-id", "abc")
        .body(r#"{"name":"Ada"}"#)
        .reply(&server.routes())
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let listed = server.logs("").await;
    let entry = &listed["entries"][0];

    assert_eq!(listed["capacity"], 10);
    assert_eq!(listed["lastId"], 1);
    assert_eq!(listed["entries"].as_array().map(Vec::len), Some(1));
    assert_eq!(entry["id"], 1);
    assert_eq!(entry["method"], "POST");
    assert_eq!(entry["path"], "/api/users");
    assert_eq!(entry["query"], "notify=true");
    assert_eq!(entry["status"], 200);
    assert_eq!(entry["endpoint"], json!({ "id": 2, "type": "REST" }));
    assert_eq!(entry["request"]["headers"]["x-request-id"], "abc");
    assert_eq!(entry["request"]["headers"]["content-type"], "application/json");
    assert_eq!(entry["request"]["body"], json!({ "size": 14, "truncated": false, "text": r#"{"name":"Ada"}"# }));
    assert_eq!(entry["response"]["contentType"], "application/json");
    assert_eq!(entry["response"]["body"]["text"], r#"{"created":true}"#);
    assert!(entry["time"].as_u64().is_some());
    assert!(entry["durationMicros"].as_u64().is_some());
}

#[tokio::test]
async fn requests_the_server_refuses_are_listed_too() {
    let server = Server::keeping(10);
    let too_large = request()
        .method("POST")
        .path("/api/users")
        .body(vec![b'a'; REQUEST_BODY_LIMIT as usize + 1])
        .reply(&server.routes())
        .await;

    assert_eq!(server.get("/nobody/registered/this").await, StatusCode::NOT_FOUND);
    assert_eq!(server.get("/api/private").await, StatusCode::UNAUTHORIZED);
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let entries = server.entries().await;
    // Newest first, and the large body was sent before the other two.
    let (unauthorized, missing, large) = (&entries[0], &entries[1], &entries[2]);

    assert_eq!(missing["status"], 404);
    assert_eq!(missing["endpoint"], Value::Null);
    assert_eq!(missing["response"]["body"]["text"], "Resource not found\n");
    assert_eq!(unauthorized["status"], 401);
    assert_eq!(unauthorized["endpoint"], json!({ "id": 3, "type": "REST" }));
    assert_eq!(large["status"], 413);
    assert_eq!(large["endpoint"], Value::Null);
    // The body was refused before it was read, so there is none to show.
    assert_eq!(large["request"]["body"]["size"], 0);
}

#[tokio::test]
async fn requests_to_the_admin_api_and_the_dashboard_are_not_listed() {
    let server = Server::keeping(10);

    assert_eq!(server.get("/list").await, StatusCode::OK);
    assert_eq!(server.get("/content/1").await, StatusCode::INTERNAL_SERVER_ERROR);
    server.get("/").await;
    server.logs("").await;

    assert!(server.entries().await.is_empty());
}

#[tokio::test]
async fn oldest_request_leaves_when_the_log_is_full() {
    let server = Server::keeping(2);

    server.get("/first").await;
    server.get("/second").await;
    server.get("/third").await;

    let entries = server.entries().await;

    assert_eq!(paths(&entries), ["/third", "/second"]);
    assert_eq!(entries[0]["id"], 3);
}

#[tokio::test]
async fn only_what_came_after_an_entry_is_listed_when_asked() {
    let server = Server::keeping(10);

    server.get("/first").await;
    server.get("/second").await;
    server.get("/third").await;

    let newer = server.logs("?after=1").await;
    let nothing_new = server.logs("?after=3").await;

    assert_eq!(paths(newer["entries"].as_array().unwrap()), ["/third", "/second"]);
    assert_eq!(nothing_new["entries"], json!([]));
    assert_eq!(nothing_new["capacity"], 10);
    assert_eq!(nothing_new["lastId"], 3);
}

#[tokio::test]
async fn after_that_is_not_an_id_is_refused() {
    let server = Server::keeping(10);

    assert_eq!(server.get("/logs?after=yesterday").await, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn deleting_the_log_empties_it_and_ids_go_on() {
    let server = Server::keeping(10);
    server.get("/first").await;

    let cleared = request()
        .method("DELETE")
        .path("/logs")
        .reply(&server.routes())
        .await;

    assert_eq!(cleared.status(), StatusCode::OK);
    assert!(server.entries().await.is_empty());
    assert_eq!(server.logs("").await["lastId"], 1);

    server.get("/second").await;

    assert_eq!(server.entries().await[0]["id"], 2);
}

#[tokio::test]
async fn log_that_is_off_keeps_nothing_and_says_so() {
    let server = Server::keeping(0);

    assert_eq!(server.get("/api/users").await, StatusCode::OK);
    assert_eq!(server.get("/nobody/registered/this").await, StatusCode::NOT_FOUND);

    assert_eq!(server.logs("").await, json!({ "capacity": 0, "lastId": 0, "entries": [] }));
}

#[tokio::test]
async fn credentials_of_the_client_are_not_listed() {
    let server = Server::keeping(10);
    let response = request()
        .method("GET")
        .path("/api/private")
        .header("authorization", "Bearer SOME_LONG_TOKEN")
        .header("cookie", "session=abc123")
        .reply(&server.routes())
        .await;
    assert_eq!(response.status(), StatusCode::OK);

    let listed = server.logs("").await;
    let written = listed.to_string();

    assert_eq!(listed["entries"][0]["request"]["headers"]["authorization"], "<redacted>");
    assert_eq!(listed["entries"][0]["request"]["headers"]["cookie"], "<redacted>");
    assert!(!written.contains("SOME_LONG_TOKEN"), "{written}");
    assert!(!written.contains("abc123"), "{written}");
}

#[tokio::test]
async fn websocket_upgrade_is_listed_and_its_token_is_not() {
    let server = Server::keeping(10);
    let mut client = warp::test::ws()
        .path("/ws/private?room=7&access_token=SOME_LONG_TOKEN")
        .handshake(server.routes())
        .await
        .expect("the endpoint accepts the connection");
    assert_eq!(client.recv().await.expect("a message is due").to_str(), Ok("hello"));

    let listed = server.logs("").await;
    let entry = &listed["entries"][0];

    assert_eq!(listed["entries"].as_array().map(Vec::len), Some(1));
    assert_eq!(entry["method"], "GET");
    assert_eq!(entry["path"], "/ws/private");
    assert_eq!(entry["status"], 101);
    assert_eq!(entry["endpoint"], json!({ "id": 5, "type": "WebSocket" }));
    assert_eq!(entry["query"], "room=7&access_token=%3Credacted%3E");
    assert!(!listed.to_string().contains("SOME_LONG_TOKEN"));
}

#[tokio::test]
async fn websocket_upgrade_that_is_refused_is_listed_with_its_reason() {
    let server = Server::keeping(10);
    let routes = server.routes();
    let _first = warp::test::ws()
        .path("/ws/prices")
        .handshake(routes.clone())
        .await
        .expect("the endpoint accepts the connection");

    assert!(warp::test::ws().path("/ws/prices").handshake(routes.clone()).await.is_err());
    assert!(warp::test::ws().path("/ws/private").handshake(routes).await.is_err());
    // Not an upgrade: this one is answered by the catch-all.
    assert_eq!(server.get("/ws/prices").await, StatusCode::UPGRADE_REQUIRED);

    let entries = server.entries().await;
    let statuses: Vec<_> = entries
        .iter()
        .map(|entry| entry["status"].as_u64().expect("an entry has a status"))
        .collect();

    assert_eq!(statuses, [426, 401, 503, 101]);
    assert_eq!(entries[2]["response"]["body"]["text"], "Too many open connections\n");
    assert_eq!(entries[0]["endpoint"], json!({ "id": 4, "type": "WebSocket" }));
}

#[tokio::test]
async fn body_that_is_not_text_is_listed_by_its_size() {
    let server = Server::keeping(10);
    request()
        .method("POST")
        .path("/api/users")
        .body([0x00_u8, 0xff, 0xfe, 0x10])
        .reply(&server.routes())
        .await;

    let entries = server.entries().await;

    assert_eq!(entries[0]["request"]["body"], json!({ "size": 4, "truncated": false, "text": null }));
}

#[tokio::test]
async fn long_body_is_cut_and_its_size_is_kept() {
    let server = Server::keeping(10);
    request()
        .method("POST")
        .path("/api/users")
        .body(vec![b'a'; BODY_LIMIT + 100])
        .reply(&server.routes())
        .await;

    let entries = server.entries().await;
    let body = &entries[0]["request"]["body"];

    assert_eq!(body["size"], BODY_LIMIT + 100);
    assert_eq!(body["truncated"], true);
    assert_eq!(body["text"].as_str().map(str::len), Some(BODY_LIMIT));
}
