//! Playing the script of a WebSocket endpoint to one client.

use std::future::pending;
use std::sync::Arc;
use std::time::Duration;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio::time::{interval_at, sleep, timeout, Instant, MissedTickBehavior};
use warp::ws::{Message, WebSocket};
use crate::middlewares::dynamic_vars::{replace_variables, Variables};
use crate::models::websocket::WebSocketScript;
use crate::routing::Connection;

/// The close code of a connection that ended because its work is done.
const NORMAL_CLOSURE: u16 = 1000;
const ENDPOINT_GONE: &str = "the endpoint was deleted or registered again";
/// How long a client has to answer the close frame before the connection is dropped.
const CLOSE_PATIENCE: Duration = Duration::from_secs(2);

/// Everything one connection needs. It owns all of it, so the registration it came from
/// can leave the store while the connection is still open.
#[derive(Debug)]
pub struct Session {
    pub script: Arc<WebSocketScript>,
    /// The slot the client holds, and the signal that its endpoint is gone.
    pub connection: Connection,
    /// Waited once, before the first message.
    pub delay: Option<Duration>,
    /// What `{{name}}` placeholders are filled with. `None` sends every message as it is.
    pub variables: Option<Variables<'static>>,
}

/// Serves one client until it leaves or its endpoint is gone.
///
/// What the client sends is read and thrown away: reading is what answers its pings and
/// sees it leave.
pub async fn run(socket: WebSocket, session: Session) {
    let Session { script, mut connection, delay, variables } = session;
    let (mut outgoing, mut incoming) = socket.split();

    let endpoint_gone = tokio::select! {
        () = connection.closed() => true,
        () = client_left(&mut incoming) => false,
        () = play_then_wait(&mut outgoing, &script, variables.as_ref(), delay) => false,
    };

    if endpoint_gone {
        // The client may be gone already, which leaves nobody to tell.
        let sent = outgoing.send(Message::close_with(NORMAL_CLOSURE, ENDPOINT_GONE)).await;

        if sent.is_ok() {
            // Dropping the socket before the client answers resets the connection on
            // some systems, and the client then sees an error where a close was due.
            let _ = timeout(CLOSE_PATIENCE, client_left(&mut incoming)).await;
        }
    }

    // Flushes what is still queued, such as the answer to a close the client sent.
    let _ = outgoing.close().await;
}

/// Reads until the client closes the connection or it breaks.
async fn client_left(incoming: &mut (impl Stream<Item = Result<Message, warp::Error>> + Unpin)) {
    while let Some(Ok(message)) = incoming.next().await {
        if message.is_close() {
            return;
        }
    }
}

/// Plays the script and then keeps the connection open. Only returns when a message
/// could not be sent, which means the client is gone.
async fn play_then_wait(
    outgoing: &mut (impl Sink<Message> + Unpin),
    script: &WebSocketScript,
    variables: Option<&Variables<'_>>,
    delay: Option<Duration>,
) {
    if play(outgoing, script, variables, delay).await.is_ok() {
        pending::<()>().await;
    }
}

/// Sends the connect messages at once, and then the periodic ones, the first of them one
/// interval later.
async fn play<Outgoing: Sink<Message> + Unpin>(
    outgoing: &mut Outgoing,
    script: &WebSocketScript,
    variables: Option<&Variables<'_>>,
    delay: Option<Duration>,
) -> Result<(), Outgoing::Error> {
    if let Some(delay) = delay {
        sleep(delay).await;
    }

    for message in &script.on_connect {
        outgoing.send(filled(message, variables)).await?;
    }

    let Some(periodic) = &script.periodic else {
        return Ok(());
    };
    let mut ticks = interval_at(Instant::now() + periodic.interval, periodic.interval);
    // A client that reads slowly gets its messages late, not in a burst.
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        for message in &periodic.messages {
            ticks.tick().await;
            outgoing.send(filled(message, variables)).await?;
        }

        if !periodic.repeat {
            return Ok(());
        }
    }
}

/// The frame to send for a message of the script.
///
/// Placeholders are filled at this moment, so `{{timestamp}}` is the time of sending.
/// Without variables the frame shares the text the script holds.
fn filled(message: &Message, variables: Option<&Variables<'_>>) -> Message {
    match (variables, message.to_str()) {
        (Some(variables), Ok(template)) => Message::text(replace_variables(template, variables)),
        _ => message.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::pin::pin;
    use futures_util::sink;
    use super::*;

    fn script(json: &str) -> WebSocketScript {
        WebSocketScript::parse(json.as_bytes()).expect("the script is valid")
    }

    async fn played(script: &WebSocketScript, variables: Option<&Variables<'_>>) -> Vec<String> {
        let mut sent: Vec<Message> = Vec::new();

        play(&mut sent, script, variables, None)
            .await
            .expect("a list takes every message");

        sent.iter()
            .map(|message| message.to_str().expect("a text frame").to_string())
            .collect()
    }

    #[tokio::test]
    async fn connect_messages_go_first_and_periodic_ones_follow_in_order() {
        let script = script(
            r#"{ "onConnect": ["hello", "ready"], "periodic": { "intervalMs": 1, "messages": ["one", "two"] } }"#,
        );

        assert_eq!(played(&script, None).await, ["hello", "ready", "one", "two"]);
    }

    #[tokio::test]
    async fn placeholders_are_filled_only_when_there_are_variables() {
        let script = script(r#"{ "onConnect": [{ "room": "{{room}}" }] }"#);
        let variables = Variables::from([(Cow::Borrowed("room"), Cow::Borrowed("lobby"))]);

        assert_eq!(played(&script, Some(&variables)).await, [r#"{"room":"lobby"}"#]);
        assert_eq!(played(&script, None).await, [r#"{"room":"{{room}}"}"#]);
    }

    #[tokio::test]
    async fn playing_stops_when_the_client_is_gone() {
        let script = script(r#"{ "periodic": { "intervalMs": 1, "loop": true, "messages": ["tick"] } }"#);
        let mut gone = pin!(sink::unfold((), |(), _message: Message| async { Err::<(), _>("the client is gone") }));

        assert!(play(&mut gone, &script, None, None).await.is_err());
    }
}
