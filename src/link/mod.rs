//! How the program reaches toys. The engine never sees Bluetooth: it works through these traits, so the same program can use
//! the computer's own adapter (`bluez`), pretend toys (`sim`), and later an ESP32 relay.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::sync::mpsc;

use crate::model::Model;

#[cfg(feature = "bluetooth")]
pub mod bluez;
#[cfg_attr(not(feature = "bluetooth"), allow(dead_code))]
pub mod scan_gate;
pub mod sim;

/// A toy heard while scanning.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Found {
    pub address: String,
    pub name: Option<String>,
    pub rssi: Option<i16>,
    /// Guessed from the name or what is known; `None` if not known until connected.
    pub model: Option<Model>,
}

/// Something that happened on an open link.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    /// A reply from the toy, such as `OK;`.
    Reply(String),
    /// Signal strength of the live link, in dBm.
    Rssi(i16),
    /// The link ended without being asked to.
    Lost,
}

pub trait Conn: Send + Sync {
    /// Writes one command and returns when it has been handed to the toy.
    fn write<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn disconnect(&self) -> BoxFuture<'_, ()>;
}

pub struct Connected {
    pub conn: Arc<dyn Conn>,
    pub events: mpsc::UnboundedReceiver<LinkEvent>,
}

pub trait ToyLink: Send + Sync {
    fn name(&self) -> &'static str;
    /// Looks for toys for about `secs` seconds.
    fn scan(&self, secs: f32) -> BoxFuture<'_, Result<Vec<Found>, String>>;
    fn connect<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<Connected, String>>;
}
