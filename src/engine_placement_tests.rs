//! A placement's limit caps everything a toy is given.

use std::time::{Duration, Instant};

use super::*;

fn core(placement: Option<&str>) -> Core {
    let toys = [("e", Model::Edge), ("m", Model::Machine)].map(|(id, model)| ToyConf { id: id.into(), name: id.to_uppercase(), model, max_level: 20, link: "local".into(), address: format!("addr-{id}"), auto_connect: true, placement: placement.map(String::from), resume: Default::default() });
    let mut c = Core::new(&toys, 1);
    let wf = Waveform { version: 1, name: "Flat".into(), samples: vec![100; 40] };
    let pat = Pattern { version: 1, name: "Steady".into(), toys: vec![Model::Edge, Model::Machine], tracks: vec![Track { wf: "flat".into(), speed: 1.0, scale: 100.0 }] };
    c.set_library(HashMap::from([("flat".into(), wf)]), HashMap::from([("steady".into(), pat)]));
    c.set_link("e", LinkState::Connected);
    c.set_link("m", LinkState::Connected);
    c
}

fn limits(n: u8, wide: u8) -> Placements {
    Placements::from([("inner".to_string(), n), ("outer".to_string(), wide)])
}

fn item(level: i32) -> Item {
    Item { pat: "steady".into(), dur: 600, level }
}

/// Ticks for some seconds from `from` and returns where the clock ends up.
fn run_for(c: &mut Core, from: Instant, secs: f64) -> Instant {
    let mut now = from;
    for _ in 0..(secs * 10.0) as u32 {
        now += Duration::from_millis(100);
        c.tick(now);
    }
    now
}

fn sent(c: &Core, id: &str) -> Vec<u8> {
    c.toy(id).unwrap().sent.clone()
}

#[test]
fn base_run_and_item_offsets_stop_at_the_limit() {
    let mut c = core(None);
    c.set_placements(limits(13, 20)).unwrap();
    c.set_placement("e", Some("inner".into())).unwrap();
    assert_eq!(c.set_base("e", &[18]).unwrap(), (vec![13, 13], true));
    assert_eq!(c.run("e", &[20], 30).unwrap(), (vec![13, 13], true));
    let t0 = Instant::now();
    c.tick(t0);
    run_for(&mut c, t0, 1.0);
    assert_eq!(sent(&c, "e"), vec![13, 13]);

    c.stop_toy("e").unwrap();
    c.set_base("e", &[10]).unwrap();
    c.set_playlist("e", Mode::Loop, vec![item(8)]).unwrap();
    c.play("e").unwrap();
    run_for(&mut c, t0 + Duration::from_secs(1), 1.0);
    assert_eq!(sent(&c, "e"), vec![13, 13], "10 + 8 is cut to the limit");
}

#[test]
fn a_lower_limit_takes_effect_at_once_on_a_running_toy() {
    let mut c = core(None);
    c.set_placements(limits(4, 20)).unwrap();
    c.set_base("m", &[16]).unwrap();
    c.set_playlist("m", Mode::Loop, vec![item(0)]).unwrap();
    c.play("m").unwrap();
    let t0 = Instant::now();
    c.tick(t0);
    let now = run_for(&mut c, t0, 10.0);
    assert_eq!(sent(&c, "m"), vec![16]);
    c.set_placement("m", Some("inner".into())).unwrap();
    assert_eq!(c.toy("m").unwrap().base, vec![4]);
    run_for(&mut c, now, 0.1);
    assert_eq!(sent(&c, "m"), vec![4], "no slow way down, even on the machine");
}

#[test]
fn a_placement_that_is_not_known_holds_the_toy_at_nothing() {
    let mut c = core(Some("gone"));
    assert_eq!(c.toy("e").unwrap().cap(), 0, "before the file is read");
    c.set_placements(limits(13, 20)).unwrap();
    assert_eq!(c.set_base("e", &[5]).unwrap(), (vec![0, 0], true));
    assert!(c.warnings().iter().any(|w| w["code"] == "placement_unknown" && w["toy"] == "e"));
    assert!(matches!(c.set_placement("e", Some("nope".into())), Err(EngineError::Invalid(_))));
}

#[test]
fn a_held_toy_cannot_be_raised_by_changing_its_placement() {
    let mut c = core(None);
    c.set_placements(limits(8, 20)).unwrap();
    c.set_placement("e", Some("inner".into())).unwrap();
    c.press_hold(HoldKind::Backoff, Some("e")).unwrap();
    assert!(matches!(c.set_placement("e", None), Err(EngineError::Conflict(_))));
    assert!(matches!(c.set_placements(limits(9, 20)), Err(EngineError::Conflict(_))));
    c.set_placements(limits(7, 20)).unwrap();
    assert_eq!(c.toy("e").unwrap().cap(), 7, "lowering still works");
}

#[test]
fn items_over_the_limit_are_warned_about() {
    let mut c = core(None);
    c.set_placements(limits(13, 20)).unwrap();
    c.set_placement("e", Some("inner".into())).unwrap();
    c.set_base("e", &[10]).unwrap();
    c.set_playlist("e", Mode::Loop, vec![item(3), item(5), item(-2), item(20)]).unwrap();
    let w = c.warnings();
    let w = w.iter().find(|w| w["code"] == "over_placement_limit").unwrap();
    assert_eq!(w["items"], json!([2, 4]));
    assert_eq!(w["message"], "E: items 2, 4 ask for up to level 20; the placement 'inner' caps it at 13.");
    c.set_placement("e", None).unwrap();
    assert!(c.warnings().iter().all(|w| w["code"] != "over_placement_limit"));
}

#[test]
fn a_session_keeps_the_placement_and_caps_its_base_by_it() {
    let mut c = core(None);
    c.set_placements(limits(6, 20)).unwrap();
    c.set_placement("e", Some("inner".into())).unwrap();
    c.set_base("e", &[6]).unwrap();
    let mut saved = c.session_file("S");
    assert_eq!(saved.toys[0].placement.as_deref(), Some("inner"));
    saved.toys[0].base = vec![19, 19];
    c.set_placement("e", Some("outer".into())).unwrap();
    c.load_session(&saved);
    let t = c.toy("e").unwrap();
    assert_eq!((t.placement.as_deref(), t.base.clone()), (Some("inner"), vec![6, 6]));
}
