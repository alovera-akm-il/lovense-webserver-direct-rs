//! The waveforms and patterns written the first time the program runs (the same as the mockup's). They are ordinary files
//! afterwards: deleting one sticks.

use crate::model::{HZ, Model, Pattern, Track, Waveform};

fn curve(secs: usize, f: impl Fn(f64) -> f64) -> Vec<u8> {
    (0..secs * HZ as usize).map(|i| f(i as f64 / HZ).round().clamp(0.0, 100.0) as u8).collect()
}

pub fn waveforms() -> Vec<(&'static str, Waveform)> {
    use std::f64::consts::PI;
    let w = |slug: &'static str, name: &str, samples: Vec<u8>| (slug, Waveform { version: 1, name: name.into(), samples });
    vec![
        w("steady", "Steady", curve(4, |_| 70.0)),
        w("pulse", "Pulse", curve(4, |t| if t % 1.0 < 0.45 { 100.0 } else { 0.0 })),
        w("tide", "Tide", curve(12, |t| 55.0 - 45.0 * (2.0 * PI * t / 12.0).cos())),
        w("climb", "Climb", curve(10, |t| 10.0 + 9.0 * t.floor())),
        w("heartbeat", "Heartbeat", curve(3, |t| if t < 0.2 { 100.0 } else if t < 0.4 { 0.0 } else if t < 0.6 { 75.0 } else { 0.0 })),
        w("ripple", "Ripple", curve(6, |t| 50.0 + 35.0 * (2.0 * PI * t).sin() + 15.0 * (2.0 * PI * t * 2.5).sin())),
        w("tease", "Tease", curve(16, |t| if t < 9.0 { t * 11.0 } else if t < 12.0 { 0.0 } else if t % 1.0 < 0.5 { 90.0 } else { 20.0 })),
        // for the machine: long steps, because a motor moving a rod cannot follow fast pulses
        w("slow-build", "Slow build", curve(80, |t| [3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 10.0, 12.0][(t / 10.0) as usize % 8] / 12.0 * 100.0)),
        w("long-wave", "Long wave", curve(40, |t| [4.0, 6.0, 8.0, 10.0, 10.0, 8.0, 6.0, 4.0][(t / 5.0) as usize % 8] / 10.0 * 100.0)),
        w("surges", "Surges", curve(32, |t| if (t / 4.0) as usize % 4 == 3 { 100.0 } else { 50.0 })),
    ]
}

pub fn patterns() -> Vec<(&'static str, Pattern)> {
    use Model::*;
    let p = |slug: &'static str, name: &str, toys: &[Model], tracks: &[(&str, f32, f32)]| {
        (slug, Pattern { version: 1, name: name.into(), toys: toys.to_vec(), tracks: tracks.iter().map(|(wf, speed, scale)| Track { wf: (*wf).into(), speed: *speed, scale: *scale }).collect() })
    };
    vec![
        p("alternate", "Alternate", &[Edge], &[("tide", 1.0, 100.0), ("tide", 1.0, 60.0)]),
        p("chase", "Chase", &[Edge], &[("pulse", 1.0, 100.0), ("heartbeat", 1.0, 100.0)]),
        p("undertow", "Undertow", &[Edge], &[("climb", 1.0, 100.0), ("ripple", 0.5, 70.0)]),
        p("rolling", "Rolling", &[Hush, Edge], &[("tide", 1.0, 100.0)]),
        p("flutter", "Flutter", &[Hush], &[("ripple", 2.0, 100.0)]),
        p("steady", "Steady", &[Edge, Hush], &[("steady", 1.0, 100.0)]),
        p("beat", "Heartbeat", &[Edge, Hush], &[("heartbeat", 1.0, 100.0)]),
        p("tease", "Tease", &[Edge, Hush], &[("tease", 1.0, 100.0)]),
        p("slow-build", "Slow build", &[Machine], &[("slow-build", 1.0, 100.0)]),
        p("long-wave", "Long wave", &[Machine], &[("long-wave", 1.0, 100.0)]),
        p("surges", "Surges", &[Machine], &[("surges", 1.0, 100.0)]),
    ]
}
