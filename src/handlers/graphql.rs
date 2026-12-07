use std::borrow::Cow;
use std::cell::Cell;
use std::error::Error;
use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt::{self, Write};
use std::ops::ControlFlow;
use graphql_parser::parse_query;
use graphql_parser::query::{
    Definition, Field, FragmentDefinition, OperationDefinition, Selection, SelectionSet, Value as Argument,
};
use serde::ser::{Error as _, SerializeMap};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use warp::http::{Response, StatusCode};
use bytes::Bytes;
use crate::middlewares::dynamic_vars::{field_text, json_fields, replace_variables, Text, Variables};
use crate::models::{GraphQlMock, MockError};
use crate::utils::json_response;

/// The body is not a GraphQL query or mutation that can be answered: it does not parse,
/// it is a subscription, or it does not say which of its operations to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidGraphQLRequest;

impl fmt::Display for InvalidGraphQLRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the body is not a GraphQL query or mutation that can be answered")
    }
}

impl Error for InvalidGraphQLRequest {}

impl From<InvalidGraphQLRequest> for MockError {
    fn from(_: InvalidGraphQLRequest) -> Self {
        MockError::InvalidGraphQLRequest
    }
}

#[derive(Deserialize)]
struct GraphQLRequest<'a> {
    #[serde(borrow)]
    query: Cow<'a, str>,
    #[serde(borrow, default, rename = "operationName")]
    operation_name: Option<Cow<'a, str>>,
    /// Kept as the text the request wrote. Only a mock with dynamic variables reads it.
    #[serde(borrow, default)]
    variables: Option<&'a RawValue>,
}

/// Answers a GraphQL request over HTTP from the mock of an endpoint.
pub fn respond(status: StatusCode, mock: &GraphQlMock, body: &[u8]) -> Result<Response<Bytes>, MockError> {
    let body = std::str::from_utf8(body).map_err(|_| MockError::InvalidGraphQLRequest)?;
    let answer = process_graphql(body, mock)?.ok_or(MockError::NotFound)?;

    Ok(json_response(status, answer))
}

/// Answers a GraphQL request from a mock document shaped as
/// `{ "query": { "<name>": { "data": ... } }, "mutation": { ... } }`.
///
/// The operation to answer is the one `operationName` names, or the only one of the
/// request. Its mock is found by the operation name first. An operation with no name, or
/// with a name the mock document does not have, is found by its first root field instead
/// and answered under that field: `{ "data": { "<field>": ... } }`.
///
/// The answer is the JSON text to send, with the fields in the order the query asks for
/// them, fragments expanded and aliases used as keys. It is written straight from the mock
/// document: nothing of it is copied first.
///
/// A mock with dynamic variables keeps the `data` of each operation as text. The one that
/// answers has its `{{name}}` placeholders filled from the variables and the arguments of
/// the request and is parsed, and the selection is then applied to the result.
///
/// Returns `Ok(None)` when the document has no mock for the operation, and an error when
/// the body is not a query or mutation, does not say which of several operations to run,
/// asks for more work through its fragments than `FRAGMENT_STEP_LIMIT` allows, or fills a
/// template with something that does not leave it as JSON.
pub fn process_graphql(body: &str, mock: &GraphQlMock) -> Result<Option<Vec<u8>>, MockError> {
    let request: GraphQLRequest = serde_json::from_str(body).map_err(|_| InvalidGraphQLRequest)?;
    let document = parse_query::<&str>(&request.query).map_err(|_| InvalidGraphQLRequest)?;
    let operation = select_operation(&document.definitions, request.operation_name.as_deref())?;
    let (section, name, selection_set) = match operation {
        OperationDefinition::Query(query) => ("query", query.name, &query.selection_set),
        OperationDefinition::Mutation(mutation) => ("mutation", mutation.name, &mutation.selection_set),
        OperationDefinition::SelectionSet(selection_set) => ("query", None, selection_set),
        OperationDefinition::Subscription(_) => return Err(InvalidGraphQLRequest.into()),
    };
    let steps = Cell::new(0);
    let fragments = Fragments::of(&document.definitions, &steps);

    // Both kinds of mock end in the same `data` to select from, so that the answer is
    // written in one place. `filled` holds what a template was parsed into until then.
    let filled: Option<Value>;
    let found = match mock {
        GraphQlMock::Static(mock) => mock
            .get(section)
            .and_then(|section| find_mock(|name| section.get(name), name, selection_set, fragments))
            .map(|(found_by, operation_mock)| (found_by, operation_mock.get("data"))),
        GraphQlMock::Templated(templates) => {
            let found = templates
                .section(section)
                .and_then(|section| find_mock(|name| section.get(name), name, selection_set, fragments));

            match found {
                Some((found_by, template)) => {
                    filled = filled_data(template.as_deref(), request.variables, selection_set, fragments)?;

                    Some((found_by, filled.as_ref()))
                }
                None => None,
            }
        }
    };

    // Looking for the first root field may already have spent the steps, and then what was
    // found, or not found, is not to be trusted.
    fragments.refuse_if_spent()?;

    let Some((found_by, data)) = found else {
        return Ok(None);
    };

    // The answer is written whole into a buffer of its own before any of it is sent, so a
    // request refused half way sends none of it. Nothing else fails here: the keys are
    // strings and every value comes from a `Value`.
    let written = serde_json::to_vec(&answer(found_by, data, selection_set, fragments))
        .map_err(|_| InvalidGraphQLRequest)?;
    fragments.refuse_if_spent()?;

    Ok(Some(written))
}

/// The `data` of a template once its placeholders are filled from the request, parsed.
///
/// It is a function of its own so that answering a mock without dynamic variables, which
/// needs none of this, stays as small as it was.
#[inline(never)]
fn filled_data<'query>(
    template: Option<&str>,
    variables: Option<&RawValue>,
    selection_set: &SelectionSet<'query, &'query str>,
    fragments: Fragments<'_, 'query>,
) -> Result<Option<Value>, MockError> {
    let Some(template) = template else {
        return Ok(None);
    };
    let variables = operation_variables(variables, selection_set, fragments);

    // A walk cut short left arguments out, so the template is not filled with what it found.
    fragments.refuse_if_spent()?;

    serde_json::from_str(&replace_variables(template, &variables))
        .map(Some)
        .map_err(|_| MockError::InvalidMockTemplate)
}

/// The operation of a document that a request asks for: the one called `operation_name`,
/// or the only one when the request names none. A document with several operations and no
/// name to choose by, with no operation, or without the named one, is an error.
fn select_operation<'document, 'query>(
    definitions: &'document [Definition<'query, &'query str>],
    operation_name: Option<&str>,
) -> Result<&'document OperationDefinition<'query, &'query str>, InvalidGraphQLRequest> {
    let mut operations = definitions
        .iter()
        .filter_map(|definition| match definition {
            Definition::Operation(operation) => Some(operation),
            Definition::Fragment(_) => None,
        });

    let Some(wanted) = operation_name else {
        let only = operations.next().ok_or(InvalidGraphQLRequest)?;

        return match operations.next() {
            Some(_) => Err(InvalidGraphQLRequest),
            None => Ok(only),
        };
    };

    operations
        .find(|operation| name_of(operation) == Some(wanted))
        .ok_or(InvalidGraphQLRequest)
}

fn name_of<'query>(operation: &OperationDefinition<'query, &'query str>) -> Option<&'query str> {
    match operation {
        OperationDefinition::Query(query) => query.name,
        OperationDefinition::Mutation(mutation) => mutation.name,
        OperationDefinition::Subscription(subscription) => subscription.name,
        OperationDefinition::SelectionSet(_) => None,
    }
}

/// What a mock was found by, which decides the shape of the answer.
enum FoundBy<'document, 'query> {

    OperationName,
    RootField(&'document Field<'query, &'query str>),
}

/// Finds the mock of an operation in its section of the mock document: by the operation
/// name when the section has it, otherwise by the first root field of the operation. Only
/// that first root field is looked up, so the other root fields are not answered.
///
/// `mock_of` is the section, asked for the mock it keeps under a name.
fn find_mock<'document, 'query, Mock>(
    mock_of: impl Fn(&str) -> Option<Mock>,
    name: Option<&str>,
    selection_set: &'document SelectionSet<'query, &'query str>,
    fragments: Fragments<'document, 'query>,
) -> Option<(FoundBy<'document, 'query>, Mock)> {
    if let Some(operation_mock) = name.and_then(&mock_of) {
        return Some((FoundBy::OperationName, operation_mock));
    }

    let field = first_field(fragments, selection_set)?;

    Some((FoundBy::RootField(field), mock_of(field.name)?))
}

/// The answer a mock gives with its `data`, when it has one.
fn answer<'answer, 'query>(
    found_by: FoundBy<'answer, 'query>,
    data: Option<&'answer Value>,
    selection_set: &'answer SelectionSet<'query, &'query str>,
    fragments: Fragments<'answer, 'query>,
) -> Answer<'answer, 'query> {
    match found_by {
        FoundBy::OperationName => Answer::Operation(match data {
            Some(value @ Value::Object(_)) => Some(Selected { value, selection_set, fragments }),
            _ => None,
        }),
        FoundBy::RootField(field) => Answer::RootField(RootField { field, data, fragments }),
    }
}

/// The variables a request sent, by name, each as the JSON text it was written as.
type SentVariables<'request> = HashMap<Text<'request>, &'request RawValue>;

/// Gathers the values the template of an operation can refer to: the top-level fields of
/// the `variables` of the request, then the arguments of the root fields, which win when a
/// name is in both. The fields of an input object given as an argument, written in the
/// query or sent in a variable, are read as if each were an argument.
fn operation_variables<'document, 'query: 'document>(
    variables: Option<&'document RawValue>,
    selection_set: &'document SelectionSet<'query, &'query str>,
    fragments: Fragments<'document, 'query>,
) -> Variables<'document> {
    let sent = variables
        .and_then(|variables| json_fields(variables.get().as_bytes()))
        .unwrap_or_default();
    let mut values: Variables<'document> = sent
        .iter()
        .map(|(name, value)| (name.0.clone(), field_text(value)))
        .collect();

    // The walk never stops early, so there is nothing to read from what it returns.
    let _ = for_each_field::<Infallible>(fragments, selection_set, &mut |field| {
        for (name, argument) in &field.arguments {
            insert_argument(&mut values, &sent, name, argument);
        }

        ControlFlow::Continue(())
    });

    values
}

fn insert_argument<'document, 'query: 'document>(
    values: &mut Variables<'document>,
    sent: &SentVariables<'document>,
    name: &'query str,
    argument: &'document Argument<'query, &'query str>,
) {
    let Argument::Object(fields) = argument else {
        if let Some(text) = argument_text(sent, argument) {
            values.insert(Cow::Borrowed(name), text);
        }

        if let Argument::Variable(variable) = argument {
            insert_variable_fields(values, sent, variable);
        }

        return;
    };

    for (field, value) in fields {
        if let Some(text) = argument_text(sent, value) {
            values.insert(Cow::Borrowed(*field), text);
        }
    }
}

/// Reads the fields of an input object sent in a variable as an object written in the query
/// is read: each top-level field as an argument of its own. A variable that holds anything
/// else, or that the request did not send, adds nothing.
fn insert_variable_fields<'document>(
    values: &mut Variables<'document>,
    sent: &SentVariables<'document>,
    variable: &str,
) {
    // The text of a raw value starts at the value, so the first byte tells an object apart
    // without parsing anything.
    let Some(object) = sent.get(variable).filter(|value| value.get().starts_with('{')) else {
        return;
    };
    let Some(fields) = json_fields(object.get().as_bytes()) else {
        return;
    };

    for (field, value) in fields {
        values.insert(field.0, field_text(value));
    }
}

/// The text an argument fills a placeholder with: a string as it is, a list or an object
/// as JSON, anything else as it is written. An argument that names a variable has the
/// value of the variable, and none when the request did not send it.
fn argument_text<'document, 'query: 'document>(
    sent: &SentVariables<'document>,
    argument: &'document Argument<'query, &'query str>,
) -> Option<Cow<'document, str>> {
    let text = match argument {
        Argument::Variable(variable) => field_text(sent.get(*variable)?),
        Argument::Int(number) => Cow::Owned(number.as_i64()?.to_string()),
        Argument::Float(number) => Cow::Owned(number.to_string()),
        Argument::Boolean(true) => Cow::Borrowed("true"),
        Argument::Boolean(false) => Cow::Borrowed("false"),
        Argument::Null => Cow::Borrowed("null"),
        Argument::Enum(name) => Cow::Borrowed(*name),
        Argument::String(text) => Cow::Borrowed(text.as_str()),
        Argument::List(_) | Argument::Object(_) => {
            let mut json = String::new();
            push_json(&mut json, sent, argument);

            Cow::Owned(json)
        }
    };

    Some(text)
}

/// Writes an argument as JSON. A variable the request did not send is written as `null`,
/// and an enum value as a string.
fn push_json<'query>(json: &mut String, sent: &SentVariables<'_>, argument: &Argument<'query, &'query str>) {
    match argument {
        Argument::Variable(variable) => json.push_str(sent.get(*variable).map_or("null", |value| value.get())),
        Argument::Int(number) => push_display(json, number.as_i64().unwrap_or_default()),
        Argument::Float(number) if number.is_finite() => push_display(json, number),
        Argument::Float(_) | Argument::Null => json.push_str("null"),
        Argument::Boolean(flag) => push_display(json, flag),
        Argument::Enum(name) => push_json_string(json, name),
        Argument::String(text) => push_json_string(json, text),
        Argument::List(items) => {
            json.push('[');

            for (index, item) in items.iter().enumerate() {
                push_separator(json, index);
                push_json(json, sent, item);
            }

            json.push(']');
        }
        Argument::Object(fields) => {
            json.push('{');

            for (index, (name, value)) in fields.iter().enumerate() {
                push_separator(json, index);
                push_json_string(json, name);
                json.push(':');
                push_json(json, sent, value);
            }

            json.push('}');
        }
    }
}

fn push_separator(json: &mut String, index: usize) {
    if index > 0 {
        json.push(',');
    }
}

fn push_display(json: &mut String, value: impl fmt::Display) {
    // Writing to a `String` cannot fail.
    let _ = write!(json, "{value}");
}

fn push_json_string(json: &mut String, text: &str) {
    // Serializing text cannot fail.
    json.push_str(&serde_json::to_string(text).unwrap_or_default());
}

/// The body of an answer: `{ "data": ... }`.
enum Answer<'answer, 'query> {

    /// The mock was found by the operation name, so its data is what the root fields
    /// select from. A mock with no data to select from answers an empty object.
    Operation(Option<Selected<'answer, 'query>>),
    /// The mock was found by a root field, so its data is the value of that field.
    RootField(RootField<'answer, 'query>),
}

impl Serialize for Answer<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut answer = serializer.serialize_map(Some(1))?;

        match self {
            Answer::Operation(Some(data)) => answer.serialize_entry("data", data)?,
            Answer::Operation(None) => answer.serialize_entry("data", &Map::new())?,
            Answer::RootField(root_field) => answer.serialize_entry("data", root_field)?,
        }

        answer.end()
    }
}

/// A root field and the mock data that answers it: `{ "<alias or name>": ... }`, with
/// `null` when the mock has no data.
struct RootField<'answer, 'query> {
    field: &'answer Field<'query, &'query str>,
    data: Option<&'answer Value>,
    fragments: Fragments<'answer, 'query>,
}

impl Serialize for RootField<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_map(Some(1))?;
        let key = response_key(self.field);
        let selection_set = &self.field.selection_set;

        match self.data {
            Some(value) if selection_set.items.is_empty() => object.serialize_entry(key, value)?,
            Some(value) => object.serialize_entry(key, &Selected { value, selection_set, fragments: self.fragments })?,
            None => object.serialize_entry(key, &Value::Null)?,
        }

        object.end()
    }
}

/// A value of the mock document seen through a selection: only the fields the selection
/// asks for are written, following nested selections into objects and into every element
/// of a list. A field is written under its alias when it has one.
struct Selected<'answer, 'query> {
    value: &'answer Value,
    selection_set: &'answer SelectionSet<'query, &'query str>,
    fragments: Fragments<'answer, 'query>,
}

impl Serialize for Selected<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.value {
            Value::Object(fields) => {
                let mut object = serializer.serialize_map(None)?;
                self.write_fields(&mut object, fields, &self.selection_set.items, 0, None)?;

                object.end()
            }
            Value::Array(items) => serializer.collect_seq(items
                .iter()
                .map(|value| Selected { value, selection_set: self.selection_set, fragments: self.fragments })),
            scalar => scalar.serialize(serializer),
        }
    }
}

impl<'answer, 'query> Selected<'answer, 'query> {

    /// Writes the fields that `selections` asks for and `fields` has, entering fragments as
    /// if their fields were written in place. `after` is what the selection goes on to ask
    /// for once a fragment ends, and `depth` is how many spreads deep the fragment is.
    fn write_fields<M: SerializeMap>(
        &self,
        object: &mut M,
        fields: &'answer Map<String, Value>,
        selections: &'answer [Selection<'query, &'query str>],
        depth: usize,
        after: Option<&Remaining<'_, 'answer, 'query>>,
    ) -> Result<(), M::Error> {
        for (index, selection) in selections.iter().enumerate() {
            let rest = &selections[index + 1..];

            let Selection::Field(field) = selection else {
                self.write_fragment(object, fields, selection, Remaining { selections: rest, depth, after })?;
                continue;
            };
            let Some(value) = fields.get(field.name) else {
                continue;
            };
            let key = response_key(field);

            // A key asked for twice is written once, as its last selection.
            if asks_for(self.fragments, rest, depth, key) || after.is_some_and(|after| after.asks_for(self.fragments, key)) {
                continue;
            }

            if field.selection_set.items.is_empty() {
                object.serialize_entry(key, value)?;
            } else {
                let selected = Selected { value, selection_set: &field.selection_set, fragments: self.fragments };
                object.serialize_entry(key, &selected)?;
            }
        }

        Ok(())
    }

    /// `write_fields` for the fields of a fragment. It is a function of its own so that the
    /// loop over plain fields above, which is all a query without fragments needs, stays
    /// small.
    #[inline(never)]
    fn write_fragment<M: SerializeMap>(
        &self,
        object: &mut M,
        fields: &'answer Map<String, Value>,
        selection: &'answer Selection<'query, &'query str>,
        after: Remaining<'_, 'answer, 'query>,
    ) -> Result<(), M::Error> {
        let depth = after.depth;

        match selection {
            Selection::Field(_) => Ok(()),
            Selection::InlineFragment(inline) => {
                self.write_fields(object, fields, &inline.selection_set.items, depth, Some(&after))
            }
            Selection::FragmentSpread(spread) => match self.fragments.spread(spread.fragment_name, depth) {
                Some(fragment) => self.write_fields(object, fields, &fragment.selection_set.items, depth + 1, Some(&after)),
                // What is written from here on is thrown away, so the writing stops.
                None if self.fragments.are_spent() => Err(M::Error::custom(InvalidGraphQLRequest)),
                None => Ok(()),
            },
        }
    }
}

/// What a selection still asks for after the field being written: the rest of the fragment
/// the field is in, then the rest of whatever spread that fragment. The chain lives on the
/// stack, and outside a fragment it is one slice.
struct Remaining<'chain, 'answer, 'query> {
    selections: &'answer [Selection<'query, &'query str>],
    depth: usize,
    after: Option<&'chain Remaining<'chain, 'answer, 'query>>,
}

impl<'answer, 'query> Remaining<'_, 'answer, 'query> {

    fn asks_for(&self, fragments: Fragments<'answer, 'query>, key: &str) -> bool {
        let mut remaining = Some(self);

        while let Some(current) = remaining {
            if asks_for(fragments, current.selections, current.depth, key) {
                return true;
            }

            remaining = current.after;
        }

        false
    }
}

/// Whether a selection that is already `depth` spreads deep has a field written under `key`.
fn asks_for<'query>(
    fragments: Fragments<'_, 'query>,
    selections: &[Selection<'query, &'query str>],
    depth: usize,
    key: &str,
) -> bool {
    selections
        .iter()
        .any(|selection| match selection {
            Selection::Field(field) => response_key(field) == key,
            fragment => fragment_asks_for(fragments, fragment, depth, key),
        })
}

/// `asks_for` for the fields of a fragment. It is a function of its own so that the scan of
/// plain fields above, which is all a query without fragments needs, can be inlined.
#[inline(never)]
fn fragment_asks_for<'query>(
    fragments: Fragments<'_, 'query>,
    selection: &Selection<'query, &'query str>,
    depth: usize,
    key: &str,
) -> bool {
    match selection {
        Selection::Field(_) => false,
        Selection::InlineFragment(inline) => asks_for(fragments, &inline.selection_set.items, depth, key),
        Selection::FragmentSpread(spread) => fragments
            .spread(spread.fragment_name, depth)
            .is_some_and(|fragment| asks_for(fragments, &fragment.selection_set.items, depth + 1, key)),
    }
}

/// The key a field has in the answer: its alias, or its name when it has none.
fn response_key<'query>(field: &Field<'query, &'query str>) -> &'query str {
    field.alias.unwrap_or(field.name)
}

/// How many steps a request may spend following its fragment spreads. A step is a
/// definition looked at to find the fragment a spread names, or a selection of a fragment
/// that is entered. Every spread followed is counted, whether to write its fields, to find
/// the root fields and their arguments, or to check that a key is not asked for again
/// further on.
///
/// Fragments are the one part of a query whose work grows faster than its text. A dozen
/// fragments that each spread the next one four times fit in a few hundred bytes and expand
/// to sixteen million fields, and the depth limit does not stop that: it stops a cycle, not
/// a fan-out. With this limit the work done through spreads is bounded however the
/// fragments are arranged, at a few milliseconds in the worst case. A query that a client
/// really sends spends a few dozen steps for each object it is answered with.
const FRAGMENT_STEP_LIMIT: usize = 1_000_000;

/// The definitions of a document, where a selection looks up the fragments it spreads.
#[derive(Clone, Copy)]
struct Fragments<'document, 'query> {
    definitions: &'document [Definition<'query, &'query str>],
    /// How many spreads deep a selection is followed. No chain of distinct fragments is
    /// longer than their number, so this is what stops a fragment that refers to itself.
    depth_limit: usize,
    /// The steps the request has spent so far, counted against `FRAGMENT_STEP_LIMIT`.
    steps: &'document Cell<usize>,
}

impl<'document, 'query> Fragments<'document, 'query> {

    fn of(definitions: &'document [Definition<'query, &'query str>], steps: &'document Cell<usize>) -> Self {
        let depth_limit = definitions
            .iter()
            .filter(|definition| matches!(definition, Definition::Fragment(_)))
            .count();

        Self { definitions, depth_limit, steps }
    }

    /// The fragment a spread at `depth` names, or nothing when the document does not define
    /// it, the spread is past the depth limit or the request has spent its steps.
    fn spread(&self, name: &str, depth: usize) -> Option<&'document FragmentDefinition<'query, &'query str>> {
        if depth == self.depth_limit || self.are_spent() {
            return None;
        }

        let found = self.definitions
            .iter()
            .enumerate()
            .find_map(|(position, definition)| match definition {
                Definition::Fragment(fragment) if fragment.name == name => Some((position, fragment)),
                _ => None,
            });
        let cost = match found {
            Some((position, fragment)) => position + 1 + fragment.selection_set.items.len(),
            None => self.definitions.len(),
        };
        self.steps.set(self.steps.get() + cost);

        found
            .map(|(_, fragment)| fragment)
            .filter(|_| !self.are_spent())
    }

    /// Whether the request has spent more steps than it may. From then on no spread is
    /// followed, and the request is refused whatever was written or found meanwhile.
    fn are_spent(&self) -> bool {
        self.steps.get() > FRAGMENT_STEP_LIMIT
    }

    fn refuse_if_spent(&self) -> Result<(), InvalidGraphQLRequest> {
        if self.are_spent() {
            return Err(InvalidGraphQLRequest);
        }

        Ok(())
    }
}

/// Visits the fields of a selection in the order they are asked for, entering inline
/// fragments and fragment spreads as if their fields were written in place. Type conditions
/// are not checked, and a spread of a fragment the document does not define is skipped.
///
/// The walk stops at the first `Break` and returns it.
fn for_each_field<'document, 'query, Stop>(
    fragments: Fragments<'document, 'query>,
    selection_set: &'document SelectionSet<'query, &'query str>,
    visit: &mut impl FnMut(&'document Field<'query, &'query str>) -> ControlFlow<Stop>,
) -> ControlFlow<Stop> {
    walk_fields(fragments, &selection_set.items, 0, visit)
}

/// `for_each_field` over part of a selection that is already `depth` spreads deep.
fn walk_fields<'document, 'query, Stop>(
    fragments: Fragments<'document, 'query>,
    selections: &'document [Selection<'query, &'query str>],
    depth: usize,
    visit: &mut impl FnMut(&'document Field<'query, &'query str>) -> ControlFlow<Stop>,
) -> ControlFlow<Stop> {
    for selection in selections {
        match selection {
            Selection::Field(field) => visit(field)?,
            Selection::InlineFragment(inline) => walk_fields(fragments, &inline.selection_set.items, depth, visit)?,
            Selection::FragmentSpread(spread) => {
                if let Some(fragment) = fragments.spread(spread.fragment_name, depth) {
                    walk_fields(fragments, &fragment.selection_set.items, depth + 1, visit)?;
                }
            }
        }
    }

    ControlFlow::Continue(())
}

fn first_field<'document, 'query>(
    fragments: Fragments<'document, 'query>,
    selection_set: &'document SelectionSet<'query, &'query str>,
) -> Option<&'document Field<'query, &'query str>> {
    for_each_field(fragments, selection_set, &mut ControlFlow::Break).break_value()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::models::OperationTemplates;

    fn answer(query: &str, mock: &Value) -> String {
        let request = json!({ "query": query }).to_string();
        let answer = process_graphql(&request, &GraphQlMock::Static(mock.clone()))
            .expect("the request is a query or a mutation")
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

    fn selected_name(query: &str, operation_name: Option<&str>) -> Result<Option<String>, InvalidGraphQLRequest> {
        let document = parse_query::<&str>(query).expect("the query parses");

        select_operation(&document.definitions, operation_name)
            .map(|operation| name_of(operation).map(str::to_string))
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

    #[test]
    fn alias_is_the_key_of_the_field_in_the_answer() {
        let answer = answer("query getUser { identifier: id home: address { code: zip } }", &user_mock());

        assert_eq!(answer, r#"{"data":{"identifier":"1","home":{"code":"12345"}}}"#);
    }

    #[test]
    fn field_asked_for_under_two_aliases_is_written_twice() {
        let answer = answer("query getUser { first: id second: id }", &user_mock());

        assert_eq!(answer, r#"{"data":{"first":"1","second":"1"}}"#);
    }

    #[test]
    fn alias_that_repeats_a_key_keeps_the_last_selection() {
        let answer = answer("query getUser { id name id: name }", &user_mock());

        assert_eq!(answer, r#"{"data":{"name":"John","id":"John"}}"#);
    }

    #[test]
    fn fragments_are_written_where_they_are_spread() {
        let query = "query getUser { name ...Place ... on User { id } } fragment Place on User { address { ...Zip } } fragment Zip on Address { zip }";

        assert_eq!(answer(query, &user_mock()), r#"{"data":{"name":"John","address":{"zip":"12345"},"id":"1"}}"#);
    }

    #[test]
    fn key_asked_for_in_a_fragment_and_directly_keeps_the_last_selection() {
        let query = "query getUser { ...Identity name id } fragment Identity on User { id name }";

        assert_eq!(answer(query, &user_mock()), r#"{"data":{"name":"John","id":"1"}}"#);
    }

    #[test]
    fn fragment_that_refers_to_itself_is_answered() {
        let direct = "query getUser { ...Loop } fragment Loop on User { id ...Loop }";
        let through_another = "query getUser { ...Ping } fragment Ping on User { id ...Pong } fragment Pong on User { name ...Ping }";

        assert_eq!(answer(direct, &user_mock()), r#"{"data":{"id":"1"}}"#);
        assert_eq!(answer(through_another, &user_mock()), r#"{"data":{"id":"1","name":"John"}}"#);
    }

    /// `count` fragments where each one spreads the next `spreads` times and the last one
    /// asks for `last`, under a query that spreads the first.
    fn fan_out(count: usize, spreads: usize, last: &str) -> String {
        let mut query = String::from("query getUser { ...F0 }");

        for index in 0..count {
            let body = if index + 1 == count { last.to_string() } else { format!("...F{} ", index + 1).repeat(spreads) };
            query.push_str(&format!(" fragment F{index} on User {{ {body} }}"));
        }

        query
    }

    fn outcome(query: &str, mock: &GraphQlMock) -> Result<Option<Vec<u8>>, MockError> {
        process_graphql(&json!({ "query": query }).to_string(), mock)
    }

    #[test]
    fn fragments_that_fan_out_are_refused_quickly() {
        let mock = GraphQlMock::Static(user_mock());
        let started = std::time::Instant::now();

        assert_eq!(outcome(&fan_out(12, 4, "id"), &mock), Err(MockError::InvalidGraphQLRequest));
        assert_eq!(outcome(&fan_out(12, 4, "nickname"), &mock), Err(MockError::InvalidGraphQLRequest));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn fan_out_met_while_looking_for_the_first_root_field_is_refused() {
        let mock = GraphQlMock::Static(json!({ "query": {} }));

        assert_eq!(outcome(&fan_out(12, 4, "...Missing"), &mock), Err(MockError::InvalidGraphQLRequest));
    }

    #[test]
    fn fan_out_met_while_checking_for_a_repeated_key_is_refused() {
        let mock = GraphQlMock::Static(user_mock());
        let query = fan_out(12, 4, "nickname").replace("query getUser {", "query getUser { id");

        assert_eq!(outcome(&query, &mock), Err(MockError::InvalidGraphQLRequest));
    }

    #[test]
    fn fan_out_met_while_gathering_the_arguments_is_refused() {
        let templates = OperationTemplates::parse(br#"{ "query": { "getUser": { "data": { "id": "{{id}}" } } } }"#)
            .expect("the document is a template");
        let mock = GraphQlMock::Templated(Box::new(templates));

        assert_eq!(outcome(&fan_out(12, 4, "user(id: 7)"), &mock), Err(MockError::InvalidGraphQLRequest));
        assert!(matches!(outcome(&fan_out(5, 4, "user(id: 7)"), &mock), Ok(Some(_))));
    }

    #[test]
    fn fragments_that_fan_out_within_the_limit_are_answered() {
        assert_eq!(answer(&fan_out(5, 4, "id"), &user_mock()), r#"{"data":{"id":"1"}}"#);
    }

    #[test]
    fn fragments_nested_and_reused_are_answered() {
        let query = "query getUser { ...Identity home: address { ...Zip ...City } address { ...Place } ...Identity } \
            fragment Identity on User { id ...Named } \
            fragment Named on User { name } \
            fragment Place on Address { ...City ...Zip } \
            fragment Zip on Address { zip } \
            fragment City on Address { city }";

        assert_eq!(
            answer(query, &user_mock()),
            r#"{"data":{"home":{"zip":"12345","city":"Anytown"},"address":{"city":"Anytown","zip":"12345"},"id":"1","name":"John"}}"#,
        );
    }

    #[test]
    fn fragments_spread_in_every_element_of_a_long_list_are_answered() {
        let users: Vec<Value> = (0..1000)
            .map(|index| json!({ "id": index.to_string(), "name": "John", "address": { "zip": "12345", "city": "Anytown" } }))
            .collect();
        let mock = json!({ "query": { "getUsers": { "data": { "users": users } } } });
        let query = "query getUsers { users { ...Identity address { ...Place } } } \
            fragment Identity on User { id name } \
            fragment Place on Address { zip city }";
        let answer: Value = serde_json::from_str(&answer(query, &mock)).expect("the answer is JSON");
        let last = json!({ "id": "999", "name": "John", "address": { "zip": "12345", "city": "Anytown" } });

        assert_eq!(answer["data"]["users"].as_array().map(Vec::len), Some(1000));
        assert_eq!(answer["data"]["users"][999], last);
    }

    #[test]
    fn fragment_the_document_does_not_define_is_skipped() {
        let answer = answer("query getUser { id ...Missing }", &user_mock());

        assert_eq!(answer, r#"{"data":{"id":"1"}}"#);
    }

    #[test]
    fn operation_is_selected_by_name_or_for_being_the_only_one() {
        let two = "query first { id } mutation second { id }";

        assert_eq!(selected_name(two, Some("second")), Ok(Some("second".to_string())));
        assert_eq!(selected_name("query only { id }", None), Ok(Some("only".to_string())));
        assert_eq!(selected_name("{ id } fragment Unused on User { id }", None), Ok(None));
    }

    #[test]
    fn operation_that_cannot_be_told_apart_is_an_error() {
        let two = "query first { id } mutation second { id }";

        assert_eq!(selected_name(two, None), Err(InvalidGraphQLRequest));
        assert_eq!(selected_name(two, Some("third")), Err(InvalidGraphQLRequest));
        assert_eq!(selected_name("fragment Alone on User { id }", None), Err(InvalidGraphQLRequest));
    }

    #[test]
    fn operation_without_a_mock_of_its_own_is_answered_under_its_first_root_field() {
        let anonymous = answer("{ person: getUser { id address { city } } }", &user_mock());
        let unknown_name = answer("query Profile { ...Root } fragment Root on Query { getUser { name } }", &user_mock());

        assert_eq!(anonymous, r#"{"data":{"person":{"id":"1","address":{"city":"Anytown"}}}}"#);
        assert_eq!(unknown_name, r#"{"data":{"getUser":{"name":"John"}}}"#);
    }

    #[test]
    fn root_field_answers_the_data_of_its_mock_whatever_its_shape() {
        let mock = json!({ "query": {
            "getUsers": { "data": [{ "id": "1", "name": "John" }, { "id": "2", "name": "Jane" }] },
            "version": { "data": "1.4" },
            "getNothing": {},
        } });

        assert_eq!(answer("{ getUsers { id } }", &mock), r#"{"data":{"getUsers":[{"id":"1"},{"id":"2"}]}}"#);
        assert_eq!(answer("{ version }", &mock), r#"{"data":{"version":"1.4"}}"#);
        assert_eq!(answer("{ getNothing { id } }", &mock), r#"{"data":{"getNothing":null}}"#);
    }
}
