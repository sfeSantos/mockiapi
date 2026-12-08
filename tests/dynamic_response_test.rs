use std::sync::Arc;
use bytes::Bytes;
use std::time::Duration;
use serde_json::{json, Value};
use tokio::time::Instant;
use warp::http::{Method, StatusCode};
use warp::test::request;
use warp::{Filter, Rejection, Reply};
use mockiapi::middlewares::grpc_registry::GrpcRegistry;
use mockiapi::models::grpc::GrpcMockResponse;
use mockiapi::models::{AuthData, Endpoint, Endpoints, GraphQlMock, MockBody, OperationTemplates, RateLimit};
use mockiapi::request_log::RequestLog;
use mockiapi::routes::mock_routes;

/// Small enough for a test to go over it, and above every body the other tests send.
const BODY_LIMIT: u64 = 4096;

const BASIC_USER_PASS: &str = "Basic dXNlcjpwYXNz"; // user:pass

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

fn file_content(file: &str) -> Bytes {
    Bytes::from(std::fs::read(file).expect("fixture file is missing"))
}

fn credentials(json: &str) -> AuthData {
    serde_json::from_str(json).expect("credentials are not valid JSON")
}

fn rest_endpoint(file: &str) -> Endpoint {
    endpoint(MockBody::Raw(file_content(file)), "GET")
}

fn rest_post_endpoint(file: &str) -> Endpoint {
    endpoint(MockBody::Raw(file_content(file)), "POST")
}

fn graphql_endpoint(file: &str) -> Endpoint {
    let document = serde_json::from_slice(&file_content(file)).expect("fixture is not valid JSON");

    endpoint(MockBody::GraphQl(GraphQlMock::Static(document)), "POST")
}

fn grpc_endpoint() -> Endpoint {
    endpoint(MockBody::Grpc { service: "UserService".to_string(), rpc: "GetUser".to_string() }, "POST")
}

/// Builds the same filter chain the server uses, so the tests see what a client sees.
fn routes_with_registry(
    registered: Vec<(&'static str, Endpoint)>,
    registry: Arc<GrpcRegistry>,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    let endpoints = Endpoints::default();

    for (path, endpoint) in registered {
        endpoints.insert(path.to_string(), endpoint, None);
    }

    mock_routes(endpoints, registry, BODY_LIMIT, RequestLog::off())
}

fn routes(
    registered: Vec<(&'static str, Endpoint)>,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    routes_with_registry(registered, Arc::new(GrpcRegistry::new()))
}

fn json_body(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("Response is not valid JSON")
}

#[tokio::test]
async fn test_non_existent_endpoint() {
    let filter = routes(vec![]);

    let res = request().method("GET").path("/nonexistent").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_valid_request_without_auth() {
    let filter = routes(vec![("/public", rest_endpoint("uploads/file.json"))]);

    let res = request().method("GET").path("/public").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res.body())["first_name"], "John");
}

#[tokio::test]
async fn test_rest_request_with_body_returns_the_mock() {
    let filter = routes(vec![(
        "/public",
        rest_post_endpoint("uploads/file.json"),
    )]);

    let res = request()
        .method("POST")
        .path("/public")
        .json(&json!({ "anything": "at all" }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res.body())["first_name"], "John");
}

#[tokio::test]
async fn test_method_not_allowed() {
    let filter = routes(vec![("/public", rest_endpoint("uploads/file.json"))]);

    let res = request().method("DELETE").path("/public").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn test_valid_request_with_basic_auth() {
    let mut protected = rest_endpoint("uploads/file.json");
    protected.authentication = Some(credentials("{\"username\": \"user\", \"password\": \"pass\"}"));
    let filter = routes(vec![("/protected", protected)]);

    let res = request()
        .method("GET")
        .path("/protected")
        .header("Authorization", BASIC_USER_PASS)
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_invalid_authentication() {
    let mut protected = rest_endpoint("uploads/file.json");
    protected.authentication = Some(credentials("{\"username\": \"user1\", \"password\": \"password1\"}"));
    let filter = routes(vec![("/protected", protected)]);

    let res = request()
        .method("GET")
        .path("/protected")
        .header("Authorization", "Basic dXNlcjpwd2Q=")
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_missing_authentication() {
    let mut protected = rest_endpoint("uploads/file.json");
    protected.authentication = Some(credentials("{\"username\": \"user\", \"password\": \"pass\"}"));
    let filter = routes(vec![("/protected", protected)]);

    let res = request().method("GET").path("/protected").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_valid_request_with_bearer_auth() {
    let mut secure = rest_endpoint("uploads/file.json");
    secure.authentication = Some(credentials("{\"tokenData\": \"SOME_LONG_TOKEN\"}"));
    let filter = routes(vec![("/secure", secure)]);

    let res = request()
        .method("GET")
        .path("/secure")
        .header("Authorization", "Bearer SOME_LONG_TOKEN")
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_rate_limit_exceeded() {
    let mut limited = rest_endpoint("uploads/file.json");
    limited.rate_limit = Some(RateLimit { requests: 1, window_ms: 60_000 });
    let filter = routes(vec![("/rate-limited", limited)]);

    let first = request().method("GET").path("/rate-limited").reply(&filter).await;
    let second = request().method("GET").path("/rate-limited").reply(&filter).await;

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn test_rate_limit_is_counted_per_method() {
    let mut limited = rest_endpoint("uploads/file.json");
    limited.method = vec![Method::GET, Method::POST];
    limited.rate_limit = Some(RateLimit { requests: 1, window_ms: 60_000 });
    let filter = routes(vec![("/rate-limited", limited)]);

    let get = request().method("GET").path("/rate-limited").reply(&filter).await;
    let post = request().method("POST").path("/rate-limited").reply(&filter).await;
    let second_post = request().method("POST").path("/rate-limited").reply(&filter).await;

    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(post.status(), StatusCode::OK);
    assert_eq!(second_post.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn test_request_with_delay() {
    let mut delayed = rest_endpoint("uploads/file.json");
    delayed.delay = Some(200);
    let filter = routes(vec![("/delayed", delayed)]);

    let start_time = Instant::now();
    let res = request().method("GET").path("/delayed").reply(&filter).await;
    let elapsed = start_time.elapsed();

    assert_eq!(res.status(), StatusCode::OK);
    assert!(elapsed >= Duration::from_millis(200));
}

#[tokio::test]
async fn test_custom_status_code() {
    let mut created = rest_endpoint("uploads/file.json");
    created.status_code = Some(201);
    let filter = routes(vec![("/created", created)]);

    let res = request().method("GET").path("/created").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn test_extract_params_from_request() {
    let mut dynamic = rest_endpoint("uploads/dynamic_vars.json");
    dynamic.with_dynamic_vars = Some(true);
    let filter = routes(vec![("/api/user/{user}/item/{item}?name={name}", dynamic)]);

    let res = request()
        .method("GET")
        .path("/api/user/123/item/456?id=789&name=John")
        .reply(&filter)
        .await;
    let body = json_body(res.body());

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body["user"], "123");
    assert_eq!(body["item"], "456");
    assert_eq!(body["id"], "789");
    assert_eq!(body["name"], "John");
}

#[tokio::test]
async fn test_templated_path_answers_any_value() {
    let filter = routes(vec![("/api/user/{id}", rest_endpoint("uploads/file.json"))]);

    let first = request().method("GET").path("/api/user/1").reply(&filter).await;
    let second = request().method("GET").path("/api/user/2?verbose=true").reply(&filter).await;
    let too_deep = request().method("GET").path("/api/user/2/orders").reply(&filter).await;

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(too_deep.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_query_parameters_match_in_any_order() {
    let filter = routes(vec![("/search?kind=book&lang=en&page=1", rest_endpoint("uploads/file.json"))]);

    let same_order = request().method("GET").path("/search?kind=book&lang=en&page=1").reply(&filter).await;
    let shuffled = request().method("GET").path("/search?page=1&kind=book&lang=en").reply(&filter).await;
    let other_value = request().method("GET").path("/search?page=1&kind=film&lang=en").reply(&filter).await;

    assert_eq!(same_order.status(), StatusCode::OK);
    assert_eq!(shuffled.status(), StatusCode::OK);
    assert_eq!(other_value.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_rate_limit_is_shared_by_every_value_of_a_templated_path() {
    let mut limited = rest_endpoint("uploads/file.json");
    limited.rate_limit = Some(RateLimit { requests: 1, window_ms: 60_000 });
    let filter = routes(vec![("/api/user/{id}", limited)]);

    let first = request().method("GET").path("/api/user/1").reply(&filter).await;
    let second = request().method("GET").path("/api/user/2").reply(&filter).await;

    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn test_extract_params_from_request_body() {
    let mut dynamic = rest_post_endpoint("uploads/dynamic_vars.json");
    dynamic.with_dynamic_vars = Some(true);
    let filter = routes(vec![("/api/user", dynamic)]);

    let res = request()
        .method("POST")
        .path("/api/user")
        .json(&json!({ "id": "789", "name": "John", "user": "123", "item": "456" }))
        .reply(&filter)
        .await;
    let body = json_body(res.body());

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body["user"], "123");
    assert_eq!(body["item"], "456");
    assert_eq!(body["id"], "789");
    assert_eq!(body["name"], "John");
}

#[tokio::test]
async fn test_graphql_endpoint_answers_the_operation() {
    let filter = routes(vec![(
        "/api/graphql",
        graphql_endpoint("uploads/graphql.json"),
    )]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": "query getUser { id name }" }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res.body()), json!({ "data": { "id": "123", "name": "John Doe" } }));
}

#[tokio::test]
async fn test_graphql_endpoint_does_not_know_the_operation() {
    let filter = routes(vec![("/api/graphql", graphql_endpoint("uploads/graphql.json"))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": "query nonExistent { id }" }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_graphql_endpoint_rejects_a_body_that_is_not_graphql() {
    let filter = routes(vec![(
        "/api/graphql",
        graphql_endpoint("uploads/graphql.json"),
    )]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .body("not graphql")
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_graphql_endpoint_rejects_a_query_that_does_not_parse() {
    let filter = routes(vec![(
        "/api/graphql",
        graphql_endpoint("uploads/graphql.json"),
    )]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": "query getUser { id " }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_graphql_endpoint_answers_an_anonymous_mutation() {
    let filter = routes(vec![("/api/graphql", graphql_endpoint("uploads/graphql.json"))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": "mutation { created: createUser { user { id } } }" }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res.body()), json!({ "data": { "created": { "user": { "id": "789" } } } }));
}

#[tokio::test]
async fn test_graphql_endpoint_rejects_two_operations_with_no_operation_name() {
    let filter = routes(vec![("/api/graphql", graphql_endpoint("uploads/graphql.json"))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": "query getUser { id } query getUsers { id }" }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

/// Twelve fragments where each one spreads the next four times: a few hundred bytes that
/// expand to sixteen million fields.
fn graphql_fan_out(operation: &str) -> String {
    let mut query = format!("{operation} {{ ...F0 }}");

    for index in 0..12 {
        let body = if index == 11 { "id name(first: 1)".to_string() } else { format!("...F{} ", index + 1).repeat(4) };
        query.push_str(&format!(" fragment F{index} on User {{ {body} }}"));
    }

    query
}

#[tokio::test]
async fn test_graphql_endpoint_rejects_fragments_that_fan_out() {
    let filter = routes(vec![("/api/graphql", graphql_endpoint("uploads/graphql.json"))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": graphql_fan_out("query getUser") }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(res.body(), "Invalid GraphQL request\n");
}

#[tokio::test]
async fn test_grpc_endpoint_applies_the_delay_once() {
    let registry = Arc::new(GrpcRegistry::new());
    registry
        .register_mock(
            "com.example.BookService",
            "GetBook",
            GrpcMockResponse { output: json!({}), delay_ms: Some(400), status: Some(200) },
        );
    let mut grpc = grpc_endpoint();
    grpc.delay = Some(400);
    let filter = routes_with_registry(vec![("/grpc", grpc)], registry);

    let start_time = Instant::now();
    let res = request()
        .method("POST")
        .path("/grpc")
        .json(&json!({ "service": "com.example.BookService", "rpc": "GetBook", "request": {} }))
        .reply(&filter)
        .await;
    let elapsed = start_time.elapsed();

    assert_eq!(res.status(), StatusCode::OK);
    assert!(elapsed >= Duration::from_millis(400));
    assert!(elapsed < Duration::from_millis(800), "delay applied twice: {elapsed:?}");
}

#[tokio::test]
async fn test_grpc_endpoint_rejects_a_body_that_is_not_a_call() {
    let filter = routes(vec![("/grpc", grpc_endpoint())]);

    let res = request().method("POST").path("/grpc").body("not a call").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_grpc_endpoint_answers_the_registered_mock() {
    let registry = Arc::new(GrpcRegistry::new());
    registry
        .register_mock(
            "com.example.BookService",
            "GetBook",
            GrpcMockResponse { output: json!({ "id": "b123" }), delay_ms: None, status: Some(200) },
        );
    let filter = routes_with_registry(
        vec![("/grpc", grpc_endpoint())],
        registry,
    );

    let found = request()
        .method("POST")
        .path("/grpc")
        .json(&json!({ "service": "com.example.BookService", "rpc": "GetBook", "request": {} }))
        .reply(&filter)
        .await;
    let missing = request()
        .method("POST")
        .path("/grpc")
        .json(&json!({ "service": "com.example.BookService", "rpc": "Nope", "request": {} }))
        .reply(&filter)
        .await;

    assert_eq!(found.status(), StatusCode::OK);
    assert_eq!(json_body(found.body()), json!({ "id": "b123" }));
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

fn rest_endpoint_answering(method: &str, status_code: u16, body: &'static str) -> Endpoint {
    let mut answering = endpoint(MockBody::Raw(Bytes::from_static(body.as_bytes())), method);
    answering.status_code = Some(status_code);

    answering
}

#[tokio::test]
async fn test_one_path_answers_each_method_with_its_own_response() {
    let filter = routes(vec![
        ("/users", rest_endpoint_answering("GET", 200, "[{\"id\":1}]")),
        ("/users", rest_endpoint_answering("POST", 201, "{\"id\":2}")),
    ]);

    let listed = request().method("GET").path("/users").reply(&filter).await;
    let created = request().method("POST").path("/users").reply(&filter).await;
    let refused = request().method("PUT").path("/users").reply(&filter).await;

    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(json_body(listed.body())[0]["id"], 1);
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(json_body(created.body())["id"], 2);
    assert_eq!(refused.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn test_one_templated_path_answers_each_method_with_its_own_response() {
    let filter = routes(vec![
        ("/users/{id}", rest_endpoint_answering("GET", 200, "{\"id\":1}")),
        ("/users/{id}", rest_endpoint_answering("DELETE", 204, "")),
    ]);

    let read = request().method("GET").path("/users/1").reply(&filter).await;
    let deleted = request().method("DELETE").path("/users/1").reply(&filter).await;
    let refused = request().method("PATCH").path("/users/1").reply(&filter).await;

    assert_eq!(read.status(), StatusCode::OK);
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_eq!(refused.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn test_rate_limit_counts_only_the_requests_of_its_own_registration() {
    let mut limited = rest_endpoint_answering("GET", 200, "[]");
    limited.rate_limit = Some(RateLimit { requests: 1, window_ms: 60_000 });
    let filter = routes(vec![
        ("/users", limited),
        ("/users", rest_endpoint_answering("POST", 201, "{}")),
    ]);

    let first_get = request().method("GET").path("/users").reply(&filter).await;
    let first_post = request().method("POST").path("/users").reply(&filter).await;
    let second_post = request().method("POST").path("/users").reply(&filter).await;
    let second_get = request().method("GET").path("/users").reply(&filter).await;

    assert_eq!(first_get.status(), StatusCode::OK);
    assert_eq!(first_post.status(), StatusCode::CREATED);
    assert_eq!(second_post.status(), StatusCode::CREATED);
    assert_eq!(second_get.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn test_body_over_the_limit_is_refused() {
    let filter = routes(vec![("/upload", rest_post_endpoint("uploads/file.json"))]);
    let oversized = vec![b'a'; BODY_LIMIT as usize + 1];

    let declared = request()
        .method("POST")
        .path("/upload")
        .header("content-length", oversized.len())
        .body(&oversized)
        .reply(&filter)
        .await;
    // No declared length, as with a chunked body: the size is only known while reading.
    let undeclared = request().method("POST").path("/upload").body(&oversized).reply(&filter).await;

    for res in [declared, undeclared] {
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(res.body(), "Request body too large\n");
    }
}

#[tokio::test]
async fn test_body_over_the_limit_is_refused_on_a_path_nobody_registered() {
    let filter = routes(vec![]);
    let oversized = vec![b'a'; BODY_LIMIT as usize + 1];

    let res = request().method("POST").path("/nonexistent").body(&oversized).reply(&filter).await;

    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn test_body_exactly_at_the_limit_returns_the_mock() {
    let filter = routes(vec![("/upload", rest_post_endpoint("uploads/file.json"))]);
    let largest = vec![b'a'; BODY_LIMIT as usize];

    let res = request()
        .method("POST")
        .path("/upload")
        .header("content-length", largest.len())
        .body(&largest)
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res.body())["first_name"], "John");
}

#[tokio::test]
async fn test_request_without_a_body_is_not_affected_by_the_limit() {
    let filter = routes(vec![("/public", rest_endpoint("uploads/file.json"))]);

    let res = request().method("GET").path("/public").reply(&filter).await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(json_body(res.body())["first_name"], "John");
}

#[tokio::test]
async fn test_json_body_under_the_limit_still_fills_the_placeholders() {
    let mut dynamic = rest_post_endpoint("uploads/dynamic_vars.json");
    dynamic.with_dynamic_vars = Some(true);
    let filter = routes(vec![("/api/user", dynamic)]);
    let sent = json!({ "id": "789", "name": "John", "user": "123", "item": "456" }).to_string();

    let res = request()
        .method("POST")
        .path("/api/user")
        .header("content-type", "application/json")
        .header("content-length", sent.len())
        .body(&sent)
        .reply(&filter)
        .await;
    let body = json_body(res.body());

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body["id"], "789");
    assert_eq!(body["name"], "John");
}

fn templated_graphql_endpoint(document: &str) -> Endpoint {
    let templates = OperationTemplates::parse(document.as_bytes()).expect("the document is not a template");
    let body = MockBody::GraphQl(GraphQlMock::Templated(Box::new(templates)));

    Endpoint { with_dynamic_vars: Some(true), ..endpoint(body, "POST") }
}

const CREATE_USER_TEMPLATE: &str =
    r#"{ "mutation": { "createUser": { "data": { "createUser": { "id": {{id}}, "name": "{{name}}", "role": "user" } } } } }"#;

#[tokio::test]
async fn test_graphql_endpoint_fills_its_mock_from_the_arguments_and_the_variables() {
    let filter = routes(vec![("/api/graphql", templated_graphql_endpoint(CREATE_USER_TEMPLATE))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({
            "query": "mutation createUser($name: String!) { createUser(id: 7, name: $name) { id name } }",
            "variables": { "name": "Ana" },
        }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.body(), r#"{"data":{"createUser":{"id":7,"name":"Ana"}}}"#);
}

#[tokio::test]
async fn test_graphql_endpoint_fills_its_mock_from_an_input_object_sent_in_a_variable() {
    let filter = routes(vec![("/api/graphql", templated_graphql_endpoint(CREATE_USER_TEMPLATE))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({
            "query": "mutation createUser($input: UserInput!) { createUser(input: $input) { id name } }",
            "variables": { "input": { "id": 7, "name": "Ana" } },
        }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.body(), r#"{"data":{"createUser":{"id":7,"name":"Ana"}}}"#);
}

#[tokio::test]
async fn test_graphql_endpoint_with_dynamic_variables_rejects_fragments_that_fan_out() {
    let filter = routes(vec![("/api/graphql", templated_graphql_endpoint(CREATE_USER_TEMPLATE))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": graphql_fan_out("mutation createUser") }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(res.body(), "Invalid GraphQL request\n");
}

#[tokio::test]
async fn test_graphql_endpoint_answers_500_when_the_filled_mock_is_not_json() {
    let filter = routes(vec![("/api/graphql", templated_graphql_endpoint(CREATE_USER_TEMPLATE))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({ "query": "mutation createUser { createUser(name: \"Ana\") { id name } }" }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(res.body(), "The mock is not valid JSON once its placeholders are filled\n");
}

#[tokio::test]
async fn test_graphql_endpoint_without_dynamic_variables_answers_the_mock_as_it_is() {
    let document = json!({ "mutation": { "createUser": { "data": { "createUser": { "id": "{{id}}", "name": "{{name}}" } } } } });
    let filter = routes(vec![("/api/graphql", endpoint(MockBody::GraphQl(GraphQlMock::Static(document)), "POST"))]);

    let res = request()
        .method("POST")
        .path("/api/graphql")
        .json(&json!({
            "query": "mutation createUser($name: String!) { createUser(id: 7, name: $name) { id name } }",
            "variables": { "name": "Ana" },
        }))
        .reply(&filter)
        .await;

    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.body(), r#"{"data":{"createUser":{"id":"{{id}}","name":"{{name}}"}}}"#);
}
