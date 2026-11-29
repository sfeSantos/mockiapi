use std::borrow::Cow;
use std::error::Error;
use std::fmt;
use graphql_parser::parse_query;
use graphql_parser::query::{Definition, OperationDefinition, Selection, SelectionSet};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};
use warp::http::{Response, StatusCode};
use warp::hyper::Body;
use crate::models::MockError;
use crate::utils::json_response;

/// The body is not a named GraphQL query or mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidGraphQLRequest;

impl fmt::Display for InvalidGraphQLRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the body is not a named GraphQL query or mutation")
    }
}

impl Error for InvalidGraphQLRequest {}

#[derive(Deserialize)]
struct GraphQLRequest<'a> {
    #[serde(borrow)]
    query: Cow<'a, str>,
}

/// Answers a GraphQL request over HTTP from the mock document of an endpoint.
pub fn respond(status: StatusCode, mock: &Value, body: &[u8]) -> Result<Response<Body>, MockError> {
    let body = std::str::from_utf8(body).map_err(|_| MockError::InvalidGraphQLRequest)?;
    let answer = process_graphql(body, mock)
        .map_err(|_| MockError::InvalidGraphQLRequest)?
        .ok_or(MockError::NotFound)?;

    Ok(json_response(status, answer))
}

/// Answers a GraphQL request from a mock document shaped as
/// `{ "query": { "<operation>": { "data": ... } }, "mutation": { ... } }`.
///
/// The answer is the JSON text to send, with the fields in the order the query asks for
/// them. It is written straight from the mock document: nothing of it is copied first.
///
/// Returns `Ok(None)` when the document has no mock for the named operation, and an
/// error when the body is not a named query or mutation.
pub fn process_graphql(body: &str, mock: &Value) -> Result<Option<Vec<u8>>, InvalidGraphQLRequest> {
    let request: GraphQLRequest = serde_json::from_str(body).map_err(|_| InvalidGraphQLRequest)?;
    let document = parse_query::<&str>(&request.query).map_err(|_| InvalidGraphQLRequest)?;
    let operation = document.definitions
        .iter()
        .find_map(|definition| match definition {
            Definition::Operation(operation) => Some(operation),
            Definition::Fragment(_) => None,
        })
        .ok_or(InvalidGraphQLRequest)?;
    let (section, name, selection_set) = match operation {
        OperationDefinition::Query(query) => ("query", query.name, &query.selection_set),
        OperationDefinition::Mutation(mutation) => ("mutation", mutation.name, &mutation.selection_set),
        OperationDefinition::Subscription(_) | OperationDefinition::SelectionSet(_) => {
            return Err(InvalidGraphQLRequest);
        }
    };
    let name = name.ok_or(InvalidGraphQLRequest)?;

    let Some(operation_mock) = mock.get(section).and_then(|operations| operations.get(name)) else {
        return Ok(None);
    };
    let data = match operation_mock.get("data") {
        Some(value @ Value::Object(_)) => Some(Selected { value, selection_set }),
        _ => None,
    };

    // Serializing cannot fail: the keys are strings and every value comes from a `Value`.
    Ok(Some(serde_json::to_vec(&Answer { data }).unwrap_or_default()))
}

/// The body of an answer: `{ "data": ... }`, with an empty object when the mock has no
/// data to select from.
struct Answer<'answer, 'query> {
    data: Option<Selected<'answer, 'query>>,
}

impl Serialize for Answer<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut answer = serializer.serialize_map(Some(1))?;

        match &self.data {
            Some(data) => answer.serialize_entry("data", data)?,
            None => answer.serialize_entry("data", &Map::new())?,
        }

        answer.end()
    }
}

/// A value of the mock document seen through a selection: only the fields the selection
/// asks for are written, following nested selections into objects and into every element
/// of a list.
struct Selected<'answer, 'query> {
    value: &'answer Value,
    selection_set: &'answer SelectionSet<'query, &'query str>,
}

impl Serialize for Selected<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let selections = &self.selection_set.items;

        match self.value {
            Value::Object(fields) => {
                let mut object = serializer.serialize_map(None)?;

                for (index, selection) in selections.iter().enumerate() {
                    let Selection::Field(field) = selection else {
                        continue;
                    };
                    let Some(value) = fields.get(field.name) else {
                        continue;
                    };

                    // A field asked for twice is written once, as its last selection.
                    if asks_for(&selections[index + 1..], field.name) {
                        continue;
                    }

                    if field.selection_set.items.is_empty() {
                        object.serialize_entry(field.name, value)?;
                    } else {
                        object.serialize_entry(field.name, &Selected { value, selection_set: &field.selection_set })?;
                    }
                }

                object.end()
            }
            Value::Array(items) => serializer.collect_seq(items
                .iter()
                .map(|value| Selected { value, selection_set: self.selection_set })),
            scalar => scalar.serialize(serializer),
        }
    }
}

fn asks_for<'query>(selections: &[Selection<'query, &'query str>], name: &str) -> bool {
    selections
        .iter()
        .any(|selection| matches!(selection, Selection::Field(field) if field.name == name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer(query: &str, mock: &Value) -> String {
        let request = json!({ "query": query }).to_string();
        let answer = process_graphql(&request, mock)
            .expect("the request is a named operation")
            .expect("the operation is mocked");

        String::from_utf8(answer).expect("the answer is JSON text")
    }

    fn user_mock() -> Value {
        json!({ "query": { "getUser": { "data": {
            "name": "John",
            "id": "1",
            "address": { "zip": "12345", "city": "Anytown" },
        } } } })
    }

    #[test]
    fn fields_are_written_in_the_order_the_query_asks_for_them() {
        let answer = answer("query getUser { name address { zip city } id }", &user_mock());

        assert_eq!(answer, r#"{"data":{"name":"John","address":{"zip":"12345","city":"Anytown"},"id":"1"}}"#);
    }

    #[test]
    fn field_asked_for_twice_is_written_once_as_its_last_selection() {
        let answer = answer("query getUser { address { zip } id address { city } }", &user_mock());

        assert_eq!(answer, r#"{"data":{"id":"1","address":{"city":"Anytown"}}}"#);
    }

    #[test]
    fn field_the_mock_does_not_have_is_left_out() {
        let answer = answer("query getUser { id nickname }", &user_mock());

        assert_eq!(answer, r#"{"data":{"id":"1"}}"#);
    }

    #[test]
    fn data_that_is_not_an_object_answers_an_empty_one() {
        let mock = json!({ "query": { "getUser": { "data": [1, 2] }, "getNothing": {} } });

        assert_eq!(answer("query getUser { id }", &mock), r#"{"data":{}}"#);
        assert_eq!(answer("query getNothing { id }", &mock), r#"{"data":{}}"#);
    }
}
