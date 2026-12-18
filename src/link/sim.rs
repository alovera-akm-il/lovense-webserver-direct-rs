//! Pretend toys, for tests and for trying the page without hardware (`--sim`). They answer like the real ones did, remember
//! what they were last told, and can be made to drop their link while still "vibrating".

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use futures_util::future::BoxFuture;
use tokio::sync::mpsc;

use super::{Conn, Connected, Found, LinkEvent, ToyLink};
use crate::{model::Model, protocol};

struct SimToy {
    name: String,
    model: Model,
    battery: u8,
    /// What the toy is doing now: one level per motor.
    levels: Vec<u8>,
    /// Out of range or off: it cannot be found or connected.
    away: bool,
    events: Option<mpsc::UnboundedSender<LinkEvent>>,
    /// Every command it was sent, in order.
    log: Vec<String>,
    /// Connected, but hung: it neither answers nor does what it is told, and carries on as it was.
    mute: bool,
}

#[derive(Default)]
struct World {
    toys: HashMap<String, SimToy>,
}

/// Controls the simulation from outside.
#[derive(Clone, Default)]
pub struct SimHandle {
    w: Arc<Mutex<World>>,
}

impl SimHandle {
    pub fn add(&self, address: &str, name: &str, model: Model) {
        let n = model.motors();
        self.w.lock().unwrap().toys.insert(address.to_string(), SimToy { name: name.into(), model, battery: 80, levels: vec![0; n], away: false, events: None, log: vec![], mute: false });
    }
    /// What the toy is doing now.
    pub fn levels(&self, address: &str) -> Vec<u8> {
        self.w.lock().unwrap().toys.get(address).map(|t| t.levels.clone()).unwrap_or_default()
    }
    pub fn log(&self, address: &str) -> Vec<String> {
        self.w.lock().unwrap().toys.get(address).map(|t| t.log.clone()).unwrap_or_default()
    }
    pub fn set_battery(&self, address: &str, b: u8) {
        if let Some(t) = self.w.lock().unwrap().toys.get_mut(address) {
            t.battery = b;
        }
    }
    /// The link drops. The toy keeps doing whatever it was doing, and cannot be reached.
    pub fn drop_link(&self, address: &str) {
        if let Some(t) = self.w.lock().unwrap().toys.get_mut(address) {
            t.away = true;
            if let Some(tx) = t.events.take() {
                let _ = tx.send(LinkEvent::Lost);
            }
        }
    }
    /// The toy stays connected but hangs: it stops answering and ignores what it is told. `false` brings it back.
    pub fn mute(&self, address: &str, on: bool) {
        if let Some(t) = self.w.lock().unwrap().toys.get_mut(address) {
            t.mute = on;
        }
    }
    /// It is back in range (still doing what it was doing).
    pub fn bring_back(&self, address: &str) {
        if let Some(t) = self.w.lock().unwrap().toys.get_mut(address) {
            t.away = false;
        }
    }
}

pub struct SimLink {
    h: SimHandle,
}

impl SimLink {
    pub fn new(h: SimHandle) -> SimLink {
        SimLink { h }
    }
    /// Two toys like the user's: an Edge 2 and a Hush 2.
    pub fn demo() -> (SimLink, SimHandle) {
        let h = SimHandle::default();
        h.add("SIM:00:00:00:00:01", "Edger", Model::Edge);
        h.add("SIM:00:00:00:00:02", "Hush2_17", Model::Hush);
        (SimLink::new(h.clone()), h)
    }
}

struct SimConn {
    address: String,
    h: SimHandle,
}

impl Conn for SimConn {
    fn write<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut w = self.h.w.lock().unwrap();
            let t = w.toys.get_mut(&self.address).ok_or("no such toy")?;
            if t.away || t.events.is_none() {
                return Err("the link is down".into());
            }
            t.log.push(data.to_string());
            if t.mute {
                return Ok(());
            }
            let reply = match data.trim_end_matches(';') {
                "DeviceType" => format!("{}:243:AABBCCDDEEFF;", match t.model { Model::Edge => "P", Model::Hush => "Z", Model::Machine => "FS" }),
                "Battery" => format!("{};", t.battery),
                s if s.starts_with("Vibrate") => {
                    let (key, val) = s.split_once(':').unwrap_or((s, "0"));
                    let v = val.parse::<u8>().unwrap_or(0).min(20);
                    match key {
                        "Vibrate1" => {
                            t.levels[0] = v;
                            format!("{s};;")
                        }
                        "Vibrate2" if t.levels.len() > 1 => {
                            t.levels[1] = v;
                            format!("{s};;")
                        }
                        _ => {
                            t.levels.iter_mut().for_each(|l| *l = v);
                            "OK;".into()
                        }
                    }
                }
                _ => "ERR;".into(),
            };
            if let Some(tx) = &t.events {
                let _ = tx.send(LinkEvent::Reply(reply));
            }
            Ok(())
        })
    }
    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(t) = self.h.w.lock().unwrap().toys.get_mut(&self.address) {
                t.events = None;
            }
        })
    }
}

impl ToyLink for SimLink {
    fn name(&self) -> &'static str {
        "simulated"
    }
    fn scan(&self, _secs: f32) -> BoxFuture<'_, Result<Vec<Found>, String>> {
        Box::pin(async move {
            let w = self.h.w.lock().unwrap();
            let mut v: Vec<Found> = w.toys.iter().filter(|(_, t)| !t.away).map(|(a, t)| Found { address: a.clone(), name: Some(t.name.clone()), rssi: Some(-60), model: Some(t.model) }).collect();
            v.sort_by(|a, b| a.address.cmp(&b.address));
            Ok(v)
        })
    }
    fn connect<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<Connected, String>> {
        Box::pin(async move {
            let mut w = self.h.w.lock().unwrap();
            let t = w.toys.get_mut(address).ok_or("it has not been heard yet")?;
            if t.away {
                return Err("could not connect: out of range".into());
            }
            let (tx, rx) = mpsc::unbounded_channel();
            t.events = Some(tx);
            let _ = protocol::DEVICE_TYPE;
            Ok(Connected { conn: Arc::new(SimConn { address: address.to_string(), h: self.h.clone() }), events: rx })
        })
    }
}
