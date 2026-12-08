//! The script of a WebSocket endpoint: what it sends to a client, and when.

use std::time::Duration;
use serde::Deserialize;
use serde_json::value::RawValue;
use warp::ws::Message;
use crate::models::RegistrationError;

/// How many clients an endpoint holds at once when its script does not say.
pub const DEFAULT_MAX_CONNECTIONS: usize = 100;

/// The most a script may ask for. Every open connection is a task with a timer.
pub const MAX_CONNECTIONS: usize = 10_000;

const INVALID_SCRIPT: RegistrationError = RegistrationError::Invalid(
    "the WebSocket script must be a JSON object with onConnect, periodic and maxConnections, all optional",
);
const INVALID_INTERVAL: RegistrationError =
    RegistrationError::Invalid("periodic.intervalMs must be at least 1");
const NO_PERIODIC_MESSAGES: RegistrationError =
    RegistrationError::Invalid("periodic.messages must have at least one message");
const INVALID_LIMIT: RegistrationError =
    RegistrationError::Invalid("maxConnections must be between 1 and 10000");

/// What a WebSocket endpoint does with a client, prepared once at registration.
///
/// Every message is kept as the text frame that carries it. Cloning one shares its text,
/// so a message without placeholders is sent to every client with no copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketScript {
    /// Sent in order as soon as a client connects.
    pub on_connect: Vec<Message>,
    pub periodic: Option<Periodic>,
    /// How many clients the endpoint holds at once.
    pub max_connections: usize,
}

/// Messages sent one at a time, each one an interval after the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Periodic {
    pub interval: Duration,
    /// Whether the list starts again after its last message.
    pub repeat: bool,
    /// Never empty.
    pub messages: Vec<Message>,
}

/// The script as it is written in its file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ScriptFile<'file> {
    #[serde(borrow, default)]
    on_connect: Vec<&'file RawValue>,
    #[serde(borrow)]
    periodic: Option<PeriodicFile<'file>>,
    max_connections: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PeriodicFile<'file> {
    interval_ms: u64,
    #[serde(default, rename = "loop")]
    repeat: bool,
    #[serde(borrow)]
    messages: Vec<&'file RawValue>,
}

impl WebSocketScript {
    /// Reads a script, or says what is wrong with it.
    pub fn parse(file: &[u8]) -> Result<Self, RegistrationError> {
        let file: ScriptFile = serde_json::from_slice(file).map_err(|_| INVALID_SCRIPT)?;
        let max_connections = file.max_connections.unwrap_or(DEFAULT_MAX_CONNECTIONS);

        if !(1..=MAX_CONNECTIONS).contains(&max_connections) {
            return Err(INVALID_LIMIT);
        }

        Ok(Self {
            on_connect: frames(&file.on_connect),
            periodic: file.periodic
                .map(Periodic::read)
                .transpose()?,
            max_connections,
        })
    }
}

impl Periodic {
    fn read(file: PeriodicFile<'_>) -> Result<Self, RegistrationError> {
        if file.interval_ms == 0 {
            return Err(INVALID_INTERVAL);
        }

        if file.messages.is_empty() {
            return Err(NO_PERIODIC_MESSAGES);
        }

        Ok(Self {
            interval: Duration::from_millis(file.interval_ms),
            repeat: file.repeat,
            messages: frames(&file.messages),
        })
    }
}

fn frames(messages: &[&RawValue]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| Message::text(frame_text(message.get())))
        .collect()
}

/// The text of the frame that carries a message.
///
/// A JSON string is sent as the text it holds. Anything else is sent as it was written,
/// keys in the same order, without the whitespace between its tokens.
fn frame_text(json: &str) -> String {
    if json.starts_with('"') {
        // `RawValue` only holds valid JSON, so text that starts with a quote is a string.
        return serde_json::from_str(json).unwrap_or_default();
    }

    without_whitespace(json)
}

/// Copies JSON text, leaving out the whitespace that is not inside a string.
fn without_whitespace(json: &str) -> String {
    let mut compact = String::with_capacity(json.len());
    let mut in_string = false;
    let mut escaped = false;

    for character in json.chars() {
        if in_string {
            compact.push(character);
            in_string = escaped || character != '"';
            escaped = !escaped && character == '\\';
            continue;
        }

        if character.is_ascii_whitespace() {
            continue;
        }

        in_string = character == '"';
        compact.push(character);
    }

    compact
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(messages: &[Message]) -> Vec<&str> {
        messages
            .iter()
            .map(|message| message.to_str().expect("every message is a text frame"))
            .collect()
    }

    fn reason(script: &str) -> &'static str {
        WebSocketScript::parse(script.as_bytes()).unwrap_err().reason()
    }

    #[test]
    fn empty_script_accepts_clients_and_sends_nothing() {
        let script = WebSocketScript::parse(b"{}").unwrap();

        assert!(script.on_connect.is_empty());
        assert_eq!(script.periodic, None);
        assert_eq!(script.max_connections, DEFAULT_MAX_CONNECTIONS);
    }

    #[test]
    fn whole_script_is_read() {
        let script = WebSocketScript::parse(
            br#"{
                "onConnect": [{ "type": "welcome" }],
                "periodic": { "intervalMs": 250, "loop": true, "messages": [{ "price": 10.5 }, { "price": 10.7 }] },
                "maxConnections": 3
            }"#,
        )
        .unwrap();
        let periodic = script.periodic.unwrap();

        assert_eq!(texts(&script.on_connect), [r#"{"type":"welcome"}"#]);
        assert_eq!(periodic.interval, Duration::from_millis(250));
        assert!(periodic.repeat);
        assert_eq!(texts(&periodic.messages), [r#"{"price":10.5}"#, r#"{"price":10.7}"#]);
        assert_eq!(script.max_connections, 3);
    }

    #[test]
    fn periodic_messages_are_sent_once_unless_the_script_asks_for_a_loop() {
        let script = WebSocketScript::parse(br#"{ "periodic": { "intervalMs": 10, "messages": [1] } }"#).unwrap();

        assert!(!script.periodic.unwrap().repeat);
    }

    #[test]
    fn string_is_sent_as_its_text_and_anything_else_as_it_was_written() {
        let script = WebSocketScript::parse(
            br#"{ "onConnect": ["hello \"you\"", 42, null, [1, 2], { "b": 1, "a": "x  y \\" , "c": "\"" }] }"#,
        )
        .unwrap();

        assert_eq!(
            texts(&script.on_connect),
            [r#"hello "you""#, "42", "null", "[1,2]", r#"{"b":1,"a":"x  y \\","c":"\""}"#]
        );
    }

    #[test]
    fn script_that_cannot_be_played_is_refused_with_a_reason() {
        assert!(reason("not json").contains("JSON object"));
        assert!(reason("[]").contains("JSON object"));
        assert!(reason(r#"{ "onconnect": [] }"#).contains("JSON object"));
        assert!(reason(r#"{ "periodic": { "intervalMs": 0, "messages": [1] } }"#).contains("intervalMs"));
        assert!(reason(r#"{ "periodic": { "intervalMs": 10, "messages": [] } }"#).contains("periodic.messages"));
        assert!(reason(r#"{ "maxConnections": 0 }"#).contains("maxConnections"));
        assert!(reason(r#"{ "maxConnections": 10001 }"#).contains("maxConnections"));
    }
}
