//! Backoff, Defer and Cooldown, after the tests of the DG-LAB console they are copied from. The waveform here is a flat
//! 100 %, so what a toy is sent is the level itself.

use super::*;
use crate::hold::Side;

const FULL: &str = "full";

struct Rig {
    c: Core,
    now: Instant,
    /// What each toy was last told.
    on: HashMap<String, Vec<u8>>,
}

impl Rig {
    fn new(toys: &[(&str, Model)]) -> Rig {
        let confs: Vec<ToyConf> = toys.iter().map(|(id, m)| ToyConf { id: (*id).into(), name: id.to_uppercase(), model: *m, max_level: 20, link: "local".into(), address: format!("addr-{id}"), auto_connect: true, placement: None, resume: Default::default() }).collect();
        let mut c = Core::new(&confs, 12345);
        let wf = Waveform { version: 1, name: "Full".into(), samples: vec![100; 40] };
        let pat = Pattern { version: 1, name: "Full".into(), toys: vec![Model::Edge, Model::Hush, Model::Machine], tracks: vec![Track { wf: FULL.into(), speed: 1.0, scale: 100.0 }] };
        c.set_library([(FULL.to_string(), wf)].into(), [(FULL.to_string(), pat)].into());
        let now = Instant::now();
        let mut r = Rig { c, now, on: HashMap::new() };
        r.c.tick(now);
        for (id, _) in toys {
            let fx = r.c.set_link(id, LinkState::Connected);
            r.apply(fx);
        }
        r
    }

    /// A Hush at base 8 with an item at +10 then one at +6, each 200 s, a second into the first: at 18.
    fn hush() -> Rig {
        let mut r = Rig::new(&[("h", Model::Hush)]);
        r.load("h", 8, &[(200, 10), (200, 6)]);
        r.run(1.0);
        assert_eq!(r.at("h"), [18]);
        r
    }

    fn load(&mut self, id: &str, base: u8, items: &[(u32, i32)]) {
        self.c.set_base(id, &[base]).unwrap();
        self.c.set_playlist(id, Mode::Loop, items.iter().map(|&(dur, level)| Item { pat: FULL.into(), dur, level }).collect()).unwrap();
        self.c.play(id).unwrap();
    }

    fn apply(&mut self, fx: Vec<Effect>) {
        for e in fx {
            match e {
                Effect::Levels { toy, levels } => {
                    self.on.insert(toy, levels);
                }
                Effect::Stop { toy } => {
                    let n = self.c.toy(&toy).map_or(1, |t| t.base.len());
                    self.on.insert(toy, vec![0; n]);
                }
                Effect::Reconnect { .. } => {}
            }
        }
    }

    fn run(&mut self, secs: f64) {
        for _ in 0..(secs * 10.0).round() as u64 {
            self.now += Duration::from_millis(100);
            let fx = self.c.tick(self.now);
            self.apply(fx);
        }
    }

    fn at(&self, id: &str) -> Vec<u8> {
        self.on.get(id).cloned().unwrap_or_default()
    }
    fn toy(&self, id: &str) -> Value {
        self.c.toy_json(self.c.toy(id).unwrap())
    }
    fn hold(&self, id: &str) -> Value {
        self.toy(id)["hold"].clone()
    }
    /// Presses for every toy, and lets one tick pass.
    fn press(&mut self, kind: HoldKind) -> Pressed {
        let mut p = self.c.press_hold(kind, None).unwrap();
        self.apply(std::mem::take(&mut p.effects));
        self.run(0.1);
        p
    }
    fn end(&mut self) -> Vec<String> {
        let v = self.c.end_holds(None).unwrap().into_iter().map(|r| r.toy).collect();
        self.run(0.1);
        v
    }
    fn settings(&mut self, f: impl Fn(&mut HoldSettings)) {
        f(&mut self.c.holds);
        self.c.holds.sanitize();
        self.run(0.1);
    }
}

#[test]
fn backoff_is_off_at_once_for_a_minute_then_at_base_until_the_item_ends() {
    let mut r = Rig::hush();
    let p = r.c.press_hold(HoldKind::Backoff, None).unwrap();
    assert_eq!(p.effects, [Effect::Stop { toy: "h".into() }], "stopped outright, ahead of everything else");
    r.apply(p.effects);
    r.run(59.0);
    assert_eq!(r.at("h"), [0]);
    r.run(2.0);
    assert_eq!(r.at("h"), [8], "straight to base, with no climb");
    assert!(r.hold("h").is_null());
    assert_eq!(r.toy("h")["atBase"], true);
    r.run(130.0);
    assert_eq!(r.at("h"), [8], "and it stays there for the rest of the item");
    r.run(10.0);
    assert_eq!(r.at("h"), [14], "the next item plays at its own level");
    assert_eq!(r.toy("h")["atBase"], false);
    assert_eq!(r.toy("h")["playlist"]["status"], "playing", "the playlist never stopped");
}

#[test]
fn backoff_ends_with_its_item_but_is_always_off_for_ten_seconds() {
    let mut r = Rig::hush();
    r.run(194.0); // 5 s of the item left
    r.press(HoldKind::Backoff);
    r.run(8.0);
    assert_eq!(r.at("h"), [0], "the item has ended, but ten seconds have not passed");
    r.run(2.5);
    assert_eq!(r.at("h"), [14], "straight to the next item");

    let mut r = Rig::hush();
    r.run(159.0); // 40 s left, so the item ends during the minute, well past the ten seconds
    r.press(HoldKind::Backoff);
    r.run(39.0);
    assert_eq!(r.at("h"), [0]);
    r.run(1.5);
    assert_eq!(r.at("h"), [14], "released as the item ends");
}

#[test]
fn defer_drops_below_at_once_and_climbs_back() {
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    assert_eq!(r.at("h"), [16], "2 below where it was, not below its base");
    assert_eq!(r.hold("h")["kind"], "defer");
    r.run(59.0);
    assert_eq!(r.at("h"), [16]);
    r.run(2.0);
    assert_eq!(r.hold("h")["phase"], "ramp");
    r.run(30.0);
    assert_eq!(r.at("h"), [18]);
    assert!(r.hold("h").is_null());
}

#[test]
fn defer_can_go_above_and_never_below_zero() {
    let mut r = Rig::hush();
    r.settings(|s| s.dir = Side::Above);
    r.press(HoldKind::Defer);
    assert_eq!(r.at("h"), [20], "up, to the toy's limit at most");

    let mut r = Rig::new(&[("h", Model::Hush)]);
    r.load("h", 1, &[(200, 0)]);
    r.settings(|s| s.amount = 5);
    r.run(1.0);
    r.press(HoldKind::Defer);
    assert_eq!(r.at("h"), [0]);
}

#[test]
fn cooldown_holds_at_base_then_climbs_back() {
    let mut r = Rig::hush();
    r.press(HoldKind::Cooldown);
    assert_eq!(r.at("h"), [8]);
    r.run(89.0);
    assert_eq!(r.at("h"), [8]);
    r.run(16.0);
    assert!((12..=14).contains(&r.at("h")[0]), "half way back: {:?}", r.at("h"));
    r.run(16.0);
    assert_eq!(r.at("h"), [18]);
}

#[test]
fn cooldown_never_raises_a_toy_that_is_at_or_below_base() {
    for (offset, level) in [(-5, 3), (0, 8)] {
        let mut r = Rig::new(&[("h", Model::Hush)]);
        r.load("h", 8, &[(300, offset)]);
        r.run(1.0);
        r.press(HoldKind::Cooldown);
        assert_eq!(r.at("h"), [level], "offset {offset}");
        r.run(125.0);
        assert_eq!(r.at("h"), [level], "offset {offset}");
    }
}

#[test]
fn an_item_that_ends_releases_a_defer_or_cooldown_to_the_next_level() {
    for kind in [HoldKind::Defer, HoldKind::Cooldown] {
        let mut r = Rig::hush();
        r.run(169.0); // 30 s of the item left
        r.press(kind);
        r.run(29.0);
        assert!(!r.hold("h").is_null(), "{kind:?}");
        r.run(1.5);
        assert_eq!(r.at("h"), [14], "{kind:?}");
        assert!(r.hold("h").is_null(), "{kind:?}");
    }
}

#[test]
fn skipping_going_back_or_replacing_counts_as_the_item_ending() {
    let skips: [fn(&mut Core); 6] = [
        |c| c.jump("h", Jump::Next).unwrap(),
        |c| c.jump("h", Jump::Prev).unwrap(),
        |c| c.jump("h", Jump::To(1)).unwrap(),
        |c| c.jump("h", Jump::To(0)).unwrap(),
        |c| c.delete_item("h", 0).unwrap(),
        |c| c.set_playlist("h", Mode::Loop, vec![]).unwrap(),
    ];
    for (n, skip) in skips.into_iter().enumerate() {
        let mut r = Rig::hush();
        r.press(HoldKind::Defer);
        skip(&mut r.c);
        assert!(r.hold("h").is_null(), "skip {n}");
    }
    // editing the list around the item that is playing does not end it
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    r.c.add_item("h", Item { pat: FULL.into(), dur: 30, level: 0 }).unwrap();
    r.c.move_item("h", 1, 2).unwrap();
    r.c.delete_item("h", 2).unwrap();
    r.c.set_mode("h", Mode::Shuffle).unwrap();
    r.run(0.1);
    assert!(!r.hold("h").is_null());
    assert_eq!(r.at("h"), [16]);
}

#[test]
fn each_toy_is_released_when_its_own_item_ends() {
    let mut r = Rig::new(&[("h", Model::Hush), ("e", Model::Edge)]);
    r.load("h", 8, &[(200, 10), (200, 6)]);
    r.load("e", 4, &[(200, 10), (200, 6)]);
    r.run(1.0);
    let p = r.press(HoldKind::Cooldown);
    assert_eq!(p.held, ["h", "e"]);
    r.c.jump("h", Jump::Next).unwrap();
    r.run(0.1);
    assert_eq!((r.at("h"), r.at("e")), (vec![14], vec![4, 4]), "h moved on, e is still held");
    assert!(r.hold("h").is_null() && !r.hold("e").is_null());
}

#[test]
fn a_change_to_the_settings_applies_to_a_hold_that_is_running() {
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    r.settings(|s| s.amount = 5);
    assert_eq!(r.at("h"), [13]);
    r.run(20.0);
    r.settings(|s| s.dur = 10);
    assert_eq!(r.hold("h")["phase"], "ramp", "its new time is over, so it climbs rather than jumping");
    assert_eq!(r.at("h"), [13]);
    r.run(30.5);
    assert_eq!(r.at("h"), [18]);

    let mut r = Rig::hush();
    r.settings(|s| s.cool = 180);
    r.press(HoldKind::Cooldown);
    r.run(125.0);
    r.settings(|s| s.cool = 90);
    assert_eq!(r.hold("h")["phase"], "ramp");
    assert!(r.at("h")[0] <= 9, "no jump: {:?}", r.at("h"));
}

#[test]
fn pressing_what_is_already_in_effect_does_nothing() {
    for kind in [HoldKind::Defer, HoldKind::Cooldown, HoldKind::Backoff] {
        let mut r = Rig::hush();
        r.press(kind);
        r.run(20.0);
        let (level, elapsed) = (r.at("h"), r.hold("h")["elapsed"].clone());
        let p = r.c.press_hold(kind, None).unwrap();
        assert_eq!((p.held.len(), p.kept, p.effects.len()), (0, vec![("h".to_string(), kind)], 0), "{kind:?}");
        r.run(0.1);
        assert_eq!(r.at("h"), level, "{kind:?}: no further step");
        assert!(r.hold("h")["elapsed"].as_f64() > elapsed.as_f64(), "{kind:?}: the time is not started again");
    }
}

#[test]
fn nothing_happens_on_the_way_back_either() {
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    r.run(75.0);
    assert_eq!(r.hold("h")["phase"], "ramp");
    assert!(r.press(HoldKind::Defer).held.is_empty());
    assert_eq!(r.hold("h")["phase"], "ramp");
}

#[test]
fn backoff_is_stronger_than_cooldown_which_is_stronger_than_defer() {
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    assert_eq!(r.press(HoldKind::Cooldown).held, ["h"]);
    assert_eq!(r.at("h"), [8]);
    assert!(r.press(HoldKind::Defer).held.is_empty());
    assert_eq!(r.press(HoldKind::Backoff).held, ["h"]);
    assert_eq!(r.at("h"), [0]);
    assert!(r.press(HoldKind::Cooldown).held.is_empty() && r.press(HoldKind::Defer).held.is_empty());
    assert_eq!(r.hold("h")["kind"], "backoff");
}

#[test]
fn stop_ends_everything_but_a_backoff_which_keeps_counting() {
    let mut r = Rig::hush();
    r.press(HoldKind::Backoff);
    for (_, fx, _) in r.c.stop_all() {
        r.apply(fx.into_iter().collect());
    }
    assert_eq!(r.hold("h")["free"], true);
    r.run(20.0);
    assert!(matches!(r.c.set_base("h", &[5]), Err(EngineError::Conflict(_))));
    r.c.play("h").unwrap();
    r.c.jump("h", Jump::Next).unwrap();
    r.run(5.0);
    assert_eq!(r.at("h"), [0], "nothing raises it, and no item cuts it short");
    r.run(36.0);
    assert!(r.hold("h").is_null());
    assert_eq!(r.toy("h")["atBase"], true, "what was started since ends the minute at base too");

    for kind in [HoldKind::Defer, HoldKind::Cooldown] {
        let mut r = Rig::hush();
        r.press(kind);
        r.c.stop_toy("h").unwrap();
        assert!(r.hold("h").is_null(), "{kind:?}");
    }
}

#[test]
fn a_session_that_reaches_its_length_ends_the_holds() {
    let mut r = Rig::new(&[("h", Model::Hush)]);
    r.load("h", 8, &[(200, 0)]);
    r.c.set_length(60).unwrap();
    r.c.start_session().unwrap();
    r.run(50.0);
    r.press(HoldKind::Defer);
    r.run(11.0);
    assert!(r.hold("h").is_null());
    assert_eq!(r.c.session.status, SessionStatus::Stopped);
    assert_eq!(r.at("h"), [0]);
}

#[test]
fn ending_early_climbs_back_from_a_defer_or_cooldown() {
    for (kind, held) in [(HoldKind::Defer, 16), (HoldKind::Cooldown, 8)] {
        let mut r = Rig::hush();
        r.press(kind);
        r.run(5.0);
        assert_eq!(r.end(), ["h"], "{kind:?}");
        assert_eq!(r.hold("h")["phase"], "ramp", "{kind:?}");
        assert_eq!(r.at("h"), [held], "{kind:?}: it climbs, it does not jump");
        assert_eq!(r.hold("h")["canEnd"], false, "{kind:?}");
        r.run(31.0);
        assert_eq!(r.at("h"), [18], "{kind:?}");
    }
}

#[test]
fn a_backoff_can_be_ended_early_only_after_ten_seconds_and_goes_to_base() {
    let mut r = Rig::hush();
    r.press(HoldKind::Backoff);
    r.run(9.0);
    assert_eq!(r.hold("h")["canEnd"], false);
    assert!(r.end().is_empty());
    r.run(1.0);
    assert_eq!(r.hold("h")["canEnd"], true);
    assert_eq!(r.end(), ["h"]);
    assert_eq!(r.at("h"), [8]);
    assert_eq!(r.toy("h")["atBase"], true);
}

#[test]
fn nothing_raises_a_held_toy_but_the_base_can_still_come_down() {
    let mut r = Rig::hush();
    r.press(HoldKind::Cooldown);
    assert!(matches!(r.c.set_base("h", &[12]), Err(EngineError::Conflict(_))));
    assert!(matches!(r.c.run("h", &[1], 5), Err(EngineError::Conflict(_))));
    r.run(1.0);
    assert_eq!(r.at("h"), [8]);
    r.c.set_base("h", &[5]).unwrap();
    r.run(0.1);
    assert_eq!(r.at("h"), [5]);
}

#[test]
fn pressing_a_hold_ends_a_run() {
    let mut r = Rig::new(&[("h", Model::Hush)]);
    r.c.run("h", &[15], 100).unwrap();
    r.run(1.0);
    assert_eq!(r.at("h"), [15]);
    r.press(HoldKind::Defer);
    assert_eq!(r.at("h"), [0], "nothing else was playing");
    assert_eq!(r.toy("h")["activity"], "idle");
}

#[test]
fn a_hold_counts_on_while_the_playlist_is_paused() {
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    let fx = r.c.pause("h").unwrap();
    r.apply(fx);
    r.run(61.0);
    assert_eq!(r.hold("h")["phase"], "ramp");
    r.run(30.0);
    assert!(r.hold("h").is_null());
    assert_eq!(r.at("h"), [0]);
}

#[test]
fn a_hold_needs_a_toy_and_a_backoff_outlasts_losing_it() {
    let mut r = Rig::hush();
    r.c.set_link("h", LinkState::Disconnected);
    assert!(matches!(r.c.press_hold(HoldKind::Backoff, None), Err(EngineError::Empty(_))));
    assert!(matches!(r.c.press_hold(HoldKind::Backoff, Some("h")), Err(EngineError::LinkLost(_))));

    let mut r = Rig::hush();
    r.press(HoldKind::Backoff);
    r.c.set_link("h", LinkState::Lost);
    r.run(5.0);
    let fx = r.c.set_link("h", LinkState::Connected);
    r.apply(fx);
    r.c.play("h").unwrap();
    r.run(2.0);
    assert_eq!(r.at("h"), [0], "still off when the toy returns");
    r.run(55.0);
    assert!(r.hold("h").is_null());
    assert_eq!(r.at("h"), [8]);
}

#[test]
fn lowering_the_base_during_a_defer_brings_it_down_too() {
    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    r.c.set_base("h", &[3]).unwrap();
    r.run(0.1);
    assert_eq!(r.at("h"), [11]);
}

#[test]
fn a_machine_drops_at_once_and_still_climbs_gradually() {
    let mut r = Rig::new(&[("m", Model::Machine)]);
    r.load("m", 4, &[(400, 16)]);
    r.run(11.0);
    assert_eq!(r.at("m"), [20]);
    r.press(HoldKind::Cooldown);
    assert_eq!(r.at("m"), [4], "down at once, not 2 levels a second");

    let mut r = Rig::new(&[("m", Model::Machine)]);
    r.load("m", 4, &[(400, 16)]);
    r.run(11.0);
    r.press(HoldKind::Backoff);
    assert_eq!(r.at("m"), [0]);
    r.run(60.0);
    assert!(r.at("m")[0] <= 1, "from nothing, gradually: {:?}", r.at("m"));
    r.run(3.0);
    assert_eq!(r.at("m"), [4]);
}

#[test]
fn the_server_says_how_long_a_hold_has_left_and_what_comes_next() {
    let told = |r: &Rig| (r.hold("h")["left"].as_f64().unwrap(), r.hold("h")["then"].as_str().unwrap().to_string());
    let mut r = Rig::hush(); // 1 s into a 200 s item
    r.press(HoldKind::Backoff);
    r.run(3.9);
    assert_eq!(told(&r), (56.0, "base".into()));
    assert_eq!(r.hold("h")["endIn"], 6.0);

    let mut r = Rig::hush();
    r.run(194.0); // 5 s of the item left: the ten seconds decide
    r.press(HoldKind::Backoff);
    assert_eq!(told(&r), (9.9, "next".into()));

    let mut r = Rig::hush();
    r.press(HoldKind::Defer);
    assert_eq!(told(&r), (59.9, "climb".into()));
    assert_eq!(r.hold("h")["to"][0], 18);
    r.run(69.9);
    assert_eq!(told(&r).1, "level");

    let mut r = Rig::hush();
    r.run(149.0); // 50 s of the item left, less than a cooldown
    r.press(HoldKind::Cooldown);
    assert_eq!(told(&r), (49.9, "next".into()));
    r.c.pause("h").unwrap(); // paused, the item is going nowhere
    assert_eq!(told(&r), (89.9, "climb".into()));
}

#[test]
fn a_session_keeps_the_settings() {
    let mut r = Rig::hush();
    r.settings(|s| {
        s.dir = Side::Above;
        s.amount = 4;
    });
    let saved = r.c.session_file("Evening");
    r.settings(|s| s.amount = 1);
    r.c.load_session(&saved);
    assert_eq!((r.c.holds.dir, r.c.holds.amount), (Side::Above, 4));
}

#[test]
fn a_press_and_an_early_end_are_described_for_the_record() {
    let mut r = Rig::hush();
    let p = r.press(HoldKind::Defer);
    assert_eq!(p.records, [HoldRecord { toy: "h".into(), name: "H".into(), kind: HoldKind::Defer, base: vec![8], before: vec![18], after: vec![16] }]);
    assert!(r.press(HoldKind::Defer).records.is_empty(), "pressing what is already in effect records nothing");
    let ended = r.c.end_holds(None).unwrap();
    assert_eq!(ended.len(), 1);
    assert_eq!((ended[0].kind, ended[0].toy.as_str(), ended[0].base.clone(), ended[0].before.clone()), (HoldKind::Defer, "h", vec![8], vec![16]));
    assert!(r.c.end_holds(None).unwrap().is_empty(), "nothing is left to end");
    let p = r.press(HoldKind::Backoff);
    assert_eq!((p.records[0].kind, p.records[0].after.clone()), (HoldKind::Backoff, vec![0]));
}
