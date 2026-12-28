//! The admin API of the request log.

use bytes::Bytes;
use serde::Serialize;
use warp::http::{Response, StatusCode};
use warp::{Filter, Rejection};
use crate::request_log::{Entry, RequestLog};
use crate::routes::guard::{answer_refused, own_requests, AllowedHosts};
use crate::routes::{raw_query, with};
use crate::utils::{json_response, text_response};

/// The query parameter that asks only for the entries newer than one the client has.
const AFTER: &str = "after";

/// `GET /logs` lists the requests the mocks answered and `DELETE /logs` forgets them.
///
/// A request another website sent is answered with `403`: see [`AllowedHosts`].
pub fn log_routes(
    log: RequestLog,
    hosts: AllowedHosts,
) -> impl Filter<Extract = (Response<Bytes>,), Error = Rejection> + Clone {
    let list = warp::get()
        .and(warp::path!("logs"))
        .and(own_requests(hosts.clone()))
        .and(raw_query())
        .and(with(log.clone()))
        .map(list_requests);
    let clear = warp::delete()
        .and(warp::path!("logs"))
        .and(own_requests(hosts))
        .and(with(log))
        .map(clear_requests);

    list.or(clear)
        .unify()
        .recover(answer_refused)
        .unify()
}

/// What `GET /logs` answers. A capacity of zero says the log is off.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listing<'log> {
    capacity: usize,
    /// The id of the newest entry ever taken, which outlives the entry itself.
    last_id: u64,
    entries: Vec<&'log Entry>,
}

fn list_requests(query: String, log: RequestLog) -> Response<Bytes> {
    let Ok(after) = after(&query) else {
        return text_response(StatusCode::BAD_REQUEST, "after must be the id of an entry\n");
    };
    let entries = log.newest_first(after);
    let listing = Listing {
        capacity: log.capacity(),
        last_id: log.last_id(),
        entries: entries
            .iter()
            .map(AsRef::as_ref)
            .collect(),
    };

    // Serializing cannot fail: the keys are strings and every value is plain data.
    json_response(StatusCode::OK, serde_json::to_vec(&listing).unwrap_or_default())
}

fn clear_requests(log: RequestLog) -> Response<Bytes> {
    log.clear();

    text_response(StatusCode::OK, "Cleared successfully")
}

/// Reads the `after` parameter. `Err` is a value that is not an id.
fn after(query: &str) -> Result<Option<u64>, ()> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == AFTER)
        .map(|(_, id)| id.parse().map_err(|_| ()))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_is_an_id_when_it_is_given() {
        assert_eq!(after(""), Ok(None));
        assert_eq!(after("limit=3"), Ok(None));
        assert_eq!(after("after=12"), Ok(Some(12)));
        assert_eq!(after("limit=3&after=0"), Ok(Some(0)));
        assert_eq!(after("after=last"), Err(()));
        assert_eq!(after("after=-1"), Err(()));
        assert_eq!(after("after="), Err(()));
    }
}
