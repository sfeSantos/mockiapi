use serde_json::{json, Value};
use mockiapi::handlers::graphql::process_graphql;
use mockiapi::models::{GraphQlMock, MockError, OperationTemplates};

fn mock_json_data() -> GraphQlMock {
    parse(r#"
        {
          "query": {
            "getUser": {
              "data": {
                "id": "123",
                "name": "John Doe",
                "email": "john@example.com",
                "age": 30,
                "address": {
                  "street": "123 Main St",
                  "city": "Anytown",
                  "state": "CA",
                  "zip": "12345"
                }
              }
            },
            "getUsers": {
              "data": [
                {
                  "id": "123",
                  "name": "John Doe",
                  "email": "john@example.com"
                },
                {
                  "id": "456",
                  "name": "Jane Smith",
                  "email": "jane@example.com"
                }
              ]
            }
          },
          "mutation": {
            "createUser": {
              "data": {
                "success": true,
                "user": {
                  "id": "789",
                  "name": "New User",
                  "email": "new@example.com"
                }
              }
            },
            "updateUser": {
              "data": {
                "success": true,
                "user": {
                  "id": "123",
                  "name": "Updated Name",
                  "email": "john@example.com"
                }
              }
            },
            "deleteUser": {
              "data": {
                "success": true,
                "id": "123"
              }
            }
          }
        }
    "#)
}

fn parse(json: &str) -> GraphQlMock {
    GraphQlMock::Static(serde_json::from_str(json).unwrap())
}

/// A mock document registered with dynamic variables on.
fn templated(document: &str) -> GraphQlMock {
    GraphQlMock::Templated(Box::new(OperationTemplates::parse(document.as_bytes()).unwrap()))
}

/// A request for `query` that sends `variables` with it.
fn request_with(query: &str, variables: Value) -> String {
    json!({ "query": query, "variables": variables }).to_string()
}

/// The answer to a request the mock document has an operation for, read back as JSON.
fn answered(request: &str, mock: &GraphQlMock) -> Value {
    let answer = process_graphql(request, mock).unwrap().unwrap();

    serde_json::from_slice(&answer).unwrap()
}

#[test]
fn test_valid_query() {
    let request = r#"{ "query": "query getUser { id name email }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json["data"]["id"], "123");
    assert_eq!(json["data"]["name"], "John Doe");
    assert_eq!(json["data"]["email"], "john@example.com");
}

#[test]
fn test_valid_mutation() {
    let request = r#"{ "query": "mutation createUser { success user { id name  email } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json["data"]["user"]["id"], "789");
    assert_eq!(json["data"]["user"]["name"], "New User");
    assert_eq!(json["data"]["user"]["email"], "new@example.com");
}

#[test]
fn test_nonexistent_query() {
    let request = r#"{ "query": "query nonExistent { id }" }"#;
    let result = process_graphql(request, &mock_json_data()).unwrap();
    assert!(result.is_none());
}

#[test]
fn test_invalid_json_request() {
    let bad_json = r#"this is not json"#;
    let result = process_graphql(bad_json, &mock_json_data());
    assert!(result.is_err());
}

#[test]
fn test_query_that_does_not_parse() {
    let request = r#"{ "query": "query getUser { id " }"#;
    let result = process_graphql(request, &mock_json_data());
    assert!(result.is_err());
}

#[test]
fn test_partial_fields() {
    let request = r#"{ "query": "query getUser { name }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json.as_object().unwrap().len(), 1);
    assert_eq!(json["data"]["name"], "John Doe");
}

#[test]
fn test_nested_fields() {
    let nested_data = r#"
        {
          "query": {
            "getUser": {
                "data": {
                  "id": "1",
                  "profile": {
                    "bio": "Hello",
                    "avatar": "url"
                }
                }
            }
          }
        }
        "#;
    let request = r#"{ "query": "query getUser { profile { bio } }" }"#;
    let json = answered(request, &parse(nested_data));
    assert_eq!(json, serde_json::json!({ "data": { "profile": { "bio": "Hello" } } }));
}

#[test]
fn test_nested_fields_inside_a_list() {
    let list_data = r#"
        {
          "query": {
            "listUsers": {
              "data": {
                "users": [
                  { "id": "1", "name": "Alice", "email": "alice@example.com" },
                  { "id": "2", "name": "Bob", "email": "bob@example.com" }
                ]
              }
            }
          }
        }
        "#;
    let request = r#"{ "query": "query listUsers { users { id name } }" }"#;
    let json = answered(request, &parse(list_data));
    assert_eq!(
        json,
        serde_json::json!({ "data": { "users": [{ "id": "1", "name": "Alice" }, { "id": "2", "name": "Bob" }] } })
    );
}

#[test]
fn test_anonymous_query_with_no_mock_for_its_root_field_is_not_found() {
    let request = r#"{ "query": "{ id name }" }"#;
    let result = process_graphql(request, &mock_json_data()).unwrap();
    assert!(result.is_none());
}

#[test]
fn test_alias_is_the_key_in_the_answer() {
    let request = r#"{ "query": "query getUser { identifier: id }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "identifier": "123" } }));
}

#[test]
fn test_named_fragment() {
    let request = r#"{ "query": "query getUser { ...UserFields } fragment UserFields on User { id name }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "id": "123", "name": "John Doe" } }));
}

#[test]
fn test_inline_fragment() {
    let request = r#"{ "query": "query getUser { ... on User { id } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "id": "123" } }));
}

#[test]
fn test_fragment_that_names_another_fragment() {
    let request = r#"{ "query": "query getUser { ...UserFields } fragment UserFields on User { id address { ...Place } } fragment Place on Address { city zip }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(
        json,
        serde_json::json!({ "data": { "id": "123", "address": { "city": "Anytown", "zip": "12345" } } })
    );
}

#[test]
fn test_fragment_that_refers_to_itself_returns() {
    let request = r#"{ "query": "query getUser { ...UserFields } fragment UserFields on User { id ...UserFields }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "id": "123" } }));
}

#[test]
fn test_key_in_a_fragment_and_in_a_direct_field_keeps_the_last() {
    let request = r#"{ "query": "query getUser { ...Place address { zip } } fragment Place on User { address { city } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "address": { "zip": "12345" } } }));
}

#[test]
fn test_operation_name_picks_the_operation() {
    let request = r#"{
        "query": "query getUser { id } mutation deleteUser { success id }",
        "operationName": "deleteUser"
    }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "success": true, "id": "123" } }));
}

#[test]
fn test_two_operations_with_no_operation_name_are_rejected() {
    let request = r#"{ "query": "query getUser { id } mutation deleteUser { success id }" }"#;
    let result = process_graphql(request, &mock_json_data());
    assert!(result.is_err());
}

#[test]
fn test_unknown_operation_name_is_rejected() {
    let request = r#"{ "query": "query getUser { id }", "operationName": "getUsers" }"#;
    let result = process_graphql(request, &mock_json_data());
    assert!(result.is_err());
}

#[test]
fn test_null_operation_name_answers_the_only_operation() {
    let request = r#"{ "query": "query getUser { id }", "operationName": null }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "id": "123" } }));
}

#[test]
fn test_anonymous_mutation_is_answered_under_its_root_field() {
    let request = r#"{ "query": "mutation { createUser { success user { id } } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(
        json,
        serde_json::json!({ "data": { "createUser": { "success": true, "user": { "id": "789" } } } })
    );
}

#[test]
fn test_shorthand_query_is_answered_under_its_root_field() {
    let request = r#"{ "query": "{ getUser { id } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "getUser": { "id": "123" } } }));
}

#[test]
fn test_root_field_alias_is_the_key_in_the_answer() {
    let request = r#"{ "query": "{ people: getUsers { name } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(
        json,
        serde_json::json!({ "data": { "people": [{ "name": "John Doe" }, { "name": "Jane Smith" }] } })
    );
}

#[test]
fn test_named_operation_not_in_the_file_falls_back_to_its_root_field() {
    let request = r#"{ "query": "query UserProfile { getUser { name } }" }"#;
    let json = answered(request, &mock_json_data());
    assert_eq!(json, serde_json::json!({ "data": { "getUser": { "name": "John Doe" } } }));
}

#[test]
fn test_operation_name_in_the_file_wins_over_the_root_field() {
    let mock = parse(r#"{ "query": {
        "getUser": { "data": { "id": "123", "getUsers": "by operation name" } },
        "getUsers": { "data": "by root field" }
    } }"#);
    let request = r#"{ "query": "query getUser { getUsers }" }"#;
    let json = answered(request, &mock);
    assert_eq!(json, serde_json::json!({ "data": { "getUsers": "by operation name" } }));
}

#[test]
fn test_subscription_is_rejected() {
    let request = r#"{ "query": "subscription getUser { id }" }"#;
    let result = process_graphql(request, &mock_json_data());
    assert!(result.is_err());
}

/// Mocks found by their root field, with a number, a string and a field with no placeholder.
const USER_TEMPLATES: &str = r#"{
    "query": {
        "user": { "data": { "id": {{id}}, "name": "{{name}}", "email": "john@example.com" } },
        "greeting": { "data": { "text": "Hello, {{name}}!" } },
        "now": { "data": { "at": "{{timestamp}}" } },
        "getNothing": {}
    },
    "mutation": {
        "createUser": { "data": { "name": "{{name}}", "email": "{{email}}" } }
    }
}"#;

#[test]
fn test_placeholders_are_filled_from_the_variables_of_the_request() {
    let request = request_with("{ user { id name } }", json!({ "id": 7, "name": "Ana" }));
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "user": { "id": 7, "name": "Ana" } } }));
}

#[test]
fn test_placeholders_are_filled_from_inline_arguments() {
    let request = r#"{ "query": "{ user(id: 7, name: \"Ana\") { id name } }" }"#;
    let json = answered(request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "user": { "id": 7, "name": "Ana" } } }));
}

#[test]
fn test_argument_that_names_a_variable_takes_its_value_under_the_argument_name() {
    let request = request_with(
        "query ($userId: Int, $who: String) { user(id: $userId, name: $who) { id name } }",
        json!({ "userId": 7, "who": "Ana" }),
    );
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "user": { "id": 7, "name": "Ana" } } }));
}

#[test]
fn test_fields_of_an_input_object_are_read_as_arguments() {
    let request = request_with(
        "mutation ($email: String) { createUser(input: { name: \"Ana\", email: $email }) { name email } }",
        json!({ "email": "ana@example.com" }),
    );
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "createUser": { "name": "Ana", "email": "ana@example.com" } } }));
}

#[test]
fn test_fields_of_an_input_object_sent_in_a_variable_are_read_as_arguments() {
    let request = request_with(
        "mutation ($input: UserInput!) { createUser(input: $input) { name email } }",
        json!({ "input": { "name": "Ana", "email": "ana@example.com" } }),
    );
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "createUser": { "name": "Ana", "email": "ana@example.com" } } }));
}

#[test]
fn test_input_object_sent_in_a_variable_still_fills_the_name_of_its_argument() {
    let templates = r#"{ "mutation": { "createUser": { "data": { "sent": {{input}}, "name": "{{name}}" } } } }"#;
    let request = request_with(
        "mutation ($user: UserInput!) { createUser(input: $user) { sent name } }",
        json!({ "user": { "name": "Ana", "tags": ["a"] } }),
    );
    let json = answered(&request, &templated(templates));
    assert_eq!(json, json!({ "data": { "createUser": { "sent": { "name": "Ana", "tags": ["a"] }, "name": "Ana" } } }));
}

#[test]
fn test_field_of_an_input_object_sent_in_a_variable_wins_over_a_variable_of_the_same_name() {
    let request = request_with(
        "mutation ($input: UserInput!) { createUser(input: $input) { name email } }",
        json!({ "name": "Bia", "email": "bia@example.com", "input": { "name": "Ana" } }),
    );
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "createUser": { "name": "Ana", "email": "bia@example.com" } } }));
}

#[test]
fn test_only_the_top_level_of_an_input_object_sent_in_a_variable_is_read() {
    let templates = r#"{ "mutation": { "createUser": { "data": { "address": {{address}}, "city": "{{city}}" } } } }"#;
    let request = request_with(
        "mutation ($input: UserInput!) { createUser(input: $input) { address city } }",
        json!({ "input": { "address": { "city": "Anytown" } } }),
    );
    let json = answered(&request, &templated(templates));
    assert_eq!(json, json!({ "data": { "createUser": { "address": { "city": "Anytown" }, "city": "{{city}}" } } }));
}

#[test]
fn test_variable_that_does_not_hold_an_object_fills_only_the_name_of_its_argument() {
    let templates = r#"{ "query": { "user": { "data": { "value": {{value}}, "name": "{{name}}" } } } }"#;

    for value in [json!(7), json!([{ "name": "Ana" }]), json!(null)] {
        let request = request_with("query ($sent: Json) { user(value: $sent) { value name } }", json!({ "sent": value }));
        let json = answered(&request, &templated(templates));

        assert_eq!(json, json!({ "data": { "user": { "value": value, "name": "{{name}}" } } }));
    }
}

#[test]
fn test_argument_wins_over_a_variable_of_the_same_name() {
    let request = request_with("{ user(id: 8, name: \"Bia\") { id name } }", json!({ "id": 7, "name": "Ana" }));
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "user": { "id": 8, "name": "Bia" } } }));
}

#[test]
fn test_arguments_that_swap_two_variables_read_what_the_request_sent() {
    let request = request_with(
        "query ($id: String, $name: Int) { user(id: $name, name: $id) { id name } }",
        json!({ "id": "Ana", "name": 7 }),
    );
    let json = answered(&request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "user": { "id": 7, "name": "Ana" } } }));
}

#[test]
fn test_unquoted_placeholder_gives_a_number() {
    let request = r#"{ "query": "{ user(id: 7) { id } }" }"#;
    let json = answered(request, &templated(USER_TEMPLATES));
    assert!(json["data"]["user"]["id"].is_number());
    assert_eq!(json["data"]["user"]["id"], 7);
}

#[test]
fn test_placeholder_inside_a_string_with_no_value_stays_as_it_is() {
    let unnamed = r#"{ "query": "{ greeting { text } }" }"#;
    let variable_not_sent = r#"{ "query": "query ($who: String) { greeting(name: $who) { text } }" }"#;
    let expected = json!({ "data": { "greeting": { "text": "Hello, {{name}}!" } } });
    assert_eq!(answered(unnamed, &templated(USER_TEMPLATES)), expected);
    assert_eq!(answered(variable_not_sent, &templated(USER_TEMPLATES)), expected);
}

#[test]
fn test_template_that_is_not_json_once_filled_is_an_error() {
    let requests = [
        // No value for the unquoted `{{id}}`.
        r#"{ "query": "{ user { id } }" }"#,
        // Text where a JSON value goes.
        r#"{ "query": "{ user(id: \"abc\") { id } }" }"#,
        // A quote, which is not escaped, ends the string it is written into.
        r#"{ "query": "{ user(id: 7, name: \"A\\\"na\") { id } }" }"#,
    ];

    for request in requests {
        let result = process_graphql(request, &templated(USER_TEMPLATES));
        assert_eq!(result, Err(MockError::InvalidMockTemplate), "{request}");
    }
}

#[test]
fn test_timestamp_is_filled_as_in_a_rest_mock() {
    let request = r#"{ "query": "{ now { at } }" }"#;
    let json = answered(request, &templated(USER_TEMPLATES));
    let at = json["data"]["now"]["at"].as_str().unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
}

#[test]
fn test_selection_applies_to_the_filled_data() {
    let request = r#"{ "query": "{ person: user(id: 7, name: \"Ana\") { name } }" }"#;
    let answer = process_graphql(request, &templated(USER_TEMPLATES)).unwrap().unwrap();
    assert_eq!(String::from_utf8(answer).unwrap(), r#"{"data":{"person":{"name":"Ana"}}}"#);
}

#[test]
fn test_mutation_answers_the_name_it_was_sent() {
    let by_operation_name = templated(
        r#"{ "mutation": { "createUser": { "data": { "createUser": { "id": "789", "name": "{{name}}" } } } } }"#,
    );
    let by_root_field = templated(r#"{ "mutation": { "createUser": { "data": { "id": "789", "name": "{{name}}" } } } }"#);
    let with_a_variable = request_with(
        "mutation createUser($name: String!) { createUser(name: $name) { name } }",
        json!({ "name": "Ana" }),
    );
    let inline = r#"{ "query": "mutation createUser { createUser(name: \"Ana\") { name } }" }"#;
    let with_no_name = r#"{ "query": "mutation { createUser(name: \"Ana\") { name } }" }"#;
    let expected = json!({ "data": { "createUser": { "name": "Ana" } } });
    assert_eq!(answered(&with_a_variable, &by_operation_name), expected);
    assert_eq!(answered(inline, &by_operation_name), expected);
    assert_eq!(answered(with_no_name, &by_root_field), expected);
}

#[test]
fn test_argument_of_every_kind_is_written_into_the_template() {
    let mock = templated(r#"{ "query": { "search": { "data": {
        "tags": {{tags}}, "active": {{active}}, "role": "{{role}}", "nested": {{nested}},
        "nothing": {{nothing}}, "price": {{price}}, "page": {{page}}
    } } } }"#);
    let request = request_with(
        "query ($second: String, $paging: Paging) { search(\
            tags: [\"a\", $second, $missing], active: true, role: ADMIN, \
            filter: { nested: { deep: [1, RED], text: \"q\" } }, nothing: null, price: 1.5, page: $paging\
        ) { tags active role nested nothing price page } }",
        json!({ "second": "b", "paging": { "size": 10 } }),
    );
    let json = answered(&request, &mock);
    assert_eq!(
        json,
        json!({ "data": { "search": {
            "tags": ["a", "b", null], "active": true, "role": "ADMIN",
            "nested": { "deep": [1, "RED"], "text": "q" },
            "nothing": null, "price": 1.5, "page": { "size": 10 }
        } } })
    );
}

#[test]
fn test_arguments_are_read_through_fragments() {
    let request = r#"{ "query": "query Profile { ...Root } fragment Root on Query { user(id: 7, name: \"Ana\") { id } }" }"#;
    let json = answered(request, &templated(USER_TEMPLATES));
    assert_eq!(json, json!({ "data": { "user": { "id": 7 } } }));
}

#[test]
fn test_templated_mock_is_found_as_a_static_one_is() {
    let mock = templated(USER_TEMPLATES);
    let by_name = r#"{ "query": "query getNothing { id }" }"#;
    let by_root_field = r#"{ "query": "{ getNothing { id } }" }"#;
    let unknown = r#"{ "query": "{ nobody { id } }" }"#;
    let no_section = r#"{ "query": "{ user { id } }" }"#;
    assert_eq!(answered(by_name, &mock), json!({ "data": {} }));
    assert_eq!(answered(by_root_field, &mock), json!({ "data": { "getNothing": null } }));
    assert_eq!(process_graphql(unknown, &mock), Ok(None));
    assert_eq!(process_graphql(no_section, &templated(r#"{ "mutation": {} }"#)), Ok(None));
}

#[test]
fn test_without_dynamic_variables_the_answer_does_not_depend_on_what_was_sent() {
    let mock = parse(r#"{ "query": { "user": { "data": { "id": "{{id}}", "name": "{{name}}", "at": "{{timestamp}}" } } } }"#);
    let plain = r#"{ "query": "{ user { name id at } }" }"#;
    let with_values = request_with("query ($id: Int) { user(id: $id, name: \"Ana\") { name id at } }", json!({ "id": 7, "name": "Bia" }));
    let expected = r#"{"data":{"user":{"name":"{{name}}","id":"{{id}}","at":"{{timestamp}}"}}}"#;
    assert_eq!(String::from_utf8(process_graphql(plain, &mock).unwrap().unwrap()).unwrap(), expected);
    assert_eq!(String::from_utf8(process_graphql(&with_values, &mock).unwrap().unwrap()).unwrap(), expected);
}
