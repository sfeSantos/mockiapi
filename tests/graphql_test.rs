use serde_json::Value;
use mockiapi::handlers::graphql::process_graphql;

fn mock_json_data() -> Value {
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

fn parse(json: &str) -> Value {
    serde_json::from_str(json).unwrap()
}

/// The answer to a request the mock document has an operation for, read back as JSON.
fn answered(request: &str, mock: &Value) -> Value {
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
