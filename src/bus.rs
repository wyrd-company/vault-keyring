//! The Secret Service on the session bus: answers requests from the
//! [`Keyring`], and leaves when nothing uses it.
//!
//! Requests are read from the connection and answered here, not by zbus's
//! object server, for two reasons. An item can appear or go on another
//! machine at any time, so its object is looked up at each request. And the
//! process has to know when every request delivered to it has been answered
//! before it exits.

mod introspect;
mod service;
mod session;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::task::JoinSet;
use tokio::time::Instant;
use zbus::message::Type;
use zbus::{Connection, Message, MessageStream};

use crate::keyring::{Caller, Keyring};
use service::Service;

pub const BUS_NAME: &str = "org.freedesktop.secrets";
/// The bus itself.
pub const BUS: &str = "org.freedesktop.DBus";
pub const BUS_PATH: &str = "/org/freedesktop/DBus";

/// Why the service stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// Nothing used the keyring for the idle timeout.
    Idle,
    /// The bus closed the connection.
    BusClosed,
}

#[derive(Debug)]
pub enum ServeError {
    /// Another process is the keyring on this bus.
    NameTaken,
    Bus(zbus::Error),
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServeError::NameTaken => write!(f, "another program already provides {BUS_NAME} on the session bus"),
            ServeError::Bus(error) => write!(f, "the session bus failed: {error}"),
        }
    }
}

impl std::error::Error for ServeError {}

impl From<zbus::Error> for ServeError {
    fn from(error: zbus::Error) -> ServeError {
        ServeError::Bus(error)
    }
}

/// Provides the keyring on a bus until nothing has used it for
/// `idle_timeout`, or the bus closes.
pub async fn serve(connection: Connection, keyring: Keyring, idle_timeout: Duration) -> Result<Ended, ServeError> {
    let mut messages = MessageStream::from(&connection);
    let service = Arc::new(Service::new(connection.clone(), keyring));
    // Callers that leave are watched for before any can arrive.
    let gone = format!("type='signal',sender='{BUS}',interface='{BUS}',member='NameOwnerChanged',arg2=''");
    connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "AddMatch", &(gone,)).await?;
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    let reply = connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "RequestName", &(BUS_NAME, DO_NOT_QUEUE)).await?;
    if reply.body().deserialize::<u32>()? != PRIMARY_OWNER {
        return Err(ServeError::NameTaken);
    }

    let mut answers = JoinSet::new();
    let mut last_request = Instant::now();
    // The request to give up the name, once it is sent.
    let mut release = None;
    loop {
        let idle = release.is_none() && answers.is_empty() && !service.is_in_use();
        tokio::select! {
            message = messages.next() => {
                let Some(Ok(message)) = message else { return Ok(Ended::BusClosed) };
                match message.message_type() {
                    Type::MethodCall => {
                        last_request = Instant::now();
                        let service = service.clone();
                        if let Some(sender) = message.header().sender() {
                            service.connected(&Caller(sender.to_string()));
                        }
                        answers.spawn(async move { service.answer(&message).await });
                    }
                    Type::Signal => {
                        if let Some(caller) = who_left(&message) {
                            service.disconnected(&caller);
                        }
                    }
                    // The bus delivers in order, so every request sent to the
                    // name has arrived by the time its release is confirmed.
                    Type::MethodReturn | Type::Error if release.is_some() && message.header().reply_serial() == release => break,
                    _ => {}
                }
            }
            Some(_) = answers.join_next() => {}
            () = tokio::time::sleep_until(last_request + idle_timeout), if idle => {
                service.leave();
                let message = Message::method_call(BUS_PATH, "ReleaseName")
                    .destination(BUS)
                    .interface(BUS)
                    .build(&(BUS_NAME,))?;
                release = Some(message.primary_header().serial_num());
                connection.send(&message).await?;
            }
        }
    }
    while answers.join_next().await.is_some() {}
    connection.flush().await?;
    Ok(Ended::Idle)
}

/// The connection that a `NameOwnerChanged` signal says has left the bus.
fn who_left(message: &Message) -> Option<Caller> {
    let header = message.header();
    if header.sender()?.as_str() != BUS || header.member()?.as_str() != "NameOwnerChanged" {
        return None;
    }
    let body = message.body();
    let (name, _, owner): (&str, &str, &str) = body.deserialize().ok()?;
    (name.starts_with(':') && owner.is_empty()).then(|| Caller(name.to_owned()))
}
