use bytes::Bytes;
use warp::http::Response;
use crate::middlewares::dynamic_vars::{insert_body_fields, replace_variables, Variables};
use crate::routing::Route;
use crate::utils::json_response;

/// Answers with the uploaded content, filling in `{{name}}` placeholders when the
/// endpoint asked for dynamic variables.
///
/// Without them the stored bytes are shared with the response, not copied.
pub fn respond(route: &Route, content: &Bytes, path: &str, query: &str, body: &[u8]) -> Response<Bytes> {
    let endpoint = &route.endpoint;

    if !endpoint.with_dynamic_vars.unwrap_or(false) {
        return json_response(endpoint.status(), content.clone());
    }

    // A template that is not text has no placeholder to fill.
    let Ok(template) = std::str::from_utf8(content) else {
        return json_response(endpoint.status(), content.clone());
    };
    let variables = request_variables(route, path, query, body);

    json_response(endpoint.status(), replace_variables(template, &variables))
}

/// Gathers the values a template can refer to: path placeholders, query parameters and
/// the fields of a JSON body. A later source overrides an earlier one.
fn request_variables<'request>(
    route: &'request Route,
    path: &'request str,
    query: &'request str,
    body: &'request [u8],
) -> Variables<'request> {
    let mut variables = Variables::new();
    route.pattern.capture(path, query, &mut variables);
    insert_body_fields(body, &mut variables);

    variables
}
