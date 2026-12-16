//! Backoff, Defer and Cooldown: three buttons that ease a toy off for a while without touching its playlist. They work as
//! in the DG-LAB console (`dg-lab-websocket-rs`, `src/hold.rs`), with its amounts brought down from 200 levels to 20.
//!
//! A hold replaces the level the toy would be given (base plus the item's offset; the waveform still shapes it). The base
//! and the playlist are left as they are, so there is something to go back to. Item timers and the session clock keep
//! running, and each toy is released on its own, when its own item ends.
//!
//! - **Backoff**: off for 60 s, then straight to base, and the item stays at base until it ends. It ends with its item,
//!   but the toy is always off for at least 10 s.
//! - **Defer**: a set amount below (or above) the level the toy is at when pressed, for a set time, then an S-shaped climb
//!   back to the item's level.
//! - **Cooldown**: down to base for a set time, then the same climb back.
//!
//! Pressing a button that is already in effect does nothing. A stronger one (Backoff over Cooldown over Defer) takes over.

use serde::{Deserialize, Serialize};

pub const BACKOFF_SECS: f64 = 60.0;
/// A Backoff keeps a toy off at least this long, whether its item ends or someone ends it early.
pub const MIN_OFF_SECS: f64 = 10.0;
/// How long a Defer or Cooldown takes to climb back.
pub const RAMP_SECS: f64 = 30.0;

pub const MAX_DEFER_AMOUNT: u8 = 5;
pub const MAX_DEFER_SECS: u32 = 120;
pub const COOLDOWN_SECS: [u32; 3] = [90, 120, 180];

/// Which button. In order of strength: a later one replaces an earlier one, and nothing replaces itself or a later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoldKind {
    Defer,
    Cooldown,
    Backoff,
}

impl HoldKind {
    pub fn label(self) -> &'static str {
        match self {
            HoldKind::Defer => "Defer",
            HoldKind::Cooldown => "Cooldown",
            HoldKind::Backoff => "Backoff",
        }
    }
}

/// Which way a Defer goes from the level it finds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    #[default]
    Below,
    Above,
}

/// What can be set about Defer and Cooldown. Backoff is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HoldSettings {
    pub dir: Side,
    /// How far from the toy's level a Defer goes.
    pub amount: u8,
    /// How long a Defer lasts, in seconds.
    pub dur: u32,
    /// How long a Cooldown lasts, in seconds.
    pub cool: u32,
}

impl Default for HoldSettings {
    fn default() -> Self {
        Self { dir: Side::Below, amount: 2, dur: 60, cool: COOLDOWN_SECS[0] }
    }
}

impl HoldSettings {
    pub fn sanitize(&mut self) {
        self.amount = self.amount.min(MAX_DEFER_AMOUNT);
        self.dur = self.dur.clamp(1, MAX_DEFER_SECS);
        if !COOLDOWN_SECS.contains(&self.cool) {
            self.cool = COOLDOWN_SECS[0];
        }
    }

    /// The level a Defer asks for, from the level `from` it found the toy at, before it is held to the toy's limit.
    pub fn defer_level(&self, from: u8) -> u8 {
        match self.dir {
            Side::Below => from.saturating_sub(self.amount),
            Side::Above => from.saturating_add(self.amount),
        }
    }
}

/// One button in effect on one toy. Levels are one per motor.
#[derive(Clone, Debug, PartialEq)]
pub struct Hold {
    pub kind: HoldKind,
    /// Climbing back to the item's level.
    pub ramping: bool,
    /// Seconds in this step: held, or climbing.
    pub elapsed: f64,
    /// The level the toy was at when this was pressed: what a Defer offsets from, and what a Cooldown, which goes to
    /// base, never goes above.
    pub level: Vec<u8>,
    /// The base level at that moment, so that lowering the base while held brings a Defer down with it.
    pub base: Vec<u8>,
    /// Where the climb started.
    pub from: Vec<u8>,
    /// A Backoff that a Stop has been through: it runs its full time, whatever the playlist does.
    pub free: bool,
    /// A Backoff whose item has ended: it ends as soon as the minimum off time has passed.
    pub item_over: bool,
}

/// What a hold does when time has passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Stay,
    /// A Defer or Cooldown has had its time and starts climbing.
    Climb,
    /// It is over. `at_base` keeps the item that is playing at base level until it ends.
    Release { at_base: bool },
}

/// Time is added up in small steps, so a sum can fall a hair short of a whole number of seconds.
const SLACK: f64 = 1e-6;

impl Hold {
    pub fn new(kind: HoldKind, level: Vec<u8>, base: Vec<u8>) -> Self {
        let from = vec![0; level.len()];
        Self { kind, ramping: false, elapsed: 0.0, level, base, from, free: false, item_over: false }
    }

    /// The level a Defer offsets from, less whatever the base level has been lowered by since it was pressed.
    pub fn reference(&self, motor: usize, base: u8) -> u8 {
        self.level[motor].saturating_sub(self.base[motor].saturating_sub(base))
    }

    /// `settings` is read each time, so a change applies at once.
    pub fn advance(&mut self, dt: f64, settings: &HoldSettings) -> Step {
        self.elapsed += dt;
        let now = self.elapsed + SLACK;
        if self.kind == HoldKind::Backoff {
            return if self.item_over && now >= MIN_OFF_SECS {
                Step::Release { at_base: false }
            } else if now >= BACKOFF_SECS {
                Step::Release { at_base: !self.item_over }
            } else {
                Step::Stay
            };
        }
        if now < self.step_secs(settings) {
            Step::Stay
        } else if self.ramping {
            Step::Release { at_base: false }
        } else {
            Step::Climb
        }
    }

    /// How long the step it is in lasts, from its start.
    pub fn step_secs(&self, settings: &HoldSettings) -> f64 {
        match self.kind {
            HoldKind::Backoff => BACKOFF_SECS,
            _ if self.ramping => RAMP_SECS,
            HoldKind::Defer => settings.dur as f64,
            HoldKind::Cooldown => settings.cool as f64,
        }
    }

    /// How long until "End early" can act on a Backoff. The others never have to wait.
    pub fn end_in(&self) -> f64 {
        if self.kind == HoldKind::Backoff { (MIN_OFF_SECS - self.elapsed).max(0.0) } else { 0.0 }
    }

    /// Starts the climb back from `from`. It always takes the full 30 s, even when the time was cut short.
    pub fn climb_from(&mut self, from: Vec<u8>) {
        self.ramping = true;
        self.from = from;
        self.elapsed = 0.0;
    }

    /// Whether "End early" can act on it now.
    pub fn can_end(&self) -> bool {
        match self.kind {
            HoldKind::Backoff => self.elapsed + SLACK >= MIN_OFF_SECS,
            _ => !self.ramping,
        }
    }
}

/// The level `elapsed` seconds into a climb (or descent) from `from` to `to`: an S curve over 30 s.
pub fn climb(from: u8, to: u8, elapsed: f64) -> u8 {
    let f = |z: f64| 1.0 / (1.0 + (-z).exp());
    let x = (elapsed / RAMP_SECS).clamp(0.0, 1.0);
    let s = (f(10.0 * (x - 0.5)) - f(-5.0)) / (f(5.0) - f(-5.0));
    (from as f64 + (to as f64 - from as f64) * s).round().max(0.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_climb_is_an_s_curve_between_its_two_ends() {
        assert_eq!((climb(2, 20, 0.0), climb(2, 20, 15.0), climb(2, 20, 30.0), climb(2, 20, 60.0)), (2, 11, 20, 20));
        assert!(climb(0, 20, 6.0) < 20 - climb(0, 20, 15.0), "slow at the start");
        assert_eq!((climb(14, 4, 0.0), climb(14, 4, 30.0)), (14, 4), "it goes down as well as up");
    }

    #[test]
    fn settings_are_brought_into_range_and_a_defer_never_goes_below_zero() {
        let mut s = HoldSettings { dir: Side::Below, amount: 50, dur: 0, cool: 100 };
        s.sanitize();
        assert_eq!(s, HoldSettings { dir: Side::Below, amount: 5, dur: 1, cool: 90 });
        assert_eq!(s.defer_level(3), 0);
        assert_eq!(HoldSettings { dir: Side::Above, ..s }.defer_level(3), 8);
    }

    #[test]
    fn backoff_is_stronger_than_cooldown_which_is_stronger_than_defer() {
        assert!(HoldKind::Backoff > HoldKind::Cooldown && HoldKind::Cooldown > HoldKind::Defer);
    }
}
