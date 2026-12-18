//! The computer's own Bluetooth, over BlueZ (`btleplug`), on an adapter chosen by address (hci numbering can change; the
//! address does not). Toys are found by the services they advertise, not by name (ours are called `Edger` and `Hush2_17`).
//! The firmware-update service on the toys is never written to.

use std::{collections::HashMap, sync::Arc, time::Duration};

use btleplug::{
    api::{Central, CentralEvent, CharPropFlags, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType},
    platform::{Adapter, Manager, Peripheral},
};
use futures_util::{StreamExt, future::BoxFuture};
use tokio::{
    sync::{OnceCell, mpsc},
    time::{interval, timeout_at},
};
use tracing::{debug, info};

use super::{
    Conn, Connected, Found, LinkEvent, ToyLink,
    scan_gate::{Radio, ScanGate},
};
use crate::{model::Model, protocol};

/// The adapter's scan, as the gate turns it on and off.
struct Scanner(Adapter);

impl Radio for Scanner {
    fn start(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            match self.0.start_scan(ScanFilter::default()).await {
                Ok(()) => Ok(()),
                // BlueZ says so when a scan is on already, which is all that was wanted
                Err(e) if e.to_string().to_lowercase().contains("already in progress") => {
                    debug!("a scan was already running; sharing it");
                    Ok(())
                }
                Err(e) => Err(format!("cannot start looking: {e}")),
            }
        })
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.0.stop_scan().await;
        })
    }
}

type Gate = Arc<ScanGate<Scanner>>;

pub struct BluezLink {
    /// An adapter's address (`AA:BB:..`) or name (`hci0`); empty means the first one.
    want: String,
    adapter: OnceCell<(Adapter, Option<u16>, Gate)>,
}

impl BluezLink {
    pub fn new(want: impl Into<String>) -> BluezLink {
        BluezLink { want: want.into(), adapter: OnceCell::new() }
    }

    async fn adapter(&self) -> Result<&(Adapter, Option<u16>, Gate), String> {
        self.adapter
            .get_or_try_init(|| async {
                let m = Manager::new().await.map_err(|e| format!("Bluetooth is not available: {e}"))?;
                let adapters = m.adapters().await.map_err(|e| format!("cannot list the Bluetooth adapters: {e}"))?;
                if adapters.is_empty() {
                    return Err("no Bluetooth adapter found (is Bluetooth on, and is the bluetooth service running?)".to_string());
                }
                let addrs = tokio::task::spawn_blocking(adapter_addresses).await.unwrap_or_default();
                let mut found = vec![];
                for a in adapters {
                    let info = a.adapter_info().await.unwrap_or_default();
                    let hci = info.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("").to_string();
                    let addr = addrs.get(&hci).cloned().unwrap_or_default();
                    debug!("adapter {info:?} ({hci}, {addr})");
                    found.push((a, hci, addr));
                }
                let w = self.want.trim();
                let pick = if w.is_empty() { found.into_iter().next() } else { found.into_iter().find(|(_, hci, addr)| hci.eq_ignore_ascii_case(w) || addr.eq_ignore_ascii_case(w)) };
                let (a, hci, addr) = pick.ok_or_else(|| format!("no Bluetooth adapter '{w}' (use its address, or a name like hci0)"))?;
                info!("using Bluetooth adapter {hci} {addr}");
                let idx = hci.strip_prefix("hci").and_then(|n| n.parse::<u16>().ok());
                let gate = ScanGate::new(Scanner(a.clone()));
                Ok((a, idx, gate))
            })
            .await
    }
}

/// `hci0` -> its address, from BlueZ over D-Bus.
fn adapter_addresses() -> HashMap<String, String> {
    use dbus::blocking::{Connection, stdintf::org_freedesktop_dbus::ObjectManager};
    let mut out = HashMap::new();
    let Ok(conn) = Connection::new_system() else { return out };
    let proxy = conn.with_proxy("org.bluez", "/", Duration::from_secs(5));
    let Ok(objs) = proxy.get_managed_objects() else { return out };
    for (path, ifaces) in objs {
        if let Some(props) = ifaces.get("org.bluez.Adapter1")
            && let Some(a) = props.get("Address").and_then(|v| v.0.as_str()) {
                out.insert(path.to_string().rsplit('/').next().unwrap_or("").to_string(), a.to_string());
            }
    }
    out
}

/// What an advertisement says about a device: whether it is a Lovense toy, and which model if the service shows it.
fn classify(name: Option<&str>, services: &[uuid::Uuid]) -> Option<Option<Model>> {
    let svc: Vec<String> = services.iter().map(|u| u.to_string()).collect();
    let by_service = svc.iter().any(|s| protocol::is_lovense_service(s));
    let by_name = name.is_some_and(|n| n.starts_with("LVS-") || n.starts_with("LOVE-"));
    (by_service || by_name).then(|| svc.iter().find_map(|s| protocol::model_from_service(s)))
}

async fn find(adapter: &Adapter, address: &str) -> Option<Peripheral> {
    adapter.peripherals().await.ok()?.into_iter().find(|p| p.address().to_string().eq_ignore_ascii_case(address))
}

impl ToyLink for BluezLink {
    fn name(&self) -> &'static str {
        "bluetooth"
    }

    fn scan(&self, secs: f32) -> BoxFuture<'_, Result<Vec<Found>, String>> {
        Box::pin(async move {
            let (adapter, _, gate) = self.adapter().await?;
            // BlueZ remembers every device it has ever heard, so the list says nothing about what is on now. A device is on if
            // it sends a signal-strength update while this scan runs.
            let mut events = adapter.events().await.map_err(|e| format!("cannot listen for devices: {e}"))?;
            let hold = gate.hold().await?;
            let mut heard: HashMap<_, i16> = HashMap::new();
            let end = tokio::time::Instant::now() + Duration::from_secs_f32(secs);
            while let Ok(Some(ev)) = timeout_at(end, events.next()).await {
                if let CentralEvent::RssiUpdate { id, rssi } = ev {
                    heard.insert(id, rssi);
                }
            }
            let peripherals = adapter.peripherals().await.map_err(|e| format!("cannot list what was heard: {e}"))?;
            drop(hold);
            let mut out = vec![];
            for p in peripherals {
                let Ok(Some(props)) = p.properties().await else { continue };
                let name = props.local_name.as_deref().or(props.advertisement_name.as_deref());
                let Some(model) = classify(name, &props.services) else { continue };
                let Some(rssi) = heard.get(&p.id()).copied() else { continue };
                out.push(Found { address: p.address().to_string().to_uppercase(), name: name.map(String::from), rssi: Some(rssi), model });
            }
            Ok(out)
        })
    }

    fn connect<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<Connected, String>> {
        Box::pin(async move {
            let (adapter, hci, gate) = self.adapter().await?;
            let mut p = find(adapter, address).await;
            if p.is_none() {
                // not heard since this run started: look for it for a few seconds, sharing the scan with any other toy that is
                let _hold = gate.hold().await?;
                for _ in 0..16 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    p = find(adapter, address).await;
                    if p.is_some() {
                        break;
                    }
                }
            }
            let p = p.ok_or_else(|| "it has not been heard (is it on, and in range?)".to_string())?;
            if let Ok(Some(props)) = p.properties().await {
                let name = props.local_name.as_deref().or(props.advertisement_name.as_deref());
                if classify(name, &props.services).is_none() && !p.is_connected().await.unwrap_or(false) {
                    return Err("that is not a Lovense toy".into());
                }
            }
            let events = adapter.events().await.map_err(|e| format!("cannot listen for the link: {e}"))?;
            p.connect().await.map_err(|e| format!("could not connect: {e}"))?;
            if let Err(e) = p.discover_services().await {
                let _ = p.disconnect().await;
                return Err(format!("could not read its services: {e}"));
            }
            // the toy's own service, never the firmware-update one; write and notify characteristics by their properties
            let chars = p.characteristics();
            let service = p.services().into_iter().map(|s| s.uuid).find(|u| protocol::is_lovense_service(&u.to_string()));
            let Some(service) = service else {
                let _ = p.disconnect().await;
                return Err("it has no Lovense service".into());
            };
            let in_svc = |f: CharPropFlags| chars.iter().find(|c| c.service_uuid == service && c.properties.intersects(f)).cloned();
            let (Some(tx), Some(rx)) = (in_svc(CharPropFlags::WRITE | CharPropFlags::WRITE_WITHOUT_RESPONSE), in_svc(CharPropFlags::NOTIFY)) else {
                let _ = p.disconnect().await;
                return Err("it does not have the write and notify characteristics".into());
            };
            let mut last = String::new();
            let mut ok = false;
            for _ in 0..4 {
                match p.subscribe(&rx).await {
                    Ok(()) => {
                        ok = true;
                        break;
                    }
                    Err(e) => {
                        last = e.to_string();
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            }
            if !ok {
                let _ = p.disconnect().await;
                return Err(format!("could not turn its notifications on: {last}"));
            }
            let notifications = p.notifications().await.map_err(|e| format!("could not listen to it: {e}"))?;
            // with a response where the toy allows it, so a write that fails is known to have failed
            let wtype = if tx.properties.contains(CharPropFlags::WRITE) { WriteType::WithResponse } else { WriteType::WithoutResponse };
            let (etx, erx) = mpsc::unbounded_channel();
            let (rx_uuid, id, addr, hci) = (rx.uuid, p.id(), address.to_string(), *hci);
            let watch = p.clone();
            tokio::spawn(async move {
                let (mut notifications, mut events) = (notifications, events);
                let mut check = interval(Duration::from_secs(2));
                let mut rssi = interval(Duration::from_secs(4));
                loop {
                    tokio::select! {
                        n = notifications.next() => match n {
                            Some(n) if n.uuid == rx_uuid => { if etx.send(LinkEvent::Reply(String::from_utf8_lossy(&n.value).to_string())).is_err() { break; } }
                            Some(_) => {}
                            None => { let _ = etx.send(LinkEvent::Lost); break; }
                        },
                        e = events.next() => match e {
                            Some(CentralEvent::DeviceDisconnected(d)) if d == id => { let _ = etx.send(LinkEvent::Lost); break; }
                            None => { let _ = etx.send(LinkEvent::Lost); break; }
                            _ => {}
                        },
                        _ = check.tick() => {
                            if !watch.is_connected().await.unwrap_or(false) { let _ = etx.send(LinkEvent::Lost); break; }
                        }
                        _ = rssi.tick() => {
                            if let Some(h) = hci {
                                let a = addr.clone();
                                if let Ok(Some(r)) = tokio::task::spawn_blocking(move || hci_rssi(h, &a)).await
                                    && etx.send(LinkEvent::Rssi(r)).is_err() { break; }
                            }
                        }
                        _ = etx.closed() => break,
                    }
                }
            });
            Ok(Connected { conn: Arc::new(BleConn { p, tx, wtype }), events: erx })
        })
    }
}

struct BleConn {
    p: Peripheral,
    tx: Characteristic,
    wtype: WriteType,
}

impl Conn for BleConn {
    fn write<'a>(&'a self, data: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.p.write(&self.tx, data.as_bytes(), self.wtype).await.map_err(|e| e.to_string()) })
    }
    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.p.disconnect().await;
        })
    }
}

/// Signal strength (dBm) of a live LE connection, read from the controller through a raw HCI socket (no privileges needed).
/// `None` if there is no such connection or the controller does not answer.
pub fn hci_rssi(hci: u16, address: &str) -> Option<i16> {
    const HCIGETCONNINFO: libc::c_ulong = 0x800448D5;
    const LE_LINK: u8 = 0x80;
    const READ_RSSI: u16 = 0x1405;
    let bytes: Vec<u8> = address.split(':').map(|h| u8::from_str_radix(h, 16)).collect::<Result<_, _>>().ok()?;
    if bytes.len() != 6 {
        return None;
    }
    unsafe {
        let fd = libc::socket(31 /* AF_BLUETOOTH */, libc::SOCK_RAW | libc::SOCK_CLOEXEC, 1 /* BTPROTO_HCI */);
        if fd < 0 {
            return None;
        }
        let close = |r: Option<i16>| {
            libc::close(fd);
            r
        };
        // sockaddr_hci: family, device, channel (0 = raw)
        let addr: [u16; 3] = [31, hci, 0];
        if libc::bind(fd, addr.as_ptr() as *const libc::sockaddr, 6) < 0 {
            return close(None);
        }
        let tv = libc::timeval { tv_sec: 1, tv_usec: 0 };
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, &tv as *const _ as *const libc::c_void, std::mem::size_of::<libc::timeval>() as u32);
        let mut req = [0u8; 24];
        for (i, b) in bytes.iter().rev().enumerate() {
            req[i] = *b;
        }
        req[6] = LE_LINK;
        if libc::ioctl(fd, HCIGETCONNINFO, req.as_mut_ptr()) < 0 {
            return close(None);
        }
        let handle = u16::from_le_bytes([req[8], req[9]]);
        // only let the "command complete" event through
        let mut filter = [0u8; 16];
        filter[0..4].copy_from_slice(&(1u32 << 4).to_le_bytes());
        filter[4..8].copy_from_slice(&(1u32 << 0x0E).to_le_bytes());
        filter[12..14].copy_from_slice(&READ_RSSI.to_le_bytes());
        if libc::setsockopt(fd, 0 /* SOL_HCI */, 2 /* HCI_FILTER */, filter.as_ptr() as *const libc::c_void, 16) < 0 {
            return close(None);
        }
        let mut cmd = [0u8; 6];
        cmd[0] = 1; // command packet
        cmd[1..3].copy_from_slice(&READ_RSSI.to_le_bytes());
        cmd[3] = 2;
        cmd[4..6].copy_from_slice(&handle.to_le_bytes());
        if libc::write(fd, cmd.as_ptr() as *const libc::c_void, 6) < 0 {
            return close(None);
        }
        let mut ev = [0u8; 64];
        let n = libc::read(fd, ev.as_mut_ptr() as *mut libc::c_void, 64);
        close(if n >= 10 && ev[6] == 0 { Some(ev[9] as i8 as i16) } else { None })
    }
}
