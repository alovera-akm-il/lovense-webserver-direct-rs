//! The running program: the engine, the saved files, one task for each toy's Bluetooth link, and the clock that drives them.
//! The HTTP API (`api.rs`) is a thin layer over the methods here, so tests and the page see the same behaviour.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{interval, sleep, timeout},
};
use tracing::{debug, info, warn};

use crate::{
    awake::Awake,
    config::{Entry, Resume, ToyConf},
    engine::{Core, Effect, Jump, LinkState},
    error::ApiError,
    hold::{HoldKind, HoldSettings},
    link::{Found, LinkEvent, ToyLink},
    model::*,
    placement::{self, Placements},
    protocol::{self, Reply},
    store::{Kind, Store},
    upload,
};

/// What a PATCH on a toy may change about carrying on after a dropped link; what it leaves out stays as it is.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumePatch {
    pub on: Option<bool>,
    pub within_secs: Option<u32>,
    pub ramp_secs: Option<u32>,
}

impl ResumePatch {
    /// The setting after this change, or why it is refused.
    pub fn applied_to(&self, mut r: Resume) -> Result<Resume, ApiError> {
        if let Some(v) = self.on {
            r.on = v;
        }
        if let Some(v) = self.within_secs {
            if !(1..=Resume::WITHIN_MAX).contains(&v) {
                return Err(ApiError::invalid(format!("resume.withinSecs is 1 to {}", Resume::WITHIN_MAX)));
            }
            r.within_secs = v;
        }
        if let Some(v) = self.ramp_secs {
            if v > Resume::RAMP_MAX {
                return Err(ApiError::invalid(format!("resume.rampSecs is 0 to {}", Resume::RAMP_MAX)));
            }
            r.ramp_secs = v;
        }
        Ok(r)
    }
}

/// A message for the event stream.
#[derive(Clone, Debug)]
pub struct Ev {
    pub name: &'static str,
    pub data: String,
}

enum WCmd {
    /// Stop now. The answer says whether the toy took it.
    Stop(Option<oneshot::Sender<bool>>),
    /// The toy has stopped answering: drop the link and connect again.
    Reconnect,
}

struct Worker {
    want: watch::Sender<bool>,
    cmd: mpsc::UnboundedSender<WCmd>,
    levels: watch::Sender<Option<Vec<u8>>>,
    handle: JoinHandle<()>,
}

pub struct App {
    pub core: Mutex<Core>,
    pub store: Mutex<Store>,
    link: Arc<dyn ToyLink>,
    pub events: broadcast::Sender<Ev>,
    workers: Mutex<HashMap<String, Worker>>,
    /// Why the last connection attempt for each toy failed, and how many in a row have failed.
    errors: Mutex<HashMap<String, (String, u32)>>,
    scan: Mutex<Vec<Found>>,
    awake: Mutex<Awake>,
    pub started: Instant,
    reconnect_ms: std::sync::atomic::AtomicU64,
    /// The addresses the program is listening on, set by `main`; empty until it is (as in most tests).
    listening: Mutex<Vec<std::net::IpAddr>>,
    /// Where each Backoff, Defer and Cooldown press is written down for an audit to read; off until told.
    audit: crate::audit::EventLog,
    placement_file: crate::audit::PlacementFile,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_WAIT: Duration = Duration::from_secs(5);
/// Connection attempts, a second apart, before `connect` reports failure (the toy keeps trying in the background).
const QUICK_TRIES: u32 = 3;
/// How often each connected toy is asked for its battery. The answer is also how the watchdog knows it is still there.
const PROBE_EVERY: Duration = Duration::from_secs(3);

impl App {
    /// Builds the program around a link and a store. Nothing is started, and no toy is touched, until `run` is called.
    pub fn new(link: Arc<dyn ToyLink>, store: Store) -> Arc<App> {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7);
        let mut core = Core::new(&store.prefs.toys, seed);
        // before the workspace, so that what it restores is capped
        match placement::load(&store.dir.placements_path()) {
            Ok(p) => {
                let _ = core.set_placements(p);
            }
            Err(e) => warn!("placements.json cannot be read ({e}); toys with a placement are held at level 0"),
        }
        core.restore(&store.load_workspace());
        core.holds = store.prefs.holds;
        core.set_fold_after(store.prefs.ui.fold_offline_mins);
        core.set_watchdog(store.prefs.safety.silent_secs as f64, store.prefs.safety.escalate_secs as f64);
        let (events, _) = broadcast::channel(256);
        let app = Arc::new(App { core: Mutex::new(core), store: Mutex::new(store), link, events, workers: Mutex::new(HashMap::new()), errors: Mutex::new(HashMap::new()), scan: Mutex::new(vec![]), awake: Mutex::new(Awake::default()), started: Instant::now(), reconnect_ms: std::sync::atomic::AtomicU64::new(RECONNECT_WAIT.as_millis() as u64), listening: Mutex::new(vec![]), audit: crate::audit::EventLog::off(), placement_file: crate::audit::PlacementFile::off() });
        app.refresh_library();
        app
    }

    /// Starts the clock and each toy's link task. With `stopOnStart`, every toy set to connect automatically is connected
    /// and told to stop, so a toy left running by an earlier crash is quietened if it can be reached.
    pub fn run(self: &Arc<Self>) {
        let (auto, stop_on_start): (Vec<ToyConf>, bool) = {
            let s = lock(&self.store);
            (s.prefs.toys.clone(), s.prefs.safety.stop_on_start)
        };
        for t in &auto {
            self.spawn_worker(&t.id, stop_on_start && t.auto_connect);
        }
        let app = self.clone();
        tokio::spawn(async move { app.ticker().await });
    }

    fn spawn_worker(self: &Arc<Self>, id: &str, want: bool) {
        let (want_tx, want_rx) = watch::channel(want);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (lv_tx, lv_rx) = watch::channel(None);
        let app = self.clone();
        let tid = id.to_string();
        let handle = tokio::spawn(async move { toy_task(app, tid, want_rx, cmd_rx, lv_rx).await });
        lock(&self.workers).insert(id.to_string(), Worker { want: want_tx, cmd: cmd_tx, levels: lv_tx, handle });
        lock(&self.core).set_searching(id, want);
    }

    /// How long a toy waits before reconnecting after its link drops or a connection attempt fails (5 s unless tests shorten it).
    pub fn set_reconnect_wait(&self, d: Duration) {
        self.reconnect_ms.store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }
    fn reconnect_wait(&self) -> Duration {
        Duration::from_millis(self.reconnect_ms.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_want(&self, id: &str, want: bool) {
        if let Some(w) = lock(&self.workers).get(id) {
            w.want.send_replace(want);
        }
        lock(&self.core).set_searching(id, want);
    }

    fn emit(&self, name: &'static str, data: Value) {
        let _ = self.events.send(Ev { name, data: data.to_string() });
    }

    // ---- the clock ----

    async fn ticker(self: Arc<Self>) {
        let mut iv = interval(Duration::from_millis(100));
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut sent_rev, mut sent_ws, mut last_tick_ev, mut last_ws_save) = (0u64, 0u64, Instant::now(), Instant::now());
        loop {
            iv.tick().await;
            let now = Instant::now();
            let (fx, notices, rev, ws_rev, playing, tick_json, state_json, placed) = {
                let mut c = lock(&self.core);
                let fx = c.tick(now);
                let notices = c.take_notices();
                let rev = c.rev;
                let send_tick = now.duration_since(last_tick_ev) >= Duration::from_millis(250);
                (fx, notices, rev, c.ws_rev, c.is_playing_any(), send_tick.then(|| c.tick_json()), (rev != sent_rev).then(|| c.state_json()), c.placement_metadata())
            };
            // kept true to what is set now, whatever changed it (a toy's edit, the placements, a loaded session)
            self.placement_file.write(&placed, false);
            self.dispatch(fx);
            for n in notices {
                match n.level {
                    "warn" => warn!("{}", n.message),
                    _ => info!("{}", n.message),
                }
                // a toy that started again by itself is part of what was asked of the toys, so the audit gets it too
                if n.code == "resumed" {
                    self.audit.record("resumed", json!({"toy": n.toy, "message": n.message}));
                }
                self.emit("notice", json!(n));
            }
            if let Some(s) = state_json {
                sent_rev = rev;
                self.emit("state", s);
            }
            if let Some(t) = tick_json {
                last_tick_ev = now;
                self.emit("tick", t);
            }
            let keep = lock(&self.store).prefs.safety.keep_awake;
            let awake_note = lock(&self.awake).update(keep && playing);
            if let Some(m) = awake_note {
                self.emit("notice", json!({"level": "warn", "toy": null, "code": "keep_awake_failed", "message": m}));
            }
            if ws_rev != sent_ws && now.duration_since(last_ws_save) >= Duration::from_secs(5) {
                sent_ws = ws_rev;
                last_ws_save = now;
                let w = lock(&self.core).workspace();
                if let Err(e) = lock(&self.store).save_workspace(&w) {
                    warn!("cannot save workspace.json: {e}");
                }
            }
        }
    }

    /// Hands the writes the engine asked for to each toy's task.
    pub fn dispatch(&self, fx: Vec<Effect>) {
        let w = lock(&self.workers);
        for e in fx {
            match e {
                Effect::Levels { toy, levels } => {
                    if let Some(x) = w.get(&toy) {
                        let _ = x.levels.send(Some(levels));
                    }
                }
                Effect::Stop { toy } => {
                    if let Some(x) = w.get(&toy) {
                        // a level still waiting to be written must not follow the stop
                        x.levels.send_replace(None);
                        let _ = x.cmd.send(WCmd::Stop(None));
                    }
                }
                Effect::Reconnect { toy } => {
                    if let Some(x) = w.get(&toy) {
                        let _ = x.cmd.send(WCmd::Reconnect);
                    }
                }
            }
        }
    }

    fn link_state(&self, id: &str, st: LinkState) {
        let fx = lock(&self.core).set_link(id, st);
        self.dispatch(fx);
    }

    /// Stops a toy and waits to hear whether the stop reached it.
    async fn send_stop(&self, id: &str, effect: Option<Effect>) -> bool {
        let Some(Effect::Stop { .. }) = effect else { return false };
        let (tx, rx) = oneshot::channel();
        {
            let w = lock(&self.workers);
            let Some(x) = w.get(id) else { return false };
            x.levels.send_replace(None);
            if x.cmd.send(WCmd::Stop(Some(tx))).is_err() {
                return false;
            }
        }
        matches!(timeout(Duration::from_secs(4), rx).await, Ok(Ok(true)))
    }

    /// Stops every toy and says, for each, whether the stop reached it. Used on shutdown too.
    pub async fn stop_all(&self) -> Value {
        let list = lock(&self.core).stop_all();
        let futs = list.into_iter().map(|(id, fx, _)| async move {
            let reached = self.send_stop(&id, fx).await;
            json!({"toy": id, "reached": reached})
        });
        let stopped = futures_util::future::join_all(futs).await;
        for s in &stopped {
            if s["reached"] == true {
                lock(&self.core).stop_confirmed(s["toy"].as_str().unwrap_or(""));
            } else {
                warn!("the stop did not reach {}", s["toy"]);
            }
        }
        json!({"stopped": stopped})
    }

    pub async fn stop_toy(&self, id: &str) -> Result<Value, ApiError> {
        let (fx, _) = lock(&self.core).stop_toy(id)?;
        let reached = self.send_stop(id, fx).await;
        if reached {
            lock(&self.core).stop_confirmed(id);
        }
        Ok(json!({"stopped": [{"toy": id, "reached": reached}]}))
    }

    // ---- reading ----

    /// Where to write down what is pressed (Backoff, Defer, Cooldown); none turns it off.
    pub fn set_event_log(&self, path: Option<std::path::PathBuf>) {
        self.audit.set_path(path);
    }

    /// Where to keep the file that says which placement each toy is in; none turns it off. Written at once.
    pub fn set_placement_file(&self, path: Option<std::path::PathBuf>) {
        self.placement_file.set_path(path);
        self.write_placement_file(true);
    }

    /// Writes the file, even if nothing changed when `force`: something is starting, and the file's time should say so.
    fn write_placement_file(&self, force: bool) {
        let now = lock(&self.core).placement_metadata();
        self.placement_file.write(&now, force);
    }

    fn record_holds(&self, ended: bool, records: &[crate::engine::HoldRecord]) {
        for r in records {
            let word = r.kind.label().to_lowercase();
            let event = if ended { format!("{word}_ended") } else { word };
            self.audit.record(&event, json!({"toy": r.toy, "name": r.name, "base": r.base, "levelBefore": r.before, "levelAfter": r.after}));
        }
    }

    /// Tells the program what it is listening on, so that it can say whether anything beyond this computer can reach it.
    pub fn set_listening(&self, addrs: Vec<std::net::IpAddr>) {
        *lock(&self.listening) = addrs;
    }

    /// The addresses beyond this computer that the program listens on, and whether a session may start with them open:
    /// it needs an access token, or `safety.allowOpenAccess`.
    fn exposure(&self) -> (Vec<String>, bool) {
        let open: Vec<String> = lock(&self.listening).iter().filter(|a| !a.is_loopback()).map(|a| a.to_string()).collect();
        let s = lock(&self.store);
        let covered = s.prefs.token.is_some() || s.prefs.safety.allow_open_access;
        (open, covered)
    }

    fn exposure_text(open: &[String]) -> String {
        format!("The program listens beyond this computer ({}) and no access token is set, so anyone who can reach it could drive the toys. Set a token (lovensectl.py settings set token SECRET), listen only on this computer (settings set bind loopback --yes), or allow it (settings set allowOpenAccess on --yes).", open.join(", "))
    }

    /// The check before anything that starts a toy moving: refused if the program can be reached from beyond this computer
    /// and nothing protects it.
    fn check_exposure(&self) -> Result<(), ApiError> {
        let (open, covered) = self.exposure();
        if open.is_empty() || covered {
            return Ok(());
        }
        warn!("refused to start a toy: listening on {} with no access token", open.join(", "));
        Err(ApiError::new(StatusCode::CONFLICT, "open_network", Self::exposure_text(&open)).with("listening", open))
    }

    fn exposure_warning(&self) -> Option<Value> {
        let (open, covered) = self.exposure();
        (!open.is_empty() && !covered).then(|| json!({"code": "open_network", "message": format!("Starting is refused. {}", Self::exposure_text(&open))}))
    }

    pub fn state(&self) -> Value {
        let mut v = lock(&self.core).state_json();
        if let (Some(w), Some(a)) = (v["warnings"].as_array_mut(), self.exposure_warning()) {
            w.insert(0, a);
        }
        let s = lock(&self.store);
        v["ui"] = json!(s.prefs.ui);
        v["link"] = json!(self.link.name());
        v["awake"] = json!(lock(&self.awake).status());
        v
    }
    pub fn toy_json(&self, id: &str) -> Result<Value, ApiError> {
        let c = lock(&self.core);
        Ok(c.toy_json(c.toy(id)?))
    }
    pub fn toys_json(&self) -> Value {
        let c = lock(&self.core);
        json!({"toys": c.toys.iter().map(|t| c.toy_json(t)).collect::<Vec<_>>()})
    }

    // ---- toys ----

    pub async fn scan(&self, secs: f32) -> Result<Value, ApiError> {
        let secs = secs.clamp(1.0, 60.0);
        let found = self.link.scan(secs).await.map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, "link_error", e))?;
        *lock(&self.scan) = found.clone();
        Ok(self.scan_json())
    }
    pub fn scan_json(&self) -> Value {
        let known: Vec<String> = lock(&self.core).toys.iter().map(|t| t.address.to_uppercase()).collect();
        let list: Vec<Value> = lock(&self.scan).iter().map(|f| {
            let mut v = json!(f);
            v["known"] = json!(known.contains(&f.address.to_uppercase()));
            v
        }).collect();
        json!({"found": list})
    }

    pub fn add_toy(self: &Arc<Self>, address: &str, name: &str, model: Option<Model>) -> Result<Value, ApiError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return Err(ApiError::invalid("a toy's name is 1 to 40 characters"));
        }
        let model = model.or_else(|| lock(&self.scan).iter().find(|f| f.address.eq_ignore_ascii_case(address)).and_then(|f| f.model)).ok_or_else(|| ApiError::invalid("say which model it is: edge, hush or machine"))?;
        let address = address.trim().to_uppercase();
        if address.is_empty() || address.len() > 64 {
            return Err(ApiError::invalid("an address is needed"));
        }
        let conf = {
            let mut s = lock(&self.store);
            if s.prefs.toys.iter().any(|t| t.address.eq_ignore_ascii_case(&address)) {
                return Err(ApiError::new(StatusCode::CONFLICT, "conflict", "that toy is already added"));
            }
            let base = slugify(name);
            let mut id = base.clone();
            let mut n = 2;
            while s.prefs.toys.iter().any(|t| t.id == id) {
                id = format!("{base}-{n}");
                n += 1;
            }
            let conf = ToyConf { id, name: name.into(), model, max_level: model.default_max(), link: "local".into(), address, auto_connect: true, placement: None, resume: Default::default() };
            s.prefs.toys.push(conf.clone());
            s.save_prefs().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
            conf
        };
        lock(&self.core).add_toy(&conf)?;
        self.spawn_worker(&conf.id, false);
        self.toy_json(&conf.id)
    }

    pub fn patch_toy(&self, id: &str, name: Option<String>, max_level: Option<u8>, auto_connect: Option<bool>, placement: Option<String>, resume: Option<ResumePatch>) -> Result<Value, ApiError> {
        if let Some(n) = &name
            && (n.trim().is_empty() || n.chars().count() > 40 || n.chars().any(char::is_control)) {
                return Err(ApiError::invalid("a toy's name is 1 to 40 characters"));
            }
        if max_level.is_some_and(|m| m > LEVEL_MAX) {
            return Err(ApiError::invalid("maxLevel is 0 to 20"));
        }
        let was_auto = lock(&self.core).toy(id)?.auto_connect;
        // checked before anything is changed, so that a refusal changes nothing
        let resume = match resume {
            Some(r) => Some(r.applied_to(lock(&self.core).toy(id)?.resume)?),
            None => None,
        };
        // first, as it is the change that can be refused; an empty name means no placement
        if let Some(p) = placement {
            lock(&self.core).set_placement(id, Some(p).filter(|p| !p.is_empty()))?;
        }
        lock(&self.core).rename_toy(id, name.map(|n| n.trim().to_string()), max_level)?;
        if let Some(on) = auto_connect {
            lock(&self.core).set_auto_connect(id, on)?;
        }
        if let Some(r) = resume {
            lock(&self.core).set_resume(id, r)?;
            info!("{id}: carrying on after a dropped link is {} (back within {} s, climbing over {} s)", if r.on { "on" } else { "off" }, r.within_secs, r.ramp_secs);
        }
        let t = {
            let c = lock(&self.core);
            let t = c.toy(id)?;
            (t.name.clone(), t.max_level, t.auto_connect, t.link, t.placement.clone(), t.resume)
        };
        let mut s = lock(&self.store);
        if let Some(x) = s.prefs.toys.iter_mut().find(|x| x.id == id) {
            x.name = t.0;
            x.max_level = t.1;
            x.auto_connect = t.2;
            x.placement = t.4;
            x.resume = t.5;
        }
        s.save_prefs().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
        drop(s);
        // only when the setting changes: switched on, start looking for the toy now; switched off, stop looking, but never drop
        // a toy that is connected or whose link was lost
        match (auto_connect, was_auto, t.3) {
            (Some(true), false, LinkState::Disconnected) => self.set_want(id, true),
            (Some(false), true, LinkState::Disconnected | LinkState::Connecting) => self.set_want(id, false),
            _ => {}
        }
        self.toy_json(id)
    }

    pub fn forget_toy(&self, id: &str) -> Result<Value, ApiError> {
        lock(&self.core).remove_toy(id)?;
        if let Some(w) = lock(&self.workers).remove(id) {
            w.handle.abort();
        }
        let mut s = lock(&self.store);
        s.prefs.toys.retain(|t| t.id != id);
        s.save_prefs().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
        Ok(json!({"forgot": id}))
    }

    /// Connects and waits for the result.
    pub async fn connect(&self, id: &str) -> Result<Value, ApiError> {
        lock(&self.core).toy(id)?;
        lock(&self.errors).remove(id);
        self.set_want(id, true);
        let end = Instant::now() + CONNECT_TIMEOUT + Duration::from_secs(5);
        let auto = lock(&self.store).prefs.toys.iter().any(|t| t.id == id && t.auto_connect);
        // the first attempt often fails on BlueZ ("abort by local") and the next one works, so a few are made before giving up
        let tries = if auto { QUICK_TRIES } else { 1 };
        loop {
            let st = lock(&self.core).toy(id)?.link;
            let failed = lock(&self.errors).get(id).map(|e| e.1).unwrap_or(0);
            match st {
                LinkState::Connected => return self.toy_json(id),
                _ if failed >= tries || Instant::now() > end => {
                    let why = lock(&self.errors).get(id).map(|e| e.0.clone()).unwrap_or_else(|| "it could not be reached".into());
                    let retrying = lock(&self.store).prefs.toys.iter().any(|t| t.id == id && t.auto_connect);
                    return Err(ApiError::new(StatusCode::BAD_GATEWAY, "connect_failed", why).with("toy", id).with("retrying", retrying));
                }
                _ => {}
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn disconnect(&self, id: &str) -> Result<Value, ApiError> {
        lock(&self.core).toy(id)?;
        self.set_want(id, false);
        for _ in 0..60 {
            if lock(&self.core).toy(id)?.link == LinkState::Disconnected {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        self.toy_json(id)
    }

    /// Says a toy that lost its link has been switched off by hand.
    pub fn switched_off(&self, id: &str) -> Result<Value, ApiError> {
        lock(&self.core).switched_off(id)?;
        self.toy_json(id)
    }

    // ---- levels ----

    pub fn set_base(&self, id: &str, levels: &[u8]) -> Result<Value, ApiError> {
        let (applied, clamped) = lock(&self.core).set_base(id, levels)?;
        Ok(json!({"toy": id, "applied": applied, "clamped": clamped}))
    }

    pub fn run_toy(&self, id: &str, levels: &[u8], secs: u32) -> Result<Value, ApiError> {
        self.check_exposure()?;
        let (applied, clamped) = lock(&self.core).run(id, levels, secs).map_err(|e| ApiError::from(e).with("toy", id))?;
        self.write_placement_file(true);
        Ok(json!({"toy": id, "applied": applied, "clamped": clamped, "secs": secs}))
    }

    // ---- Backoff, Defer and Cooldown ----

    /// Puts a button on one toy, or on every connected toy.
    pub fn press_hold(&self, kind: HoldKind, id: Option<&str>) -> Result<Value, ApiError> {
        let p = lock(&self.core).press_hold(kind, id)?;
        self.record_holds(false, &p.records);
        self.dispatch(p.effects);
        if !p.held.is_empty() {
            info!("{}: {}", kind.label(), p.held.join(", "));
        }
        let kept: Vec<Value> = p.kept.iter().map(|(toy, kind)| json!({"toy": toy, "kind": kind})).collect();
        Ok(json!({"kind": kind, "held": p.held, "kept": kept}))
    }

    pub fn end_holds(&self, id: Option<&str>) -> Result<Value, ApiError> {
        let records = lock(&self.core).end_holds(id)?;
        self.record_holds(true, &records);
        let ended: Vec<String> = records.into_iter().map(|r| r.toy).collect();
        if !ended.is_empty() {
            info!("ended early on {}", ended.join(", "));
        }
        Ok(json!({"ended": ended}))
    }

    pub fn hold_settings_json(&self) -> Value {
        json!(lock(&self.core).holds)
    }

    /// Changes what Defer and Cooldown do. Only the fields sent are changed.
    pub fn patch_hold_settings(&self, patch: Value) -> Result<Value, ApiError> {
        let Some(p) = patch.as_object() else { return Err(ApiError::bad_request("send a JSON object")) };
        let mut cur = json!(lock(&self.core).holds);
        for (k, v) in p {
            if cur.get(k).is_none() {
                return Err(ApiError::invalid(format!("unknown setting {k}: there are dir, amount, dur and cool")));
            }
            cur[k.as_str()] = v.clone();
        }
        let mut h: HoldSettings = serde_json::from_value(cur).map_err(|e| ApiError::invalid(e.to_string()))?;
        h.sanitize();
        {
            let mut c = lock(&self.core);
            c.holds = h;
            c.rev += 1;
        }
        self.save_hold_settings()?;
        Ok(json!(h))
    }

    fn save_hold_settings(&self) -> Result<(), ApiError> {
        let h = lock(&self.core).holds;
        let mut s = lock(&self.store);
        if s.prefs.holds != h {
            s.prefs.holds = h;
            s.save_prefs().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
        }
        Ok(())
    }

    // ---- placements ----

    pub fn placements_json(&self) -> Value {
        json!(lock(&self.core).placements)
    }

    /// Adds, changes or (with null) removes placements. The file is read again first, so edits made by hand are kept.
    pub fn patch_placements(&self, patch: Value) -> Result<Value, ApiError> {
        let Some(patch) = patch.as_object() else { return Err(ApiError::bad_request("send a JSON object of name and limit")) };
        let internal = |e: String| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e);
        // the store is held throughout, so that two changes cannot overwrite each other
        let s = lock(&self.store);
        let path = s.dir.placements_path();
        let mut all: Placements = placement::load(&path).map_err(|e| ApiError::new(StatusCode::CONFLICT, "conflict", format!("placements.json cannot be read, so it is left as it is: {e}")))?;
        for (name, v) in patch {
            if v.is_null() {
                let users: Vec<String> = lock(&self.core).toys.iter().filter(|t| t.placement.as_deref() == Some(name)).map(|t| t.name.clone()).collect();
                if !users.is_empty() {
                    return Err(ApiError::new(StatusCode::CONFLICT, "conflict", format!("{} uses '{name}'; give it another placement first", users.join(", "))));
                }
                all.remove(name);
                continue;
            }
            if !placement::valid_name(name) {
                return Err(ApiError::invalid("a placement's name is 1 to 40 characters, with no space at either end"));
            }
            let Some(limit) = v.as_u64().filter(|&n| n <= LEVEL_MAX as u64) else { return Err(ApiError::invalid("a limit is a level from 0 to 20")) };
            all.insert(name.clone(), limit as u8);
        }
        lock(&self.core).set_placements(all.clone())?;
        placement::save(&path, &all).map_err(|e| internal(e.to_string()))?;
        drop(s);
        Ok(json!(all))
    }

    /// Writes each toy's placement to the preferences, after a session has set them.
    fn save_toy_placements(&self) -> Result<(), ApiError> {
        let now: Vec<(String, Option<String>)> = lock(&self.core).toys.iter().map(|t| (t.id.clone(), t.placement.clone())).collect();
        let mut s = lock(&self.store);
        let mut changed = false;
        for (id, p) in now {
            if let Some(x) = s.prefs.toys.iter_mut().find(|x| x.id == id && x.placement != p) {
                x.placement = p;
                changed = true;
            }
        }
        if changed {
            s.save_prefs().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
        }
        Ok(())
    }

    // ---- playlists ----

    pub fn playlist_json(&self, id: &str) -> Result<Value, ApiError> {
        Ok(self.toy_json(id)?["playlist"].clone())
    }

    fn model_of(&self, id: &str) -> Result<Model, ApiError> {
        Ok(lock(&self.core).toy(id)?.model)
    }

    pub fn put_playlist(&self, id: &str, mode: Mode, items: Vec<Item>) -> Result<Value, ApiError> {
        let model = self.model_of(id)?;
        lock(&self.store).check_items(model, &items)?;
        lock(&self.core).set_playlist(id, mode, items)?;
        self.playlist_json(id)
    }

    pub fn set_mode(&self, id: &str, mode: Mode) -> Result<Value, ApiError> {
        lock(&self.core).set_mode(id, mode)?;
        self.playlist_json(id)
    }

    pub fn add_item(&self, id: &str, item: Item) -> Result<Value, ApiError> {
        let model = self.model_of(id)?;
        lock(&self.store).check_items(model, std::slice::from_ref(&item))?;
        let index = lock(&self.core).add_item(id, item)?;
        Ok(json!({"index": index, "playlist": self.playlist_json(id)?}))
    }

    pub fn patch_item(&self, id: &str, index: usize, dur: Option<u32>, level: Option<i32>) -> Result<Value, ApiError> {
        lock(&self.core).patch_item(id, index, dur, level)?;
        self.playlist_json(id)
    }

    pub fn delete_item(&self, id: &str, index: usize) -> Result<Value, ApiError> {
        lock(&self.core).delete_item(id, index)?;
        self.playlist_json(id)
    }

    pub fn move_item(&self, id: &str, from: usize, to: usize) -> Result<Value, ApiError> {
        lock(&self.core).move_item(id, from, to)?;
        self.playlist_json(id)
    }

    pub fn play(&self, id: &str) -> Result<Value, ApiError> {
        self.check_exposure()?;
        lock(&self.core).play(id).map_err(|e| ApiError::from(e).with("toy", id))?;
        self.write_placement_file(true);
        self.playlist_json(id)
    }

    pub fn pause(&self, id: &str) -> Result<Value, ApiError> {
        let fx = lock(&self.core).pause(id)?;
        self.dispatch(fx);
        self.playlist_json(id)
    }

    pub fn jump(&self, id: &str, j: Jump) -> Result<Value, ApiError> {
        lock(&self.core).jump(id, j)?;
        self.playlist_json(id)
    }

    pub fn save_playlist(&self, id: &str, name: &str, replace: bool) -> Result<Value, ApiError> {
        let (model, mode, items) = {
            let c = lock(&self.core);
            let t = c.toy(id)?;
            (t.model, t.pl.mode, t.pl.items.clone())
        };
        let mut s = lock(&self.store);
        let slug = if replace { slugify(name) } else { s.slug_for_new(Kind::Playlists, name)? };
        let p = s.put_playlist(&slug, Playlist { version: 1, name: name.trim().into(), model, mode, items })?;
        Ok(json!({"slug": slug, "playlist": p}))
    }

    /// Puts a saved playlist on a toy of the same type. Starts nothing.
    pub fn load_playlist(&self, slug: &str, toy: &str) -> Result<Value, ApiError> {
        let model = self.model_of(toy)?;
        let p: Playlist = lock(&self.store).get(Kind::Playlists, slug)?;
        if p.model != model {
            return Err(ApiError::invalid(format!("that playlist is for {}, not {}", p.model.label(), model.label())));
        }
        self.put_playlist(toy, p.mode, p.items)
    }

    // ---- session ----

    pub fn session_json(&self) -> Value {
        let c = lock(&self.core);
        let mut v = c.session_json();
        let mut w = c.warnings();
        drop(c);
        w.splice(0..0, self.exposure_warning());
        v["warnings"] = json!(w);
        v
    }

    pub fn set_length(&self, secs: u32) -> Result<Value, ApiError> {
        lock(&self.core).set_length(secs)?;
        Ok(self.session_json())
    }

    pub fn start_session(&self) -> Result<Value, ApiError> {
        self.check_exposure()?;
        lock(&self.core).start_session()?;
        self.write_placement_file(true);
        Ok(self.session_json())
    }

    pub fn pause_session(&self) -> Value {
        let fx = lock(&self.core).pause_session();
        self.dispatch(fx);
        self.session_json()
    }

    pub fn save_session(&self, name: &str, replace: bool) -> Result<Value, ApiError> {
        let f = lock(&self.core).session_file(name.trim());
        let mut s = lock(&self.store);
        let slug = if replace { slugify(name) } else { s.slug_for_new(Kind::Sessions, name)? };
        let saved = s.put_session(&slug, f)?;
        drop(s);
        lock(&self.core).session.name = Some(saved.name.clone());
        Ok(json!({"slug": slug, "session": saved}))
    }

    /// Loads a session: every toy's playlist and base levels. Starts nothing. Refused whole if a toy it needs is not known.
    pub fn load_session(&self, slug: &str) -> Result<Value, ApiError> {
        let f: SessionFile = lock(&self.store).get(Kind::Sessions, slug)?;
        let missing: Vec<String> = {
            let c = lock(&self.core);
            f.toys.iter().filter(|t| c.toy(&t.toy).is_err()).map(|t| t.toy.clone()).collect()
        };
        if !missing.is_empty() {
            return Err(ApiError::new(StatusCode::CONFLICT, "toy_missing", format!("this session needs {}, which is not set up here", missing.join(", "))).with("toys", missing));
        }
        for t in &f.toys {
            let model = self.model_of(&t.toy)?;
            lock(&self.store).check_items(model, &t.items)?;
        }
        // a Backoff keeps counting through a load, and a load may raise the base: so not during one
        let backed_off: Vec<String> = {
            let c = lock(&self.core);
            f.toys.iter().filter(|t| c.toy(&t.toy).is_ok_and(|x| x.hold.as_ref().is_some_and(|h| h.kind == HoldKind::Backoff))).map(|t| t.toy.clone()).collect()
        };
        if !backed_off.is_empty() {
            return Err(ApiError::new(StatusCode::CONFLICT, "conflict", format!("{} is held by Backoff; load the session when it is over", backed_off.join(", "))).with("toys", backed_off));
        }
        // without its placement the toy would be capped by something else than the session was made for
        let unknown: Vec<String> = {
            let c = lock(&self.core);
            f.toys.iter().filter_map(|t| t.placement.clone()).filter(|p| !c.placements.contains_key(p)).collect()
        };
        if !unknown.is_empty() {
            return Err(ApiError::new(StatusCode::CONFLICT, "placement_missing", format!("this session needs the placement {}, which is not set up here", unknown.join(", "))).with("placements", unknown));
        }
        lock(&self.core).load_session(&f);
        self.save_hold_settings()?;
        self.save_toy_placements()?;
        Ok(self.state())
    }

    // ---- library ----

    pub fn refresh_library(&self) {
        let (w, p) = {
            let s = lock(&self.store);
            let w: HashMap<String, Waveform> = s.list(Kind::Waveforms).iter().filter_map(|e| s.get::<Waveform>(Kind::Waveforms, &e.slug).ok().map(|x| (e.slug.clone(), x))).collect();
            let p: HashMap<String, Pattern> = s.list(Kind::Patterns).iter().filter_map(|e| s.get::<Pattern>(Kind::Patterns, &e.slug).ok().map(|x| (e.slug.clone(), x))).collect();
            (w, p)
        };
        lock(&self.core).set_library(w, p);
    }

    pub fn list_library(&self, kind: Kind) -> Value {
        let items: Vec<Entry> = lock(&self.store).list(kind);
        json!({"items": items})
    }

    pub fn get_library(&self, kind: Kind, slug: &str) -> Result<Value, ApiError> {
        Ok(lock(&self.store).get_raw(kind, slug)?)
    }

    pub fn put_library(&self, kind: Kind, slug: &str, body: Value) -> Result<Value, ApiError> {
        let bad = |e: serde_json::Error| ApiError::invalid(format!("the body is not a valid {}: {e}", kind.as_str().trim_end_matches('s')));
        let out = {
            let mut s = lock(&self.store);
            match kind {
                Kind::Waveforms => json!(s.put_waveform(slug, serde_json::from_value(body).map_err(bad)?)?),
                Kind::Patterns => json!(s.put_pattern(slug, serde_json::from_value(body).map_err(bad)?)?),
                Kind::Playlists => json!(s.put_playlist(slug, serde_json::from_value(body).map_err(bad)?)?),
                Kind::Sessions => json!(s.put_session(slug, serde_json::from_value(body).map_err(bad)?)?),
            }
        };
        self.refresh_library();
        Ok(out)
    }

    pub fn delete_library(&self, kind: Kind, slug: &str) -> Result<Value, ApiError> {
        if kind == Kind::Patterns {
            let by = lock(&self.core).pattern_in_use(slug);
            if !by.is_empty() {
                return Err(ApiError::new(StatusCode::CONFLICT, "in_use", format!("still used by {}", by.join(", "))).with("usedBy", by));
            }
        }
        lock(&self.store).delete(kind, slug)?;
        self.refresh_library();
        Ok(json!({"deleted": slug}))
    }

    /// Reads an uploaded file and saves it. A waveform import saves one waveform for each curve; a pattern import saves the
    /// waveforms it needs and the pattern. A pattern made this way never lists the machine.
    pub fn import(&self, kind: Kind, format: &str, name: Option<&str>, replace: bool, body: &[u8]) -> Result<Value, ApiError> {
        if !matches!(kind, Kind::Waveforms | Kind::Patterns) {
            return Err(ApiError::not_found("only waveforms and patterns can be imported"));
        }
        let fallback = name.filter(|n| !n.trim().is_empty()).unwrap_or("Upload").trim().to_string();
        let parsed = upload::parse(format, &fallback, body)?;
        let name = if name.is_some_and(|n| !n.trim().is_empty()) { fallback.clone() } else { parsed.name.clone() };
        let n = parsed.curves.len();
        let wf_name = |i: usize| if n > 1 { format!("{name} motor {}", i + 1) } else { name.clone() };
        let out = {
            let mut s = lock(&self.store);
            let wf_slugs: Vec<String> = (0..n).map(|i| slugify(&wf_name(i))).collect();
            let pat_slug = slugify(&name);
            if !replace {
                let mut clash = vec![];
                if wf_slugs.iter().any(|w| s.exists(Kind::Waveforms, w)) {
                    clash.push(format!("waveform {}", wf_slugs.join(", ")));
                }
                if kind == Kind::Patterns && s.exists(Kind::Patterns, &pat_slug) {
                    clash.push(format!("pattern {pat_slug}"));
                }
                if !clash.is_empty() {
                    return Err(ApiError::new(StatusCode::CONFLICT, "conflict", format!("already exists: {}. Send replace=1 to overwrite.", clash.join("; "))));
                }
            }
            for (i, c) in parsed.curves.iter().enumerate() {
                s.put_waveform(&wf_slugs[i], Waveform { version: 1, name: wf_name(i), samples: c.clone() })?;
            }
            if kind == Kind::Patterns {
                // a file never enables the machine
                let toys = match parsed.toys.clone().filter(|t| !t.is_empty()) {
                    Some(t) => t,
                    None if n > 1 => vec![Model::Edge],
                    None => vec![Model::Edge, Model::Hush],
                };
                let tracks = wf_slugs.iter().map(|w| Track { wf: w.clone(), speed: 1.0, scale: 100.0 }).collect();
                s.put_pattern(&pat_slug, Pattern { version: 1, name: name.clone(), toys, tracks })?;
                json!({"waveforms": wf_slugs, "pattern": pat_slug})
            } else {
                json!({"waveforms": wf_slugs})
            }
        };
        self.refresh_library();
        Ok(out)
    }

    // ---- settings ----

    pub fn settings_json(&self) -> Value {
        let s = lock(&self.store);
        let mut v = json!(s.prefs);
        if let Some(o) = v.as_object_mut() {
            for k in ["toys", "links", "library", "seededDefaults", "version"] {
                o.remove(k);
            }
            // the token is a secret: say whether there is one, not what it is
            o.insert("token".into(), json!(s.prefs.token.is_some()));
        }
        v
    }

    /// Changes preferences. Only these are settable here: ui, safety, log, port, bind and token.
    pub fn patch_settings(&self, patch: Value) -> Result<Value, ApiError> {
        let Some(p) = patch.as_object() else { return Err(ApiError::bad_request("send a JSON object")) };
        let mut restart = false;
        {
            let mut s = lock(&self.store);
            let mut cur = json!(s.prefs);
            for (k, v) in p {
                match k.as_str() {
                    "ui" | "safety" | "log" => {
                        let (Some(dst), Some(src)) = (cur[k.as_str()].as_object_mut(), v.as_object()) else { return Err(ApiError::invalid(format!("{k} must be an object"))) };
                        for (kk, vv) in src {
                            if !dst.contains_key(kk) {
                                return Err(ApiError::invalid(format!("unknown setting {k}.{kk}")));
                            }
                            dst.insert(kk.clone(), vv.clone());
                        }
                        restart |= k == "log";
                    }
                    "port" | "bind" => {
                        cur[k.as_str()] = v.clone();
                        restart = true;
                    }
                    "token" => {
                        cur["token"] = if v.is_null() || v == "" { Value::Null } else { v.clone() };
                    }
                    other => return Err(ApiError::invalid(format!("'{other}' cannot be changed here"))),
                }
            }
            let mut np: crate::config::Prefs = serde_json::from_value(cur).map_err(|e| ApiError::invalid(e.to_string()))?;
            np.clamp();
            s.prefs = np;
            s.save_prefs().map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;
            let mut c = lock(&self.core);
            c.set_fold_after(s.prefs.ui.fold_offline_mins);
            c.set_watchdog(s.prefs.safety.silent_secs as f64, s.prefs.safety.escalate_secs as f64);
            if p.get("safety").and_then(|x| x.get("allowOpenAccess")).is_some() {
                info!("allowOpenAccess is now {}", if s.prefs.safety.allow_open_access { "on: a session may start with no token, whatever the program listens on" } else { "off" });
            }
        }
        let mut v = self.settings_json();
        v["restartNeeded"] = json!(restart);
        Ok(v)
    }

    pub fn paths_json(&self) -> Value {
        let s = lock(&self.store);
        json!({"config": s.dir.root, "preferences": s.dir.prefs_path(), "sessions": s.dir.sessions(), "library": s.dir.root.join("library"), "workspace": s.dir.workspace_path()})
    }

    pub fn token(&self) -> Option<String> {
        lock(&self.store).prefs.token.clone()
    }
}

// ---- one task for each toy: connects, writes, listens, reconnects ----

async fn write(conn: &Arc<dyn crate::link::Conn>, data: &str) -> bool {
    matches!(timeout(WRITE_TIMEOUT, conn.write(data)).await, Ok(Ok(())))
}

async fn toy_task(app: Arc<App>, id: String, mut want: watch::Receiver<bool>, mut cmds: mpsc::UnboundedReceiver<WCmd>, mut levels: watch::Receiver<Option<Vec<u8>>>) {
    'outer: loop {
        // wait until a connection is wanted
        while !*want.borrow() {
            if want.changed().await.is_err() {
                return;
            }
        }
        let (address, model, name, auto) = {
            let c = lock(&app.core);
            let Ok(t) = c.toy(&id) else { return };
            let auto = lock(&app.store).prefs.toys.iter().find(|x| x.id == id).map(|x| x.auto_connect).unwrap_or(true);
            (t.address.clone(), t.model, t.name.clone(), auto)
        };
        let was = lock(&app.core).toy(&id).map(|t| t.link).unwrap_or(LinkState::Disconnected);
        if was != LinkState::Lost {
            app.link_state(&id, LinkState::Connecting);
        }
        let attempt = match timeout(CONNECT_TIMEOUT, app.link.connect(&address)).await {
            Ok(r) => r,
            Err(_) => Err("timed out".to_string()),
        };
        let mut c = match attempt {
            Ok(c) => c,
            Err(e) => {
                let n = {
                    let mut errs = lock(&app.errors);
                    let n = errs.get(&id).map(|x| x.1).unwrap_or(0) + 1;
                    errs.insert(id.clone(), (e.clone(), n));
                    n
                };
                // a toy that is off is not news every few seconds: say so once, and again now and then
                if n == 1 || n % 20 == 0 {
                    warn!("{name}: {e}{}", if auto { " (will keep looking for it)" } else { "" });
                } else {
                    debug!("{name}: {e}");
                }
                if was != LinkState::Lost {
                    app.link_state(&id, LinkState::Disconnected);
                }
                // a lost link is always retried, whatever the setting: the toy may still be running
                if auto || was == LinkState::Lost {
                    // quick retries at first, then slower the longer it stays away (5, 10, then every 15 seconds)
                    let wait = if n < QUICK_TRIES { app.reconnect_wait().min(Duration::from_secs(1)) } else { app.reconnect_wait() * (n - QUICK_TRIES + 1).min(3) };
                    tokio::select! { _ = sleep(wait) => {}, r = want.changed() => { if r.is_err() { return } } }
                } else {
                    app.set_want(&id, false);
                }
                continue;
            }
        };
        info!("{name}: connected");
        lock(&app.errors).remove(&id);
        // a toy that has just connected is always told to stop first (the engine asks for it)
        levels.borrow_and_update();
        app.link_state(&id, LinkState::Connected);
        let _ = write(&c.conn, protocol::DEVICE_TYPE).await;
        let _ = write(&c.conn, protocol::BATTERY).await;
        let mut last_written: Option<Vec<u8>> = None;
        let mut battery = interval(PROBE_EVERY);
        battery.tick().await;
        let mut lost = false;
        loop {
            tokio::select! {
                biased;
                cmd = cmds.recv() => match cmd {
                    Some(WCmd::Stop(ack)) => {
                        let ok = write(&c.conn, protocol::STOP).await;
                        last_written = Some(vec![0; model.motors()]);
                        if ok { lock(&app.core).stop_confirmed(&id); }
                        if let Some(a) = ack { let _ = a.send(ok); }
                        if !ok { lost = true; break; }
                    }
                    Some(WCmd::Reconnect) => {
                        warn!("{name} stopped answering: dropping the link and connecting again");
                        lost = true;
                        break;
                    }
                    None => return,
                },
                r = want.changed() => {
                    if r.is_err() { return; }
                    if !*want.borrow() {
                        let _ = write(&c.conn, protocol::STOP).await;
                        c.conn.disconnect().await;
                        info!("{name}: disconnected");
                        app.link_state(&id, LinkState::Disconnected);
                        continue 'outer;
                    }
                }
                ev = c.events.recv() => match ev {
                    Some(LinkEvent::Reply(s)) => {
                        let fx = lock(&app.core).set_reply(&id, s.clone());
                        app.dispatch(fx);
                        match protocol::parse_reply(&s) {
                            Reply::Battery(b) => lock(&app.core).set_battery(&id, b),
                            Reply::DeviceType { code, firmware } => {
                                info!("{name}: model {code}, firmware {firmware}");
                                if Model::from_code(&code).is_some_and(|m| m != model) {
                                    lock(&app.core).take_notices();
                                    warn!("{name} says it is a {code}, which is not a {}", model.label());
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(LinkEvent::Rssi(r)) => lock(&app.core).set_rssi(&id, Some(r)),
                    Some(LinkEvent::Lost) | None => { lost = true; break; }
                },
                _ = levels.changed() => {
                    let lv = levels.borrow_and_update().clone();
                    if let Some(lv) = lv
                        && last_written.as_ref() != Some(&lv) {
                            for cmd in protocol::level_commands(model, &lv) {
                                if !write(&c.conn, &cmd).await { lost = true; break; }
                            }
                            last_written = Some(lv);
                            if lost { break; }
                        }
                }
                _ = battery.tick() => { let _ = write(&c.conn, protocol::BATTERY).await; }
            }
        }
        if lost {
            app.link_state(&id, LinkState::Lost);
            c.conn.disconnect().await;
            // a lost link is retried whatever the setting (the toy may still be running), until someone disconnects it
            if *want.borrow() {
                tokio::select! { _ = sleep(app.reconnect_wait()) => {}, r = want.changed() => { if r.is_err() { return } } }
            } else {
                app.set_want(&id, false);
            }
        }
    }
}
