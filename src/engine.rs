//! Toys, playlists, the session and the levels they produce. Knows nothing of Bluetooth or HTTP: it is told what happened
//! (a link went up or down, time passed) and answers with the writes that should be made (`Effect`s).
//!
//! Level sent to a motor = waveform(t) % x clamp(base + item offset, 0, max). Time only moves in `tick`, which is given the
//! monotonic clock, so tests can run hours in no time.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    config::{Resume, ToyConf},
    hold::{self, Hold, HoldKind, HoldSettings, Step},
    model::*,
    placement::Placements,
};

/// No more than this much time is counted for one tick, so a stalled program never skips ahead in a playlist.
const MAX_DT: f64 = 2.0;
pub const LOW_BATTERY: u8 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkState {
    Disconnected,
    Connecting,
    Connected,
    /// It was connected and the link dropped without being asked to: the toy may still be running.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, PartialEq)]
pub enum EngineError {
    NotFound(String),
    LinkLost(String),
    Invalid(String),
    Empty(String),
    Conflict(String),
}

impl EngineError {
    pub fn message(&self) -> &str {
        match self {
            EngineError::NotFound(m) | EngineError::LinkLost(m) | EngineError::Invalid(m) | EngineError::Empty(m) | EngineError::Conflict(m) => m,
        }
    }
}

/// A write the link layer should make.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Set these levels (one per motor), replacing any level still waiting.
    Levels { toy: String, levels: Vec<u8> },
    /// Stop now, ahead of everything else.
    Stop { toy: String },
    /// Drop the link and connect again: the toy has stopped answering.
    Reconnect { toy: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Notice {
    pub level: &'static str,
    pub toy: Option<String>,
    pub code: &'static str,
    pub message: String,
}

pub struct PlaylistState {
    pub mode: Mode,
    pub items: Vec<Item>,
    pub status: Status,
    pub index: usize,
    /// Seconds into the current item.
    pub pos: f64,
    /// Play order: the identity, unless shuffled.
    order: Vec<usize>,
    /// Goes up each time an item ends, is skipped or is replaced, which is what releases a hold.
    turn: u64,
}

struct Run {
    levels: Vec<u8>,
    remaining: f64,
}

pub struct Toy {
    pub id: String,
    pub name: String,
    pub model: Model,
    pub address: String,
    pub max_level: u8,
    /// Where it is being used, and that placement's limit (0 if `placements.json` does not have the name).
    pub placement: Option<String>,
    pub limit: Option<u8>,
    /// Saved to be connected again whenever it is found (at start, and after it was off or out of range).
    pub auto_connect: bool,
    /// What it does when its link comes back after dropping while it was playing.
    pub resume: Resume,
    /// Its link dropped while its playlist was playing and nothing since has ruled out carrying on when it is back.
    resume_armed: bool,
    /// Seconds since it carried on by itself, while it climbs back to its level.
    resume_ramp: Option<f64>,
    /// A connection is wanted: the program is connecting it, or looking for it.
    pub searching: bool,
    pub link: LinkState,
    pub battery: Option<u8>,
    pub rssi: Option<i16>,
    pub base: Vec<u8>,
    pub pl: PlaylistState,
    run: Option<Run>,
    /// What the output is moving to, in levels, as a fraction (machines move gradually).
    out_f: Vec<f32>,
    /// What was last handed to the link.
    sent: Vec<u8>,
    pub last_reply: Option<String>,
    /// After a lost link: the toy may be vibrating and nothing can reach it.
    pub may_be_running: bool,
    /// Seconds since it was last connected (since the program started, if it has not been).
    pub offline: f64,
    /// Its link dropped while it was playing or running, and nobody has said it is off: it is not folded away.
    lost_going: bool,
    /// Seconds since the toy last answered. Counted while it is connected, and after it has gone quiet, until it answers.
    silent: f64,
    /// 0: answering. 1: quiet for `silent_secs`, being reconnected. 2: quiet for `escalate_secs`.
    wd_stage: u8,
    /// It was playing or running when it went quiet.
    wd_going: bool,
    missing_noted: bool,
    /// Backoff, Defer or Cooldown in effect.
    pub hold: Option<Hold>,
    /// A Backoff has run its time: the item that is playing stays at base until it ends.
    pub at_base: bool,
    turn_seen: u64,
}

impl Toy {
    /// The highest level this toy is ever given: its own limit, or its placement's if that is lower.
    pub fn cap(&self) -> u8 {
        self.limit.map_or(self.max_level, |l| l.min(self.max_level))
    }

    /// The level a motor is given by the base and the item that is playing, before the waveform shapes it.
    fn item_level(&self, m: usize) -> u8 {
        let offset = match self.pl.order.get(self.pl.index).and_then(|&o| self.pl.items.get(o)) {
            Some(it) if self.pl.status == Status::Playing && !self.at_base => it.level,
            _ => 0,
        };
        (self.base[m] as i32 + offset).clamp(0, self.cap() as i32) as u8
    }

    /// The level a hold keeps a motor at, before it starts to climb back.
    fn held_level(&self, m: usize, h: &Hold, settings: &HoldSettings) -> u8 {
        let base = self.base[m];
        match h.kind {
            HoldKind::Backoff => 0,
            HoldKind::Defer => {
                let v = settings.defer_level(h.reference(m, base));
                let v = if self.pl.status == Status::Paused { v.min(base) } else { v };
                v.min(self.cap())
            }
            HoldKind::Cooldown => h.level[m].min(base).min(self.cap()),
        }
    }

    /// The level a motor is given now: the item's, or what a hold makes of it.
    fn level_now(&self, m: usize, settings: &HoldSettings) -> u8 {
        match &self.hold {
            Some(h) if h.ramping => hold::climb(h.from[m], self.item_level(m), h.elapsed).min(self.cap()),
            Some(h) => self.held_level(m, h, settings),
            None => self.item_level(m),
        }
    }

    fn levels_now(&self, settings: &HoldSettings) -> Vec<u8> {
        (0..self.base.len()).map(|m| self.level_now(m, settings)).collect()
    }

    /// Stop ends every hold but a Backoff, which keeps counting with no item left to cut it short.
    fn hold_stop(&mut self) {
        self.at_base = false;
        match &mut self.hold {
            Some(h) if h.kind == HoldKind::Backoff => {
                h.free = true;
                h.item_over = false;
            }
            _ => self.hold = None,
        }
    }

    /// An error if a hold forbids raising this toy.
    fn refuse_raise(&self) -> Result<(), EngineError> {
        match &self.hold {
            Some(h) => Err(EngineError::Conflict(format!("{} is held by {}, so nothing can raise it yet", self.name, h.kind.label()))),
            None => Ok(()),
        }
    }
}

/// A hold put on a toy, or ended early on it: which, and the levels it went from and to. The base is not touched by a
/// hold, so it is given once.
#[derive(Clone, Debug, PartialEq)]
pub struct HoldRecord {
    pub toy: String,
    pub name: String,
    pub kind: HoldKind,
    pub base: Vec<u8>,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

/// What a button press did.
#[derive(Debug, Default)]
pub struct Pressed {
    /// What was done to each toy it now holds, for the record.
    pub records: Vec<HoldRecord>,
    /// Toys the button now holds.
    pub held: Vec<String>,
    /// Toys left as they were, with the hold that is already on them.
    pub kept: Vec<(String, HoldKind)>,
    pub effects: Vec<Effect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Stopped,
    Running,
    Paused,
}

pub struct Session {
    pub status: SessionStatus,
    /// Seconds; 0 means until stopped.
    pub length: u32,
    pub elapsed: f64,
    pub name: Option<String>,
}

pub struct Core {
    pub toys: Vec<Toy>,
    pub session: Session,
    /// What Defer and Cooldown do; changes apply to holds already running.
    pub holds: HoldSettings,
    /// The limit of each placement, from `placements.json`.
    pub placements: Placements,
    /// Seconds a toy may be offline before it is folded away on the page; 0 means never.
    fold_after: f64,
    /// The watchdog: seconds of silence before a connected toy is reconnected (0 is off), and before it is an emergency.
    wd_silent: f64,
    wd_escalate: f64,
    waveforms: HashMap<String, Waveform>,
    patterns: HashMap<String, Pattern>,
    last_tick: Option<Instant>,
    rng: u64,
    notices: Vec<Notice>,
    /// Bumped whenever something other than the passing of time changes, so the page is told.
    pub rev: u64,
    /// Bumped when the playlists, base levels or session length change, so the workspace is saved.
    pub ws_rev: u64,
}

/// Whether the toy is answering: `ok`, `reconnecting` (quiet, being reconnected) or `emergency` (quiet for too long).
fn watchdog_json(t: &Toy) -> Value {
    let state = match t.wd_stage {
        0 => "ok",
        1 => "reconnecting",
        _ => "emergency",
    };
    json!({"state": state, "silentSecs": if t.wd_stage > 0 { json!(t.silent as u64) } else { Value::Null }, "wasRunning": t.wd_stage > 0 && t.wd_going})
}

fn toy_from(c: &ToyConf) -> Toy {
    let n = c.model.motors();
    Toy {
        id: c.id.clone(),
        name: c.name.clone(),
        model: c.model,
        address: c.address.clone(),
        max_level: c.max_level.min(LEVEL_MAX),
        placement: c.placement.clone(),
        // held at 0 until the placements have been given to the engine
        limit: c.placement.as_ref().map(|_| 0),
        auto_connect: c.auto_connect,
        resume: c.resume,
        resume_armed: false,
        resume_ramp: None,
        searching: false,
        link: LinkState::Disconnected,
        battery: None,
        rssi: None,
        base: vec![0; n],
        pl: PlaylistState { mode: Mode::Loop, items: vec![], status: Status::Stopped, index: 0, pos: 0.0, order: vec![], turn: 0 },
        run: None,
        out_f: vec![0.0; n],
        sent: vec![0; n],
        last_reply: None,
        may_be_running: false,
        offline: 0.0,
        lost_going: false,
        silent: 0.0,
        wd_stage: 0,
        wd_going: false,
        missing_noted: false,
        hold: None,
        at_base: false,
        turn_seen: 0,
    }
}

impl Core {
    pub fn new(toys: &[ToyConf], seed: u64) -> Core {
        Core {
            toys: toys.iter().map(toy_from).collect(),
            session: Session { status: SessionStatus::Stopped, length: 0, elapsed: 0.0, name: None },
            holds: HoldSettings::default(),
            placements: Placements::new(),
            fold_after: 0.0,
            wd_silent: 0.0,
            wd_escalate: 0.0,
            waveforms: HashMap::new(),
            patterns: HashMap::new(),
            last_tick: None,
            rng: seed | 1,
            notices: vec![],
            rev: 1,
            ws_rev: 0,
        }
    }

    fn bump(&mut self) {
        self.rev += 1;
    }
    fn bump_ws(&mut self) {
        self.rev += 1;
        self.ws_rev += 1;
    }

    fn notice(&mut self, level: &'static str, toy: Option<&str>, code: &'static str, message: String) {
        self.notices.push(Notice { level, toy: toy.map(String::from), code, message });
    }
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    pub fn set_library(&mut self, waveforms: HashMap<String, Waveform>, patterns: HashMap<String, Pattern>) {
        self.waveforms = waveforms;
        self.patterns = patterns;
        for t in &mut self.toys {
            t.missing_noted = false;
        }
        self.bump();
    }

    fn idx(&self, id: &str) -> Result<usize, EngineError> {
        self.toys.iter().position(|t| t.id == id).ok_or_else(|| EngineError::NotFound(format!("no toy called '{id}'")))
    }
    pub fn toy(&self, id: &str) -> Result<&Toy, EngineError> {
        Ok(&self.toys[self.idx(id)?])
    }

    fn rand(&mut self) -> u64 {
        // xorshift64: enough for shuffling
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn make_order(&mut self, len: usize, shuffle: bool) -> Vec<usize> {
        let mut o: Vec<usize> = (0..len).collect();
        if shuffle {
            for i in (1..len).rev() {
                let j = (self.rand() % (i as u64 + 1)) as usize;
                o.swap(i, j);
            }
        }
        o
    }

    // ---- toys ----

    pub fn add_toy(&mut self, c: &ToyConf) -> Result<(), EngineError> {
        if self.toys.iter().any(|t| t.id == c.id) {
            return Err(EngineError::Conflict(format!("there is already a toy called '{}'", c.id)));
        }
        self.toys.push(toy_from(c));
        self.bump_ws();
        Ok(())
    }

    pub fn remove_toy(&mut self, id: &str) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        if self.toys[i].link != LinkState::Disconnected {
            return Err(EngineError::Conflict("disconnect the toy before forgetting it".into()));
        }
        self.toys.remove(i);
        self.bump_ws();
        Ok(())
    }

    pub fn rename_toy(&mut self, id: &str, name: Option<String>, max_level: Option<u8>) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        if let Some(n) = name {
            self.toys[i].name = n;
        }
        if let Some(m) = max_level {
            self.toys[i].max_level = m.min(LEVEL_MAX);
            self.recap(i);
        }
        self.bump_ws();
        Ok(())
    }

    /// Takes new placement limits. Refused if it would raise a held toy.
    pub fn set_placements(&mut self, placements: Placements) -> Result<(), EngineError> {
        for t in &self.toys {
            self.check_recap(t, t.placement.as_deref(), &placements)?;
        }
        self.placements = placements;
        (0..self.toys.len()).for_each(|i| self.recap(i));
        self.bump_ws();
        Ok(())
    }

    /// Where each toy that has a placement is being used and the limit of that placement, by toy id, in the shape an audit
    /// reads: `{"edger": {"placement": "internal-prostate", "standing_max": 13}}`. A toy with no placement is left out; a
    /// placement that `placements.json` no longer has is limit 0, as it is when working out levels.
    pub fn placement_metadata(&self) -> Value {
        let mut m = serde_json::Map::new();
        for t in &self.toys {
            if let Some(p) = &t.placement {
                m.insert(t.id.clone(), json!({"placement": p, "standing_max": self.placements.get(p).copied().unwrap_or(0)}));
            }
        }
        Value::Object(m)
    }

    /// Says where a toy is being used, or that it is nowhere in particular.
    pub fn set_placement(&mut self, id: &str, placement: Option<String>) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        if let Some(p) = &placement
            && !self.placements.contains_key(p)
        {
            return Err(EngineError::Invalid(format!("there is no placement called '{p}'")));
        }
        self.check_recap(&self.toys[i], placement.as_deref(), &self.placements)?;
        self.toys[i].placement = placement;
        self.recap(i);
        self.bump_ws();
        Ok(())
    }

    fn check_recap(&self, t: &Toy, placement: Option<&str>, placements: &Placements) -> Result<(), EngineError> {
        let new = placement.map_or(t.max_level, |p| placements.get(p).copied().unwrap_or(0).min(t.max_level));
        if new > t.cap() {
            t.refuse_raise()?;
        }
        Ok(())
    }

    /// Works out a toy's limit again and brings what it was set to do down to it. The tick clamps what is sent.
    fn recap(&mut self, i: usize) {
        let t = &mut self.toys[i];
        t.limit = t.placement.as_ref().map(|p| self.placements.get(p).copied().unwrap_or(0));
        let cap = t.cap();
        t.base.iter_mut().for_each(|b| *b = (*b).min(cap));
        if let Some(r) = &mut t.run {
            r.levels.iter_mut().for_each(|v| *v = (*v).min(cap));
        }
        t.out_f.iter_mut().for_each(|v| *v = v.min(cap as f32));
    }

    /// Sets what a toy does when its link comes back. Turning it off also drops a resume that is waiting for the link.
    pub fn set_resume(&mut self, id: &str, r: Resume) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let t = &mut self.toys[i];
        t.resume = r;
        if !r.on {
            t.resume_armed = false;
            t.resume_ramp = None;
        }
        self.bump();
        self.bump_ws();
        Ok(())
    }

    pub fn set_auto_connect(&mut self, id: &str, on: bool) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        self.toys[i].auto_connect = on;
        self.bump_ws();
        Ok(())
    }

    pub fn set_searching(&mut self, id: &str, on: bool) {
        if let Ok(i) = self.idx(id)
            && self.toys[i].searching != on {
                self.toys[i].searching = on;
                self.bump();
            }
    }

    /// The link changed. Returns what to send: a toy that has just connected is always told to stop first.
    pub fn set_link(&mut self, id: &str, state: LinkState) -> Vec<Effect> {
        let Ok(i) = self.idx(id) else { return vec![] };
        let old = self.toys[i].link;
        if old == state {
            return vec![];
        }
        let mut fx = vec![];
        let t = &mut self.toys[i];
        t.link = state;
        match state {
            LinkState::Connected => {
                let away = t.offline;
                t.offline = 0.0;
                t.lost_going = false;
                // a toy that went quiet is only known to be back when it answers, not when it connects
                if t.wd_stage == 0 {
                    t.silent = 0.0;
                }
                // Carries on only if this toy is set to, its playlist was playing when the link dropped, the link is back in
                // time, nothing was pressed or held since, and it has been answering. Otherwise it starts stopped.
                let carry_on = std::mem::take(&mut t.resume_armed)
                    && t.resume.on
                    && away <= t.resume.within_secs as f64
                    && t.wd_stage == 0
                    && t.hold.is_none()
                    && t.pl.status == Status::Paused
                    && !t.pl.items.is_empty();
                if !carry_on {
                    t.pl.status = Status::Stopped;
                    t.pl.pos = 0.0;
                }
                t.run = None;
                t.hold_stop();
                t.out_f = vec![0.0; t.base.len()];
                t.sent = vec![0; t.base.len()];
                t.resume_ramp = None;
                // the stop goes first: whatever it was doing, it is told to stop before anything else is written
                fx.push(Effect::Stop { toy: t.id.clone() });
                if carry_on {
                    t.pl.status = Status::Playing;
                    t.resume_ramp = Some(0.0);
                    let (name, tid, ramp) = (t.name.clone(), t.id.clone(), t.resume.ramp_secs);
                    self.notice("info", Some(&tid), "resumed", format!("{name} came back after {:.0} s and carries on with its playlist, climbing back over {ramp} s.", away.max(0.0)));
                }
            }
            LinkState::Lost => {
                // only a link that was up can be carried on from; one that fails again while being retried keeps what it had
                if old == LinkState::Connected {
                    t.resume_armed = t.resume.on && t.pl.status == Status::Playing && t.run.is_none() && t.hold.is_none() && !t.at_base && t.wd_stage == 0;
                }
                t.resume_ramp = None;
                let was_going = old == LinkState::Connected && (t.pl.status == Status::Playing || t.run.is_some() || t.sent.iter().any(|&l| l > 0));
                if t.pl.status == Status::Playing {
                    t.pl.status = Status::Paused;
                }
                t.run = None;
                t.out_f = vec![0.0; t.base.len()];
                t.may_be_running = was_going || old == LinkState::Connected;
                t.lost_going |= was_going;
                if t.wd_stage == 0 {
                    t.silent = 0.0;
                }
                let (name, tid) = (t.name.clone(), t.id.clone());
                self.notice("warn", Some(&tid), "link_lost", format!("{name} lost its Bluetooth link. It may still be running; switch it off on the toy."));
            }
            LinkState::Disconnected => {
                t.resume_armed = false;
                t.resume_ramp = None;
                if t.pl.status == Status::Playing {
                    t.pl.status = Status::Paused;
                }
                t.run = None;
                t.wd_stage = 0;
                t.silent = 0.0;
            }
            LinkState::Connecting => {}
        }
        self.bump();
        fx
    }

    /// How long a toy may be offline before the page folds it away, in minutes; 0 means never.
    pub fn set_fold_after(&mut self, mins: u32) {
        self.fold_after = mins as f64 * 60.0;
        self.bump();
    }

    /// The watchdog's times, in seconds. A silence of 0 turns it off.
    pub fn set_watchdog(&mut self, silent: f64, escalate: f64) {
        self.wd_silent = silent;
        self.wd_escalate = escalate.max(silent);
        if silent <= 0.0 {
            for t in &mut self.toys {
                t.wd_stage = 0;
                t.silent = 0.0;
            }
        }
        self.bump();
    }

    /// Whether the page should fold the toy away: it has been offline for the set time. One that was going when its link
    /// dropped is not folded until it is connected again or someone says it has been switched off.
    fn folded(&self, t: &Toy) -> bool {
        self.fold_after > 0.0 && t.link != LinkState::Connected && t.offline >= self.fold_after && !t.lost_going && t.wd_stage == 0
    }

    /// Someone has switched the toy off by hand: it is no longer thought to be running.
    pub fn switched_off(&mut self, id: &str) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let t = &mut self.toys[i];
        if t.may_be_running || t.lost_going || t.wd_stage > 0 {
            t.may_be_running = false;
            t.lost_going = false;
            t.wd_stage = 0;
            t.silent = 0.0;
            self.bump();
        }
        Ok(())
    }

    /// A stop reached the toy: it is known to be quiet now.
    pub fn stop_confirmed(&mut self, id: &str) {
        if let Ok(i) = self.idx(id)
            && self.toys[i].may_be_running {
                self.toys[i].may_be_running = false;
                self.bump();
            }
    }

    pub fn set_battery(&mut self, id: &str, b: u8) {
        if let Ok(i) = self.idx(id)
            && self.toys[i].battery != Some(b) {
                self.toys[i].battery = Some(b);
                self.bump();
            }
    }
    pub fn set_rssi(&mut self, id: &str, r: Option<i16>) {
        if let Ok(i) = self.idx(id)
            && self.toys[i].rssi != r {
                self.toys[i].rssi = r;
                self.bump();
            }
    }
    /// The toy answered. If it had gone quiet it is back, and is told to stop, whatever it was doing.
    pub fn set_reply(&mut self, id: &str, r: String) -> Vec<Effect> {
        let Ok(i) = self.idx(id) else { return vec![] };
        let t = &mut self.toys[i];
        t.last_reply = Some(r);
        let quiet_for = t.silent;
        t.silent = 0.0;
        if t.wd_stage == 0 {
            return vec![];
        }
        t.wd_stage = 0;
        let (name, tid) = (t.name.clone(), t.id.clone());
        let fx = (t.link == LinkState::Connected).then(|| Effect::Stop { toy: tid.clone() });
        self.notice("info", Some(&tid), "toy_answers", format!("{name} answers again after {} s, and has been told to stop.", quiet_for.round() as u64));
        self.bump();
        fx.into_iter().collect()
    }

    // ---- levels ----

    /// Sets the base levels. One number applies to every motor. Returns what was applied and whether it was clamped.
    pub fn set_base(&mut self, id: &str, levels: &[u8]) -> Result<(Vec<u8>, bool), EngineError> {
        let i = self.idx(id)?;
        let t = &mut self.toys[i];
        let n = t.model.motors();
        if levels.is_empty() || !(levels.len() == 1 || levels.len() == n) {
            return Err(EngineError::Invalid(format!("{} takes 1 or {n} levels", t.model.label())));
        }
        let mut clamped = false;
        let applied: Vec<u8> = (0..n)
            .map(|m| {
                let want = levels[if levels.len() == 1 { 0 } else { m }];
                let got = want.min(t.cap());
                clamped |= got != want;
                got
            })
            .collect();
        if applied.iter().zip(&t.base).any(|(new, old)| new > old) {
            t.refuse_raise()?;
        }
        t.base = applied.clone();
        self.bump_ws();
        Ok((applied, clamped))
    }

    /// Runs the toy at absolute levels for some seconds, then stops it. Takes it over from its playlist meanwhile.
    pub fn run(&mut self, id: &str, levels: &[u8], secs: u32) -> Result<(Vec<u8>, bool), EngineError> {
        let i = self.idx(id)?;
        if !(1..=MAX_ITEM_SECS).contains(&secs) {
            return Err(EngineError::Invalid(format!("secs must be 1 to {MAX_ITEM_SECS}")));
        }
        let t = &mut self.toys[i];
        if t.link != LinkState::Connected {
            return Err(EngineError::LinkLost(format!("{} is not connected", t.name)));
        }
        t.refuse_raise()?;
        let n = t.model.motors();
        if levels.is_empty() || !(levels.len() == 1 || levels.len() == n) {
            return Err(EngineError::Invalid(format!("{} takes 1 or {n} levels", t.model.label())));
        }
        let mut clamped = false;
        let applied: Vec<u8> = (0..n)
            .map(|m| {
                let want = levels[if levels.len() == 1 { 0 } else { m }];
                let got = want.min(t.cap());
                clamped |= got != want;
                got
            })
            .collect();
        t.run = Some(Run { levels: applied.clone(), remaining: secs as f64 });
        self.bump();
        Ok((applied, clamped))
    }

    /// Stops one toy: ends a run, stops its playlist, sets its base levels to 0. Returns the effect, if the toy can be reached,
    /// and whether it could.
    pub fn stop_toy(&mut self, id: &str) -> Result<(Option<Effect>, bool), EngineError> {
        let i = self.idx(id)?;
        let t = &mut self.toys[i];
        t.run = None;
        t.pl.status = Status::Stopped;
        t.pl.pos = 0.0;
        t.base.iter_mut().for_each(|b| *b = 0);
        t.hold_stop();
        t.out_f = vec![0.0; t.base.len()];
        let reachable = t.link == LinkState::Connected;
        let fx = reachable.then(|| {
            t.sent = vec![0; t.base.len()];
            Effect::Stop { toy: t.id.clone() }
        });
        self.bump_ws();
        Ok((fx, reachable))
    }

    /// Stops every toy and the session.
    pub fn stop_all(&mut self) -> Vec<(String, Option<Effect>, bool)> {
        self.session.status = SessionStatus::Stopped;
        self.session.elapsed = 0.0;
        let ids: Vec<String> = self.toys.iter().map(|t| t.id.clone()).collect();
        let out = ids.into_iter().filter_map(|id| self.stop_toy(&id).ok().map(|(fx, ok)| (id, fx, ok))).collect();
        self.bump_ws();
        out
    }

    // ---- playlists ----

    pub fn set_playlist(&mut self, id: &str, mode: Mode, mut items: Vec<Item>) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        clamp_items(&mut items);
        let order = self.make_order(items.len(), mode == Mode::Shuffle);
        let p = &mut self.toys[i].pl;
        p.mode = mode;
        p.items = items;
        p.order = order;
        p.index = 0;
        p.pos = 0.0;
        p.status = Status::Stopped;
        p.turn += 1;
        self.update_hold(i, 0.0);
        self.bump_ws();
        Ok(())
    }

    pub fn set_mode(&mut self, id: &str, mode: Mode) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let order = self.make_order(self.toys[i].pl.items.len(), mode == Mode::Shuffle);
        let p = &mut self.toys[i].pl;
        p.mode = mode;
        p.order = order;
        p.index = p.index.min(p.items.len().saturating_sub(1));
        self.bump_ws();
        Ok(())
    }

    pub fn add_item(&mut self, id: &str, item: Item) -> Result<usize, EngineError> {
        let i = self.idx(id)?;
        if self.toys[i].pl.items.len() >= MAX_ITEMS {
            return Err(EngineError::Invalid(format!("a playlist holds at most {MAX_ITEMS} items")));
        }
        let mut v = vec![item];
        clamp_items(&mut v);
        let (mode, n) = (self.toys[i].pl.mode, self.toys[i].pl.items.len() + 1);
        let order = self.make_order(n, mode == Mode::Shuffle);
        let p = &mut self.toys[i].pl;
        p.items.push(v.remove(0));
        // a shuffle in progress is not disturbed more than it must be: the new order only takes effect at the next cycle
        if p.status == Status::Stopped || mode != Mode::Shuffle {
            p.order = order;
        } else {
            p.order.push(n - 1);
        }
        self.bump_ws();
        Ok(n - 1)
    }

    pub fn patch_item(&mut self, id: &str, index: usize, dur: Option<u32>, level: Option<i32>) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let p = &mut self.toys[i].pl;
        let it = p.items.get_mut(index).ok_or_else(|| EngineError::NotFound(format!("no item {index}")))?;
        if let Some(d) = dur {
            it.dur = d.clamp(1, MAX_ITEM_SECS);
        }
        if let Some(l) = level {
            it.level = l.clamp(-(LEVEL_MAX as i32), LEVEL_MAX as i32);
        }
        self.bump_ws();
        Ok(())
    }

    pub fn delete_item(&mut self, id: &str, index: usize) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let mode = self.toys[i].pl.mode;
        let n = self.toys[i].pl.items.len();
        if index >= n {
            return Err(EngineError::NotFound(format!("no item {index}")));
        }
        let order = self.make_order(n - 1, mode == Mode::Shuffle);
        let p = &mut self.toys[i].pl;
        // position in play order of the item being played, so the one after it stays next
        let playing_slot = p.index;
        let removed_slot = p.order.iter().position(|&o| o == index);
        p.items.remove(index);
        p.order = order;
        if p.items.is_empty() || removed_slot == Some(playing_slot) {
            p.turn += 1;
        }
        if p.items.is_empty() {
            p.status = Status::Stopped;
            p.index = 0;
            p.pos = 0.0;
        } else {
            match removed_slot {
                Some(s) if s < playing_slot => p.index = playing_slot - 1,
                Some(s) if s == playing_slot => {
                    p.pos = 0.0;
                    p.index = playing_slot.min(p.items.len() - 1);
                }
                _ => {}
            }
            p.index = p.index.min(p.items.len() - 1);
        }
        self.update_hold(i, 0.0);
        self.bump_ws();
        Ok(())
    }

    /// Moves an item to another place in the list. What is playing keeps playing: the position follows the item.
    pub fn move_item(&mut self, id: &str, from: usize, to: usize) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let p = &mut self.toys[i].pl;
        let n = p.items.len();
        if from >= n || to >= n {
            return Err(EngineError::NotFound(format!("no item {}", from.max(to))));
        }
        if from == to {
            return Ok(());
        }
        // where each old item ends up
        let mut at: Vec<usize> = (0..n).collect();
        let it = p.items.remove(from);
        p.items.insert(to, it);
        for (old, slot) in at.iter_mut().enumerate() {
            *slot = if old == from {
                to
            } else if from < to && old > from && old <= to {
                old - 1
            } else if to < from && old >= to && old < from {
                old + 1
            } else {
                old
            };
        }
        if p.mode == Mode::Shuffle {
            // the play order is of items: keep each slot on the same item
            for o in &mut p.order {
                *o = at[*o];
            }
        } else if let Some(&cur) = p.order.get(p.index) {
            p.order = (0..n).collect();
            p.index = at[cur];
        }
        self.bump_ws();
        Ok(())
    }

    /// Plays the playlist (from where it was if paused). Needs a connected toy and at least one item.
    pub fn play(&mut self, id: &str) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let t = &mut self.toys[i];
        if t.link != LinkState::Connected {
            return Err(EngineError::LinkLost(format!("{} is not connected", t.name)));
        }
        if t.pl.items.is_empty() {
            return Err(EngineError::Empty(format!("{} has nothing in its playlist", t.name)));
        }
        if t.pl.status == Status::Stopped {
            t.pl.index = 0;
            t.pl.pos = 0.0;
        }
        t.pl.status = Status::Playing;
        t.may_be_running = false;
        self.bump_ws();
        Ok(())
    }

    pub fn pause(&mut self, id: &str) -> Result<Vec<Effect>, EngineError> {
        let i = self.idx(id)?;
        let t = &mut self.toys[i];
        let mut fx = vec![];
        if t.pl.status == Status::Playing {
            t.pl.status = Status::Paused;
            t.out_f = vec![0.0; t.base.len()];
            if t.link == LinkState::Connected {
                t.sent = vec![0; t.base.len()];
                fx.push(Effect::Stop { toy: t.id.clone() });
            }
        }
        self.bump_ws();
        Ok(fx)
    }

    pub fn jump(&mut self, id: &str, step: Jump) -> Result<(), EngineError> {
        let i = self.idx(id)?;
        let p = &mut self.toys[i].pl;
        let n = p.items.len();
        if n == 0 {
            return Err(EngineError::Empty("the playlist is empty".into()));
        }
        p.index = match step {
            Jump::To(k) if k < n => k,
            Jump::To(k) => return Err(EngineError::NotFound(format!("no item {k}"))),
            Jump::Next => (p.index + 1) % n,
            Jump::Prev => (p.index + n - 1) % n,
        };
        p.pos = 0.0;
        p.turn += 1;
        self.update_hold(i, 0.0);
        self.bump_ws();
        Ok(())
    }

    // ---- Backoff, Defer and Cooldown ----

    /// Puts a button on one toy, or on every connected toy. Pressing what is already in effect, or something weaker than
    /// it, leaves that toy as it is.
    pub fn press_hold(&mut self, kind: HoldKind, id: Option<&str>) -> Result<Pressed, EngineError> {
        let which: Vec<usize> = match id {
            Some(id) => {
                let i = self.idx(id)?;
                if self.toys[i].link != LinkState::Connected {
                    return Err(EngineError::LinkLost(format!("{} is not connected", self.toys[i].name)));
                }
                vec![i]
            }
            None => (0..self.toys.len()).filter(|&i| self.toys[i].link == LinkState::Connected).collect(),
        };
        // a hold pressed for every toy cannot reach one whose link is down; that toy must not carry on at full level
        // when it comes back while the others are held
        if id.is_none() {
            for t in self.toys.iter_mut().filter(|t| t.link != LinkState::Connected) {
                t.resume_armed = false;
            }
        }
        if which.is_empty() {
            return Err(EngineError::Empty("no toy is connected".into()));
        }
        let settings = self.holds;
        let mut out = Pressed::default();
        for i in which {
            let t = &mut self.toys[i];
            if let Some(h) = &t.hold
                && h.kind >= kind
            {
                out.kept.push((t.id.clone(), h.kind));
                continue;
            }
            let before = t.levels_now(&settings);
            t.hold = Some(Hold::new(kind, before.clone(), t.base.clone()));
            t.at_base = false;
            t.turn_seen = t.pl.turn;
            let ran = t.run.take().is_some();
            // down at once, even on a toy that is otherwise only changed gradually
            let after = t.levels_now(&settings);
            for (m, out_f) in t.out_f.iter_mut().enumerate() {
                if ran || after[m] == 0 {
                    *out_f = 0.0;
                } else if after[m] < before[m] {
                    *out_f *= after[m] as f32 / before[m] as f32;
                }
            }
            if ran || kind == HoldKind::Backoff {
                t.out_f.iter_mut().for_each(|v| *v = 0.0);
                t.sent = vec![0; t.base.len()];
                out.effects.push(Effect::Stop { toy: t.id.clone() });
            }
            out.held.push(t.id.clone());
            out.records.push(HoldRecord { toy: t.id.clone(), name: t.name.clone(), kind, base: t.base.clone(), before, after: t.levels_now(&settings) });
        }
        if !out.held.is_empty() {
            self.bump();
        }
        Ok(out)
    }

    /// Ends early whatever can be ended, on one toy or on all. A Defer or Cooldown starts its climb back; a Backoff goes to
    /// base, once it has been off long enough. Returns the toys that changed.
    pub fn end_holds(&mut self, id: Option<&str>) -> Result<Vec<HoldRecord>, EngineError> {
        if let Some(id) = id {
            self.idx(id)?;
        }
        let settings = self.holds;
        let mut ended = vec![];
        for i in 0..self.toys.len() {
            if id.is_some_and(|id| self.toys[i].id != id) || !self.toys[i].hold.as_ref().is_some_and(Hold::can_end) {
                continue;
            }
            let t = &mut self.toys[i];
            let before = t.levels_now(&settings);
            let Some(mut h) = t.hold.take() else { continue };
            let kind = h.kind;
            if h.kind == HoldKind::Backoff {
                t.at_base = t.pl.status != Status::Stopped;
            } else {
                let from = (0..t.base.len()).map(|m| t.held_level(m, &h, &settings)).collect();
                h.climb_from(from);
                t.hold = Some(h);
            }
            ended.push(HoldRecord { toy: t.id.clone(), name: t.name.clone(), kind, base: t.base.clone(), before, after: t.levels_now(&settings) });
        }
        if !ended.is_empty() {
            self.bump();
        }
        Ok(ended)
    }

    /// Releases what an ended item releases, and moves a toy's hold on by `dt`. True if what the page shows changed.
    fn update_hold(&mut self, i: usize, dt: f64) -> bool {
        let settings = self.holds;
        let t = &mut self.toys[i];
        let mut changed = false;
        if t.turn_seen != t.pl.turn {
            t.turn_seen = t.pl.turn;
            changed |= std::mem::take(&mut t.at_base);
            match &mut t.hold {
                Some(h) if h.free => {}
                Some(h) if h.kind == HoldKind::Backoff => h.item_over = true,
                Some(_) => {
                    t.hold = None;
                    changed = true;
                }
                None => {}
            }
        }
        let Some(mut h) = t.hold.take() else { return changed };
        match h.advance(dt, &settings) {
            Step::Stay => t.hold = Some(h),
            Step::Climb => {
                let from = (0..t.base.len()).map(|m| t.held_level(m, &h, &settings)).collect();
                h.climb_from(from);
                t.hold = Some(h);
                changed = true;
            }
            Step::Release { at_base } => {
                t.at_base = at_base && t.pl.status != Status::Stopped;
                changed = true;
            }
        }
        changed
    }

    // ---- session ----

    pub fn set_length(&mut self, secs: u32) -> Result<(), EngineError> {
        if secs > MAX_ITEM_SECS {
            return Err(EngineError::Invalid(format!("a session is at most {MAX_ITEM_SECS} seconds (8 hours); 0 means until stopped")));
        }
        self.session.length = secs;
        self.bump_ws();
        Ok(())
    }

    /// Plays every connected toy's playlist together. Toys that are not connected, or have nothing to play, are left out.
    pub fn start_session(&mut self) -> Result<usize, EngineError> {
        let ids: Vec<String> = self.toys.iter().filter(|t| t.link == LinkState::Connected && !t.pl.items.is_empty()).map(|t| t.id.clone()).collect();
        if ids.is_empty() {
            return Err(EngineError::Empty("no connected toy has anything to play".into()));
        }
        if self.session.status == SessionStatus::Stopped {
            self.session.elapsed = 0.0;
            for id in &ids {
                if let Ok(i) = self.idx(id) {
                    self.toys[i].pl.status = Status::Stopped;
                }
            }
        }
        for id in &ids {
            self.play(id)?;
        }
        self.session.status = SessionStatus::Running;
        self.bump_ws();
        Ok(ids.len())
    }

    pub fn pause_session(&mut self) -> Vec<Effect> {
        let ids: Vec<String> = self.toys.iter().map(|t| t.id.clone()).collect();
        let fx = ids.iter().filter_map(|id| self.pause(id).ok()).flatten().collect();
        if self.session.status == SessionStatus::Running {
            self.session.status = SessionStatus::Paused;
        }
        self.bump_ws();
        fx
    }

    // ---- time ----

    /// Moves time forward to `now` and returns the writes to make.
    pub fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let dt = match self.last_tick.replace(now) {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f64().min(MAX_DT),
            None => 0.0,
        };
        let mut fx = vec![];

        if self.session.status == SessionStatus::Running {
            self.session.elapsed += dt;
            if self.session.length > 0 && self.session.elapsed >= self.session.length as f64 {
                self.notice("info", None, "session_done", "The session reached its length and every toy was stopped.".into());
                for (_, f, _) in self.stop_all() {
                    fx.extend(f);
                }
                return fx;
            }
        }

        let mut changed = false;
        let mut emergency = false;
        for ti in 0..self.toys.len() {
            if self.wd_silent > 0.0 {
                let (limit, escalate) = (self.wd_silent, self.wd_escalate);
                let t = &mut self.toys[ti];
                if t.link == LinkState::Connected || t.wd_stage > 0 {
                    t.silent += dt;
                }
                let (name, tid, silent) = (t.name.clone(), t.id.clone(), t.silent.round() as u64);
                if t.link == LinkState::Connected && t.wd_stage == 0 && t.silent >= limit {
                    t.wd_stage = 1;
                    t.wd_going = t.run.is_some() || t.pl.status == Status::Playing || t.sent.iter().any(|&l| l > 0);
                    fx.push(Effect::Reconnect { toy: tid.clone() });
                    self.notice("warn", Some(&tid), "toy_silent", format!("{name} has not answered for {silent} s although its link is up. Reconnecting it."));
                    changed = true;
                } else if t.wd_stage == 1 && t.silent >= escalate {
                    t.wd_stage = 2;
                    changed = true;
                    if t.wd_going {
                        emergency = true;
                        self.notice("warn", Some(&tid), "toy_unreachable", format!("{name} has not answered for {silent} s and cannot be stopped. Every other toy has been stopped. Switch {name} off with its own button now."));
                    } else {
                        self.notice("warn", Some(&tid), "toy_unreachable", format!("{name} has still not answered after {silent} s. It was not running, so nothing else was stopped."));
                    }
                }
            }
            let mut stop_now = false;
            let mut finished = false;
            let mut wrapped = false;
            let connected = self.toys[ti].link == LinkState::Connected;
            if !connected {
                let before = self.toys[ti].offline;
                self.toys[ti].offline += dt;
                // the page is told when a toy has been away long enough to fold, not every second
                changed |= self.fold_after > 0.0 && before < self.fold_after && self.toys[ti].offline >= self.fold_after;
            }
            if connected {
                let t = &mut self.toys[ti];
                if let Some(r) = &mut t.run {
                    r.remaining -= dt;
                    if r.remaining <= 0.0 {
                        t.run = None;
                        stop_now = true;
                        changed = true;
                    }
                } else if t.pl.status == Status::Playing {
                    t.pl.pos += dt;
                    let mut guard = 0;
                    while let Some(item) = t.pl.order.get(t.pl.index).and_then(|&o| t.pl.items.get(o)) {
                        let d = item.dur as f64;
                        if t.pl.pos < d || guard > 10_000 {
                            break;
                        }
                        guard += 1;
                        t.pl.pos -= d;
                        t.pl.index += 1;
                        t.pl.turn += 1;
                        changed = true;
                        if t.pl.index >= t.pl.items.len() {
                            t.pl.index = 0;
                            wrapped = true;
                            if t.pl.mode == Mode::Once {
                                t.pl.status = Status::Stopped;
                                t.pl.pos = 0.0;
                                finished = true;
                                stop_now = true;
                                break;
                            }
                        }
                    }
                    if t.pl.items.is_empty() {
                        t.pl.status = Status::Stopped;
                    }
                }
            }
            // a hold counts on whether or not the toy can be reached
            changed |= self.update_hold(ti, dt);
            if !connected {
                continue;
            }
            // a shuffled list is dealt again after each full cycle
            if wrapped && self.toys[ti].pl.mode == Mode::Shuffle && !finished {
                let n = self.toys[ti].pl.items.len();
                let order = self.make_order(n, true);
                self.toys[ti].pl.order = order;
            }
            if finished {
                let (id, name) = (self.toys[ti].id.clone(), self.toys[ti].name.clone());
                self.notice("info", Some(&id), "playlist_done", format!("{name}'s playlist finished."));
            }
            if stop_now {
                let t = &mut self.toys[ti];
                t.out_f = vec![0.0; t.base.len()];
                t.sent = vec![0; t.base.len()];
                fx.push(Effect::Stop { toy: t.id.clone() });
                continue;
            }

            // work out the level for each motor
            let mut target = self.target(ti);
            let t = &mut self.toys[ti];
            // after carrying on by itself the toy climbs back from nothing
            if let Some(e) = t.resume_ramp {
                let total = t.resume.ramp_secs as f64;
                let k = if total > 0.0 { (e / total).min(1.0) } else { 1.0 };
                target.iter_mut().for_each(|v| *v *= k as f32);
                t.resume_ramp = if k >= 1.0 || t.pl.status != Status::Playing { None } else { Some(e + dt) };
            }
            let ramp = t.model.ramp();
            for (m, tg) in target.iter().enumerate() {
                t.out_f[m] = match ramp {
                    Some(r) => {
                        let step = r * dt as f32;
                        t.out_f[m] + (tg - t.out_f[m]).clamp(-step, step)
                    }
                    None => *tg,
                };
            }
            let levels: Vec<u8> = t.out_f.iter().map(|v| v.round().clamp(0.0, t.cap() as f32) as u8).collect();
            if levels != t.sent {
                t.sent = levels.clone();
                fx.push(Effect::Levels { toy: t.id.clone(), levels });
            }
        }
        if emergency {
            for (_, f, _) in self.stop_all() {
                fx.extend(f);
            }
        }
        if changed {
            self.bump();
        }
        fx
    }

    /// The level each motor is heading for now, as a fraction of a level.
    fn target(&mut self, ti: usize) -> Vec<f32> {
        let t = &self.toys[ti];
        let n = t.model.motors();
        if let Some(r) = &t.run {
            return r.levels.iter().map(|&l| l as f32).collect();
        }
        if t.pl.status != Status::Playing {
            return vec![0.0; n];
        }
        let Some(item) = t.pl.order.get(t.pl.index).and_then(|&o| t.pl.items.get(o)) else { return vec![0.0; n] };
        let level = t.levels_now(&self.holds);
        let Some(pat) = self.patterns.get(&item.pat) else {
            return self.missing(ti, format!("the pattern '{}' is missing", item.pat));
        };
        let mut out = Vec::with_capacity(n);
        for (m, &level) in level.iter().enumerate() {
            let Some(track) = pat.tracks.get(m).or(pat.tracks.first()) else { return vec![0.0; n] };
            let Some(wf) = self.waveforms.get(&track.wf) else {
                return self.missing(ti, format!("the waveform '{}' is missing", track.wf));
            };
            out.push(wave_at(&wf.samples, t.pl.pos, track.speed, track.scale) * level as f32);
        }
        out
    }

    fn missing(&mut self, ti: usize, what: String) -> Vec<f32> {
        let t = &mut self.toys[ti];
        if !t.missing_noted {
            t.missing_noted = true;
            let (id, name) = (t.id.clone(), t.name.clone());
            self.notice("warn", Some(&id), "missing_file", format!("{name}: {what}, so it is playing nothing."));
        }
        vec![0.0; self.toys[ti].model.motors()]
    }

    // ---- reading ----

    pub fn warnings(&self) -> Vec<Value> {
        let mut w = vec![];
        let len = self.session.length;
        for t in &self.toys {
            w.extend(self.placement_warning(t));
            match t.wd_stage {
                1 => w.push(json!({"toy": t.id, "code": "toy_silent", "message": format!("{} has not answered for {} s although its link is up. It is being reconnected.", t.name, t.silent as u64)})),
                2 => w.push(json!({"toy": t.id, "code": "toy_unreachable", "message": format!("{} has not answered for {} s{}. Switch {} off with its own button.", t.name, t.silent as u64, if t.wd_going { " and cannot be stopped" } else { "" }, t.name)})),
                _ => {}
            }
            if t.pl.items.is_empty() {
                continue;
            }
            let total: u32 = t.pl.items.iter().map(|i| i.dur).sum();
            if t.pl.mode == Mode::Once && len > 0 && total < len {
                w.push(json!({"toy": t.id, "code": "ends_early", "message": format!("{} plays its list once and it ends after {} s, before the session's {len} s.", t.name, total)}));
            }
            if t.battery.is_some_and(|b| b < LOW_BATTERY) {
                w.push(json!({"toy": t.id, "code": "low_battery", "message": format!("{}'s battery is at {} %.", t.name, t.battery.unwrap_or(0))}));
            }
        }
        w
    }

    fn placement_warning(&self, t: &Toy) -> Option<Value> {
        let p = t.placement.as_ref()?;
        let Some(&limit) = self.placements.get(p) else {
            return Some(json!({"toy": t.id, "code": "placement_unknown", "message": format!("{}'s placement '{p}' is not in placements.json, so it is held at level 0.", t.name)}));
        };
        // what each item asks of the most demanding motor: base plus its offset, within the toy's own limit
        let base = t.base.iter().copied().max().unwrap_or(0) as i32;
        let over: Vec<(usize, u8)> = t.pl.items.iter().enumerate()
            .map(|(n, it)| (n + 1, (base + it.level).clamp(0, t.max_level as i32) as u8))
            .filter(|&(_, want)| want > limit)
            .collect();
        let most = over.iter().map(|&(_, want)| want).max()?;
        let numbers = over.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>().join(", ");
        let (which, asks) = if over.len() == 1 { ("item", "asks for") } else { ("items", "ask for up to") };
        Some(json!({"toy": t.id, "code": "over_placement_limit", "items": over.iter().map(|o| o.0).collect::<Vec<_>>(),
            "message": format!("{}: {which} {numbers} {asks} level {most}; the placement '{p}' caps it at {limit}.", t.name)}))
    }

    /// How long the step a hold is in has left, and what follows it: "base", "climb", "level" (the climb is over), or, when
    /// the item ends first, "next" or "finished".
    fn hold_left(&self, t: &Toy, h: &Hold) -> (f64, &'static str) {
        let p = &t.pl;
        let another = p.mode != Mode::Once || p.index + 1 < p.items.len();
        let after_item = if another { "next" } else { "finished" };
        let item = match p.order.get(p.index).and_then(|&o| p.items.get(o)) {
            Some(it) if p.status == Status::Playing => (it.dur as f64 - p.pos).max(0.0),
            _ => f64::INFINITY,
        };
        let whole = (h.step_secs(&self.holds) - h.elapsed).max(0.0);
        if h.kind != HoldKind::Backoff {
            return if item < whole { (item, after_item) } else { (whole, if h.ramping { "level" } else { "climb" }) };
        }
        let floor = h.end_in(); // an item ending does not cut it shorter than this
        if h.free {
            (whole, "base")
        } else if h.item_over {
            // the item has already ended, so what follows it is what is there now
            (floor, if p.status == Status::Stopped { "finished" } else { "next" })
        } else {
            let left = whole.min(item.max(floor));
            (left, if left < whole { after_item } else { "base" })
        }
    }

    fn hold_json(&self, t: &Toy) -> Value {
        let Some(h) = &t.hold else { return Value::Null };
        let (left, then) = self.hold_left(t, h);
        json!({
            "kind": h.kind, "phase": if h.ramping { "ramp" } else { "hold" }, "free": h.free,
            // seconds: in this step so far, left of it, and until "End early" can act on a Backoff
            "elapsed": round1(h.elapsed), "left": round1(left), "endIn": round1(h.end_in()),
            "then": then, "canEnd": h.can_end(),
            // per motor: the level it asks for now, and the item's level it goes back to
            "output": t.levels_now(&self.holds), "to": (0..t.base.len()).map(|m| t.item_level(m)).collect::<Vec<_>>(),
        })
    }

    /// Where a Defer pressed now would put each motor.
    fn defer_to(&self, t: &Toy) -> Vec<u8> {
        let now = t.levels_now(&self.holds);
        let would = Hold::new(HoldKind::Defer, now, t.base.clone());
        (0..t.base.len()).map(|m| t.held_level(m, &would, &self.holds)).collect()
    }

    pub fn toy_json(&self, t: &Toy) -> Value {
        let activity = if t.run.is_some() {
            "run"
        } else if t.pl.status == Status::Playing {
            "playlist"
        } else {
            "idle"
        };
        json!({
            "id": t.id, "name": t.name, "model": t.model, "modelLabel": t.model.label(),
            "motors": t.model.motor_names(), "address": t.address,
            "link": t.link, "battery": t.battery, "rssi": t.rssi, "maxLevel": t.max_level, "placement": t.placement, "placementLimit": t.limit, "cap": t.cap(), "autoConnect": t.auto_connect, "resume": t.resume, "searching": t.searching && t.link != LinkState::Connected,
            "base": t.base,
            "hold": self.hold_json(t), "atBase": t.at_base, "deferTo": self.defer_to(t),
            // what the toy is being sent; unknown while the link is down
            "output": if t.link == LinkState::Connected { json!(t.sent) } else { Value::Null },
            "activity": activity,
            "mayBeRunning": t.may_be_running,
            "offlineSecs": if t.link == LinkState::Connected { Value::Null } else { json!(t.offline as u64) },
            "folded": self.folded(t),
            "watchdog": watchdog_json(t),
            "lastReply": t.last_reply,
            "playlist": {
                "status": t.pl.status, "mode": t.pl.mode, "index": t.pl.index, "pos": round1(t.pl.pos),
                "items": t.pl.items,
            },
        })
    }

    pub fn state_json(&self) -> Value {
        json!({
            "toys": self.toys.iter().map(|t| self.toy_json(t)).collect::<Vec<_>>(),
            "session": self.session_json(),
            "warnings": self.warnings(),
            "holdSettings": self.holds,
            "placements": self.placements,
        })
    }

    pub fn session_json(&self) -> Value {
        json!({"status": self.session.status, "length": self.session.length, "elapsed": round1(self.session.elapsed), "name": self.session.name})
    }

    /// The small message sent four times a second.
    pub fn tick_json(&self) -> Value {
        json!({
            "session": {"status": self.session.status, "elapsed": round1(self.session.elapsed)},
            "toys": self.toys.iter().map(|t| json!({
                "id": t.id,
                "output": if t.link == LinkState::Connected { json!(t.sent) } else { Value::Null },
                "index": t.pl.index, "pos": round1(t.pl.pos), "status": t.pl.status,
                "hold": self.hold_json(t), "atBase": t.at_base,
            })).collect::<Vec<_>>(),
        })
    }

    /// The playlists in use, for the workspace file. Levels are never saved.
    pub fn workspace(&self) -> crate::store::Workspace {
        crate::store::Workspace {
            version: 1,
            length: self.session.length,
            toys: self.toys.iter().map(|t| SessionToy { toy: t.id.clone(), base: vec![0; t.model.motors()], placement: None, mode: t.pl.mode, items: t.pl.items.clone() }).collect(),
        }
    }

    /// Puts back what `workspace()` saved: playlists and the length, stopped, with every level at 0.
    pub fn restore(&mut self, w: &crate::store::Workspace) {
        self.session.length = w.length.min(MAX_ITEM_SECS);
        for st in &w.toys {
            if self.idx(&st.toy).is_ok() {
                let _ = self.set_playlist(&st.toy, st.mode, st.items.clone());
            }
        }
        self.bump();
    }

    /// Replaces every toy's playlist and base levels (a session being loaded). Starts nothing.
    pub fn load_session(&mut self, s: &SessionFile) -> Vec<String> {
        let mut skipped = vec![];
        self.session.length = s.length.min(MAX_ITEM_SECS);
        self.session.name = Some(s.name.clone());
        self.session.status = SessionStatus::Stopped;
        self.session.elapsed = 0.0;
        if let Some(mut h) = s.holds {
            h.sanitize();
            self.holds = h;
        }
        for st in &s.toys {
            if self.idx(&st.toy).is_err() {
                skipped.push(st.toy.clone());
                continue;
            }
            let model = self.toys[self.idx(&st.toy).unwrap_or(0)].model;
            if st.items.len() <= MAX_ITEMS {
                let _ = self.set_playlist(&st.toy, st.mode, st.items.clone());
            }
            if st.placement.is_some() {
                let _ = self.set_placement(&st.toy, st.placement.clone());
            }
            let base: Vec<u8> = if st.base.is_empty() { vec![0] } else { st.base.clone() };
            let _ = self.set_base(&st.toy, &base[..base.len().min(model.motors())]);
        }
        self.bump_ws();
        skipped
    }

    pub fn session_file(&self, name: &str) -> SessionFile {
        SessionFile {
            version: 1,
            name: name.to_string(),
            length: self.session.length,
            holds: Some(self.holds),
            toys: self.toys.iter().map(|t| SessionToy { toy: t.id.clone(), base: t.base.clone(), placement: t.placement.clone(), mode: t.pl.mode, items: t.pl.items.clone() }).collect(),
        }
    }

    pub fn is_playing_any(&self) -> bool {
        self.toys.iter().any(|t| t.link == LinkState::Connected && (t.pl.status == Status::Playing || t.run.is_some()))
    }

    /// Patterns and playlists in use by a toy's playlist, for refusing to delete them.
    pub fn pattern_in_use(&self, slug: &str) -> Vec<String> {
        self.toys.iter().filter(|t| t.pl.items.iter().any(|i| i.pat == slug)).map(|t| format!("the playlist of {}", t.name)).collect()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Jump {
    To(usize),
    Next,
    Prev,
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The waveform's value at `pos` seconds into the item, as a fraction 0..=1 (strength applied); the curve loops.
pub fn wave_at(samples: &[u8], pos: f64, speed: f32, scale: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let i = (pos * speed as f64 * HZ).floor() as usize % samples.len();
    samples[i] as f32 / 100.0 * (scale / 100.0)
}

/// Length of time, for the tests.
pub fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defaults;

    fn conf(id: &str, model: Model) -> ToyConf {
        ToyConf { id: id.into(), name: id.to_uppercase(), model, max_level: model.default_max(), link: "local".into(), address: format!("addr-{id}"), auto_connect: true, placement: None, resume: Default::default() }
    }

    fn core(toys: &[(&str, Model)]) -> Core {
        let confs: Vec<ToyConf> = toys.iter().map(|(i, m)| conf(i, *m)).collect();
        let mut c = Core::new(&confs, 12345);
        c.set_library(defaults::waveforms().into_iter().map(|(s, w)| (s.to_string(), w)).collect(), defaults::patterns().into_iter().map(|(s, p)| (s.to_string(), p)).collect());
        for (i, _) in toys {
            c.set_link(i, LinkState::Connected);
        }
        c
    }

    fn item(pat: &str, dur: u32, level: i32) -> Item {
        Item { pat: pat.into(), dur, level }
    }

    /// Runs `secs` seconds in 100 ms ticks from `t0`, returning the effects in order and the new time.
    fn run_for(c: &mut Core, t0: Instant, secs: f64) -> (Vec<Effect>, Instant) {
        let mut out = vec![];
        let mut t = t0;
        let steps = (secs * 10.0).round() as u64;
        for _ in 0..steps {
            t += secs_d(0.1);
            out.extend(c.tick(t));
        }
        (out, t)
    }
    /// The first tick, which starts the clock; its writes count.
    fn begin(c: &mut Core) -> (Vec<Effect>, Instant) {
        let t0 = Instant::now();
        (c.tick(t0), t0)
    }
    fn secs_d(s: f64) -> Duration {
        secs(s)
    }
    fn last_levels(fx: &[Effect], toy: &str) -> Option<Vec<u8>> {
        fx.iter().rev().find_map(|e| match e {
            Effect::Levels { toy: t, levels } if t == toy => Some(levels.clone()),
            _ => None,
        })
    }

    #[test]
    fn plays_a_pattern_at_the_base_level() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Loop, vec![item("steady", 5, 0)]).unwrap();
        c.play("h").unwrap();
        let (mut fx, t0) = begin(&mut c);
        fx.extend(run_for(&mut c, t0, 1.0).0);
        // the steady waveform is 70 %, so 10 x 0.7 = 7
        assert_eq!(last_levels(&fx, "h"), Some(vec![7]));
        assert_eq!(fx.len(), 1, "written once, not every tick");
    }

    #[test]
    fn level_offset_and_max_are_applied() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Loop, vec![item("steady", 5, 5)]).unwrap();
        c.play("h").unwrap();
        let (mut fx, t0) = begin(&mut c);
        fx.extend(run_for(&mut c, t0, 1.0).0);
        assert_eq!(last_levels(&fx, "h"), Some(vec![11])); // 15 x 0.7 = 10.5, rounded
        c.rename_toy("h", None, Some(8)).unwrap();
        let (fx, _) = run_for(&mut c, t0 + secs(1.0), 1.0);
        assert_eq!(last_levels(&fx, "h"), Some(vec![6])); // the limit is 8 now, and 8 x 0.7 = 5.6
    }

    #[test]
    fn base_levels_are_clamped_and_reported() {
        let mut c = core(&[("e", Model::Edge)]);
        c.rename_toy("e", None, Some(12)).unwrap();
        assert_eq!(c.set_base("e", &[20, 5]).unwrap(), (vec![12, 5], true));
        assert_eq!(c.set_base("e", &[3]).unwrap(), (vec![3, 3], false));
        assert!(c.set_base("e", &[1, 2, 3]).is_err());
        assert!(c.set_base("nope", &[1]).is_err());
    }

    #[test]
    fn edge_second_track_drives_second_motor() {
        let mut c = core(&[("e", Model::Edge)]);
        c.set_base("e", &[10, 10]).unwrap();
        // alternate: both tides, the second at 60 % strength
        c.set_playlist("e", Mode::Loop, vec![item("alternate", 60, 0)]).unwrap();
        c.play("e").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        let (fx, _) = run_for(&mut c, t0, 6.0);
        let l = last_levels(&fx, "e").unwrap();
        // at 6 s the tide is at its peak (100 %): 10 and 10 x 0.6
        assert_eq!(l, vec![10, 6]);
    }

    #[test]
    fn once_mode_finishes_and_stops() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Once, vec![item("steady", 3, 0), item("steady", 2, 0)]).unwrap();
        c.play("h").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        let (fx, _) = run_for(&mut c, t0, 6.0);
        assert!(fx.iter().any(|e| matches!(e, Effect::Stop { toy } if toy == "h")));
        assert_eq!(c.toy("h").unwrap().pl.status, Status::Stopped);
        assert!(c.take_notices().iter().any(|n| n.code == "playlist_done"));
    }

    #[test]
    fn loop_does_not_drift_over_eight_hours() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Loop, vec![item("steady", 30, 0), item("tease", 30, 0), item("beat", 30, 0)]).unwrap();
        c.play("h").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        let (_, _) = run_for(&mut c, t0, 8.0 * 3600.0 + 45.0);
        let t = c.toy("h").unwrap();
        // 8 h is a whole number of 90 s cycles, so we are 45 s in: item 1, 15 s in
        assert_eq!(t.pl.index, 1);
        assert!((t.pl.pos - 15.0).abs() < 0.05, "pos {}", t.pl.pos);
    }

    #[test]
    fn shuffle_plays_each_item_once_per_cycle() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Shuffle, (0..5).map(|i| item("steady", 10 + i, 0)).collect()).unwrap();
        c.play("h").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        let mut seen = std::collections::HashSet::new();
        let mut t = t0;
        let mut last = usize::MAX;
        // 5 items: 10+11+12+13+14 = 60 s
        for _ in 0..599 {
            t += secs(0.1);
            c.tick(t);
            let p = &c.toy("h").unwrap().pl;
            if p.index != last {
                last = p.index;
                seen.insert(p.order[p.index]);
            }
        }
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn machine_ramps_gradually_and_stops_at_once() {
        let mut c = core(&[("m", Model::Machine)]);
        c.set_base("m", &[8]).unwrap();
        c.set_playlist("m", Mode::Loop, vec![item("steady", 60, 0)]).unwrap();
        c.play("m").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        // steady is 70 %: 8 x 0.7 = 5.6, but it may rise only 2 levels a second
        let (fx, t1) = run_for(&mut c, t0, 1.0);
        let after_1s = last_levels(&fx, "m").unwrap()[0];
        assert!(after_1s <= 2);
        let (fx, t2) = run_for(&mut c, t1, 4.0);
        assert_eq!(last_levels(&fx, "m"), Some(vec![6]));
        // each step up is at most one level
        let mut prev = after_1s as i32;
        for e in &fx {
            if let Effect::Levels { levels, .. } = e {
                assert!((levels[0] as i32 - prev).abs() <= 1);
                prev = levels[0] as i32;
            }
        }
        let (fx, reached) = c.stop_toy("m").unwrap();
        assert!(reached && fx == Some(Effect::Stop { toy: "m".into() }));
        let (fx, _) = run_for(&mut c, t2, 0.5);
        assert!(fx.is_empty()); // nothing more is sent: it is stopped
        assert_eq!(c.toy("m").unwrap().base, vec![0]);
    }

    #[test]
    fn lost_link_pauses_warns_and_never_resumes() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Loop, vec![item("steady", 60, 0)]).unwrap();
        c.play("h").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        let (_, t1) = run_for(&mut c, t0, 2.0);
        c.take_notices();
        assert!(c.set_link("h", LinkState::Lost).is_empty());
        let t = c.toy("h").unwrap();
        assert_eq!((t.pl.status, t.may_be_running), (Status::Paused, true));
        assert!(c.take_notices().iter().any(|n| n.code == "link_lost" && n.message.contains("may still be running")));
        // while the link is down nothing is written
        let (fx, t2) = run_for(&mut c, t1, 3.0);
        assert!(fx.is_empty());
        // reconnecting sends a stop first and does not resume
        let fx = c.set_link("h", LinkState::Connected);
        assert_eq!(fx, vec![Effect::Stop { toy: "h".into() }]);
        let (fx, _) = run_for(&mut c, t2, 3.0);
        assert!(fx.is_empty());
        assert_ne!(c.toy("h").unwrap().pl.status, Status::Playing);
        // the stop reaching it clears the warning
        c.stop_confirmed("h");
        assert!(!c.toy("h").unwrap().may_be_running);
    }

    #[test]
    fn stop_all_zeroes_everything_and_says_who_was_reached() {
        let mut c = core(&[("e", Model::Edge), ("h", Model::Hush)]);
        c.set_link("h", LinkState::Lost);
        c.set_base("e", &[10, 10]).unwrap();
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("e", Mode::Loop, vec![item("steady", 60, 0)]).unwrap();
        c.play("e").unwrap();
        let r = c.stop_all();
        let reached: Vec<(String, bool)> = r.iter().map(|(i, _, ok)| (i.clone(), *ok)).collect();
        assert_eq!(reached, vec![("e".to_string(), true), ("h".to_string(), false)]);
        assert!(r.iter().all(|(id, fx, _)| (id == "e") == fx.is_some()));
        assert!(c.toys.iter().all(|t| t.base.iter().all(|&b| b == 0) && t.pl.status == Status::Stopped));
    }

    #[test]
    fn run_applies_levels_then_stops() {
        let mut c = core(&[("e", Model::Edge)]);
        assert_eq!(c.run("e", &[8, 25], 3).unwrap(), (vec![8, 20], true));
        let (mut fx, t0) = begin(&mut c);
        fx.extend(run_for(&mut c, t0, 4.0).0);
        assert_eq!(last_levels(&fx, "e"), Some(vec![8, 20]));
        assert!(matches!(fx.last(), Some(Effect::Stop { .. })));
        assert_eq!(c.run("e", &[1], 0), Err(EngineError::Invalid("secs must be 1 to 28800".into())));
        c.set_link("e", LinkState::Lost);
        assert!(matches!(c.run("e", &[1], 5), Err(EngineError::LinkLost(_))));
    }

    #[test]
    fn session_ends_at_its_length() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Loop, vec![item("steady", 60, 0)]).unwrap();
        c.set_length(5).unwrap();
        assert_eq!(c.start_session().unwrap(), 1);
        let t0 = Instant::now();
        c.tick(t0);
        let (fx, _) = run_for(&mut c, t0, 6.0);
        assert!(matches!(fx.last(), Some(Effect::Stop { .. })));
        assert_eq!(c.session.status, SessionStatus::Stopped);
        assert!(c.take_notices().iter().any(|n| n.code == "session_done"));
        assert!(c.set_length(8 * 3600 + 1).is_err());
        assert!(c.set_length(8 * 3600).is_ok());
    }

    #[test]
    fn nothing_starts_without_a_connected_toy_with_items() {
        let mut c = core(&[("h", Model::Hush)]);
        assert!(matches!(c.start_session(), Err(EngineError::Empty(_))));
        assert!(matches!(c.play("h"), Err(EngineError::Empty(_))));
        c.set_playlist("h", Mode::Loop, vec![item("steady", 5, 0)]).unwrap();
        c.set_link("h", LinkState::Disconnected);
        assert!(matches!(c.play("h"), Err(EngineError::LinkLost(_))));
        // loading a session starts nothing, only sets base levels
        c.set_link("h", LinkState::Connected);
        let s = SessionFile { version: 1, name: "S".into(), length: 600, holds: None, toys: vec![SessionToy { toy: "h".into(), base: vec![9], placement: None, mode: Mode::Loop, items: vec![item("steady", 5, 0)] }, SessionToy { toy: "gone".into(), base: vec![1], placement: None, mode: Mode::Loop, items: vec![] }] };
        let skipped = c.load_session(&s);
        assert_eq!(skipped, vec!["gone".to_string()]);
        let t = c.toy("h").unwrap();
        assert_eq!((t.base.clone(), t.pl.status), (vec![9], Status::Stopped));
        let t0 = Instant::now();
        c.tick(t0);
        let (fx, _) = run_for(&mut c, t0, 2.0);
        assert!(fx.is_empty());
    }

    #[test]
    fn deleting_items_keeps_playing_sensibly() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_playlist("h", Mode::Loop, vec![item("steady", 10, 0), item("tease", 10, 0), item("beat", 10, 0)]).unwrap();
        c.play("h").unwrap();
        c.jump("h", Jump::To(2)).unwrap();
        c.delete_item("h", 0).unwrap();
        assert_eq!(c.toy("h").unwrap().pl.index, 1); // still on "beat"
        c.delete_item("h", 1).unwrap();
        assert_eq!(c.toy("h").unwrap().pl.index, 0);
        c.delete_item("h", 0).unwrap();
        assert_eq!(c.toy("h").unwrap().pl.status, Status::Stopped);
        assert!(c.delete_item("h", 0).is_err());
    }

    #[test]
    fn moving_an_item_keeps_the_playing_one_playing() {
        let mut c = core(&[("h", Model::Hush)]);
        let names = |c: &Core| c.toy("h").unwrap().pl.items.iter().map(|i| i.pat.clone()).collect::<Vec<_>>();
        c.set_playlist("h", Mode::Loop, vec![item("steady", 10, 0), item("tease", 10, 0), item("beat", 10, 0), item("flutter", 10, 0)]).unwrap();
        c.play("h").unwrap();
        c.jump("h", Jump::To(1)).unwrap(); // "tease"
        c.move_item("h", 3, 0).unwrap(); // flutter to the front
        assert_eq!(names(&c), ["flutter", "steady", "tease", "beat"]);
        assert_eq!(c.toy("h").unwrap().pl.index, 2, "still on tease");
        c.move_item("h", 2, 3).unwrap(); // the playing one moves
        assert_eq!(names(&c), ["flutter", "steady", "beat", "tease"]);
        assert_eq!(c.toy("h").unwrap().pl.index, 3);
        c.move_item("h", 0, 2).unwrap();
        assert_eq!(names(&c), ["steady", "beat", "flutter", "tease"]);
        assert_eq!(c.toy("h").unwrap().pl.index, 3);
        assert_eq!(c.toy("h").unwrap().pl.status, Status::Playing);
        assert!(c.move_item("h", 0, 9).is_err());
        // shuffled: the item being played stays the item being played
        c.set_mode("h", Mode::Shuffle).unwrap();
        let cur = |c: &Core| { let p = &c.toy("h").unwrap().pl; p.items[p.order[p.index]].pat.clone() };
        let before = cur(&c);
        c.move_item("h", 0, 3).unwrap();
        assert_eq!(cur(&c), before);
    }

    #[test]
    fn warnings_for_early_end_and_low_battery() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_playlist("h", Mode::Once, vec![item("steady", 60, 0)]).unwrap();
        c.set_length(3600).unwrap();
        c.set_battery("h", 12);
        let codes: Vec<String> = c.warnings().iter().map(|w| w["code"].as_str().unwrap().to_string()).collect();
        assert_eq!(codes, ["ends_early", "low_battery"]);
    }

    #[test]
    fn a_missing_pattern_plays_nothing_and_says_so() {
        let mut c = core(&[("h", Model::Hush)]);
        c.set_base("h", &[10]).unwrap();
        c.set_playlist("h", Mode::Loop, vec![item("gone", 10, 0)]).unwrap();
        c.play("h").unwrap();
        let t0 = Instant::now();
        c.tick(t0);
        let (fx, _) = run_for(&mut c, t0, 2.0);
        assert!(fx.is_empty());
        let n = c.take_notices();
        assert_eq!(n.iter().filter(|n| n.code == "missing_file").count(), 1);
    }
}

#[cfg(test)]
#[path = "engine_hold_tests.rs"]
mod hold_tests;

#[cfg(test)]
#[path = "engine_placement_tests.rs"]
mod placement_tests;

#[cfg(test)]
#[path = "engine_offline_tests.rs"]
mod offline_tests;

#[cfg(test)]
#[path = "engine_watchdog_tests.rs"]
mod watchdog_tests;

#[cfg(test)]
#[path = "engine_resume_tests.rs"]
mod resume_tests;
