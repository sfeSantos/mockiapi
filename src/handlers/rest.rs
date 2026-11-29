use std::borrow::Cow;
use std::collections::HashMap;
use bytes::Bytes;
use serde::Deserialize;
use serde_json::value::RawValue;
use warp::http::Response;
use warp::hyper::Body;
use crate::middlewares::dynamic_vars::{replace_variables, Variables};
use crate::routing::Route;
use crate::utils::json_response;

/// Answers with the uploaded content, filling in `{{name}}` placeholders when the
/// endpoint asked for dynamic variables.
///
/// Without them the stored bytes are shared with the response, not copied.
pub fn respond(route: &Route, content: &Bytes, path: &str, query: &str, body: &[u8]) -> Response<Body> {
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

/// JSON text, borrowed from the body unless it has an escape to resolve.
#[derive(Deserialize, PartialEq, Eq, Hash)]
struct Text<'body>(#[serde(borrow)] Cow<'body, str>);

/// Reads the top-level fields of a JSON object body. Any other body adds nothing.
///
/// Only the names are parsed. What a field holds is checked to be JSON and kept as the
/// text the body wrote, so a large nested value is never built into a tree.
fn insert_body_fields<'body>(body: &'body [u8], variables: &mut Variables<'body>) {
    let Ok(fields) = serde_json::from_slice::<HashMap<Text<'body>, &'body RawValue>>(body) else {
        return;
    };

    for (name, value) in fields {
        variables.insert(name.0, field_text(value));
    }
}

/// A string is given without its quotes. Anything else is given as it was written.
fn field_text(value: &RawValue) -> Cow<'_, str> {
    let written = value.get();

    if !written.starts_with('"') {
        return Cow::Borrowed(written);
    }

    serde_json::from_str::<Text>(written).map_or(Cow::Borrowed(written), |text| text.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body_fields(body: &[u8]) -> Variables<'_> {
        let mut variables = Variables::new();
        insert_body_fields(body, &mut variables);

        variables
    }

    #[test]
    fn reads_the_fields_of_a_json_object() {
        let variables = body_fields(br#"{"name":"John","age":30,"admin":true,"tags":["a"]}"#);

        assert_eq!(variables["name"], "John");
        assert_eq!(variables["age"], "30");
        assert_eq!(variables["admin"], "true");
        assert_eq!(variables["tags"], r#"["a"]"#);
    }

    #[test]
    fn string_field_loses_its_quotes_and_its_escapes() {
        let variables = body_fields(br#"{"plain":"John","escaped":"line\nbreak \"quoted\" \u00e9","na\u006de":"x"}"#);

        assert_eq!(variables["plain"], "John");
        assert_eq!(variables["escaped"], "line\nbreak \"quoted\" \u{e9}");
        assert_eq!(variables["name"], "x");
    }

    #[test]
    fn nested_field_is_kept_as_the_body_wrote_it() {
        let variables = body_fields(br#"{"profile": { "age": 30 }, "none": null}"#);

        assert_eq!(variables["profile"], r#"{ "age": 30 }"#);
        assert_eq!(variables["none"], "null");
    }

    #[test]
    fn body_that_stops_being_json_adds_nothing() {
        assert!(body_fields(br#"{"name":"John","age":}"#).is_empty());
    }

    #[test]
    fn ignores_a_body_that_is_not_a_json_object() {
        assert!(body_fields(b"").is_empty());
        assert!(body_fields(b"plain text").is_empty());
        assert!(body_fields(b"[1,2,3]").is_empty());
    }
}
