use std::path::PathBuf;
use std::sync::Arc;
use warp::http::StatusCode;
use warp::test::request;
use warp::{Filter, Rejection, Reply};
use mockiapi::config::DEFAULT_BODY_LIMIT;
use mockiapi::middlewares::grpc_registry::GrpcRegistry;
use mockiapi::models::Endpoints;
use mockiapi::request_log::RequestLog;
use mockiapi::routes::{admin_routes, log_routes, mock_routes, AllowedHosts};

const BOUNDARY: &str = "mockiapi-test-boundary";
const HOST: &str = "localhost:3001";
const OWN: &str = "http://localhost:3001";
const FOREIGN: &str = "https://evil.example";

/// A directory of its own for the responses a test registers, removed when the test ends.
struct DataDir(PathBuf);

impl DataDir {

    fn new(test: &str) -> Self {
        let directory = std::env::temp_dir().join(format!("mockiapi-guard-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("the test directory could not be created");

        Self(directory)
    }

    fn endpoints(&self) -> Endpoints {
        Endpoints::in_memory(&self.0)
    }
}

impl Drop for DataDir {

    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn server(endpoints: &Endpoints) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone + 'static {
    let registry = Arc::new(GrpcRegistry::new());
    let log = RequestLog::new(10);

    admin_routes(endpoints.clone(), Arc::clone(&registry), AllowedHosts::default())
        .or(log_routes(log.clone(), AllowedHosts::default()))
        .or(mock_routes(endpoints.clone(), registry, DEFAULT_BODY_LIMIT, log))
}

/// Sends a mocks file that registers `GET /hello` to `/import`.
async fn import(endpoints: &Endpoints, host: &str, origin: Option<&str>) -> StatusCode {
    let body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"mocks.json\"\r\n\r\n\
         {{\"endpoints\":[{{\"path\":\"/hello\",\"body\":{{}}}}]}}\r\n--{BOUNDARY}--\r\n"
    );
    let mut import = request()
        .method("POST")
        .path("/import")
        .header("host", host)
        .header("content-type", format!("multipart/form-data; boundary={BOUNDARY}"))
        .body(body);

    if let Some(origin) = origin {
        import = import.header("origin", origin);
    }

    import.reply(&server(endpoints)).await.status()
}

#[tokio::test]
async fn another_website_cannot_register_mocks() {
    let data_dir = DataDir::new("foreign");
    let endpoints = data_dir.endpoints();

    assert_eq!(import(&endpoints, HOST, Some(FOREIGN)).await, StatusCode::FORBIDDEN);
    assert_eq!(import(&endpoints, "evil.example:3001", Some("http://evil.example:3001")).await, StatusCode::FORBIDDEN);
    assert!(endpoints.is_empty());
}

#[tokio::test]
async fn the_dashboard_and_command_line_clients_can_register_mocks() {
    let data_dir = DataDir::new("own");

    for origin in [Some(OWN), None] {
        let endpoints = data_dir.endpoints();

        assert_eq!(import(&endpoints, HOST, origin).await, StatusCode::OK, "{origin:?}");
        assert!(!endpoints.is_empty());
    }
}

#[tokio::test]
async fn every_admin_route_refuses_another_website_and_a_rebound_domain() {
    let filter = server(&Endpoints::default());
    let routes = [
        ("POST", "/register"),
        ("POST", "/import"),
        ("GET", "/list"),
        ("GET", "/content/1"),
        ("DELETE", "/delete/1"),
        ("GET", "/logs"),
        ("DELETE", "/logs"),
    ];

    for (method, path) in routes {
        let foreign = request()
            .method(method)
            .path(path)
            .header("host", HOST)
            .header("origin", FOREIGN)
            .reply(&filter)
            .await;
        let rebound = request()
            .method(method)
            .path(path)
            .header("host", "evil.example:3001")
            .reply(&filter)
            .await;

        assert_eq!(foreign.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(rebound.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn mocks_answer_every_website_on_every_host() {
    let data_dir = DataDir::new("mocks");
    let endpoints = data_dir.endpoints();
    import(&endpoints, HOST, None).await;

    let response = request()
        .path("/hello")
        .header("host", "api.example.com")
        .header("origin", FOREIGN)
        .reply(&server(&endpoints))
        .await;

    assert_eq!(response.status(), StatusCode::OK);
}
