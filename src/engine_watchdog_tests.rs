//! A toy whose link stays up but which stops answering is reconnected, and then treated as an emergency.

use std::time::{Duration, Instant};

use super::*;

fn core() -> Core {
    let toys = [("e", Model::Edge), ("h", Model::Hush)].map(|(id, model)| ToyConf { id: id.into(), name: id.to_uppercase(), model, max_level: 20, link: "local".into(), address: format!("addr-{id}"), auto_connect: true, placement: None, resume: Default::default() });
    let mut c = Core::new(&toys, 1);
    let wf = Waveform { version: 1, name: "Flat".into(), samples: vec![100; 40] };
    let pat = Pattern { version: 1, name: "Steady".into(), toys: vec![Model::Edge, Model::Hush], tracks: vec![Track { wf: "flat".into(), speed: 1.0, scale: 100.0 }] };
    c.set_library(HashMap::from([("flat".into(), wf)]), HashMap::from([("steady".into(), pat)]));
    c.set_link("e", LinkState::Connected);
    c.set_link("h", LinkState::Connected);
    c.set_watchdog(10.0, 30.0);
    c
}

/// Both toys playing.
fn playing() -> (Core, Instant) {
    let mut c = core();
    for id in ["e", "h"] {
        c.set_playlist(id, Mode::Loop, vec![Item { pat: "steady".into(), dur: 600, level: 0 }]).unwrap();
        c.set_base(id, &[8]).unwrap();
        c.play(id).unwrap();
    }
    let t0 = Instant::now();
    c.tick(t0);
    (c, t0)
}

/// Runs for `secs` seconds; the toys named in `answering` reply every second. Returns the effects, and where it ends.
fn run_for(c: &mut Core, from: Instant, secs: u32, answering: &[&str]) -> (Vec<Effect>, Instant) {
    let (mut now, mut fx) = (from, vec![]);
    for s in 0..secs {
        for _ in 0..10 {
            now += Duration::from_millis(100);
            fx.extend(c.tick(now));
        }
        let _ = s;
        for id in answering {
            c.set_reply(id, "OK;".into());
        }
    }
    (fx, now)
}

fn state(c: &Core, id: &str) -> Value {
    c.toy_json(c.toy(id).unwrap())["watchdog"]["state"].clone()
}

fn reconnects(fx: &[Effect]) -> Vec<String> {
    fx.iter().filter_map(|e| if let Effect::Reconnect { toy } = e { Some(toy.clone()) } else { None }).collect()
}

fn stops(fx: &[Effect]) -> Vec<String> {
    fx.iter().filter_map(|e| if let Effect::Stop { toy } = e { Some(toy.clone()) } else { None }).collect()
}

#[test]
fn a_toy_that_keeps_answering_is_left_alone() {
    let (mut c, t0) = playing();
    let (fx, _) = run_for(&mut c, t0, 120, &["e", "h"]);
    assert!(reconnects(&fx).is_empty() && stops(&fx).is_empty());
    assert_eq!(state(&c, "e"), "ok");
}

#[test]
fn a_toy_quiet_for_the_set_time_is_reconnected_once() {
    let (mut c, t0) = playing();
    let (fx, now) = run_for(&mut c, t0, 9, &["h"]);
    assert!(reconnects(&fx).is_empty(), "not yet");
    let (fx, now) = run_for(&mut c, now, 3, &["h"]);
    assert_eq!(reconnects(&fx), ["e"]);
    assert_eq!(state(&c, "e"), "reconnecting");
    assert!(c.take_notices().iter().any(|n| n.code == "toy_silent" && n.toy.as_deref() == Some("e")));
    let (fx, _) = run_for(&mut c, now, 10, &["h"]);
    assert!(reconnects(&fx).is_empty(), "only once");
    assert_eq!(c.toy("h").unwrap().pl.status, Status::Playing, "the toy that answers is not touched");
}

#[test]
fn connecting_again_does_not_prove_the_toy_is_back_but_an_answer_does() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 12, &["h"]);
    assert_eq!(state(&c, "e"), "reconnecting");
    // the worker drops the link and connects again, and the toy still says nothing
    c.set_link("e", LinkState::Lost);
    c.set_link("e", LinkState::Connected);
    assert_eq!(state(&c, "e"), "reconnecting");
    let (_, now) = run_for(&mut c, now, 3, &["h"]);
    assert_eq!(state(&c, "e"), "reconnecting");
    let fx = c.set_reply("e", "37;".into());
    assert_eq!(stops(&fx), ["e"], "it is told to stop, whatever it was doing");
    assert_eq!(state(&c, "e"), "ok");
    assert!(c.take_notices().iter().any(|n| n.code == "toy_answers"));
    let (fx, _) = run_for(&mut c, now, 20, &["e", "h"]);
    assert!(reconnects(&fx).is_empty());
}

#[test]
fn a_toy_that_was_running_and_stays_quiet_is_an_emergency_and_everything_is_stopped() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 12, &["h"]);
    // the reconnect fails: the toy cannot be found
    c.set_link("e", LinkState::Lost);
    c.take_notices();
    let (fx, now) = run_for(&mut c, now, 16, &["h"]);
    assert!(stops(&fx).is_empty(), "not before 30 s: {fx:?}");
    let (fx, _) = run_for(&mut c, now, 4, &["h"]);
    assert_eq!(stops(&fx), ["h"], "the toy that can be reached is stopped");
    assert_eq!(state(&c, "e"), "emergency");
    let n = c.take_notices();
    let msg = &n.iter().find(|n| n.code == "toy_unreachable").expect("a notice").message;
    assert!(msg.contains("Switch E off with its own button now"), "{msg}");
    assert!(c.toys.iter().all(|t| t.pl.status == Status::Stopped));
    let warnings = c.warnings();
    assert!(warnings.iter().any(|w| w["code"] == "toy_unreachable" && w["toy"] == "e"));
    // and it is not folded away while it is like that
    c.set_fold_after(1);
    assert_eq!(c.toy_json(c.toy("e").unwrap())["folded"], false);
}

#[test]
fn a_quiet_toy_that_was_not_running_does_not_stop_the_others() {
    let mut c = core();
    c.set_playlist("h", Mode::Loop, vec![Item { pat: "steady".into(), dur: 600, level: 0 }]).unwrap();
    c.set_base("h", &[8]).unwrap();
    c.play("h").unwrap();
    let t0 = Instant::now();
    c.tick(t0);
    let (_, now) = run_for(&mut c, t0, 12, &["h"]);
    c.set_link("e", LinkState::Lost);
    let (fx, _) = run_for(&mut c, now, 20, &["h"]);
    assert!(stops(&fx).is_empty());
    assert_eq!(c.toy("h").unwrap().pl.status, Status::Playing);
    assert_eq!(state(&c, "e"), "emergency");
    let n = c.take_notices();
    assert!(n.iter().any(|n| n.code == "toy_unreachable" && n.message.contains("nothing else was stopped")));
}

#[test]
fn an_answer_ends_an_emergency_too() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 12, &["h"]);
    c.set_link("e", LinkState::Lost);
    run_for(&mut c, now, 20, &["h"]);
    assert_eq!(state(&c, "e"), "emergency");
    c.set_link("e", LinkState::Connected);
    assert_eq!(state(&c, "e"), "emergency");
    let fx = c.set_reply("e", "OK;".into());
    assert_eq!(stops(&fx), ["e"]);
    assert_eq!(state(&c, "e"), "ok");
}

#[test]
fn saying_it_is_off_or_disconnecting_it_ends_the_watch() {
    for end in 0..2 {
        let (mut c, t0) = playing();
        let (_, now) = run_for(&mut c, t0, 12, &["h"]);
        c.set_link("e", LinkState::Lost);
        run_for(&mut c, now, 20, &["h"]);
        assert_eq!(state(&c, "e"), "emergency");
        if end == 0 { c.switched_off("e").unwrap() } else { c.set_link("e", LinkState::Disconnected); }
        assert_eq!(state(&c, "e"), "ok");
        assert!(!c.warnings().iter().any(|w| w["code"] == "toy_unreachable"));
    }
}

#[test]
fn zero_turns_it_off_and_new_times_apply_at_once() {
    let (mut c, t0) = playing();
    c.set_watchdog(0.0, 0.0);
    let (fx, now) = run_for(&mut c, t0, 60, &[]);
    assert!(reconnects(&fx).is_empty());
    c.set_watchdog(10.0, 30.0);
    let (fx, _) = run_for(&mut c, now, 12, &[]);
    assert_eq!(reconnects(&fx).len(), 2, "both are quiet now");
}
