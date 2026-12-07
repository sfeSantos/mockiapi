//! The mock document of a GraphQL endpoint, in the form it is answered from.

use std::collections::HashMap;
use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use crate::middlewares::dynamic_vars::{json_fields, mask_placeholders};

/// What a GraphQL endpoint answers from.
#[derive(Debug, Clone)]
pub enum GraphQlMock {

    /// The mock document, already parsed. An answer is written straight from it.
    Static(Value),
    /// The endpoint asked for dynamic variables: the `data` of each operation is kept as
    /// the text that was uploaded, and is filled and parsed for every request.
    Templated(Box<OperationTemplates>),
}

/// The `data` of the operations of one section, by operation name, as the text the mock
/// document wrote. An operation that has no `data` is still listed.
pub type Templates = HashMap<Box<str>, Option<Box<str>>>;

/// A mock document whose `data` values may hold `{{name}}` placeholders, also where a
/// value goes, as in `"id": {{id}}`. Only what answering needs is kept: the rest of the
/// document is dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OperationTemplates {

    query: Templates,
    mutation: Templates,
}

impl OperationTemplates {

    /// Reads a mock document, or returns nothing when it is not JSON even with a value in
    /// the place of each placeholder.
    ///
    /// The document cannot be parsed as it is, so a copy is parsed where a number stands
    /// over each placeholder. The copy has everything at the same offset, which is how
    /// each `data` found in it is cut from the document itself.
    pub fn parse(document: &[u8]) -> Option<Self> {
        let document = std::str::from_utf8(document).ok()?;
        let masked = mask_placeholders(document);

        let Some(sections) = json_fields(masked.as_bytes()) else {
            // JSON that is not an object mocks no operation, as it does without placeholders.
            return serde_json::from_str::<IgnoredAny>(&masked)
                .ok()
                .map(|_| Self::default());
        };
        let section = |name: &str| sections
            .get(name)
            .map(|section| templates_of(document, &masked, section))
            .unwrap_or_default();

        Some(Self { query: section("query"), mutation: section("mutation") })
    }

    /// The operations of the `query` or of the `mutation` section.
    pub fn section(&self, name: &str) -> Option<&Templates> {
        match name {
            "query" => Some(&self.query),
            "mutation" => Some(&self.mutation),
            _ => None,
        }
    }

    /// The mock document these templates make when no placeholder is filled, or nothing
    /// when one of them is not JSON without its placeholders filled.
    pub fn to_document(&self) -> Option<Value> {
        let mut document = Map::new();
        document.insert("query".to_string(), section_document(&self.query)?);
        document.insert("mutation".to_string(), section_document(&self.mutation)?);

        Some(Value::Object(document))
    }
}

/// Reads the operations of a section of the masked document. A section or an operation
/// that is not an object has nothing to read, as when the document is parsed whole.
fn templates_of(document: &str, masked: &str, section: &RawValue) -> Templates {
    let Some(operations) = json_fields(section.get().as_bytes()) else {
        return Templates::new();
    };

    operations
        .into_iter()
        .map(|(name, operation)| {
            let data = json_fields(operation.get().as_bytes())
                .and_then(|fields| fields.get("data").copied())
                .and_then(|data| unmasked(document, masked, data));

            (Box::from(name.0), data.map(Box::from))
        })
        .collect()
}

/// The text of the document that a value of its masked copy stands for.
fn unmasked<'document>(document: &'document str, masked: &str, value: &RawValue) -> Option<&'document str> {
    let start = (value.get().as_ptr() as usize).checked_sub(masked.as_ptr() as usize)?;

    document.get(start..start + value.get().len())
}

fn section_document(templates: &Templates) -> Option<Value> {
    templates
        .iter()
        .map(|(name, data)| {
            let mut operation = Map::new();

            if let Some(data) = data {
                operation.insert("data".to_string(), serde_json::from_str(data).ok()?);
            }

            Some((name.to_string(), Value::Object(operation)))
        })
        .collect::<Option<Map<String, Value>>>()
        .map(Value::Object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn template<'templates>(templates: &'templates OperationTemplates, section: &str, name: &str) -> Option<&'templates str> {
        templates.section(section)
            .expect("the section exists")
            .get(name)
            .expect("the operation is listed")
            .as_deref()
    }

    #[test]
    fn data_of_each_operation_is_cut_from_the_document_as_it_was_written() {
        let document = r#"{
            "query": {
                "olá": { "data": { "saudação": "Olá, {{nome}} ✓", "id": {{id}} } },
                "getUser": { "status": "{{ignored}}", "data": {"id": {{id}}, "name": "{{name}}"} },
                "count": { "data": {{total}} }
            },
            "mutation": {
                "createUser": { "data": [ {{id}}, "{{não}}" ] }
            }
        }"#;
        let templates = OperationTemplates::parse(document.as_bytes()).expect("the document is a template");

        assert_eq!(template(&templates, "query", "olá"), Some(r#"{ "saudação": "Olá, {{nome}} ✓", "id": {{id}} }"#));
        assert_eq!(template(&templates, "query", "getUser"), Some(r#"{"id": {{id}}, "name": "{{name}}"}"#));
        assert_eq!(template(&templates, "query", "count"), Some("{{total}}"));
        assert_eq!(template(&templates, "mutation", "createUser"), Some(r#"[ {{id}}, "{{não}}" ]"#));
    }

    #[test]
    fn operation_without_data_is_listed_with_none() {
        let templates = OperationTemplates::parse(br#"{ "query": { "empty": {}, "odd": 5 }, "mutation": [] }"#)
            .expect("the document is JSON");

        assert_eq!(template(&templates, "query", "empty"), None);
        assert_eq!(template(&templates, "query", "odd"), None);
        assert!(templates.section("mutation").is_some_and(Templates::is_empty));
        assert!(templates.section("subscription").is_none());
    }

    #[test]
    fn document_that_is_not_json_around_its_placeholders_is_refused() {
        let refused: [&[u8]; 5] = [
            br#"{ "query": { "getUser": { "data": { "id": {{id}} } }"#,
            br#"{ "query": { "getUser": { "data": { "id": {{ id }} } } } }"#,
            br#"{ "query": { "getUser": { "data": { {{key}}: 1 } } } }"#,
            b"not json",
            b"\xff",
        ];

        for document in refused {
            assert_eq!(OperationTemplates::parse(document), None, "{}", String::from_utf8_lossy(document));
        }
    }

    #[test]
    fn json_that_is_not_an_object_has_no_operation() {
        assert_eq!(OperationTemplates::parse(b"[1, {{id}}]"), Some(OperationTemplates::default()));
    }

    #[test]
    fn templates_without_bare_placeholders_make_a_document() {
        let templates = OperationTemplates::parse(br#"{ "query": { "getUser": { "data": { "name": "{{name}}" } }, "empty": {} } }"#)
            .expect("the document is JSON");

        assert_eq!(
            templates.to_document(),
            Some(json!({ "query": { "getUser": { "data": { "name": "{{name}}" } }, "empty": {} }, "mutation": {} }))
        );
    }

    #[test]
    fn template_with_a_bare_placeholder_makes_no_document() {
        let templates = OperationTemplates::parse(br#"{ "mutation": { "createUser": { "data": { "id": {{id}} } } } }"#)
            .expect("the document is a template");

        assert_eq!(templates.to_document(), None);
    }
}
