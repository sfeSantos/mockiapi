//! One line in the log for every request the server answers.

use std::fmt;
use std::net::SocketAddr;
use log::info;
use warp::http::header::{HeaderMap, HeaderName, AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION};
use warp::log::{Info, Log};

/// Headers whose value is a secret of the client.
const SECRET_HEADERS: [HeaderName; 3] = [AUTHORIZATION, PROXY_AUTHORIZATION, COOKIE];
const REDACTED: &str = "<redacted>";

/// Logs the client, the request line, the status, the time taken in milliseconds and the
/// request headers. The line is only built when the `info` level is on.
pub fn access_log() -> Log<impl Fn(Info<'_>) + Copy> {
    warp::log::custom(|request| {
        info!(
            "{} - {} {} {} [{}] {:?}",
            Client(request.remote_addr()),
            request.method(),
            request.path(),
            request.status(),
            request.elapsed().as_millis(),
            WithoutSecrets(request.request_headers()),
        );
    })
}

/// The address a request came from, when the connection has one.
struct Client(Option<SocketAddr>);

impl fmt::Display for Client {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(address) => address.fmt(formatter),
            None => formatter.write_str("unknown"),
        }
    }
}

/// Request headers as the log shows them: credentials and cookies are named, and their
/// values are left out.
struct WithoutSecrets<'request>(&'request HeaderMap);

impl fmt::Debug for WithoutSecrets<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut headers = formatter.debug_map();

        for (name, value) in self.0 {
            let shown: &dyn fmt::Debug = if SECRET_HEADERS.contains(name) { &REDACTED } else { value };
            headers.entry(name, shown);
        }

        headers.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warp::http::header::{HeaderValue, ACCEPT};

    #[test]
    fn secrets_of_the_client_are_left_out_of_the_log() {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer SECRET"));
        headers.insert(PROXY_AUTHORIZATION, HeaderValue::from_static("Basic dXNlcjpwYXNz"));
        headers.insert(COOKIE, HeaderValue::from_static("session=abc123"));

        let logged = format!("{:?}", WithoutSecrets(&headers));

        assert!(logged.contains(r#""accept": "application/json""#));
        assert!(logged.contains(r#""authorization": "<redacted>""#));
        assert!(logged.contains(r#""proxy-authorization": "<redacted>""#));
        assert!(logged.contains(r#""cookie": "<redacted>""#));
        assert!(!logged.contains("SECRET"));
        assert!(!logged.contains("dXNlcjpwYXNz"));
        assert!(!logged.contains("abc123"));
    }

    #[test]
    fn client_without_an_address_is_unknown() {
        let address: SocketAddr = "127.0.0.1:3001".parse().unwrap();

        assert_eq!(Client(Some(address)).to_string(), "127.0.0.1:3001");
        assert_eq!(Client(None).to_string(), "unknown");
    }
}
