use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use futures_util::StreamExt;
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::{connect_async, tungstenite};
use warp::http::header::{CONNECTION, UPGRADE};
use warp::http::{Method, Response, StatusCode};
use warp::hyper::body::Bytes;
use warp::test::{request, WsClient};
use warp::ws::Message;
use warp::{Filter, Rejection, Reply};
use mockiapi::config::DEFAULT_BODY_LIMIT;
use mockiapi::middlewares::grpc_registry::GrpcRegistry;
use mockiapi::mocks;
use mockiapi::models::{AuthData, Endpoint, Endpoints, MockBody, WebSocketScript};
use mockiapi::persistence::{self, ENDPOINTS_FILE};
use mockiapi::request_log::RequestLog;
use mockiapi::routes::{admin_routes, mock_routes, websocket_routes, AllowedHosts};

const BOUNDARY: &str = "mockiapi-test-boundary";

/// Longer than any interval a script here uses, so a message that is due has arrived.
const QUIET: Duration = Duration::from_millis(150);

/// How long a test waits for something that should happen at once.
const PATIENCE: Duration = Duration::from_secs(2);

const NORMAL_CLOSURE: u16 = 1000;

/// A data directory of its own for a test, which starts out empty.
fn data_dir(test: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("mockiapi-websocket-{}-{test}", std::process::id()));

    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("the test directory could not be created");

    directory
}

/// The filters the binary serves, in the order it serves them.
fn routes(endpoints: &Endpoints) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone + 'static {
    let registry = Arc::new(GrpcRegistry::new());

    admin_routes(endpoints.clone(), Arc::clone(&registry), AllowedHosts::default())
        .or(websocket_routes(endpoints.clone(), RequestLog::off()))
        .or(mock_routes(endpoints.clone(), registry, DEFAULT_BODY_LIMIT, RequestLog::off()))
}

fn endpoint(body: MockBody) -> Endpoint {
    Endpoint {
        body,
        method: vec![Method::GET],
        group: None,
        file: String::new(),
        status_code: Some(200),
        authentication: None,
        delay: None,
        rate_limit: None,
        with_dynamic_vars: None,
    }
}

fn websocket_endpoint(script: &str) -> Endpoint {
    let script = WebSocketScript::parse(script.as_bytes()).expect("the script is valid");

    endpoint(MockBody::WebSocket(Arc::new(script)))
}

/// A store with one WebSocket endpoint, registered without going through the form.
fn serving(path: &str, endpoint: Endpoint) -> Endpoints {
    let endpoints = Endpoints::default();
    endpoints.insert(path.to_string(), endpoint, None);

    endpoints
}

fn credentials(json: &str) -> AuthData {
    serde_json::from_str(json).expect("credentials are not valid JSON")
}

async fn connect(endpoints: &Endpoints, path: &str) -> WsClient {
    warp::test::ws()
        .path(path)
        .handshake(routes(endpoints))
        .await
        .expect("the endpoint accepts the connection")
}

/// What a request that asks for a WebSocket gets when the server does not upgrade it.
async fn upgrade_request(endpoints: &Endpoints, path: &str, authorization: Option<&str>) -> Response<Bytes> {
    let mut upgrade = request()
        .method("GET")
        .path(path)
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");

    if let Some(authorization) = authorization {
        upgrade = upgrade.header("authorization", authorization);
    }

    upgrade.reply(&routes(endpoints)).await
}

async fn next_text(client: &mut WsClient) -> String {
    let message = timeout(PATIENCE, client.recv())
        .await
        .expect("a message is due")
        .expect("the connection is open");

    message.to_str().expect("a text frame").to_string()
}

async fn next_texts(client: &mut WsClient, count: usize) -> Vec<String> {
    let mut texts = Vec::with_capacity(count);

    for _ in 0..count {
        texts.push(next_text(client).await);
    }

    texts
}

/// Whether the server sends nothing and keeps the connection open for a while.
async fn stays_quiet(client: &mut WsClient) -> bool {
    timeout(QUIET, client.recv()).await.is_err()
}

fn multipart_body(fields: &[(&str, &str)]) -> String {
    let mut body = String::new();

    for (name, value) in fields {
        let disposition = match *name {
            "file" => "name=\"file\"; filename=\"script.json\"\r\nContent-Type: application/json".to_string(),
            _ => format!("name=\"{name}\""),
        };
        body.push_str(&format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; {disposition}\r\n\r\n{value}\r\n"
        ));
    }

    body.push_str(&format!("--{BOUNDARY}--\r\n"));

    body
}

async fn register(endpoints: &Endpoints, fields: &[(&str, &str)]) -> (StatusCode, String) {
    let response = request()
        .method("POST")
        .path("/register")
        .header("content-type", format!("multipart/form-data; boundary={BOUNDARY}"))
        .body(multipart_body(fields))
        .reply(&routes(endpoints))
        .await;

    (response.status(), String::from_utf8_lossy(response.body()).into_owned())
}

#[tokio::test]
async fn registered_endpoint_sends_its_connect_messages_in_order() {
    let endpoints = Endpoints::in_memory(data_dir("connect"));
    let script = r#"{ "onConnect": [{ "type": "welcome" }, "ready"] }"#;

    let (status, reason) =
        register(&endpoints, &[("path", "/ws/prices"), ("methods", "GET"), ("type", "WebSocket"), ("file", script)]).await;
    let mut client = connect(&endpoints, "/ws/prices").await;

    assert_eq!(status, StatusCode::OK, "{reason}");
    assert_eq!(next_texts(&mut client, 2).await, [r#"{"type":"welcome"}"#, "ready"]);
}

#[tokio::test]
async fn registered_endpoint_is_listed_and_its_script_is_read_back() {
    let endpoints = Endpoints::in_memory(data_dir("listed"));
    let script = r#"{ "onConnect": ["hello"] }"#;
    register(&endpoints, &[("path", "/ws/prices"), ("methods", "GET"), ("type", "WebSocket"), ("file", script)]).await;

    let listed = request().method("GET").path("/list").reply(&routes(&endpoints)).await;
    let listed: serde_json::Value = serde_json::from_slice(listed.body()).expect("the list is JSON");
    let content = request().method("GET").path("/content/1").reply(&routes(&endpoints)).await;

    assert_eq!(listed[0]["type"], "WebSocket");
    assert_eq!(listed[0]["path"], "/ws/prices");
    assert_eq!(listed[0]["method"], serde_json::json!(["GET"]));
    assert_eq!(content.body(), script);
}

#[tokio::test]
async fn form_that_cannot_make_a_websocket_endpoint_is_refused_with_a_reason() {
    let endpoints = Endpoints::in_memory(data_dir("refused"));
    let websocket = [("path", "/ws"), ("type", "WebSocket")];
    let with = |more: &[(&'static str, &'static str)]| [websocket.as_slice(), more].concat();

    let (bad_script, script_reason) = register(&endpoints, &with(&[("methods", "GET"), ("file", "[]")])).await;
    let (_, method_reason) = register(&endpoints, &with(&[("methods", "POST"), ("file", "{}")])).await;
    let (_, limit_reason) =
        register(&endpoints, &with(&[("methods", "GET"), ("rate_limit", "1/1000"), ("file", "{}")])).await;
    let (_, type_reason) = register(&endpoints, &[("path", "/ws"), ("methods", "GET"), ("type", "SSE"), ("file", "{}")]).await;

    assert_eq!(bad_script, StatusCode::BAD_REQUEST);
    assert!(script_reason.contains("WebSocket script"), "{script_reason}");
    assert!(method_reason.contains("only answers GET"), "{method_reason}");
    assert!(limit_reason.contains("rate_limit"), "{limit_reason}");
    assert!(type_reason.contains("type must be"), "{type_reason}");
    assert!(endpoints.is_empty());
}

#[tokio::test]
async fn periodic_messages_arrive_in_order_and_start_again_in_a_loop() {
    let endpoints = serving(
        "/ws/prices",
        websocket_endpoint(r#"{ "periodic": { "intervalMs": 100, "loop": true, "messages": ["one", "two", "three"] } }"#),
    );
    let connected = Instant::now();
    let mut client = connect(&endpoints, "/ws/prices").await;

    let first = next_text(&mut client).await;
    let first_after = connected.elapsed();
    let rest = next_texts(&mut client, 3).await;

    assert_eq!(first, "one");
    assert_eq!(rest, ["two", "three", "one"]);
    // The first one waits an interval, and the four of them took four.
    assert!(first_after >= Duration::from_millis(90), "{first_after:?}");
    assert!(connected.elapsed() >= Duration::from_millis(390), "{:?}", connected.elapsed());
}

#[tokio::test]
async fn connect_messages_come_before_the_periodic_ones() {
    let endpoints = serving(
        "/ws",
        websocket_endpoint(r#"{ "onConnect": ["hello"], "periodic": { "intervalMs": 10, "messages": ["tick"] } }"#),
    );
    let mut client = connect(&endpoints, "/ws").await;

    assert_eq!(next_texts(&mut client, 2).await, ["hello", "tick"]);
}

#[tokio::test]
async fn without_a_loop_the_connection_stays_open_and_silent_after_the_last_message() {
    let endpoints = serving(
        "/ws/job",
        websocket_endpoint(r#"{ "periodic": { "intervalMs": 10, "messages": ["half", "done"] } }"#),
    );
    let mut client = connect(&endpoints, "/ws/job").await;

    assert_eq!(next_texts(&mut client, 2).await, ["half", "done"]);
    assert!(stays_quiet(&mut client).await);

    // Still served: a ping is answered.
    client.send(Message::ping("still there?")).await;
    let answer = timeout(PATIENCE, client.recv()).await.expect("a pong is due").expect("the connection is open");

    assert!(answer.is_pong());
    assert_eq!(answer.as_bytes(), b"still there?");
}

#[tokio::test]
async fn plain_request_to_a_websocket_endpoint_is_told_to_upgrade() {
    let endpoints = serving("/ws/prices", websocket_endpoint(r#"{ "onConnect": ["hello"] }"#));

    let plain = request().method("GET").path("/ws/prices").reply(&routes(&endpoints)).await;
    let post = request().method("POST").path("/ws/prices").body("{}").reply(&routes(&endpoints)).await;

    assert_eq!(plain.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(plain.headers()[UPGRADE], "websocket");
    assert_eq!(plain.headers()[CONNECTION], "Upgrade");
    assert!(String::from_utf8_lossy(plain.body()).contains("WebSocket endpoint"));
    assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn upgrade_request_for_another_kind_of_path_is_answered_as_a_plain_one() {
    let endpoints = Endpoints::default();
    endpoints.insert("/api/hello".to_string(), endpoint(MockBody::Raw(Bytes::from_static(b"{\"hello\":1}"))), None);

    let rest = upgrade_request(&endpoints, "/api/hello", None).await;
    let unknown = upgrade_request(&endpoints, "/nowhere", None).await;

    assert_eq!(rest.status(), StatusCode::OK);
    assert_eq!(rest.body(), "{\"hello\":1}");
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn protected_endpoint_refuses_an_upgrade_without_its_credentials() {
    let protected = Endpoint {
        authentication: Some(credentials(r#"{ "tokenData": "secret" }"#)),
        ..websocket_endpoint(r#"{ "onConnect": ["hello"] }"#)
    };
    let endpoints = serving("/ws/private", protected);

    let none = upgrade_request(&endpoints, "/ws/private", None).await;
    let wrong_header = upgrade_request(&endpoints, "/ws/private", Some("Bearer guess")).await;
    let wrong_query = upgrade_request(&endpoints, "/ws/private?access_token=guess", None).await;
    let refused = warp::test::ws().path("/ws/private").handshake(routes(&endpoints)).await;

    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(wrong_header.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(wrong_query.status(), StatusCode::UNAUTHORIZED);
    assert!(refused.is_err());
    // Nobody got in, so nobody holds a slot.
    assert_eq!(endpoints.find("/ws/private", "", &Method::GET).unwrap().connections.as_ref().unwrap().free_slots(), 100);
}

#[tokio::test]
async fn bearer_token_is_taken_from_the_header_or_from_the_query() {
    let protected = Endpoint {
        authentication: Some(credentials(r#"{ "tokenData": "secret" }"#)),
        ..websocket_endpoint(r#"{ "onConnect": ["hello"] }"#)
    };
    let endpoints = serving("/ws/private", protected);

    let mut by_header = warp::test::ws()
        .path("/ws/private")
        .header("authorization", "Bearer secret")
        .handshake(routes(&endpoints))
        .await
        .expect("the header carries the token");
    let mut by_query = connect(&endpoints, "/ws/private?access_token=secret").await;

    assert_eq!(next_text(&mut by_header).await, "hello");
    assert_eq!(next_text(&mut by_query).await, "hello");
}

#[tokio::test]
async fn basic_credentials_are_only_taken_from_the_header() {
    let protected = Endpoint {
        authentication: Some(credentials(r#"{ "username": "user", "password": "pass" }"#)),
        ..websocket_endpoint(r#"{ "onConnect": ["hello"] }"#)
    };
    let endpoints = serving("/ws/private", protected);

    let by_query = upgrade_request(&endpoints, "/ws/private?access_token=dXNlcjpwYXNz", None).await;
    let mut by_header = warp::test::ws()
        .path("/ws/private")
        .header("authorization", "Basic dXNlcjpwYXNz")
        .handshake(routes(&endpoints))
        .await
        .expect("the header carries the credentials");

    assert_eq!(by_query.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(next_text(&mut by_header).await, "hello");
}

/// Whether the server ends the connection, after whatever was already on its way.
///
/// The test client of warp keeps close frames to itself, so the frame is checked over a
/// real socket, in `closing_frame_says_the_closure_is_normal`.
async fn is_closed_by_the_server(client: &mut WsClient) -> bool {
    let ended = async {
        while client.recv().await.is_ok() {}
    };

    timeout(PATIENCE, ended).await.is_ok()
}

#[tokio::test]
async fn deleting_the_endpoint_closes_its_connections() {
    let endpoints = serving(
        "/ws/prices",
        websocket_endpoint(r#"{ "onConnect": ["hello"], "periodic": { "intervalMs": 10, "loop": true, "messages": ["tick"] } }"#),
    );
    let mut first = connect(&endpoints, "/ws/prices").await;
    let mut second = connect(&endpoints, "/ws/prices").await;
    assert_eq!(next_text(&mut first).await, "hello");
    assert_eq!(next_text(&mut second).await, "hello");

    let deleted = request().method("DELETE").path("/delete/1").reply(&routes(&endpoints)).await;

    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(is_closed_by_the_server(&mut first).await);
    assert!(is_closed_by_the_server(&mut second).await);
    assert!(warp::test::ws().path("/ws/prices").handshake(routes(&endpoints)).await.is_err());
}

#[tokio::test]
async fn registering_the_endpoint_again_closes_its_connections_and_serves_the_new_script() {
    let endpoints = Endpoints::in_memory(data_dir("again"));
    let form = |script: &'static str| [("path", "/ws/prices"), ("methods", "GET"), ("type", "WebSocket"), ("file", script)];
    register(&endpoints, &form(r#"{ "onConnect": ["old"] }"#)).await;
    let mut old = connect(&endpoints, "/ws/prices").await;
    assert_eq!(next_text(&mut old).await, "old");

    register(&endpoints, &form(r#"{ "onConnect": ["new"] }"#)).await;
    let mut new = connect(&endpoints, "/ws/prices").await;

    assert!(is_closed_by_the_server(&mut old).await);
    assert_eq!(next_text(&mut new).await, "new");
    assert!(stays_quiet(&mut new).await);
}

/// Serves the endpoints on a port of their own, for a test that needs a real client.
async fn listening(endpoints: &Endpoints) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    let address = listener.local_addr().expect("the listener has an address");

    tokio::spawn(warp::serve(routes(endpoints)).incoming(listener).run());

    address
}

#[tokio::test]
async fn closing_frame_says_the_closure_is_normal() {
    let endpoints = serving("/ws/prices", websocket_endpoint(r#"{ "onConnect": ["hello"] }"#));
    let address = listening(&endpoints).await;
    let (mut socket, _) = connect_async(format!("ws://{address}/ws/prices"))
        .await
        .expect("the endpoint accepts the connection");
    let hello = timeout(PATIENCE, socket.next()).await.expect("a message is due");
    assert_eq!(hello.unwrap().unwrap().into_text().unwrap().as_str(), "hello");

    endpoints.remove(1);

    let closing = timeout(PATIENCE, socket.next()).await.expect("the server closes the connection");
    let Some(Ok(tungstenite::Message::Close(Some(frame)))) = closing else {
        panic!("expected a close frame with a reason, got {closing:?}");
    };

    assert_eq!(u16::from(frame.code), NORMAL_CLOSURE);
    assert!(frame.reason.contains("deleted"), "{}", frame.reason);
    // The close handshake is finished and the stream ends, with no error on the way.
    assert!(timeout(PATIENCE, socket.next()).await.expect("the stream ends").is_none());
}

#[tokio::test]
async fn real_client_gets_the_script_and_the_refusals_over_a_socket() {
    let limited = websocket_endpoint(
        r#"{ "maxConnections": 1, "periodic": { "intervalMs": 10, "loop": true, "messages": ["tick"] } }"#,
    );
    let endpoints = serving("/ws/prices", limited);
    let address = listening(&endpoints).await;
    let url = format!("ws://{address}/ws/prices");
    let (mut socket, _) = connect_async(&url).await.expect("the endpoint accepts the connection");

    let tick = timeout(PATIENCE, socket.next()).await.expect("a message is due");
    let over = connect_async(&url).await;

    assert_eq!(tick.unwrap().unwrap().into_text().unwrap().as_str(), "tick");
    assert!(
        matches!(&over, Err(tungstenite::Error::Http(response)) if response.status() == StatusCode::SERVICE_UNAVAILABLE),
        "{over:?}"
    );
}

/// Waits until the endpoint has this many free slots, which a connection gives back a
/// moment after its client is gone.
async fn free_slots_reach(endpoints: &Endpoints, path: &str, expected: usize) -> bool {
    let route = endpoints.find(path, "", &Method::GET).expect("the endpoint is registered");
    let connections = route.connections.as_ref().expect("a WebSocket endpoint holds connections");
    let deadline = Instant::now() + PATIENCE;

    while connections.free_slots() != expected {
        if Instant::now() > deadline {
            return false;
        }

        sleep(Duration::from_millis(5)).await;
    }

    true
}

#[tokio::test]
async fn connection_over_the_limit_is_refused_until_a_client_leaves() {
    let endpoints = serving(
        "/ws/prices",
        websocket_endpoint(
            r#"{ "maxConnections": 2, "periodic": { "intervalMs": 10, "loop": true, "messages": ["tick"] } }"#,
        ),
    );
    let first = connect(&endpoints, "/ws/prices").await;
    let _second = connect(&endpoints, "/ws/prices").await;

    let over = upgrade_request(&endpoints, "/ws/prices", None).await;

    assert_eq!(over.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(String::from_utf8_lossy(over.body()).contains("Too many open connections"));
    assert!(free_slots_reach(&endpoints, "/ws/prices", 0).await);

    drop(first);

    // The slot comes back when the task of the connection ends, and its timer with it.
    assert!(free_slots_reach(&endpoints, "/ws/prices", 1).await);
    assert_eq!(next_text(&mut connect(&endpoints, "/ws/prices").await).await, "tick");
}

#[tokio::test]
async fn client_that_closes_gives_its_slot_back() {
    let endpoints = serving("/ws", websocket_endpoint(r#"{ "maxConnections": 1 }"#));
    let mut client = connect(&endpoints, "/ws").await;

    client.send(Message::close()).await;

    assert!(free_slots_reach(&endpoints, "/ws", 1).await);
}

#[tokio::test]
async fn messages_from_the_client_are_read_and_get_no_answer() {
    let endpoints = serving(
        "/ws/prices",
        websocket_endpoint(r#"{ "onConnect": ["hello"], "periodic": { "intervalMs": 200, "messages": ["tick"] } }"#),
    );
    let mut client = connect(&endpoints, "/ws/prices").await;
    assert_eq!(next_text(&mut client).await, "hello");

    for count in 0..500 {
        client.send_text(format!("message {count} from the client")).await;
    }

    client.send(Message::binary(vec![0_u8; 64 * 1024])).await;

    // Nothing is echoed: the next frame is the one the script has next.
    assert_eq!(next_text(&mut client).await, "tick");
    assert!(stays_quiet(&mut client).await);
}

#[tokio::test]
async fn placeholders_are_filled_from_the_upgrade_request() {
    let room = Endpoint {
        with_dynamic_vars: Some(true),
        authentication: Some(credentials(r#"{ "tokenData": "secret" }"#)),
        ..websocket_endpoint(
            r#"{ "onConnect": [{ "room": "{{room}}", "user": "{{user}}", "at": "{{timestamp}}", "token": "{{access_token}}" }] }"#,
        )
    };
    let endpoints = serving("/ws/rooms/{room}", room);
    let mut client = connect(&endpoints, "/ws/rooms/lobby?user=ada&access_token=secret").await;

    let welcome: serde_json::Value = serde_json::from_str(&next_text(&mut client).await).expect("the message is JSON");

    assert_eq!(welcome["room"], "lobby");
    assert_eq!(welcome["user"], "ada");
    assert!(welcome["at"].as_str().unwrap().ends_with("+00:00"), "{welcome}");
    // The credential of the client is not something a message can echo.
    assert_eq!(welcome["token"], "{{access_token}}");
}

#[tokio::test]
async fn placeholders_are_sent_as_they_are_without_dynamic_variables() {
    let endpoints = serving("/ws/rooms/{room}", websocket_endpoint(r#"{ "onConnect": ["room {{room}}"] }"#));
    let mut client = connect(&endpoints, "/ws/rooms/lobby").await;

    assert_eq!(next_text(&mut client).await, "room {{room}}");
}

#[tokio::test]
async fn delay_is_waited_once_before_the_first_message() {
    let slow = Endpoint {
        delay: Some(120),
        ..websocket_endpoint(r#"{ "onConnect": ["hello", "ready"] }"#)
    };
    let endpoints = serving("/ws/slow", slow);
    let connected = Instant::now();
    let mut client = connect(&endpoints, "/ws/slow").await;

    let texts = next_texts(&mut client, 2).await;
    let elapsed = connected.elapsed();

    assert_eq!(texts, ["hello", "ready"]);
    assert!(elapsed >= Duration::from_millis(110), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(230), "{elapsed:?}");
}

#[tokio::test]
async fn saved_endpoint_plays_its_script_after_a_restart() {
    let directory = data_dir("restart");
    let script = r#"{ "onConnect": [{ "type": "welcome" }], "maxConnections": 4 }"#;
    let before = Endpoints::kept_in(&directory);
    register(&before, &[("path", "/ws/prices"), ("methods", "GET"), ("type", "WebSocket"), ("file", script)]).await;

    let after = Endpoints::kept_in(&directory);
    let restored = persistence::restore(&after, &GrpcRegistry::new()).await.expect("the saved file is read");
    let saved = std::fs::read(directory.join(ENDPOINTS_FILE)).expect("the endpoints were saved");
    let saved: serde_json::Value = serde_json::from_slice(&saved).expect("the saved file is JSON");
    let mut client = connect(&after, "/ws/prices").await;

    assert_eq!(restored.loaded, 1, "{:?}", restored.skipped);
    assert_eq!(saved["version"], 3);
    assert_eq!(saved["endpoints"][0]["type"], "WebSocket");
    assert_eq!(next_text(&mut client).await, r#"{"type":"welcome"}"#);
    assert!(free_slots_reach(&after, "/ws/prices", 3).await);
}

#[tokio::test]
async fn endpoint_of_a_mocks_file_plays_the_script_written_in_it() {
    let endpoints = Endpoints::in_memory(data_dir("mocks-file"));

    mocks::load_file("tests/fixtures/mocks/mocks.yaml".as_ref(), &endpoints, &GrpcRegistry::new())
        .await
        .expect("the example file loads");
    let mut client = connect(&endpoints, "/ws/prices").await;

    assert_eq!(next_text(&mut client).await, r#"{"type":"welcome"}"#);
    assert_eq!(next_text(&mut client).await, r#"{"price":10.5}"#);
}
