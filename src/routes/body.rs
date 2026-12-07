use std::pin::pin;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::{Stream, StreamExt};
use crate::models::MockError;

/// Reads a request body that may not be larger than `limit` bytes.
///
/// A body that declares a larger length is refused before any of it is read. One that
/// declares nothing, as a chunked body does, is refused as soon as it passes the limit,
/// and what was read until then is dropped.
pub(crate) async fn read_limited<Chunk: Buf, Failure>(
    stream: impl Stream<Item = Result<Chunk, Failure>>,
    declared: Option<u64>,
    limit: u64,
) -> Result<Bytes, MockError> {
    if declared.is_some_and(|length| length > limit) {
        return Err(MockError::PayloadTooLarge);
    }

    let mut stream = pin!(stream);
    // A body that arrives in one piece, the usual case, is handed over as it came.
    let mut single = Bytes::new();
    let mut joined = BytesMut::new();
    let mut total = 0_u64;

    while let Some(chunk) = stream.next().await {
        let mut chunk = chunk.map_err(|_| MockError::UnreadableBody)?;
        let size = chunk.remaining();
        total = total.saturating_add(size as u64);

        if total > limit {
            return Err(MockError::PayloadTooLarge);
        }

        if joined.is_empty() && single.is_empty() {
            single = chunk.copy_to_bytes(size);
            continue;
        }

        if joined.is_empty() {
            joined.reserve(capacity_for(declared, limit, total));
            joined.put(std::mem::take(&mut single));
        }

        joined.put(chunk);
    }

    Ok(if joined.is_empty() { single } else { joined.freeze() })
}

/// How much to reserve once a body turns out to have more than one piece: the declared
/// length when there is one, which is never over the limit here, or else what has arrived.
fn capacity_for(declared: Option<u64>, limit: u64, received: u64) -> usize {
    let expected = declared.map_or(received, |length| length.min(limit));

    usize::try_from(expected).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use futures_util::stream;
    use super::*;

    const LIMIT: u64 = 8;

    fn chunks(pieces: &[&'static [u8]]) -> impl Stream<Item = Result<Bytes, Infallible>> {
        stream::iter(pieces.to_vec())
            .map(|piece| Ok(Bytes::from_static(piece)))
    }

    #[tokio::test]
    async fn a_body_with_no_pieces_is_empty() {
        assert_eq!(read_limited(chunks(&[]), None, LIMIT).await, Ok(Bytes::new()));
    }

    #[tokio::test]
    async fn a_body_exactly_at_the_limit_passes() {
        assert_eq!(read_limited(chunks(&[b"12345678"]), Some(8), LIMIT).await, Ok(Bytes::from_static(b"12345678")));
        assert_eq!(read_limited(chunks(&[b"1234", b"5678"]), None, LIMIT).await, Ok(Bytes::from_static(b"12345678")));
    }

    #[tokio::test]
    async fn a_body_in_one_piece_is_not_copied() {
        let piece = Bytes::from_static(b"1234");
        let address = piece.as_ptr();
        let body = read_limited(stream::iter([Ok::<_, Infallible>(piece)]), Some(4), LIMIT)
            .await
            .expect("the body is under the limit");

        assert_eq!(body.as_ptr(), address);
    }

    #[tokio::test]
    async fn pieces_are_joined_in_order() {
        let body = read_limited(chunks(&[b"12", b"", b"34", b"5"]), Some(5), LIMIT).await;

        assert_eq!(body, Ok(Bytes::from_static(b"12345")));
    }

    #[tokio::test]
    async fn a_declared_length_over_the_limit_is_refused_without_reading() {
        let unread = stream::poll_fn(|_| -> std::task::Poll<Option<Result<Bytes, Infallible>>> {
            panic!("the body must not be read")
        });

        assert_eq!(read_limited(unread, Some(9), LIMIT).await, Err(MockError::PayloadTooLarge));
    }

    #[tokio::test]
    async fn a_body_in_pieces_with_no_declared_length_is_refused_once_over_the_limit() {
        let pieces = chunks(&[b"1234", b"5678", b"9"])
            .chain(stream::poll_fn(|_| panic!("nothing is read after the limit is passed")));

        assert_eq!(read_limited(pieces, None, LIMIT).await, Err(MockError::PayloadTooLarge));
    }

    #[tokio::test]
    async fn a_body_that_fails_to_arrive_is_unreadable() {
        let broken = stream::iter([Ok(Bytes::from_static(b"12")), Err("connection reset")]);

        assert_eq!(read_limited(broken, None, LIMIT).await, Err(MockError::UnreadableBody));
    }
}
