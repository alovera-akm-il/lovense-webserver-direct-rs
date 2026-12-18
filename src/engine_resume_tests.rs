//! A toy set to carry on by itself picks its playlist up again when its link comes back in time, and no other toy does.

use std::time::{Duration, Instant};

use super::*;

fn conf(id: &str, resume: Resume) -> ToyConf {
    ToyConf { id: id.into(), name: id.to_uppercase(), model: Model::Edge, max_level: 20, link: "local".into(), address: format!("addr-{id}"), auto_connect: true, placement: None, resume }
}

/// Two playing toys: "e" is set to carry on (back within 60 s, climbing over 5 s), "h" is not.
fn playing() -> (Core, Instant) {
    let on = Resume { on: true, within_secs: 60, ramp_secs: 5 };
    let mut c = Core::new(&[conf("e", on), conf("h", Resume::default())], 1);
    let wf = Waveform { version: 1, name: "Flat".into(), samples: vec![100; 40] };
    let pat = Pattern { version: 1, name: "Steady".into(), toys: vec![Model::Edge], tracks: vec![Track { wf: "flat".into(), speed: 1.0, scale: 100.0 }] };
    c.set_library(HashMap::from([("flat".into(), wf)]), HashMap::from([("steady".into(), pat)]));
    for id in ["e", "h"] {
        c.set_link(id, LinkState::Connected);
        c.set_playlist(id, Mode::Loop, vec![Item { pat: "steady".into(), dur: 600, level: 0 }]).unwrap();
        c.set_base(id, &[8]).unwrap();
        c.play(id).unwrap();
    }
    let t0 = Instant::now();
    c.tick(t0);
    (c, t0)
}

/// Ticks every 100 ms for `ms` and returns what was asked of the toys, and where it ends.
fn run_for(c: &mut Core, from: Instant, ms: u64) -> (Vec<Effect>, Instant) {
    let (mut now, mut fx) = (from, vec![]);
    for _ in 0..ms / 100 {
        now += Duration::from_millis(100);
        fx.extend(c.tick(now));
    }
    (fx, now)
}

/// The levels last asked of a toy, if any.
fn last_levels(fx: &[Effect], id: &str) -> Option<Vec<u8>> {
    fx.iter().rev().find_map(|e| match e {
        Effect::Levels { toy, levels } if toy == id => Some(levels.clone()),
        _ => None,
    })
}

fn status(c: &Core, id: &str) -> Status {
    c.toy(id).unwrap().pl.status
}

/// The link drops, and `secs` later it is back. Returns what the reconnect asked of the toys, and where the clock is.
fn drop_and_return(c: &mut Core, id: &str, from: Instant, secs: u64) -> (Vec<Effect>, Instant) {
    c.set_link(id, LinkState::Lost);
    let (_, now) = run_for(c, from, secs * 1000);
    (c.set_link(id, LinkState::Connected), now)
}

#[test]
fn a_toy_set_to_carry_on_picks_its_playlist_up_after_a_stop_and_climbs_back() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 3000);
    let pos = c.toy("e").unwrap().pl.pos;
    assert!(pos > 2.0);
    let (fx, now) = drop_and_return(&mut c, "e", now, 12);
    assert_eq!(fx.len(), 1, "the stop, and nothing else, at the moment it connects");
    assert!(matches!(&fx[0], Effect::Stop { toy } if toy == "e"));
    assert_eq!(status(&c, "e"), Status::Playing);
    assert!((c.toy("e").unwrap().pl.pos - pos).abs() < 1e-6, "from where it was, not from the start");
    assert!(c.take_notices().iter().any(|n| n.code == "resumed" && n.toy.as_deref() == Some("e")));
    // it starts from nothing and has climbed to its level by the end of the ramp
    let (early, now) = run_for(&mut c, now, 1000);
    let early = last_levels(&early, "e").unwrap_or(vec![0]);
    let (_, now) = run_for(&mut c, now, 4500);
    let (late, _) = run_for(&mut c, now, 500);
    assert!(early[0] <= 3, "a second in it is still low: {early:?}");
    assert_eq!(last_levels(&late, "e").unwrap_or(vec![8])[0], 8, "and it ends at its level");
}

#[test]
fn nothing_is_asked_of_the_toy_before_its_stop_and_no_level_comes_with_it() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    let (fx, _) = drop_and_return(&mut c, "e", now, 5);
    assert!(fx.iter().all(|e| matches!(e, Effect::Stop { .. })), "only the stop is returned when it connects");
    let (first, _) = run_for(&mut c, now + Duration::from_secs(5), 100);
    assert!(last_levels(&first, "e").is_none_or(|l| l[0] == 0), "the first tick after it has not gone above nothing");
}

#[test]
fn a_toy_that_is_not_set_to_stays_stopped_as_before() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    let (fx, _) = drop_and_return(&mut c, "h", now, 5);
    assert!(matches!(&fx[..], [Effect::Stop { toy }] if toy == "h"));
    assert_eq!(status(&c, "h"), Status::Stopped);
    assert_eq!(c.toy("h").unwrap().pl.pos, 0.0);
    assert!(!c.take_notices().iter().any(|n| n.code == "resumed"));
}

#[test]
fn it_is_set_for_each_toy_alone() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("e", LinkState::Lost);
    c.set_link("h", LinkState::Lost);
    run_for(&mut c, now, 5000);
    c.set_link("e", LinkState::Connected);
    c.set_link("h", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Playing);
    assert_eq!(status(&c, "h"), Status::Stopped);
}

#[test]
fn a_link_that_comes_back_too_late_stays_stopped() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    let (_, _) = drop_and_return(&mut c, "e", now, 61);
    assert_eq!(status(&c, "e"), Status::Stopped);
    assert_eq!(c.toy("e").unwrap().pl.pos, 0.0);
    assert!(!c.take_notices().iter().any(|n| n.code == "resumed"));
}

#[test]
fn the_time_allowed_is_the_toys_own_setting() {
    let (mut c, t0) = playing();
    c.set_resume("e", Resume { on: true, within_secs: 10, ramp_secs: 5 }).unwrap();
    let (_, now) = run_for(&mut c, t0, 2000);
    drop_and_return(&mut c, "e", now, 11);
    assert_eq!(status(&c, "e"), Status::Stopped);
}

#[test]
fn a_timed_run_is_not_picked_up() {
    let (mut c, t0) = playing();
    c.stop_toy("e").unwrap();
    c.run("e", &[5], 30).unwrap();
    let (_, now) = run_for(&mut c, t0, 2000);
    let (fx, _) = drop_and_return(&mut c, "e", now, 5);
    assert!(matches!(&fx[..], [Effect::Stop { .. }]));
    assert_eq!(status(&c, "e"), Status::Stopped);
    let (after, _) = run_for(&mut c, now + Duration::from_secs(5), 3000);
    assert!(last_levels(&after, "e").is_none_or(|l| l[0] == 0));
}

#[test]
fn a_hold_in_effect_when_the_link_dropped_means_it_stays_stopped() {
    let (mut c, t0) = playing();
    c.press_hold(HoldKind::Cooldown, Some("e")).unwrap();
    let (_, now) = run_for(&mut c, t0, 2000);
    drop_and_return(&mut c, "e", now, 5);
    assert_eq!(status(&c, "e"), Status::Stopped);
}

#[test]
fn a_stop_while_the_link_was_down_is_not_undone_by_it_coming_back() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("e", LinkState::Lost);
    let _ = c.stop_toy("e");
    c.stop_all();
    assert_eq!(status(&c, "e"), Status::Stopped);
    run_for(&mut c, now, 3000);
    c.set_link("e", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Stopped);
}

#[test]
fn switching_it_off_while_the_link_is_down_cancels_it() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("e", LinkState::Lost);
    c.set_resume("e", Resume { on: false, ..Resume::default() }).unwrap();
    run_for(&mut c, now, 3000);
    c.set_link("e", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Stopped);
}

#[test]
fn switching_it_on_while_the_link_is_down_does_not_start_it_afterwards() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("h", LinkState::Lost);
    c.set_resume("h", Resume { on: true, ..Resume::default() }).unwrap();
    run_for(&mut c, now, 3000);
    c.set_link("h", LinkState::Connected);
    assert_eq!(status(&c, "h"), Status::Stopped, "it was not set to when the link dropped");
}

#[test]
fn failed_attempts_to_connect_in_between_do_not_lose_it_but_giving_up_does() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("e", LinkState::Lost);
    for _ in 0..3 {
        c.set_link("e", LinkState::Connecting);
        c.set_link("e", LinkState::Lost);
    }
    run_for(&mut c, now, 5000);
    c.set_link("e", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Playing);

    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("e", LinkState::Lost);
    c.set_link("e", LinkState::Disconnected);
    run_for(&mut c, now, 3000);
    c.set_link("e", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Stopped, "someone disconnected it");
}

#[test]
fn a_toy_that_went_quiet_and_was_reconnected_by_the_watchdog_stays_stopped() {
    let (mut c, t0) = playing();
    c.set_watchdog(10.0, 30.0);
    let (_, now) = run_for(&mut c, t0, 11_000);
    assert_eq!(c.toy_json(c.toy("e").unwrap())["watchdog"]["state"], "reconnecting");
    c.set_link("e", LinkState::Lost);
    run_for(&mut c, now, 2000);
    c.set_link("e", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Stopped);
}

#[test]
fn a_hold_pressed_while_the_link_was_down_keeps_it_stopped_too() {
    let (mut c, t0) = playing();
    let (_, now) = run_for(&mut c, t0, 2000);
    c.set_link("e", LinkState::Lost);
    c.press_hold(HoldKind::Cooldown, None).unwrap();
    run_for(&mut c, now, 3000);
    c.set_link("e", LinkState::Connected);
    assert_eq!(status(&c, "e"), Status::Stopped);
}

#[test]
fn the_setting_is_reported_with_the_toy() {
    let (c, _) = playing();
    let j = c.toy_json(c.toy("e").unwrap());
    assert_eq!(j["resume"], json!({"on": true, "withinSecs": 60, "rampSecs": 5}));
    assert_eq!(c.toy_json(c.toy("h").unwrap())["resume"]["on"], false);
}
