//! Keeps other websites away from the routes the dashboard uses.
//!
//! The server has no login, and a page of any website can make the browser of the developer
//! send requests to `localhost`. The headers of the browser tell those requests apart.

use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Arc;
use bytes::Bytes;
use warp::host::Authority;
use warp::http::header::ORIGIN;
use warp::http::{Response, StatusCode};
use warp::reject::Reject;
use warp::{Filter, Rejection};
use crate::routes::with;
use crate::utils::text_response;

const REFUSAL: &str = "this request came from another website, or through a host name the server does not know: \
                       see --allowed-hosts\n";

/// The host names the dashboard may be opened on, besides the ones that are always safe.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AllowedHosts(Arc<[String]>);

impl AllowedHosts {
    /// Whether a request that carries these headers may use the routes of the dashboard.
    ///
    /// A client that is not a browser sends no `Origin`, and only its host is checked.
    fn accept(&self, host: Option<&Authority>, origin: Option<&str>) -> bool {
        host.is_none_or(|host| self.knows(host)) && origin.is_none_or(|origin| self.is_own(origin, host))
    }

    /// Stops DNS rebinding, where a website points its own domain at this machine. That takes
    /// a public domain: an address, or a name with no dot such as `localhost`, is not one.
    fn knows(&self, host: &Authority) -> bool {
        let name = host.host();
        let address = name.trim_start_matches('[').trim_end_matches(']');

        !name.contains(['.', ':']) || address.parse::<IpAddr>().is_ok() || self.lists(name)
    }

    /// Whether the page that sent the request is the dashboard of this server. A proxy may
    /// have changed the host, so an origin on the list is taken as well.
    fn is_own(&self, origin: &str, host: Option<&Authority>) -> bool {
        origin
            .split_once("://")
            .and_then(|(_, authority)| authority.parse::<Authority>().ok())
            .is_some_and(|authority| host == Some(&authority) || self.lists(authority.host()))
    }

    fn lists(&self, name: &str) -> bool {
        self.0
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    }
}

/// The text that is not a host name.
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidHost(pub String);

/// Reads names separated by commas. A name comes without a scheme and without a port.
impl FromStr for AllowedHosts {
    type Err = InvalidHost;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| match name.parse::<Authority>() {
                Ok(authority) if authority.host() == name && !name.contains('*') => Ok(name.to_string()),
                _ => Err(InvalidHost(name.to_string())),
            })
            .collect::<Result<Arc<[String]>, _>>()
            .map(Self)
    }
}

#[derive(Debug)]
struct Refused;

impl Reject for Refused {}

/// Rejects a request another website sent. It goes after the method and the path of a route,
/// so a mock is never refused, and before the body, so a refused one is not read.
pub(super) fn own_requests(hosts: AllowedHosts) -> impl Filter<Extract = (), Error = Rejection> + Clone {
    warp::host::optional()
        .and(warp::header::optional::<String>(ORIGIN.as_str()))
        .and(with(hosts))
        .and_then(|host: Option<Authority>, origin: Option<String>, hosts: AllowedHosts| async move {
            if hosts.accept(host.as_ref(), origin.as_deref()) {
                Ok(())
            } else {
                Err(warp::reject::custom(Refused))
            }
        })
        .untuple_one()
}

/// Answers what [`own_requests`] rejected, so the request does not go on to the mocks.
pub(super) async fn answer_refused(rejection: Rejection) -> Result<Response<Bytes>, Rejection> {
    if rejection.find::<Refused>().is_some() {
        Ok(text_response(StatusCode::FORBIDDEN, REFUSAL))
    } else {
        Err(rejection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(allowed: &str, host: &str, origin: Option<&str>) -> bool {
        let hosts = allowed.parse::<AllowedHosts>().unwrap();

        hosts.accept(Some(&host.parse().unwrap()), origin)
    }

    #[test]
    fn hosts_that_are_not_public_domains_are_known() {
        for host in ["localhost:3001", "127.0.0.1:3001", "192.168.0.10:3001", "[::1]:3001", "mockiapi:3001"] {
            assert!(accepts("", host, None), "{host}");
            assert!(accepts("", host, Some(&format!("http://{host}"))), "{host}");
        }
    }

    #[test]
    fn public_domain_is_refused_until_it_is_listed() {
        let origin = Some("http://mocks.example.com:3001");

        assert!(!accepts("", "mocks.example.com:3001", None));
        assert!(!accepts("", "mocks.example.com:3001", origin));
        assert!(!accepts("example.com", "mocks.example.com:3001", origin));
        assert!(accepts("other.test, Mocks.example.com", "mocks.example.com:3001", origin));
    }

    #[test]
    fn origin_of_another_page_is_refused() {
        for origin in ["https://evil.example", "http://localhost:5173", "http://localhost", "null", ""] {
            assert!(!accepts("", "localhost:3001", Some(origin)), "{origin}");
        }
    }

    #[test]
    fn listed_origin_is_accepted_behind_a_proxy_that_changes_the_host() {
        assert!(accepts("mocks.example.com", "mockiapi:3001", Some("https://mocks.example.com")));
        assert!(!accepts("mocks.example.com", "mockiapi:3001", Some("https://evil.example")));
    }

    #[test]
    fn origin_without_a_host_to_compare_is_refused() {
        let hosts = AllowedHosts::default();

        assert!(hosts.accept(None, None));
        assert!(!hosts.accept(None, Some("http://localhost:3001")));
    }

    #[test]
    fn list_takes_only_host_names() {
        for value in ["http://example.com", "example.com:3001", "*", "*.example.com", "a b"] {
            assert_eq!(value.parse::<AllowedHosts>(), Err(InvalidHost(value.to_string())), "{value}");
        }

        assert_eq!(" , ".parse(), Ok(AllowedHosts::default()));
    }
}
