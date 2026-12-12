//! The last requests the mocks answered, kept in memory for the dashboard.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use bytes::Bytes;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use warp::http::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION};
use warp::http::{Method, StatusCode};
use crate::models::EndpointKind;

/// How many requests are kept when nothing says otherwise.
pub const DEFAULT_CAPACITY: usize = 200;

/// The most requests the log can be asked to keep.
pub const MAX_CAPACITY: usize = 10_000;

/// How much of a body is kept, in bytes.
pub const BODY_LIMIT: usize = 64 * 1024;

/// Headers whose value is a secret of the client.
pub const SECRET_HEADERS: [HeaderName; 3] = [AUTHORIZATION, PROXY_AUTHORIZATION, COOKIE];

/// What is shown where a secret was.
pub const REDACTED: &str = "<redacted>";

/// The query parameter a WebSocket client may send its bearer token in.
pub const ACCESS_TOKEN: &str = "access_token";

/// The requests the mocks answered, newest last, up to a fixed number of them.
///
/// Cloning it shares the same log. One built with a capacity of zero is off: it keeps
/// nothing, and the routes do not gather anything for it.
#[derive(Debug, Clone, Default)]
pub struct RequestLog {
    ring: Option<Arc<Mutex<Ring>>>,
}

#[derive(Debug)]
struct Ring {
    capacity: usize,
    /// The id the next entry gets. It only grows, so an id is never handed out twice.
    next_id: u64,
    entries: VecDeque<Arc<Entry>>,
}

impl RequestLog {
    pub fn new(capacity: usize) -> Self {
        let ring = (capacity > 0).then(|| {
            Arc::new(Mutex::new(Ring { capacity, next_id: 1, entries: VecDeque::with_capacity(capacity) }))
        });

        Self { ring }
    }

    /// A log that keeps nothing.
    pub fn off() -> Self {
        Self::default()
    }

    pub fn is_on(&self) -> bool {
        self.ring.is_some()
    }

    pub fn capacity(&self) -> usize {
        self.ring
            .as_ref()
            .map_or(0, |ring| lock(ring).capacity)
    }

    /// Keeps one request and its answer. The oldest entry leaves when the log is full.
    pub fn record(&self, exchange: Exchange) {
        let Some(ring) = &self.ring else {
            return;
        };
        // Everything that allocates happens before the lock is taken.
        let mut entry = Entry::from(exchange);
        let mut ring = lock(ring);
        entry.id = ring.next_id;
        ring.next_id += 1;

        if ring.entries.len() == ring.capacity {
            ring.entries.pop_front();
        }

        ring.entries.push_back(Arc::new(entry));
    }

    /// The entries newer than `after`, or all of them, newest first.
    ///
    /// Only pointers are copied while the log is locked, so writing them out as JSON
    /// holds no request back.
    pub fn newest_first(&self, after: Option<u64>) -> Vec<Arc<Entry>> {
        let Some(ring) = &self.ring else {
            return Vec::new();
        };
        let after = after.unwrap_or(0);

        lock(ring).entries
            .iter()
            .rev()
            .take_while(|entry| entry.id > after)
            .cloned()
            .collect()
    }

    /// The id of the newest entry the log ever took, or zero. A client that holds a larger
    /// one is looking at the entries of a server that has restarted since.
    pub fn last_id(&self) -> u64 {
        self.ring
            .as_ref()
            .map_or(0, |ring| lock(ring).next_id - 1)
    }

    /// Forgets every entry. Ids go on from where they were.
    pub fn clear(&self) {
        if let Some(ring) = &self.ring {
            lock(ring).entries.clear();
        }
    }
}

// A poisoned lock only means a request panicked while it held it. The entries are whole.
fn lock(ring: &Mutex<Ring>) -> MutexGuard<'_, Ring> {
    ring.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One request and its answer, as the route that served it hands them over.
#[derive(Debug)]
pub struct Exchange {
    pub method: Method,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub request_body: Bytes,
    pub status: StatusCode,
    pub content_type: Option<HeaderValue>,
    pub response_body: Bytes,
    pub elapsed: Duration,
    /// The endpoint that answered, when the request reached one.
    pub endpoint: Option<Answered>,
}

/// The endpoint a request reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Answered {
    pub id: u64,
    #[serde(rename = "type")]
    pub kind: EndpointKind,
}

/// One line of the log.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: u64,
    /// When the answer was ready, in milliseconds since the Unix epoch.
    pub time: u64,
    #[serde(serialize_with = "as_text")]
    pub method: Method,
    pub path: String,
    pub query: String,
    #[serde(serialize_with = "status_code")]
    pub status: StatusCode,
    pub duration_micros: u64,
    pub endpoint: Option<Answered>,
    pub request: LoggedRequest,
    pub response: LoggedResponse,
}

#[derive(Debug, Serialize)]
pub struct LoggedRequest {
    #[serde(serialize_with = "header_fields")]
    pub headers: HeaderMap,
    pub body: LoggedBody,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedResponse {
    #[serde(serialize_with = "header_text")]
    pub content_type: Option<HeaderValue>,
    pub body: LoggedBody,
}

impl From<Exchange> for Entry {
    fn from(exchange: Exchange) -> Self {
        Self {
            id: 0,
            time: millis_since_epoch(),
            method: exchange.method,
            path: exchange.path,
            query: without_token(exchange.query),
            status: exchange.status,
            duration_micros: u64::try_from(exchange.elapsed.as_micros()).unwrap_or(u64::MAX),
            endpoint: exchange.endpoint,
            request: LoggedRequest {
                headers: without_secrets(exchange.headers),
                body: LoggedBody::keep(&exchange.request_body),
            },
            response: LoggedResponse {
                content_type: exchange.content_type,
                body: LoggedBody::keep(&exchange.response_body),
            },
        }
    }
}

fn millis_since_epoch() -> u64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();

    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// Replaces the value of every header that carries a secret, so none is kept in memory.
fn without_secrets(mut headers: HeaderMap) -> HeaderMap {
    for name in &SECRET_HEADERS {
        if headers.contains_key(name) {
            headers.insert(name, HeaderValue::from_static(REDACTED));
        }
    }

    headers
}

/// Replaces the bearer token a WebSocket client sent in the query.
fn without_token(query: String) -> String {
    if !query.contains(ACCESS_TOKEN) {
        return query;
    }

    let mut rewritten = form_urlencoded::Serializer::new(String::with_capacity(query.len()));

    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let shown = if name == ACCESS_TOKEN { REDACTED } else { value.as_ref() };
        rewritten.append_pair(&name, shown);
    }

    rewritten.finish()
}

/// A body as the log keeps it: its size, and its beginning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedBody {
    /// How many bytes the body had.
    size: usize,
    /// The first bytes of it, up to [`BODY_LIMIT`].
    kept: Bytes,
}

impl LoggedBody {
    /// A body within the limit shares its bytes, so nothing is copied. A larger one is
    /// copied up to the limit: sharing a slice of it would keep the whole body alive.
    pub fn keep(body: &Bytes) -> Self {
        let kept = if body.len() <= BODY_LIMIT { body.clone() } else { Bytes::copy_from_slice(&body[..BODY_LIMIT]) };

        Self { size: body.len(), kept }
    }

    pub fn is_truncated(&self) -> bool {
        self.kept.len() < self.size
    }

    /// The kept bytes as text, or `None` for a body that is not text, such as a gRPC
    /// message. A cut that fell inside a character leaves that character out.
    pub fn text(&self) -> Option<&str> {
        match std::str::from_utf8(&self.kept) {
            Ok(text) => Some(text),
            Err(error) if self.is_truncated() && error.error_len().is_none() => {
                std::str::from_utf8(&self.kept[..error.valid_up_to()]).ok()
            }
            Err(_) => None,
        }
    }
}

impl Serialize for LoggedBody {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut body = serializer.serialize_map(Some(3))?;
        body.serialize_entry("size", &self.size)?;
        body.serialize_entry("truncated", &self.is_truncated())?;
        body.serialize_entry("text", &self.text())?;

        body.end()
    }
}

fn as_text<S: Serializer>(method: &Method, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(method.as_str())
}

fn status_code<S: Serializer>(status: &StatusCode, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u16(status.as_u16())
}

fn header_text<S: Serializer>(value: &Option<HeaderValue>, serializer: S) -> Result<S::Ok, S::Error> {
    let text = value
        .as_ref()
        .map(|value| String::from_utf8_lossy(value.as_bytes()));

    text.serialize(serializer)
}

/// Writes the headers as an object. A header sent more than once has its values joined
/// with a comma, which is what the repetition means.
fn header_fields<S: Serializer>(headers: &HeaderMap, serializer: S) -> Result<S::Ok, S::Error> {
    let mut fields = serializer.serialize_map(Some(headers.keys_len()))?;

    for name in headers.keys() {
        let values: Vec<_> = headers
            .get_all(name)
            .iter()
            .map(|value| String::from_utf8_lossy(value.as_bytes()))
            .collect();
        fields.serialize_entry(name.as_str(), &values.join(", "))?;
    }

    fields.end()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use warp::http::header::ACCEPT;

    fn exchange(path: &str) -> Exchange {
        Exchange {
            method: Method::GET,
            path: path.to_string(),
            query: String::new(),
            headers: HeaderMap::new(),
            request_body: Bytes::new(),
            status: StatusCode::OK,
            content_type: None,
            response_body: Bytes::from_static(b"{}"),
            elapsed: Duration::from_micros(250),
            endpoint: None,
        }
    }

    fn paths(entries: &[Arc<Entry>]) -> Vec<&str> {
        entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect()
    }

    fn as_json(entry: &Entry) -> Value {
        serde_json::to_value(entry).expect("an entry is plain data")
    }

    #[test]
    fn entries_come_back_newest_first_with_growing_ids() {
        let log = RequestLog::new(5);
        log.record(exchange("/first"));
        log.record(exchange("/second"));

        let entries = log.newest_first(None);

        assert_eq!(paths(&entries), ["/second", "/first"]);
        assert_eq!(entries[0].id, 2);
        assert_eq!(entries[1].id, 1);
    }

    #[test]
    fn oldest_entry_leaves_when_the_log_is_full() {
        let log = RequestLog::new(2);
        log.record(exchange("/first"));
        log.record(exchange("/second"));
        log.record(exchange("/third"));

        assert_eq!(paths(&log.newest_first(None)), ["/third", "/second"]);
        assert_eq!(log.capacity(), 2);
    }

    #[test]
    fn only_the_entries_after_an_id_are_given() {
        let log = RequestLog::new(5);
        log.record(exchange("/first"));
        log.record(exchange("/second"));
        log.record(exchange("/third"));

        assert_eq!(paths(&log.newest_first(Some(1))), ["/third", "/second"]);
        assert!(log.newest_first(Some(3)).is_empty());
        assert!(log.newest_first(Some(99)).is_empty());
    }

    #[test]
    fn ids_go_on_after_the_log_is_cleared() {
        let log = RequestLog::new(5);
        log.record(exchange("/first"));
        log.clear();

        assert!(log.newest_first(None).is_empty());

        log.record(exchange("/second"));

        assert_eq!(log.newest_first(None)[0].id, 2);
        assert_eq!(log.last_id(), 2);
    }

    #[test]
    fn log_that_is_off_keeps_nothing() {
        let log = RequestLog::new(0);
        log.record(exchange("/first"));
        log.clear();

        assert!(!log.is_on());
        assert!(!RequestLog::off().is_on());
        assert_eq!(log.capacity(), 0);
        assert_eq!(log.last_id(), 0);
        assert!(log.newest_first(None).is_empty());
    }

    #[test]
    fn clones_share_one_log() {
        let log = RequestLog::new(5);
        log.clone().record(exchange("/first"));

        assert_eq!(log.newest_first(None).len(), 1);
    }

    #[test]
    fn body_within_the_limit_is_shared_and_not_copied() {
        let body = Bytes::from(vec![b'a'; BODY_LIMIT]);
        let logged = LoggedBody::keep(&body);

        assert_eq!(logged.kept.as_ptr(), body.as_ptr());
        assert!(!logged.is_truncated());
        assert_eq!(logged.text().map(str::len), Some(BODY_LIMIT));
    }

    #[test]
    fn body_over_the_limit_is_cut_and_keeps_its_size() {
        let body = Bytes::from(vec![b'a'; BODY_LIMIT + 10]);
        let logged = LoggedBody::keep(&body);

        assert_ne!(logged.kept.as_ptr(), body.as_ptr());
        assert!(logged.is_truncated());
        assert_eq!(logged.size, BODY_LIMIT + 10);
        assert_eq!(logged.text().map(str::len), Some(BODY_LIMIT));
    }

    #[test]
    fn cut_inside_a_character_leaves_the_character_out() {
        // The limit falls after the first byte of the two that make the last "é".
        let mut text = "a".repeat(BODY_LIMIT - 1);
        text.push_str("éé");
        let logged = LoggedBody::keep(&Bytes::from(text));

        assert_eq!(logged.text().map(str::len), Some(BODY_LIMIT - 1));
    }

    #[test]
    fn body_that_is_not_text_is_listed_by_its_size() {
        let logged = LoggedBody::keep(&Bytes::from_static(&[0xff, 0xfe, 0x00]));

        assert_eq!(logged.text(), None);
        assert_eq!(serde_json::to_value(&logged).unwrap(), json!({ "size": 3, "truncated": false, "text": null }));
    }

    #[test]
    fn secrets_of_the_client_are_not_kept() {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer SECRET"));
        headers.insert(COOKIE, HeaderValue::from_static("session=abc123"));
        let entry = Entry::from(Exchange {
            headers,
            query: "room=1&access_token=SECRET&name=a%20b".to_string(),
            ..exchange("/ws")
        });

        let written = as_json(&entry).to_string();

        assert!(!written.contains("SECRET"), "{written}");
        assert!(!written.contains("abc123"), "{written}");
        assert_eq!(entry.query, "room=1&access_token=%3Credacted%3E&name=a+b");
        assert_eq!(as_json(&entry)["request"]["headers"]["accept"], "application/json");
        assert_eq!(as_json(&entry)["request"]["headers"]["authorization"], REDACTED);
    }

    #[test]
    fn query_without_a_token_is_kept_as_it_was_sent() {
        let entry = Entry::from(Exchange { query: "name=a%20b&x".to_string(), ..exchange("/api") });

        assert_eq!(entry.query, "name=a%20b&x");
    }

    #[test]
    fn entry_is_written_with_the_names_the_dashboard_reads() {
        let mut headers = HeaderMap::new();
        headers.append(ACCEPT, HeaderValue::from_static("text/html"));
        headers.append(ACCEPT, HeaderValue::from_static("application/json"));
        let log = RequestLog::new(1);
        log.record(Exchange {
            method: Method::POST,
            query: "page=2".to_string(),
            headers,
            request_body: Bytes::from_static(b"{\"name\":\"Ada\"}"),
            status: StatusCode::CREATED,
            content_type: Some(HeaderValue::from_static("application/json")),
            endpoint: Some(Answered { id: 7, kind: EndpointKind::Rest }),
            ..exchange("/api/users")
        });

        let written = as_json(&log.newest_first(None)[0]);

        assert!(written["time"].as_u64().is_some_and(|time| time > 1_700_000_000_000));
        assert_eq!(written["id"], 1);
        assert_eq!(written["method"], "POST");
        assert_eq!(written["path"], "/api/users");
        assert_eq!(written["query"], "page=2");
        assert_eq!(written["status"], 201);
        assert_eq!(written["durationMicros"], 250);
        assert_eq!(written["endpoint"], json!({ "id": 7, "type": "REST" }));
        assert_eq!(written["request"]["headers"]["accept"], "text/html, application/json");
        assert_eq!(written["request"]["body"]["text"], "{\"name\":\"Ada\"}");
        assert_eq!(written["response"]["contentType"], "application/json");
        assert_eq!(written["response"]["body"], json!({ "size": 2, "truncated": false, "text": "{}" }));
    }
}
