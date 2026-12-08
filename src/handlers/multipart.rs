use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt};
use warp::multipart::{FormData, Part};
use crate::handlers::registration::{Protocol, RegistrationRequest};
use crate::models::{AuthData, EndpointKind, RateLimit, RegistrationError};

const UNREADABLE_FORM: RegistrationError = RegistrationError::Invalid("the form could not be read");

/// The fields of the dashboard form, exactly as they were sent.
#[derive(Debug, Default, Clone)]
pub struct RegistrationForm {
    /// The registration to change. Left out, the path and the methods decide what is replaced.
    pub id: Option<String>,
    pub path: Option<String>,
    pub group: Option<String>,
    pub methods: Option<String>,
    pub status_code: Option<String>,
    pub delay: Option<String>,
    pub rate_limit: Option<String>,
    pub authentication: Option<String>,
    pub with_dynamic_vars: Option<String>,
    /// The type of the endpoint, by the name `GET /list` gives it.
    pub kind: Option<String>,
    /// The older way to ask for a GraphQL endpoint. `type` wins when both are sent.
    pub is_graphql: Option<String>,
    pub grpc_service: Option<String>,
    pub grpc_rpc: Option<String>,
    pub file: Option<Bytes>,
}

impl RegistrationForm {
    /// Reads the multipart stream. Fields the server does not know are ignored.
    pub async fn read(form: FormData) -> Result<Self, RegistrationError> {
        let mut fields = Self::default();
        let mut parts = form.into_stream();

        while let Some(part) = parts.next().await {
            let part = part.map_err(|_| UNREADABLE_FORM)?;

            if part.name() == "file" {
                fields.file = Some(part_bytes(part).await?);
                continue;
            }

            let Some(field) = fields.text_field(part.name()) else {
                continue;
            };
            *field = Some(part_text(part).await?);
        }

        Ok(fields)
    }

    fn text_field(&mut self, name: &str) -> Option<&mut Option<String>> {
        match name {
            "id" => Some(&mut self.id),
            "path" => Some(&mut self.path),
            "group" => Some(&mut self.group),
            "methods" => Some(&mut self.methods),
            "status_code" => Some(&mut self.status_code),
            "delay" => Some(&mut self.delay),
            "rate_limit" => Some(&mut self.rate_limit),
            "authentication" => Some(&mut self.authentication),
            "with_dynamic_vars" => Some(&mut self.with_dynamic_vars),
            "type" => Some(&mut self.kind),
            "isGraphQL" => Some(&mut self.is_graphql),
            "grpcService" => Some(&mut self.grpc_service),
            "grpcRPC" => Some(&mut self.grpc_rpc),
            _ => None,
        }
    }

    /// The id of the registration the form asks to change, when it names one.
    pub fn target(&self) -> Result<Option<u64>, RegistrationError> {
        let Some(id) = self.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) else {
            return Ok(None);
        };

        id.parse()
            .map(Some)
            .map_err(|_| RegistrationError::Invalid("id must be the number GET /list gives for the endpoint"))
    }

    /// Reads the text of every field into the type the registration takes.
    ///
    /// Only what text can get wrong is refused here, such as a rate limit that is not
    /// `<requests>/<window in ms>`. What the values mean is checked with the request.
    pub fn into_request(self) -> Result<RegistrationRequest, RegistrationError> {
        let rate_limit = parse_rate_limit(self.rate_limit.as_deref().unwrap_or_default())?;
        let authentication = parse_authentication(self.authentication.as_deref().unwrap_or_default())?;
        let kind = parse_kind(self.kind.as_deref().unwrap_or_default(), self.is_graphql.as_deref() == Some("true"))?;
        let protocol = Protocol::from_fields(kind, self.grpc_service, self.grpc_rpc)?;
        let methods = self.methods
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::to_string)
            .collect();

        Ok(RegistrationRequest {
            path: self.path.unwrap_or_default(),
            methods,
            group: self.group,
            protocol,
            // A value that is not a number, which is what an empty form field sends, means
            // the default.
            status_code: self.status_code.and_then(|code| code.trim().parse().ok()),
            delay: self.delay.and_then(|delay| delay.trim().parse().ok()),
            rate_limit,
            authentication,
            with_dynamic_vars: self.with_dynamic_vars.map(|flag| flag == "true"),
            response: self.file,
        })
    }
}

/// The type the form asks for. An empty `type` leaves it to `isGraphQL` and the gRPC names.
fn parse_kind(name: &str, is_graphql: bool) -> Result<Option<EndpointKind>, RegistrationError> {
    if name.is_empty() {
        return Ok(is_graphql.then_some(EndpointKind::GraphQl));
    }

    EndpointKind::from_name(name)
        .map(Some)
        .ok_or(RegistrationError::Invalid("type must be REST, GraphQL, gRPC or WebSocket"))
}

/// An empty value means no rate limit.
fn parse_rate_limit(value: &str) -> Result<Option<RateLimit>, RegistrationError> {
    if value.is_empty() {
        return Ok(None);
    }

    Ok(Some(value.parse()?))
}

/// Reads the credentials as JSON. An empty value or `null` means the endpoint is open.
fn parse_authentication(value: &str) -> Result<Option<AuthData>, RegistrationError> {
    if value.is_empty() || value == "null" {
        return Ok(None);
    }

    serde_json::from_str(value)
        .map(Some)
        .map_err(|_| RegistrationError::Invalid(
            "authentication must be a JSON object with username and password, or with tokenData",
        ))
}

async fn part_text(part: Part) -> Result<String, RegistrationError> {
    let bytes = part_bytes(part).await?;

    String::from_utf8(bytes.into()).map_err(|_| RegistrationError::Invalid("form fields must be UTF-8 text"))
}

pub async fn part_bytes(part: Part) -> Result<Bytes, RegistrationError> {
    part.stream()
        .try_fold(BytesMut::new(), |mut buffer, chunk| async move {
            buffer.put(chunk);

            Ok(buffer)
        })
        .await
        .map(BytesMut::freeze)
        .map_err(|_| UNREADABLE_FORM)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use crate::handlers::registration::Registration;
    use crate::models::{Endpoint, EndpointKind, MockBody};

    impl RegistrationForm {
        /// Reads the form and checks the request it makes, as a registration does.
        fn validate(self, previous: Option<&Endpoint>, data_dir: &Path) -> Result<Registration, RegistrationError> {
            self.into_request()?.validate(previous, data_dir)
        }
    }

    fn data_dir() -> &'static Path {
        Path::new("uploads")
    }

    fn form() -> RegistrationForm {
        RegistrationForm {
            path: Some("/api/hello".to_string()),
            methods: Some("GET".to_string()),
            file: Some(Bytes::from_static(b"{}")),
            ..RegistrationForm::default()
        }
    }

    fn reason(form: RegistrationForm) -> &'static str {
        form.validate(None, data_dir()).unwrap_err().reason()
    }

    #[test]
    fn minimal_form_registers_an_open_rest_endpoint() {
        let registration = form().validate(None, data_dir()).unwrap();

        assert_eq!(registration.path, "/api/hello");
        assert_eq!(registration.endpoint.kind(), EndpointKind::Rest);
        assert_eq!(registration.endpoint.method, ["GET"]);
        assert_eq!(registration.endpoint.status_code, Some(200));
        assert!(registration.endpoint.authentication.is_none());
        assert!(registration.endpoint.rate_limit.is_none());
        assert!(registration.grpc.is_none());
    }

    #[test]
    fn values_the_form_sends_for_empty_fields_fall_back_to_defaults() {
        let registration = RegistrationForm {
            status_code: Some("undefined".to_string()),
            delay: Some("null".to_string()),
            rate_limit: Some(String::new()),
            authentication: Some("null".to_string()),
            grpc_service: Some(String::new()),
            grpc_rpc: Some(String::new()),
            ..form()
        }
        .validate(None, data_dir())
        .unwrap();

        assert_eq!(registration.endpoint.kind(), EndpointKind::Rest);
        assert_eq!(registration.endpoint.status_code, Some(200));
        assert_eq!(registration.endpoint.delay, None);
        assert!(registration.endpoint.authentication.is_none());
    }

    #[test]
    fn methods_are_trimmed_and_uppercased() {
        let registration = RegistrationForm { methods: Some("get, post,".to_string()), ..form() }
            .validate(None, data_dir())
            .unwrap();

        assert_eq!(registration.endpoint.method, ["GET", "POST"]);
    }

    #[test]
    fn group_is_trimmed_and_an_empty_one_means_none() {
        let grouped = RegistrationForm { group: Some(" users ".to_string()), ..form() }
            .validate(None, data_dir())
            .unwrap();
        let ungrouped = RegistrationForm { group: Some("  ".to_string()), ..form() }
            .validate(None, data_dir())
            .unwrap();

        assert_eq!(grouped.endpoint.group.as_deref(), Some("users"));
        assert_eq!(ungrouped.endpoint.group, None);
    }

    #[test]
    fn id_names_the_registration_to_change() {
        assert_eq!(form().target(), Ok(None));
        assert_eq!(RegistrationForm { id: Some(String::new()), ..form() }.target(), Ok(None));
        assert_eq!(RegistrationForm { id: Some("7".to_string()), ..form() }.target(), Ok(Some(7)));
        assert!(RegistrationForm { id: Some("seven".to_string()), ..form() }
            .target()
            .unwrap_err()
            .reason()
            .contains("id"));
    }

    #[test]
    fn rate_limit_is_read_as_requests_per_window() {
        let registration = RegistrationForm { rate_limit: Some("10/1000".to_string()), ..form() }
            .validate(None, data_dir())
            .unwrap();
        let rate_limit = registration.endpoint.rate_limit.unwrap();

        assert_eq!(rate_limit.requests, 10);
        assert_eq!(rate_limit.window_ms, 1000);
    }

    #[test]
    fn grpc_form_builds_the_mock_from_the_file() {
        let registration = RegistrationForm {
            path: Some("/grpc".to_string()),
            delay: Some("50".to_string()),
            status_code: Some("201".to_string()),
            grpc_service: Some("com.example.BookService".to_string()),
            grpc_rpc: Some("GetBook".to_string()),
            file: Some(Bytes::from_static(br#"{"id":"b123"}"#)),
            ..form()
        }
        .validate(None, data_dir())
        .unwrap();
        let grpc = registration.grpc.unwrap();

        assert_eq!(registration.endpoint.kind(), EndpointKind::Grpc);
        assert_eq!(grpc.service, "com.example.BookService");
        assert_eq!(grpc.rpc, "GetBook");
        assert_eq!(grpc.response.output["id"], "b123");
        assert_eq!(grpc.response.delay_ms, Some(50));
        assert_eq!(grpc.response.status, Some(201));
    }

    #[test]
    fn unusable_fields_are_refused_with_a_reason() {
        assert!(reason(RegistrationForm { path: None, ..form() }).contains("path"));
        assert!(reason(RegistrationForm { path: Some("api/hello".to_string()), ..form() }).contains("path"));
        assert!(reason(RegistrationForm { file: None, ..form() }).contains("file"));
        assert!(reason(RegistrationForm { methods: Some(",".to_string()), ..form() }).contains("method"));
        assert!(reason(RegistrationForm { status_code: Some("42".to_string()), ..form() }).contains("status_code"));
        assert!(reason(RegistrationForm { rate_limit: Some("10".to_string()), ..form() }).contains("rate_limit"));
        assert!(reason(RegistrationForm { authentication: Some("secret".to_string()), ..form() })
            .contains("authentication"));
        assert!(reason(RegistrationForm { grpc_service: Some("Books".to_string()), ..form() }).contains("grpcRPC"));
    }

    #[test]
    fn graphql_and_grpc_files_must_be_json() {
        let not_json = Some(Bytes::from_static(b"not json"));
        let graphql = RegistrationForm { is_graphql: Some("true".to_string()), file: not_json.clone(), ..form() };
        let grpc = RegistrationForm {
            grpc_service: Some("Books".to_string()),
            grpc_rpc: Some("GetBook".to_string()),
            file: not_json.clone(),
            ..form()
        };
        let rest = RegistrationForm { file: not_json, ..form() };

        assert!(reason(graphql).contains("valid JSON"));
        assert!(reason(grpc).contains("valid JSON"));
        assert!(rest.validate(None, data_dir()).is_ok());
    }

    fn registered(form: RegistrationForm) -> Endpoint {
        form.validate(None, data_dir()).unwrap().endpoint
    }

    #[test]
    fn form_without_a_file_keeps_the_response_and_replaces_the_settings() {
        let previous = registered(RegistrationForm {
            file: Some(Bytes::from_static(br#"{"id":1}"#)),
            delay: Some("250".to_string()),
            ..form()
        });
        let update = RegistrationForm {
            file: None,
            methods: Some("GET,POST".to_string()),
            status_code: Some("503".to_string()),
            ..form()
        };

        let registration = update.validate(Some(&previous), data_dir()).unwrap();

        assert!(registration.upload.is_none());
        assert_eq!(registration.endpoint.file, previous.file);
        assert!(matches!(registration.endpoint.body, MockBody::Raw(ref body) if body.as_ref() == br#"{"id":1}"#));
        assert_eq!(registration.endpoint.method, ["GET", "POST"]);
        assert_eq!(registration.endpoint.status_code, Some(503));
        assert_eq!(registration.endpoint.delay, None);
    }

    #[test]
    fn form_with_a_file_replaces_the_response_of_a_registered_path() {
        let previous = registered(form());
        let update = RegistrationForm { file: Some(Bytes::from_static(b"[]")), ..form() };

        let registration = update.validate(Some(&previous), data_dir()).unwrap();

        assert_eq!(registration.upload.as_deref(), Some(b"[]".as_slice()));
        assert_ne!(registration.endpoint.file, previous.file);
    }

    #[test]
    fn form_without_a_file_cannot_change_the_type_of_an_endpoint() {
        let rest = registered(form());
        let graphql = registered(RegistrationForm { is_graphql: Some("true".to_string()), ..form() });
        let as_graphql = RegistrationForm { file: None, is_graphql: Some("true".to_string()), ..form() };
        let as_rest = RegistrationForm { file: None, ..form() };

        assert!(as_graphql.validate(Some(&rest), data_dir()).unwrap_err().reason().contains("type"));
        assert!(as_rest.validate(Some(&graphql), data_dir()).unwrap_err().reason().contains("type"));
    }

    #[test]
    fn grpc_mock_always_needs_a_file() {
        let grpc_form = || RegistrationForm {
            grpc_service: Some("Books".to_string()),
            grpc_rpc: Some("GetBook".to_string()),
            ..form()
        };
        let previous = registered(grpc_form());
        let update = RegistrationForm { file: None, ..grpc_form() };

        assert!(update.validate(Some(&previous), data_dir()).unwrap_err().reason().contains("gRPC"));
    }
}
