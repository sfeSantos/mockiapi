use std::sync::Arc;
use serde_json::{json, Value};
use warp::http::{Response, StatusCode};
use warp::hyper::Body;
use mockiapi::handlers::grpc::respond;
use mockiapi::middlewares::grpc_registry::GrpcRegistry;
use mockiapi::models::grpc::GrpcMockResponse;

/// Sends a call the way a client does: as a JSON body naming the service and the RPC.
async fn call(registry: &GrpcRegistry, service: &str, rpc: &str, request: Value) -> Response<Body> {
    let body = serde_json::to_vec(&json!({ "service": service, "rpc": rpc, "request": request })).unwrap();

    respond(&body, registry).await.unwrap()
}

#[tokio::test]
async fn test_grpc_handler_success() {
    let registry = Arc::new(GrpcRegistry::new());

    registry.register_mock(
        "UserService",
        "GetUser",
        GrpcMockResponse {
            output: json!({"id": 1, "name": "Alice"}),
            delay_ms: None,
            status: Some(200),
        }
    );

    let res = call(&registry, "UserService", "GetUser", json!({"user_id": 1})).await;
    
    assert_eq!(res.status(), StatusCode::OK);

    let body = warp::hyper::body::to_bytes(res.into_body()).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json, json!({"id": 1, "name": "Alice"}));
}

#[tokio::test]
async fn test_grpc_handler_not_found() {
    let registry = Arc::new(GrpcRegistry::new());

    let res = call(&registry, "UserService", "NonExistingMethod", json!({})).await;

    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let body = warp::hyper::body::to_bytes(res.into_body()).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["error"], "Mock not found");
}

#[tokio::test]
async fn test_grpc_handler_with_delay() {
    let registry = Arc::new(GrpcRegistry::new());

    registry.register_mock(
        "UserService",
        "DelayedResponse",
        GrpcMockResponse {
            output: json!({"status": "ok"}),
            delay_ms: Some(200),
            status: Some(200),
        }
    );

    let start = std::time::Instant::now();
    let res = call(&registry, "UserService", "DelayedResponse", json!({})).await;
    let duration = start.elapsed();

    assert!(duration.as_millis() >= 200);
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_grpc_handler_custom_status_code() {
    let registry = Arc::new(GrpcRegistry::new());

    registry.register_mock(
        "UserService",
        "ConflictCase",
        GrpcMockResponse {
            output: json!({"error": "Conflict"}),
            delay_ms: None,
            status: Some(409),
        }
    );

    let res = call(&registry, "UserService", "ConflictCase", json!({})).await;

    assert_eq!(res.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_empty_service_and_method() {
    let registry = Arc::new(GrpcRegistry::new());

    let res = call(&registry, "", "", json!({})).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_null_input_payload() {
    let registry = Arc::new(GrpcRegistry::new());

    registry.register_mock("TestService", "NullInput", GrpcMockResponse {
        output: json!({"ok": true}),
        delay_ms: None,
        status: Some(200),
    });

    let res = call(&registry, "TestService", "NullInput", serde_json::Value::Null).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_input_with_extra_fields() {
    let registry = Arc::new(GrpcRegistry::new());

    registry.register_mock("TestService", "ExtraFields", GrpcMockResponse {
        output: json!({"message": "Received"}),
        delay_ms: None,
        status: Some(200),
    });

    let res = call(&registry, "TestService", "ExtraFields", json!({"field1": "value", "extra": 123})).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_large_input_payload() {
    let registry = Arc::new(GrpcRegistry::new());

    registry.register_mock("TestService", "LargePayload", GrpcMockResponse {
        output: json!({"status": "ok"}),
        delay_ms: None,
        status: Some(200),
    });

    let big_string = "x".repeat(100_000);
    let res = call(&registry, "TestService", "LargePayload", json!({ "blob": big_string })).await;
    assert_eq!(res.status(), StatusCode::OK);
}