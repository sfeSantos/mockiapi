//! Registering an endpoint: what is asked for, how it is checked and how it is stored.

use std::path::Path;
use std::sync::Arc;
use bytes::Bytes;
use tokio::fs;
use uuid::Uuid;
use warp::http::{Method, StatusCode};
use crate::middlewares::grpc_registry::GrpcRegistry;
use crate::models::grpc::GrpcMockResponse;
use crate::models::{
    AuthData, Endpoint, EndpointKind, Endpoints, GraphQlMock, MockBody, OperationTemplates, RateLimit, RegistrationError,
    WebSocketScript,
};
use crate::persistence::response_file;
use crate::routing::Route;

const DEFAULT_STATUS_CODE: u16 = 200;

const UNKNOWN_ID: RegistrationError = RegistrationError::Invalid("no endpoint has this id");
const FILE_REQUIRED: RegistrationError = RegistrationError::Invalid("a JSON response file is required");
const AMBIGUOUS_RESPONSE: RegistrationError = RegistrationError::Invalid(
    "this path has several endpoints for these methods: send a JSON response file, or the id of the one to change",
);
const INVALID_JSON_FILE: RegistrationError =
    RegistrationError::Invalid("the response file must be valid JSON for GraphQL and gRPC endpoints");
const TEMPLATE_NEEDS_DYNAMIC_VARS: RegistrationError = RegistrationError::Invalid(
    "a JSON response file is required to turn off dynamic variables: the stored one is not valid JSON without them",
);

/// The protocol an endpoint is asked to answer, with what only that protocol needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protocol {
    Rest,
    GraphQl,
    Grpc { service: String, rpc: String },
    WebSocket,
}

impl Protocol {
    /// Reads the protocol from the loose fields the form, a mocks file and the saved
    /// endpoints keep it in: the type, when it is said, and the two names of a gRPC mock.
    ///
    /// Without a type, the names alone make a gRPC mock and anything else is REST. An empty
    /// name counts as missing: the form sends both for every kind of endpoint.
    pub fn from_fields(
        kind: Option<EndpointKind>,
        grpc_service: Option<String>,
        grpc_rpc: Option<String>,
    ) -> Result<Self, RegistrationError> {
        let named = |name: Option<String>| name.filter(|name| !name.is_empty());

        match (kind, named(grpc_service), named(grpc_rpc)) {
            (None | Some(EndpointKind::Grpc), Some(service), Some(rpc)) => Ok(Protocol::Grpc { service, rpc }),
            (None | Some(EndpointKind::Grpc), Some(_), None) => {
                Err(RegistrationError::Invalid("grpcRPC is required when grpcService is set"))
            }
            (Some(EndpointKind::Grpc), None, _) => {
                Err(RegistrationError::Invalid("a gRPC endpoint needs grpcService and grpcRPC"))
            }
            (Some(_), Some(_), _) => {
                Err(RegistrationError::Invalid("grpcService is only for an endpoint of type gRPC"))
            }
            // A grpcRPC alone means nothing.
            (Some(EndpointKind::GraphQl), None, _) => Ok(Protocol::GraphQl),
            (Some(EndpointKind::WebSocket), None, _) => Ok(Protocol::WebSocket),
            (None | Some(EndpointKind::Rest), None, _) => Ok(Protocol::Rest),
        }
    }

    pub fn kind(&self) -> EndpointKind {
        match self {
            Protocol::Rest => EndpointKind::Rest,
            Protocol::GraphQl => EndpointKind::GraphQl,
            Protocol::Grpc { .. } => EndpointKind::Grpc,
            Protocol::WebSocket => EndpointKind::WebSocket,
        }
    }
}

/// What a registration asks for, with every setting already read into its type.
///
/// The dashboard form, a mocks file and the endpoints saved on disk each become one of
/// these, so an endpoint is checked and built the same way wherever it came from.
#[derive(Debug, Clone)]
pub struct RegistrationRequest {
    pub path: String,
    /// As they were written. Checking them trims and uppercases each one.
    pub methods: Vec<String>,
    pub group: Option<String>,
    pub protocol: Protocol,
    /// Left out, the endpoint answers 200.
    pub status_code: Option<u16>,
    pub delay: Option<u64>,
    pub rate_limit: Option<RateLimit>,
    pub authentication: Option<AuthData>,
    pub with_dynamic_vars: Option<bool>,
    /// The response to answer with. Left out, the endpoint keeps the one it already has.
    pub response: Option<Bytes>,
}

/// A request that passed every check, ready to be stored.
#[derive(Debug)]
pub struct Registration {
    pub path: String,
    pub endpoint: Endpoint,
    /// The file to write to disk. `None` when the endpoint keeps the response it already had.
    pub upload: Option<Bytes>,
    pub grpc: Option<GrpcRegistration>,
}

/// The gRPC mock a registration adds to the registry.
#[derive(Debug)]
pub struct GrpcRegistration {
    pub service: String,
    pub rpc: String,
    pub response: GrpcMockResponse,
}

impl RegistrationRequest {
    /// The methods the request asks for, trimmed and uppercased.
    pub fn methods(&self) -> Result<Vec<Method>, RegistrationError> {
        let methods = self.methods
            .iter()
            .map(|method| method.trim())
            .filter(|method| !method.is_empty())
            .map(parse_method)
            .collect::<Result<Vec<_>, _>>()?;

        if methods.is_empty() {
            return Err(RegistrationError::Invalid("at least one HTTP method is required"));
        }

        Ok(methods)
    }

    /// Checks every setting and builds the endpoint. Nothing is written or stored here.
    ///
    /// `previous` is the registration this one takes the place of, when there is one.
    /// A request that comes without a response then keeps its response and replaces the
    /// rest. `data_dir` is where a response the request brings will be written.
    pub fn validate(self, previous: Option<&Endpoint>, data_dir: &Path) -> Result<Registration, RegistrationError> {
        if !self.path.starts_with('/') {
            return Err(RegistrationError::Invalid("path is required and must start with /"));
        }

        let method = self.methods()?;

        if self.protocol == Protocol::WebSocket {
            check_websocket_settings(&method, self.rate_limit)?;
        }

        let group = self.group
            .map(|group| group.trim().to_string())
            .filter(|group| !group.is_empty());
        let status_code = valid_status_code(self.status_code)?;

        let Some(upload) = self.response else {
            let previous = previous.ok_or(FILE_REQUIRED)?;
            let endpoint = Endpoint {
                body: kept_body(previous, self.protocol.kind(), self.with_dynamic_vars.unwrap_or(false))?,
                method,
                group,
                file: previous.file.clone(),
                status_code: Some(status_code),
                authentication: self.authentication,
                delay: self.delay,
                rate_limit: self.rate_limit,
                with_dynamic_vars: self.with_dynamic_vars,
            };

            return Ok(Registration { path: self.path, endpoint, upload: None, grpc: None });
        };

        let (body, grpc) = match self.protocol {
            Protocol::Grpc { service, rpc } => {
                let output = serde_json::from_slice(&upload).map_err(|_| INVALID_JSON_FILE)?;
                let response = GrpcMockResponse { output, delay_ms: self.delay, status: Some(status_code) };
                let body = MockBody::Grpc { service: service.clone(), rpc: rpc.clone() };

                (body, Some(GrpcRegistration { service, rpc, response }))
            }
            Protocol::GraphQl => {
                let mock = graphql_mock(&upload, self.with_dynamic_vars.unwrap_or(false)).ok_or(INVALID_JSON_FILE)?;

                (MockBody::GraphQl(mock), None)
            }
            Protocol::WebSocket => (MockBody::WebSocket(Arc::new(WebSocketScript::parse(&upload)?)), None),
            // Cloning `Bytes` shares the upload with the copy that is written to disk.
            Protocol::Rest => (MockBody::Raw(upload.clone()), None),
        };

        let endpoint = Endpoint {
            body,
            method,
            group,
            file: response_file(data_dir, &format!("{}.json", Uuid::new_v4())),
            status_code: Some(status_code),
            authentication: self.authentication,
            delay: self.delay,
            rate_limit: self.rate_limit,
            with_dynamic_vars: self.with_dynamic_vars,
        };

        Ok(Registration { path: self.path, endpoint, upload: Some(upload), grpc })
    }
}

fn parse_method(method: &str) -> Result<Method, RegistrationError> {
    Method::from_bytes(method.to_ascii_uppercase().as_bytes())
        .map_err(|_| RegistrationError::Invalid("methods must be HTTP methods, such as GET or POST"))
}

/// A WebSocket connection starts as a GET, and nothing counts what happens after that.
fn check_websocket_settings(methods: &[Method], rate_limit: Option<RateLimit>) -> Result<(), RegistrationError> {
    if methods != [Method::GET] {
        return Err(RegistrationError::Invalid("a WebSocket endpoint only answers GET"));
    }

    if rate_limit.is_some() {
        return Err(RegistrationError::Invalid("rate_limit does not apply to a WebSocket endpoint"));
    }

    Ok(())
}

fn valid_status_code(code: Option<u16>) -> Result<u16, RegistrationError> {
    let Some(code) = code else {
        return Ok(DEFAULT_STATUS_CODE);
    };

    StatusCode::from_u16(code)
        .map(|status| status.as_u16())
        .map_err(|_| RegistrationError::Invalid("status_code must be between 100 and 999"))
}

/// Prepares the mock document of a GraphQL endpoint, or returns nothing when it is not JSON.
///
/// With dynamic variables the document may have bare placeholders, as in `"id": {{id}}`,
/// and is kept as templates. Without them it is parsed once and for all.
fn graphql_mock(document: &[u8], with_dynamic_vars: bool) -> Option<GraphQlMock> {
    if with_dynamic_vars {
        return OperationTemplates::parse(document)
            .map(Box::new)
            .map(GraphQlMock::Templated);
    }

    serde_json::from_slice(document)
        .ok()
        .map(GraphQlMock::Static)
}

/// The response an endpoint keeps when it is registered again without one.
///
/// The stored body only fits the kind it was prepared for, and the answers of a gRPC
/// endpoint live in the registry, so both cases need a new file.
///
/// A GraphQL mock also only fits the dynamic variables setting it was prepared for, so it
/// is prepared again when the setting changes.
fn kept_body(previous: &Endpoint, kind: EndpointKind, with_dynamic_vars: bool) -> Result<MockBody, RegistrationError> {
    if kind == EndpointKind::Grpc {
        return Err(RegistrationError::Invalid("a JSON response file is required for a gRPC mock"));
    }

    if previous.kind() != kind {
        return Err(RegistrationError::Invalid(
            "a JSON response file is required to change the type of an endpoint",
        ));
    }

    match (&previous.body, with_dynamic_vars) {
        (MockBody::GraphQl(GraphQlMock::Static(document)), true) => {
            // Serializing a `Value` cannot fail, and what it writes is JSON.
            let written = serde_json::to_vec(document).unwrap_or_default();

            graphql_mock(&written, true)
                .map(MockBody::GraphQl)
                .ok_or(FILE_REQUIRED)
        }
        (MockBody::GraphQl(GraphQlMock::Templated(templates)), false) => templates
            .to_document()
            .map(|document| MockBody::GraphQl(GraphQlMock::Static(document)))
            .ok_or(TEMPLATE_NEEDS_DYNAMIC_VARS),
        // Cheap for REST and WebSocket: the content is shared, not copied.
        _ => Ok(previous.body.clone()),
    }
}

/// Checks what a request asks for, stores it and returns the id of the registration.
///
/// The new registration takes the place of the one named by `target`, and of every
/// registration of its path that shares a method with it. Their uploads go away with
/// them, except the one the new registration keeps.
pub async fn register(
    request: RegistrationRequest,
    target: Option<u64>,
    endpoints: &Endpoints,
    grpc_registry: &GrpcRegistry,
) -> Result<u64, RegistrationError> {
    let previous = previous_registration(&request, target, endpoints)?;
    let registration = request.validate(previous.as_deref().map(|route| &route.endpoint), endpoints.data_dir())?;

    store(registration, target, endpoints, grpc_registry).await
}

/// Stores a registration that was already checked and returns its id.
pub async fn store(
    registration: Registration,
    target: Option<u64>,
    endpoints: &Endpoints,
    grpc_registry: &GrpcRegistry,
) -> Result<u64, RegistrationError> {
    if let Some(upload) = &registration.upload {
        fs::write(&registration.endpoint.file, upload)
            .await
            .map_err(|_| RegistrationError::Storage)?;
    }

    if let Some(grpc) = registration.grpc {
        grpc_registry.register_mock(grpc.service, grpc.rpc, grpc.response);
    }

    let kept_file = registration.endpoint.file.clone();
    let inserted = endpoints.insert(registration.path, registration.endpoint, target);

    for replaced in &inserted.replaced {
        if replaced.endpoint.file != kept_file {
            remove_upload(&replaced.endpoint.file).await;
        }
    }

    forget_grpc_mocks(&inserted.replaced, endpoints, grpc_registry);

    Ok(inserted.id)
}

/// The registration whose response a request without one keeps.
///
/// It is the one named by id, or the only one the request replaces. A request that brings
/// a response needs none, unless it names an id, which then has to exist.
fn previous_registration(
    request: &RegistrationRequest,
    target: Option<u64>,
    endpoints: &Endpoints,
) -> Result<Option<Arc<Route>>, RegistrationError> {
    if let Some(target) = target {
        return endpoints.get(target)
            .map(Some)
            .ok_or(UNKNOWN_ID);
    }

    if request.response.is_some() {
        return Ok(None);
    }

    let methods = request.methods()?;
    let mut replaced = endpoints.overlapping(&request.path, &methods);

    match replaced.len() {
        0 => Err(FILE_REQUIRED),
        1 => Ok(replaced.pop()),
        _ => Err(AMBIGUOUS_RESPONSE),
    }
}

/// Takes out of the registry the mocks of gRPC endpoints that are no longer registered.
///
/// The registry is shared and answers by service and RPC, whatever path was called, so a
/// mock left behind keeps answering. One that an endpoint still registered answers for
/// stays: that covers an endpoint registered again for the same service and RPC.
pub fn forget_grpc_mocks(removed: &[Arc<Route>], endpoints: &Endpoints, grpc_registry: &GrpcRegistry) {
    for route in removed {
        let Some((service, rpc)) = route.endpoint.grpc_target() else {
            continue;
        };

        if !endpoints.answers_grpc(service, rpc) {
            grpc_registry.remove_mock(service, rpc);
        }
    }
}

/// `file` holds the path the upload was written to, data directory included.
pub async fn remove_upload(file: &str) {
    if fs::remove_file(file).await.is_err() {
        log::info!("Failed to delete file: {}", file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> RegistrationRequest {
        RegistrationRequest {
            path: "/api/hello".to_string(),
            methods: vec!["GET".to_string()],
            group: None,
            protocol: Protocol::Rest,
            status_code: None,
            delay: None,
            rate_limit: None,
            authentication: None,
            with_dynamic_vars: None,
            response: Some(Bytes::from_static(b"{}")),
        }
    }

    fn reason(request: RegistrationRequest) -> &'static str {
        request.validate(None, Path::new("uploads")).unwrap_err().reason()
    }

    #[test]
    fn typed_request_becomes_an_endpoint_with_its_settings() {
        let registration = RegistrationRequest {
            methods: vec![" get".to_string(), "Post ".to_string(), String::new()],
            status_code: Some(201),
            delay: Some(50),
            rate_limit: Some(RateLimit { requests: 2, window_ms: 500 }),
            with_dynamic_vars: Some(true),
            ..request()
        }
        .validate(None, Path::new("uploads"))
        .unwrap();
        let endpoint = registration.endpoint;

        assert_eq!(endpoint.method, [Method::GET, Method::POST]);
        assert_eq!(endpoint.status_code, Some(201));
        assert_eq!(endpoint.delay, Some(50));
        assert_eq!(endpoint.rate_limit, Some(RateLimit { requests: 2, window_ms: 500 }));
        assert_eq!(endpoint.with_dynamic_vars, Some(true));
        assert!(endpoint.file.starts_with("uploads/"));
    }

    fn graphql_request(document: &'static str, with_dynamic_vars: bool) -> RegistrationRequest {
        RegistrationRequest {
            protocol: Protocol::GraphQl,
            with_dynamic_vars: Some(with_dynamic_vars),
            response: Some(Bytes::from_static(document.as_bytes())),
            ..request()
        }
    }

    /// Registers a document, then registers the endpoint again with no file and the
    /// other setting for dynamic variables.
    fn flipped(document: &'static str, with_dynamic_vars: bool) -> Result<MockBody, RegistrationError> {
        let previous = graphql_request(document, !with_dynamic_vars)
            .validate(None, Path::new("uploads"))
            .unwrap()
            .endpoint;

        RegistrationRequest { response: None, ..graphql_request(document, with_dynamic_vars) }
            .validate(Some(&previous), Path::new("uploads"))
            .map(|registration| registration.endpoint.body)
    }

    #[test]
    fn graphql_document_with_a_bare_placeholder_needs_dynamic_variables() {
        let document = r#"{ "query": { "getUser": { "data": { "id": {{id}} } } } }"#;

        assert!(reason(graphql_request(document, false)).contains("valid JSON"));
        assert!(matches!(
            graphql_request(document, true).validate(None, Path::new("uploads")).unwrap().endpoint.body,
            MockBody::GraphQl(GraphQlMock::Templated(_))
        ));
        assert!(reason(graphql_request("{ not json", true)).contains("valid JSON"));
    }

    #[test]
    fn turning_dynamic_variables_on_without_a_file_makes_templates_of_the_document() {
        let body = flipped(r#"{ "query": { "getUser": { "data": { "name": "{{name}}" } } } }"#, true).unwrap();

        let MockBody::GraphQl(GraphQlMock::Templated(templates)) = body else {
            panic!("the mock is kept as templates");
        };

        assert_eq!(templates.section("query").unwrap()["getUser"].as_deref(), Some(r#"{"name":"{{name}}"}"#));
    }

    #[test]
    fn turning_dynamic_variables_off_without_a_file_parses_the_templates() {
        let body = flipped(r#"{ "query": { "getUser": { "data": { "name": "{{name}}" } } } }"#, false).unwrap();

        let MockBody::GraphQl(GraphQlMock::Static(document)) = body else {
            panic!("the mock is kept parsed");
        };

        assert_eq!(document["query"]["getUser"]["data"]["name"], "{{name}}");
    }

    #[test]
    fn turning_dynamic_variables_off_needs_a_file_when_a_template_is_not_json() {
        let refused = flipped(r#"{ "query": { "getUser": { "data": { "id": {{id}} } } } }"#, false).unwrap_err();

        assert!(refused.reason().contains("a JSON response file is required"));
    }

    #[test]
    fn text_that_cannot_be_a_method_is_refused() {
        assert!(reason(RegistrationRequest { methods: vec!["GET POST".to_string()], ..request() }).contains("HTTP methods"));
        assert!(reason(RegistrationRequest { methods: vec![" ".to_string()], ..request() }).contains("at least one"));
    }

    #[test]
    fn protocol_is_read_from_the_loose_fields() {
        let named = |name: &str| Some(name.to_string());

        let books = || Ok(Protocol::Grpc { service: "Books".to_string(), rpc: "GetBook".to_string() });

        assert_eq!(Protocol::from_fields(None, None, None), Ok(Protocol::Rest));
        assert_eq!(Protocol::from_fields(Some(EndpointKind::Rest), None, None), Ok(Protocol::Rest));
        assert_eq!(Protocol::from_fields(Some(EndpointKind::GraphQl), None, None), Ok(Protocol::GraphQl));
        assert_eq!(Protocol::from_fields(Some(EndpointKind::WebSocket), None, None), Ok(Protocol::WebSocket));
        assert_eq!(Protocol::from_fields(None, named(""), named("")), Ok(Protocol::Rest));
        assert_eq!(Protocol::from_fields(Some(EndpointKind::GraphQl), None, named("GetBook")), Ok(Protocol::GraphQl));
        assert_eq!(Protocol::from_fields(None, named("Books"), named("GetBook")), books());
        assert_eq!(Protocol::from_fields(Some(EndpointKind::Grpc), named("Books"), named("GetBook")), books());
    }

    #[test]
    fn type_and_grpc_names_that_disagree_are_refused() {
        let named = |name: &str| Some(name.to_string());
        let reason = |kind, service, rpc| Protocol::from_fields(kind, service, rpc).unwrap_err().reason();

        assert!(reason(None, named("Books"), named("")).contains("grpcRPC is required"));
        assert!(reason(Some(EndpointKind::Grpc), None, None).contains("needs grpcService"));
        assert!(reason(Some(EndpointKind::Grpc), named(""), named("GetBook")).contains("needs grpcService"));
        assert!(reason(Some(EndpointKind::WebSocket), named("Books"), named("GetBook")).contains("only for"));
        assert!(reason(Some(EndpointKind::Rest), named("Books"), None).contains("only for"));
    }

    fn websocket_request(script: &'static str) -> RegistrationRequest {
        RegistrationRequest {
            protocol: Protocol::WebSocket,
            response: Some(Bytes::from_static(script.as_bytes())),
            ..request()
        }
    }

    #[test]
    fn websocket_endpoint_is_built_from_its_script() {
        let registration = websocket_request(r#"{ "onConnect": ["hello"], "maxConnections": 5 }"#)
            .validate(None, Path::new("uploads"))
            .unwrap();
        let script = registration.endpoint.websocket_script().unwrap();

        assert_eq!(registration.endpoint.kind(), EndpointKind::WebSocket);
        assert_eq!(registration.endpoint.method, ["GET"]);
        assert_eq!(script.on_connect.len(), 1);
        assert_eq!(script.max_connections, 5);
        assert!(registration.upload.is_some());
        assert!(registration.grpc.is_none());
    }

    #[test]
    fn websocket_endpoint_takes_only_what_a_connection_can_use() {
        let post = RegistrationRequest { methods: vec!["POST".to_string()], ..websocket_request("{}") };
        let both = RegistrationRequest { methods: vec!["GET".to_string(), "POST".to_string()], ..websocket_request("{}") };
        let limited = RegistrationRequest {
            rate_limit: Some(RateLimit { requests: 1, window_ms: 1000 }),
            ..websocket_request("{}")
        };

        assert!(reason(post).contains("only answers GET"));
        assert!(reason(both).contains("only answers GET"));
        assert!(reason(limited).contains("rate_limit"));
        assert!(reason(websocket_request("[]")).contains("WebSocket script"));
    }

    #[test]
    fn websocket_endpoint_registered_again_without_a_script_keeps_the_one_it_has() {
        let previous = websocket_request(r#"{ "onConnect": ["hello"] }"#)
            .validate(None, Path::new("uploads"))
            .unwrap()
            .endpoint;
        let update = RegistrationRequest { response: None, delay: Some(20), ..websocket_request("{}") };
        let as_rest = RegistrationRequest { response: None, ..request() };

        let registration = update.validate(Some(&previous), Path::new("uploads")).unwrap();

        assert!(Arc::ptr_eq(
            registration.endpoint.websocket_script().unwrap(),
            previous.websocket_script().unwrap()
        ));
        assert_eq!(registration.endpoint.delay, Some(20));
        assert!(as_rest.validate(Some(&previous), Path::new("uploads")).unwrap_err().reason().contains("type"));
    }
}
