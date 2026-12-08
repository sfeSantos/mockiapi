use base64::{Engine as _, engine::general_purpose};
use crate::models::AuthData;

const BASIC: &str = "Basic ";
const BEARER: &str = "Bearer ";

/// What an `Authorization` header has to carry for an endpoint to answer.
///
/// It is worked out once from the credentials of the endpoint, so checking a request
/// compares text and decodes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    /// `username:password` in base64, the way a Basic header carries them.
    basic: Option<String>,
    bearer: Option<String>,
}

impl From<&AuthData> for Credentials {
    fn from(expected: &AuthData) -> Self {
        let basic = match (&expected.username, &expected.password) {
            // The first colon of a header ends the username, so one with a colon in it can
            // never be sent.
            (Some(username), Some(password)) if !username.contains(':') => {
                Some(general_purpose::STANDARD.encode(format!("{username}:{password}")))
            }
            _ => None,
        };

        Self { basic, bearer: expected.token_data.clone() }
    }
}

impl Credentials {
    /// Checks an `Authorization` header. Credentials of the other scheme are not accepted.
    ///
    /// Base64 has a single way to write a text, padding included, so comparing the encoded
    /// credentials accepts exactly the headers that decode to them.
    pub fn accepts(&self, auth_header: Option<&str>) -> bool {
        let Some(header) = auth_header else {
            return false;
        };

        if let Some(encoded_credentials) = header.strip_prefix(BASIC) {
            return self.basic.as_deref() == Some(encoded_credentials);
        }

        if let Some(token) = header.strip_prefix(BEARER) {
            return self.bearer.as_deref() == Some(token);
        }

        false
    }

    /// Checks a bearer token that came without its header, as a WebSocket client in a
    /// browser has to send it.
    pub fn accepts_token(&self, token: &str) -> bool {
        self.bearer.as_deref() == Some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic(username: &str, password: &str) -> AuthData {
        AuthData {
            username: Some(username.to_string()),
            password: Some(password.to_string()),
            token_data: None,
        }
    }

    fn validate_auth(expected: &AuthData, auth_header: Option<&str>) -> bool {
        Credentials::from(expected).accepts(auth_header)
    }

    fn header(credentials: &str) -> String {
        format!("Basic {}", general_purpose::STANDARD.encode(credentials))
    }

    #[test]
    fn basic_credentials_must_match() {
        let expected = basic("user", "pass");

        assert!(validate_auth(&expected, Some(&header("user:pass"))));
        assert!(!validate_auth(&expected, Some(&header("user:other"))));
        assert!(!validate_auth(&expected, Some(&header("userpass"))));
        assert!(!validate_auth(&expected, Some("Basic not-base64!")));
        assert!(!validate_auth(&expected, None));
    }

    #[test]
    fn password_may_contain_a_colon() {
        let expected = basic("user", "pa:ss");

        assert!(validate_auth(&expected, Some(&header("user:pa:ss"))));
    }

    #[test]
    fn username_with_a_colon_is_never_accepted() {
        let expected = basic("us:er", "pass");

        assert!(!validate_auth(&expected, Some(&header("us:er:pass"))));
    }

    #[test]
    fn basic_credentials_written_another_way_are_refused() {
        let expected = basic("user", "pa");

        assert!(validate_auth(&expected, Some("Basic dXNlcjpwYQ==")));
        assert!(!validate_auth(&expected, Some("Basic dXNlcjpwYQ")));
        assert!(!validate_auth(&expected, Some("Basic dXNlcjpwYR==")));
    }

    #[test]
    fn half_of_the_basic_credentials_accepts_nothing() {
        let expected = AuthData { username: Some("user".to_string()), ..AuthData::default() };

        assert!(!validate_auth(&expected, Some(&header("user:"))));
        assert!(!validate_auth(&expected, Some("Basic ")));
    }

    #[test]
    fn bearer_token_must_match() {
        let expected = AuthData { token_data: Some("SECRET".to_string()), ..AuthData::default() };

        assert!(validate_auth(&expected, Some("Bearer SECRET")));
        assert!(!validate_auth(&expected, Some("Bearer OTHER")));
        assert!(!validate_auth(&expected, Some("SECRET")));
    }

    #[test]
    fn credentials_of_the_other_scheme_are_not_accepted() {
        assert!(!validate_auth(&basic("user", "pass"), Some("Bearer pass")));
    }
}
