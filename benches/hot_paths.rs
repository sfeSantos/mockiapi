//! The work done for every mock request: finding the route, then building the answer.
//!
//! Run with `cargo bench`. Each case goes through the function a request goes through, so
//! a change to how the answer is built shows up here without the noise of the HTTP layer.

use std::hint::black_box;
use bytes::Bytes;
use criterion::{criterion_group, criterion_main, Criterion};
use serde_json::{json, Value};
use warp::http::{Method, StatusCode};
use mockiapi::handlers::{graphql, rest};
use mockiapi::middlewares::authentication::Credentials;
use mockiapi::models::{AuthData, Endpoint, GraphQlMock, MockBody, OperationTemplates};
use mockiapi::routing::EndpointStore;

const TEMPLATE: &str = r#"{
  "id": "{{id}}",
  "item": "{{item}}",
  "greeting": "Hello, {{name}}!",
  "page": {{page}},
  "email": "{{email}}",
  "profile": {{profile}},
  "at": "{{timestamp}}"
}"#;

const REQUEST_BODY: &[u8] = br#"{
  "email": "john@example.com",
  "profile": { "age": 30, "tags": ["admin", "staff"], "address": { "city": "Anytown", "zip": "12345" } },
  "notes": "a field the template never reads, as most of a real body is"
}"#;

fn endpoint(body: MockBody, dynamic: bool) -> Endpoint {
    Endpoint {
        body,
        method: vec![Method::GET],
        group: None,
        file: String::new(),
        status_code: Some(200),
        authentication: None,
        delay: None,
        rate_limit: None,
        with_dynamic_vars: Some(dynamic),
    }
}

fn store() -> EndpointStore {
    let mut store = EndpointStore::default();

    for index in 0..200 {
        store.insert(format!("/api/literal/{index}"), endpoint(MockBody::Raw(Bytes::new()), false), None);
    }

    for index in 0..20 {
        store.insert(format!("/api/templated/{index}/{{id}}"), endpoint(MockBody::Raw(Bytes::new()), false), None);
    }

    store.insert("/search?kind=book&lang=en".to_string(), endpoint(MockBody::Raw(Bytes::new()), false), None);

    store
}

fn find(criterion: &mut Criterion) {
    let store = store();

    criterion.bench_function("find/literal", |bencher| {
        bencher.iter(|| store.find(black_box("/api/literal/150"), "", &Method::GET))
    });
    criterion.bench_function("find/literal_with_query", |bencher| {
        bencher.iter(|| store.find(black_box("/search"), black_box("page=1&lang=en&kind=book"), &Method::GET))
    });
    criterion.bench_function("find/templated", |bencher| {
        bencher.iter(|| store.find(black_box("/api/templated/19/42"), "", &Method::GET))
    });
    criterion.bench_function("find/miss", |bencher| {
        bencher.iter(|| store.find(black_box("/nobody/registered/this"), "", &Method::GET))
    });
}

fn dynamic_variables(criterion: &mut Criterion) {
    let mut store = EndpointStore::default();
    let content = Bytes::from_static(TEMPLATE.as_bytes());
    store.insert(
        "/api/user/{id}/item/{item}?name={who}".to_string(),
        endpoint(MockBody::Raw(content.clone()), true),
        None,
    );
    let path = "/api/user/123/item/big%20laptop";
    let query = "name=John+Doe&page=2";
    let route = store.find(path, query, &Method::GET).expect("the route is registered");

    criterion.bench_function("rest/dynamic_variables", |bencher| {
        bencher.iter(|| rest::respond(&route, &content, black_box(path), black_box(query), black_box(REQUEST_BODY)))
    });
    criterion.bench_function("rest/dynamic_variables_without_body", |bencher| {
        bencher.iter(|| rest::respond(&route, &content, black_box(path), black_box(query), b""))
    });
}

fn graphql_mock() -> GraphQlMock {
    let users: Vec<Value> = (0..25)
        .map(|index| json!({
            "id": index.to_string(),
            "name": "John Doe",
            "email": "john@example.com",
            "age": 30,
            "address": { "street": "123 Main St", "city": "Anytown", "state": "CA", "zip": "12345" },
            "orders": [{ "id": "o1", "total": 10.5, "notes": "left out" }, { "id": "o2", "total": 99.0, "notes": "left out" }],
        }))
        .collect();

    GraphQlMock::Static(json!({ "query": { "getUsers": { "data": { "users": users, "total": 25 } } } }))
}

fn graphql_selection(criterion: &mut Criterion) {
    let mock = graphql_mock();
    let request = serde_json::to_vec(&json!({
        "query": "query getUsers { total users { id name address { city zip } orders { id total } } }",
    }))
    .expect("the request is plain data");

    criterion.bench_function("graphql/selection", |bencher| {
        bencher.iter(|| graphql::respond(StatusCode::OK, &mock, black_box(&request)))
    });
}

/// The selection of `graphql/selection`, asked for through fragments and aliases.
fn graphql_fragments(criterion: &mut Criterion) {
    let mock = graphql_mock();
    let request = serde_json::to_vec(&json!({
        "query": "query getUsers { total users { ...UserFields } } \
            fragment UserFields on User { id name home: address { ...Place } ... on User { orders { id total } } } \
            fragment Place on Address { city zip }",
    }))
    .expect("the request is plain data");

    criterion.bench_function("graphql/fragments", |bencher| {
        bencher.iter(|| graphql::respond(StatusCode::OK, &mock, black_box(&request)))
    });
}

/// A mutation that answers with what it was sent: one value from the variables, one from
/// an inline argument and the rest from an input object.
fn graphql_dynamic_variables(criterion: &mut Criterion) {
    let document = br#"{ "mutation": { "createUser": { "data": {
        "success": true,
        "requestId": "{{requestId}}",
        "user": {
            "id": {{id}},
            "name": "{{name}}",
            "email": "{{email}}",
            "role": "{{role}}",
            "address": { "city": "Anytown", "zip": "12345" },
            "createdAt": "{{timestamp}}"
        }
    } } } }"#;
    let templates = OperationTemplates::parse(document).expect("the document is a template");
    let mock = GraphQlMock::Templated(Box::new(templates));
    let request = serde_json::to_vec(&json!({
        "query": "mutation createUser($name: String!, $requestId: ID) { \
            createUser(id: 7, name: $name, input: { email: \"john@example.com\", role: ADMIN }) { \
                success requestId user { id name email role createdAt } } }",
        "variables": { "name": "John Doe", "requestId": "r-1", "unused": { "left": "out" } },
    }))
    .expect("the request is plain data");

    criterion.bench_function("graphql/dynamic_variables", |bencher| {
        bencher.iter(|| graphql::respond(StatusCode::OK, &mock, black_box(&request)))
    });
}

fn basic_auth(criterion: &mut Criterion) {
    let credentials = Credentials::from(&AuthData {
        username: Some("user".to_string()),
        password: Some("pass".to_string()),
        token_data: None,
    });

    criterion.bench_function("auth/basic", |bencher| {
        bencher.iter(|| credentials.accepts(black_box(Some("Basic dXNlcjpwYXNz"))))
    });
}

criterion_group!(
    benches,
    find,
    dynamic_variables,
    graphql_selection,
    graphql_fragments,
    graphql_dynamic_variables,
    basic_auth,
);
criterion_main!(benches);
