//! The registered endpoints, written to a file so they are still there after a restart.
//!
//! The file holds the settings of every endpoint and the name of its response file, which
//! sits next to it in the data directory. It is rewritten whole when an endpoint is
//! registered, changed or deleted, and read once at startup. Serving a mock request never
//! touches it.

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::sync::Mutex;
use crate::handlers::registration::{Protocol, Registration, RegistrationRequest};
use crate::middlewares::grpc_registry::GrpcRegistry;
use crate::models::{AuthData, EndpointKind, Endpoints, RateLimit, RegistrationError};
use crate::routing::Route;

/// Name of the file the server keeps its endpoints in, next to their response files in the
/// data directory.
pub const ENDPOINTS_FILE: &str = "endpoints.json";

/// The shape of the file. A change that an older server could not read gets a new number.
///
/// Version 1 named each response by its path from the working directory, such as
/// `uploads/<uuid>.json`. Version 2 keeps the file name only, so the data directory can be
/// moved or mounted somewhere else. Version 3 added the WebSocket type, which a server that
/// only knows the three older types cannot read.
const VERSION: u32 = 3;

/// The oldest shape this server still reads.
const OLDEST_VERSION: u32 = 1;

/// The path of a response file kept in the data directory, as an endpoint holds it.
///
/// Joined with `/` on every platform, so the default directory gives the same
/// `uploads/<uuid>.json` everywhere. Windows opens such a path as well.
pub fn response_file(data_dir: &Path, name: &str) -> String {
    let directory = data_dir.to_string_lossy();
    let directory = directory.trim_end_matches(['/', '\\']);

    format!("{directory}/{name}")
}

/// The name of a response file, without the directory it was written under.
fn file_name(file: &str) -> &str {
    file.rsplit(['/', '\\'])
        .next()
        .unwrap_or(file)
}

/// The whole file.
#[derive(Debug, Serialize, Deserialize)]
struct StoredEndpoints<'routes> {
    version: u32,
    endpoints: Vec<StoredEndpoint<'routes>>,
}

/// Only the version, read first so that a file from a newer server is named as such
/// instead of being refused for a field this one does not know.
#[derive(Debug, Deserialize)]
struct Versioned {
    version: u32,
}

/// One endpoint as it is kept on disk, with the names `GET /list` uses.
///
/// The response itself stays in its own file. For a gRPC mock the service and the RPC are
/// kept too, since the answers of the registry are built from them.
///
/// Written, it borrows everything from the route it describes. Read from the file, it owns
/// its text, which is why what is read lives as long as it is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEndpoint<'route> {
    id: u64,
    path: Cow<'route, str>,
    #[serde(rename = "type")]
    kind: EndpointKind,
    method: Vec<Cow<'route, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<Cow<'route, str>>,
    /// The name of the response file. A version 1 file has a path here.
    file: Cow<'route, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authentication: Option<Cow<'route, AuthData>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delay: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rate_limit: Option<RateLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    with_dynamic_vars: Option<bool>,
    #[serde(default, rename = "grpcService", skip_serializing_if = "Option::is_none")]
    grpc_service: Option<Cow<'route, str>>,
    #[serde(default, rename = "grpcRPC", skip_serializing_if = "Option::is_none")]
    grpc_rpc: Option<Cow<'route, str>>,
}

impl<'route> StoredEndpoint<'route> {
    fn of(route: &'route Route) -> Self {
        let endpoint = &route.endpoint;
        let (grpc_service, grpc_rpc) = endpoint.grpc_target().unzip();

        Self {
            id: route.id,
            path: Cow::Borrowed(&route.path),
            kind: endpoint.kind(),
            method: endpoint.method
                .iter()
                .map(|method| Cow::Borrowed(method.as_str()))
                .collect(),
            group: endpoint.group.as_deref().map(Cow::Borrowed),
            file: Cow::Borrowed(file_name(&endpoint.file)),
            status_code: endpoint.status_code,
            authentication: endpoint.authentication.as_ref().map(Cow::Borrowed),
            delay: endpoint.delay,
            rate_limit: endpoint.rate_limit,
            with_dynamic_vars: endpoint.with_dynamic_vars,
            grpc_service: grpc_service.map(Cow::Borrowed),
            grpc_rpc: grpc_rpc.map(Cow::Borrowed),
        }
    }

    /// How a warning names the endpoint.
    fn label(&self) -> String {
        format!("{} {}", self.method.join(","), self.path)
    }

    /// Builds the endpoint again from its settings and its response file.
    ///
    /// It goes through the validation a registration over HTTP goes through, which is what
    /// parses a GraphQL document and prepares a gRPC answer. The response is already where
    /// the endpoint says, so nothing is copied or written.
    ///
    /// The response is looked for in `data_dir` by its name, whatever directory the file
    /// was written under.
    async fn registration(self, data_dir: &Path) -> Result<Registration, String> {
        let file = response_file(data_dir, file_name(&self.file));
        let response = fs::read(&file)
            .await
            .map_err(|error| format!("the response file {file} could not be read: {error}"))?;
        let mut registration = self.into_request(Bytes::from(response))
            .and_then(|request| request.validate(None, data_dir))
            .map_err(|error| error.to_string())?;

        registration.endpoint.file = file;
        registration.upload = None;

        Ok(registration)
    }

    /// What the endpoint asks to register, with the response it was saved with.
    fn into_request(self, response: Bytes) -> Result<RegistrationRequest, RegistrationError> {
        let protocol = Protocol::from_fields(
            Some(self.kind),
            self.grpc_service.map(Cow::into_owned),
            self.grpc_rpc.map(Cow::into_owned),
        )?;

        Ok(RegistrationRequest {
            path: self.path.into_owned(),
            methods: self.method
                .into_iter()
                .map(Cow::into_owned)
                .collect(),
            group: self.group.map(Cow::into_owned),
            protocol,
            status_code: self.status_code,
            delay: self.delay,
            rate_limit: self.rate_limit,
            authentication: self.authentication.map(Cow::into_owned),
            with_dynamic_vars: self.with_dynamic_vars,
            response: Some(response),
        })
    }
}

/// Why the saved endpoints could not be read. Nothing is restored when this is returned.
#[derive(Debug, PartialEq, Eq)]
pub enum PersistenceError {
    Unreadable(String),
    /// The file is not valid JSON, or does not have the shape the server writes.
    Invalid(String),
    /// The file was written by a server that keeps its endpoints in another shape.
    UnknownVersion(u32),
}

impl fmt::Display for PersistenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PersistenceError::Unreadable(reason) => write!(formatter, "the file could not be read: {reason}"),
            PersistenceError::Invalid(reason) => write!(formatter, "the file is not valid: {reason}"),
            PersistenceError::UnknownVersion(version) => {
                write!(formatter, "the file has version {version}, and this server reads up to version {VERSION}")
            }
        }
    }
}

impl std::error::Error for PersistenceError {}

/// The saved endpoints as the text of the file.
pub fn snapshot<'routes>(routes: impl Iterator<Item = &'routes Arc<Route>>) -> Vec<u8> {
    let stored = StoredEndpoints {
        version: VERSION,
        endpoints: routes
            .map(|route| StoredEndpoint::of(route))
            .collect(),
    };

    // Serializing cannot fail: the keys are strings and every value is plain data.
    serde_json::to_vec_pretty(&stored).unwrap_or_default()
}

/// Reads the text of the file.
pub fn parse(content: &[u8]) -> Result<Vec<StoredEndpoint<'static>>, PersistenceError> {
    let invalid = |error: serde_json::Error| PersistenceError::Invalid(error.to_string());
    let versioned: Versioned = serde_json::from_slice(content).map_err(invalid)?;

    if !(OLDEST_VERSION..=VERSION).contains(&versioned.version) {
        return Err(PersistenceError::UnknownVersion(versioned.version));
    }

    let stored: StoredEndpoints = serde_json::from_slice(content).map_err(invalid)?;

    Ok(stored.endpoints)
}

/// The file the endpoints are saved in.
#[derive(Debug)]
pub struct EndpointsFile {
    path: PathBuf,
    /// Held for a whole write, so two changes made at once cannot leave the older one on disk.
    writing: Mutex<()>,
}

impl EndpointsFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), writing: Mutex::new(()) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The endpoints the file holds. A file that does not exist yet holds none.
    pub async fn read(&self) -> Result<Vec<StoredEndpoint<'static>>, PersistenceError> {
        match fs::read(&self.path).await {
            Ok(content) => parse(&content),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(PersistenceError::Unreadable(error.to_string())),
        }
    }

    /// Replaces the file with what `snapshot` returns.
    ///
    /// The snapshot is taken once the previous write is over, so the last write to finish
    /// is also the one that saw the latest endpoints. The text goes to a temporary file
    /// that then takes the place of the real one: a crash in the middle leaves the previous
    /// file whole.
    pub async fn write(&self, snapshot: impl FnOnce() -> Vec<u8> + Send) -> io::Result<()> {
        let _writing = self.writing.lock().await;
        let content = snapshot();
        let temporary = self.temporary_path();

        fs::write(&temporary, content).await?;

        fs::rename(&temporary, &self.path).await
    }

    fn temporary_path(&self) -> PathBuf {
        let mut name = self.path
            .file_name()
            .unwrap_or_default()
            .to_os_string();
        name.push(".tmp");

        self.path.with_file_name(name)
    }
}

/// What reading the saved endpoints at startup did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub loaded: usize,
    /// One line for each endpoint that was left out, with the reason.
    pub skipped: Vec<String>,
}

/// Registers the saved endpoints again, each under the id it had.
///
/// An endpoint whose response file is gone, or no longer fits its type, is skipped and
/// reported, and the others are restored. Endpoints kept in memory only have nothing saved.
pub async fn restore(endpoints: &Endpoints, grpc_registry: &GrpcRegistry) -> Result<Restored, PersistenceError> {
    let Some(file) = endpoints.saved_file() else {
        return Ok(Restored::default());
    };
    let mut restored = Restored::default();

    for stored in file.read().await? {
        let id = stored.id;
        let label = stored.label();

        match stored.registration(endpoints.data_dir()).await {
            Ok(registration) => {
                if let Some(grpc) = registration.grpc {
                    grpc_registry.register_mock(grpc.service, grpc.rpc, grpc.response);
                }

                endpoints.insert(registration.path, registration.endpoint, Some(id));
                restored.loaded += 1;
            }
            Err(reason) => restored.skipped.push(format!("{label}: {reason}")),
        }
    }

    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(content: &str) -> Result<Vec<StoredEndpoint<'static>>, PersistenceError> {
        parse(content.as_bytes())
    }

    #[test]
    fn reads_an_endpoint_with_only_the_fields_it_needs() {
        let endpoints = stored(
            r#"{ "version": 1, "endpoints": [
                { "id": 4, "path": "/health", "type": "REST", "method": ["GET"], "file": "uploads/health.json" }
            ] }"#,
        )
        .unwrap();

        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0].id, 4);
        assert_eq!(endpoints[0].label(), "GET /health");
        assert_eq!(endpoints[0].status_code, None);
        assert_eq!(endpoints[0].with_dynamic_vars, None);
    }

    #[test]
    fn every_setting_survives_being_written_and_read() {
        let content = r#"{ "version": 1, "endpoints": [ {
            "id": 7, "path": "/grpc", "type": "gRPC", "method": ["POST"], "group": "books",
            "file": "uploads/book.json", "status_code": 201, "authentication": { "tokenData": "secret" },
            "delay": 150, "rate_limit": { "requests": 10, "window_ms": 1000 }, "with_dynamic_vars": true,
            "grpcService": "Books", "grpcRPC": "GetBook"
        } ] }"#;
        let endpoints = stored(content).unwrap();
        let written = serde_json::to_vec(&StoredEndpoints { version: VERSION, endpoints: endpoints.clone() }).unwrap();

        assert_eq!(parse(&written).unwrap(), endpoints);
        assert_eq!(endpoints[0].grpc_service.as_deref(), Some("Books"));
        assert_eq!(endpoints[0].rate_limit, Some(RateLimit { requests: 10, window_ms: 1000 }));
    }

    #[test]
    fn request_of_a_stored_endpoint_carries_its_settings() {
        let endpoint = stored(
            r#"{ "version": 1, "endpoints": [ {
                "id": 1, "path": "/users", "type": "GraphQL", "method": ["POST"], "file": "uploads/users.json",
                "status_code": 201, "delay": 50, "rate_limit": { "requests": 2, "window_ms": 500 }
            } ] }"#,
        )
        .unwrap()
        .remove(0);
        let request = endpoint.into_request(Bytes::from_static(b"{}")).unwrap();

        assert_eq!(request.path, "/users");
        assert_eq!(request.methods, ["POST"]);
        assert_eq!(request.protocol, Protocol::GraphQl);
        assert_eq!(request.status_code, Some(201));
        assert_eq!(request.delay, Some(50));
        assert_eq!(request.rate_limit, Some(RateLimit { requests: 2, window_ms: 500 }));
        assert_eq!(request.with_dynamic_vars, None);
        assert_eq!(request.response.as_deref(), Some(b"{}".as_slice()));
    }

    #[test]
    fn grpc_endpoint_is_stored_with_its_service_and_rpc() {
        let endpoint = stored(
            r#"{ "version": 2, "endpoints": [ {
                "id": 1, "path": "/grpc", "type": "gRPC", "method": ["POST"], "file": "book.json",
                "grpcService": "Books", "grpcRPC": "GetBook"
            } ] }"#,
        )
        .unwrap()
        .remove(0);
        let request = endpoint.into_request(Bytes::from_static(b"{}")).unwrap();

        assert_eq!(request.protocol, Protocol::Grpc { service: "Books".to_string(), rpc: "GetBook".to_string() });
    }

    #[test]
    fn websocket_endpoint_is_stored_by_its_type() {
        let endpoint = stored(
            r#"{ "version": 3, "endpoints": [ {
                "id": 1, "path": "/ws/prices", "type": "WebSocket", "method": ["GET"], "file": "prices.json"
            } ] }"#,
        )
        .unwrap()
        .remove(0);
        let request = endpoint.into_request(Bytes::from_static(b"{}")).unwrap();

        assert_eq!(request.protocol, Protocol::WebSocket);
    }

    #[test]
    fn file_of_another_version_is_named_as_such() {
        let newer = stored(r#"{ "version": 4, "sets": {} }"#).unwrap_err();
        let none = stored(r#"{ "version": 0, "endpoints": [] }"#).unwrap_err();

        assert_eq!(newer, PersistenceError::UnknownVersion(4));
        assert!(newer.to_string().contains("version 4"));
        assert_eq!(none, PersistenceError::UnknownVersion(0));
    }

    #[test]
    fn file_of_the_first_version_is_still_read() {
        let endpoints = stored(
            r#"{ "version": 1, "endpoints": [
                { "id": 4, "path": "/health", "type": "REST", "method": ["GET"], "file": "uploads/health.json" }
            ] }"#,
        )
        .unwrap();

        assert_eq!(file_name(&endpoints[0].file), "health.json");
    }

    #[test]
    fn response_is_named_without_its_directory() {
        assert_eq!(file_name("uploads/health.json"), "health.json");
        assert_eq!(file_name(r"C:\data\health.json"), "health.json");
        assert_eq!(file_name("/var/lib/mockiapi/health.json"), "health.json");
        assert_eq!(file_name("health.json"), "health.json");
    }

    #[test]
    fn response_file_is_found_in_the_data_directory() {
        assert_eq!(response_file(Path::new("uploads"), "health.json"), "uploads/health.json");
        assert_eq!(response_file(Path::new("/data/"), "health.json"), "/data/health.json");
        assert_eq!(response_file(Path::new("/"), "health.json"), "/health.json");
    }

    #[test]
    fn text_that_is_not_the_file_is_refused_with_the_place() {
        let broken = stored("{ \"version\": 1, \"endpoints\": [ { \"id\": } ] }").unwrap_err();
        let wrong_shape = stored(r#"{ "version": 1 }"#).unwrap_err();

        assert!(matches!(broken, PersistenceError::Invalid(ref reason) if reason.contains("line 1")));
        assert!(matches!(wrong_shape, PersistenceError::Invalid(ref reason) if reason.contains("endpoints")));
    }

    #[test]
    fn temporary_file_sits_next_to_the_real_one() {
        let file = EndpointsFile::new("uploads/endpoints.json");

        assert_eq!(file.temporary_path(), Path::new("uploads").join("endpoints.json.tmp"));
    }
}
