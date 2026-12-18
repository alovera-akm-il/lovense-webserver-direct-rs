//! A toy that has been offline for the set time is folded away on the page.

use std::time::{Duration, Instant};

use super::*;

fn core() -> Core {
    let toys = [("e", Model::Edge), ("h", Model::Hush)].map(|(id, model)| ToyConf { id: id.into(), name: id.to_uppercase(), model, max_level: 20, link: "local".into(), address: format!("addr-{id}"), auto_connect: true, placement: None, resume: Default::default() });
    let mut c = Core::new(&toys, 1);
    let wf = Waveform { version: 1, name: "Flat".into(), samples: vec![100; 40] };
    let pat = Pattern { version: 1, name: "Steady".into(), toys: vec![Model::Edge, Model::Hush], tracks: vec![Track { wf: "flat".into(), speed: 1.0, scale: 100.0 }] };
    c.set_library(HashMap::from([("flat".into(), wf)]), HashMap::from([("steady".into(), pat)]));
    c.set_fold_after(1);
    c
}

/// Ticks for some seconds from `from` (two seconds at a time, the most the clock counts) and returns where it ends up.
fn run_for(c: &mut Core, from: Instant, secs: u32) -> Instant {
    let mut now = from;
    for _ in 0..secs / 2 {
        now += Duration::from_secs(2);
        c.tick(now);
    }
    now
}

fn folded(c: &Core, id: &str) -> bool {
    c.toy_json(c.toy(id).unwrap())["folded"] == true
}

#[test]
fn a_toy_is_folded_once_it_has_been_offline_for_the_set_time() {
    let mut c = core();
    let t0 = Instant::now();
    c.tick(t0);
    let now = run_for(&mut c, t0, 50);
    assert!(!folded(&c, "e"));
    assert_eq!(c.toy_json(c.toy("e").unwrap())["offlineSecs"], 50);
    let rev = c.rev;
    run_for(&mut c, now, 12);
    assert!(folded(&c, "e") && folded(&c, "h"));
    assert!(c.rev > rev, "the page is told");
}

#[test]
fn a_connected_toy_is_never_folded_and_connecting_starts_the_time_again() {
    let mut c = core();
    let t0 = Instant::now();
    c.tick(t0);
    let now = run_for(&mut c, t0, 70);
    assert!(folded(&c, "e"));
    c.set_link("e", LinkState::Connected);
    assert!(!folded(&c, "e"));
    assert_eq!(c.toy_json(c.toy("e").unwrap())["offlineSecs"], Value::Null);
    let now = run_for(&mut c, now, 70);
    assert!(!folded(&c, "e"), "connected for all of it");
    c.set_link("e", LinkState::Disconnected);
    let _ = run_for(&mut c, now, 40);
    assert!(!folded(&c, "e"), "the time started again");
}

#[test]
fn zero_means_never() {
    let mut c = core();
    c.set_fold_after(0);
    let t0 = Instant::now();
    c.tick(t0);
    run_for(&mut c, t0, 600);
    assert!(!folded(&c, "e"));
    c.set_fold_after(5);
    assert!(folded(&c, "e"), "a new time applies at once to a toy that has been away for longer");
}

#[test]
fn a_toy_that_was_going_when_it_dropped_stays_until_it_is_back_or_switched_off() {
    let mut c = core();
    c.set_link("e", LinkState::Connected);
    c.set_link("h", LinkState::Connected);
    c.set_playlist("e", Mode::Loop, vec![Item { pat: "steady".into(), dur: 600, level: 0 }]).unwrap();
    c.set_base("e", &[5]).unwrap();
    c.play("e").unwrap();
    let t0 = Instant::now();
    c.tick(t0);
    let now = run_for(&mut c, t0, 4);
    c.set_link("e", LinkState::Lost);
    c.set_link("h", LinkState::Lost);
    let now = run_for(&mut c, now, 120);
    assert!(folded(&c, "h"), "it dropped while idle");
    assert!(!folded(&c, "e"), "it was playing");
    assert_eq!(c.toy_json(c.toy("e").unwrap())["mayBeRunning"], true);
    c.switched_off("e").unwrap();
    assert!(folded(&c, "e"));
    assert_eq!(c.toy_json(c.toy("e").unwrap())["mayBeRunning"], false);
    // saying so about a toy that is fine changes nothing, and an unknown one is an error
    c.switched_off("e").unwrap();
    assert!(c.switched_off("nobody").is_err());
    c.set_link("e", LinkState::Connected);
    assert!(!folded(&c, "e"));
    let _ = now;
}

#[test]
fn a_toy_that_dropped_while_going_and_came_back_is_not_held_up_the_next_time() {
    let mut c = core();
    c.set_link("e", LinkState::Connected);
    c.set_playlist("e", Mode::Loop, vec![Item { pat: "steady".into(), dur: 600, level: 0 }]).unwrap();
    c.set_base("e", &[5]).unwrap();
    c.play("e").unwrap();
    let t0 = Instant::now();
    c.tick(t0);
    c.set_link("e", LinkState::Lost);
    c.set_link("e", LinkState::Connected);
    c.set_link("e", LinkState::Lost);
    let _ = run_for(&mut c, t0, 120);
    assert!(folded(&c, "e"), "it was stopped on connecting, so it was idle the second time");
}
