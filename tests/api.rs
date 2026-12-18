//! The whole program with simulated toys, driven through the HTTP API exactly as a script would.

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lovense_webserver_direct::{
    api,
    app::App,
    config::ConfigDir,
    link::sim::{SimHandle, SimLink},
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const EDGE: &str = "SIM:00:00:00:00:01";
const HUSH: &str = "SIM:00:00:00:00:02";

struct H {
    router: Router,
    app: Arc<App>,
    sim: SimHandle,
    root: std::path::PathBuf,
}

impl H {
    async fn new(name: &str) -> H {
        let root = std::env::temp_dir().join(format!("lwd-api-{name}-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos()));
        let (link, sim) = SimLink::demo();
        let store = Store::open(ConfigDir::open(root.clone()).unwrap());
        let app = App::new(Arc::new(link), store);
        app.set_reconnect_wait(Duration::from_millis(300));
        app.run();
        let h = H { router: api::router(app.clone()), app, sim, root };
        h.ok(Method::POST, "/toys/scan", None).await;
        h.ok(Method::POST, "/toys", Some(json!({"address": EDGE, "name": "Edger"}))).await;
        h.ok(Method::POST, "/toys", Some(json!({"address": HUSH, "name": "Hush2_17"}))).await;
        h
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let b = Request::builder().method(method).uri(format!("/api/v1{path}"));
        let req = match body {
            Some(v) => b.body(Body::from(v.to_string())).unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    async fn ok(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.call(method, path, body).await;
        assert!(s.is_success(), "{path}: {s} {v}");
        v
    }
    async fn get(&self, path: &str) -> Value {
        self.ok(Method::GET, path, None).await
    }
    async fn post(&self, path: &str, body: Value) -> Value {
        self.ok(Method::POST, path, Some(body)).await
    }
    async fn fails(&self, method: Method, path: &str, body: Option<Value>, status: StatusCode, code: &str) -> Value {
        let (s, v) = self.call(method, path, body).await;
        assert_eq!((s, v["error"]["code"].as_str().unwrap_or("")), (status, code), "{path}: {v}");
        v
    }
    async fn connect_both(&self) {
        self.ok(Method::POST, "/toys/edger/connect", None).await;
        self.ok(Method::POST, "/toys/hush2-17/connect", None).await;
    }
    /// Waits until `f` is true, for up to `secs` seconds.
    async fn until(&self, what: &str, secs: u64, f: impl Fn() -> bool) {
        for _ in 0..secs * 20 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}");
    }
}

impl Drop for H {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn connecting_stops_the_toy_first_and_reads_the_battery() {
    let h = H::new("connect").await;
    let t = h.ok(Method::POST, "/toys/edger/connect", None).await;
    assert_eq!(t["link"], "connected");
    let sim = h.sim.clone();
    h.until("the stop on connect", 3, || sim.log(EDGE).iter().any(|c| c == "Vibrate:0;")).await;
    let log = h.sim.log(EDGE);
    assert_eq!(&log[..2], ["DeviceType;", "Battery;"]);
    assert_eq!(h.get("/toys/edger").await["battery"], 80);
}

#[tokio::test]
async fn a_toy_set_to_carry_on_does_so_when_its_link_comes_back_and_the_others_do_not() {
    let h = H::new("resume").await;
    h.connect_both().await;
    let events = h.root.join("audit").join("events.jsonl");
    h.app.set_event_log(Some(events.clone()));
    assert_eq!(h.get("/toys/edger").await["resume"], json!({"on": false, "withinSecs": 60, "rampSecs": 5}), "off unless asked for");
    // only what is sent changes
    let t = h.ok(Method::PATCH, "/toys/edger", Some(json!({"resume": {"on": true, "rampSecs": 1}}))).await;
    assert_eq!(t["resume"], json!({"on": true, "withinSecs": 60, "rampSecs": 1}));
    let prefs: Value = serde_json::from_str(&std::fs::read_to_string(h.root.join("preferences.json")).unwrap()).unwrap();
    assert_eq!(prefs["toys"][0]["resume"]["on"], true, "it is kept for the next start");
    assert!(prefs["toys"][1].get("resume").is_none(), "a toy left as it was has nothing written");
    assert_eq!(h.get("/toys/hush2-17").await["resume"]["on"], false);

    for id in ["edger", "hush2-17"] {
        h.ok(Method::PUT, &format!("/toys/{id}/playlist"), Some(json!({"items": [{"pat": "steady", "dur": 60}]}))).await;
        h.ok(Method::PUT, &format!("/toys/{id}/base"), Some(json!({"levels": 10}))).await;
        h.ok(Method::POST, &format!("/toys/{id}/playlist/play"), None).await;
    }
    let sim = h.sim.clone();
    h.until("both playing", 3, || sim.levels(EDGE) == [7, 7] && sim.levels(HUSH) == [7]).await;

    h.sim.drop_link(EDGE);
    h.sim.drop_link(HUSH);
    let app = h.app.clone();
    h.until("both lost", 3, || ["edger", "hush2-17"].iter().all(|id| app.toy_json(id).map(|t| t["link"] == "lost").unwrap_or(false))).await;
    h.sim.bring_back(EDGE);
    h.sim.bring_back(HUSH);
    // the Edge is told to stop first, then climbs back; the Hush is stopped and stays so
    h.until("both reconnected", 6, || ["edger", "hush2-17"].iter().all(|id| app.toy_json(id).map(|t| t["link"] == "connected").unwrap_or(false))).await;
    h.until("the Edge to play again", 6, || sim.levels(EDGE) == [7, 7]).await;
    assert!(sim.log(EDGE).iter().any(|c| c == "Vibrate:0;"), "it was told to stop on the way");
    assert_eq!(h.get("/toys/edger").await["playlist"]["status"], "playing");
    assert_eq!(h.get("/toys/edger").await["mayBeRunning"], false);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(h.sim.levels(HUSH), [0], "the toy that is not set to stays stopped");
    assert_ne!(h.get("/toys/hush2-17").await["playlist"]["status"], "playing");
    // the audit is told that a toy started again by itself, and which
    let lines: Vec<Value> = std::fs::read_to_string(&events).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let seen: Vec<(String, String)> = lines.iter().map(|l| (l["event"].as_str().unwrap().into(), l["toy"].as_str().unwrap().into())).collect();
    assert_eq!(seen, [("resumed".into(), "edger".into())]);
}

#[tokio::test]
async fn the_resume_setting_is_kept_in_range_and_a_refusal_changes_nothing() {
    let h = H::new("resumerange").await;
    for bad in [json!({"withinSecs": 0}), json!({"withinSecs": 3601}), json!({"rampSecs": 121})] {
        let e = h.fails(Method::PATCH, "/toys/edger", Some(json!({"name": "Renamed", "resume": bad})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
        assert!(e["error"]["message"].as_str().unwrap_or("").contains("resume."), "{e}");
    }
    assert_eq!(h.get("/toys/edger").await["name"], "Edger", "the rename that came with it was not applied");
    h.fails(Method::PATCH, "/toys/edger", Some(json!({"resume": {"on": "yes"}})), StatusCode::BAD_REQUEST, "bad_request").await;
    let t = h.ok(Method::PATCH, "/toys/edger", Some(json!({"resume": {"on": true, "withinSecs": 3600, "rampSecs": 0}}))).await;
    assert_eq!(t["resume"], json!({"on": true, "withinSecs": 3600, "rampSecs": 0}));
}

#[tokio::test]
async fn run_sets_levels_clamps_and_stops_by_itself() {
    let h = H::new("run").await;
    h.connect_both().await;
    let r = h.post("/toys/edger/run", json!({"levels": [8, 25], "secs": 1})).await;
    assert_eq!((r["applied"].clone(), r["clamped"].clone()), (json!([8, 20]), json!(true)));
    let sim = h.sim.clone();
    h.until("levels reach the toy", 3, || sim.levels(EDGE) == [8, 20]).await;
    h.until("the run to end", 4, || sim.levels(EDGE) == [0, 0]).await;
    // one number applies to every motor, and the Hush has one motor
    h.post("/toys/hush2-17/run", json!({"levels": 5, "secs": 30})).await;
    h.until("hush at 5", 3, || sim.levels(HUSH) == [5]).await;
    h.fails(Method::POST, "/toys/hush2-17/run", Some(json!({"levels": [1, 2], "secs": 5})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    h.fails(Method::POST, "/toys/hush2-17/run", Some(json!({"levels": 1, "secs": 0})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    let stop = h.post("/stop", json!({})).await;
    assert_eq!(stop["stopped"], json!([{"toy": "edger", "reached": true}, {"toy": "hush2-17", "reached": true}]));
    assert_eq!(h.sim.levels(HUSH), [0]);
}

#[tokio::test]
async fn a_playlist_plays_and_stop_zeroes_levels_and_base() {
    let h = H::new("play").await;
    h.connect_both().await;
    h.fails(Method::PUT, "/toys/hush2-17/playlist", Some(json!({"items": [{"pat": "alternate", "dur": 30}]})), StatusCode::UNPROCESSABLE_ENTITY, "unsupported_pattern").await;
    h.fails(Method::PUT, "/toys/hush2-17/playlist", Some(json!({"items": [{"pat": "nope", "dur": 30}]})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    h.ok(Method::PUT, "/toys/hush2-17/playlist", Some(json!({"mode": "loop", "items": [{"pat": "steady", "dur": 60}]}))).await;
    h.ok(Method::PUT, "/toys/hush2-17/base", Some(json!({"levels": 10}))).await;
    // nothing plays until asked
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(h.sim.levels(HUSH), [0]);
    h.ok(Method::POST, "/toys/hush2-17/playlist/play", None).await;
    let sim = h.sim.clone();
    h.until("steady at 7", 3, || sim.levels(HUSH) == [7]).await;
    assert_eq!(h.get("/toys/hush2-17").await["activity"], "playlist");
    h.ok(Method::POST, "/toys/hush2-17/playlist/pause", None).await;
    h.until("pause quiets the toy", 3, || sim.levels(HUSH) == [0]).await;
    h.ok(Method::POST, "/toys/hush2-17/playlist/play", None).await;
    h.until("resume", 3, || sim.levels(HUSH) == [7]).await;
    h.ok(Method::POST, "/toys/hush2-17/stop", None).await;
    assert_eq!(h.sim.levels(HUSH), [0]);
    let t = h.get("/toys/hush2-17").await;
    assert_eq!((t["base"].clone(), t["playlist"]["status"].clone()), (json!([0]), json!("stopped")));
}

#[tokio::test]
async fn a_lost_link_is_reported_and_never_resumes_by_itself() {
    let h = H::new("lost").await;
    h.connect_both().await;
    h.ok(Method::PUT, "/toys/edger/playlist", Some(json!({"items": [{"pat": "steady", "dur": 60}]}))).await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": [10, 10]}))).await;
    h.ok(Method::POST, "/toys/edger/playlist/play", None).await;
    let sim = h.sim.clone();
    h.until("playing", 3, || sim.levels(EDGE) == [7, 7]).await;

    h.sim.drop_link(EDGE);
    let app = h.app.clone();
    h.until("link lost", 3, || app.toy_json("edger").map(|t| t["link"] == "lost").unwrap_or(false)).await;
    let t = h.get("/toys/edger").await;
    assert_eq!(t["mayBeRunning"], true);
    assert_eq!(t["output"], Value::Null, "output is unknown while the link is down");
    assert_eq!(t["playlist"]["status"], "paused");
    // the toy keeps vibrating and nothing can reach it
    assert_eq!(h.sim.levels(EDGE), [7, 7]);
    h.fails(Method::POST, "/toys/edger/run", Some(json!({"levels": 3, "secs": 5})), StatusCode::CONFLICT, "link_lost").await;
    let stop = h.post("/stop", json!({})).await;
    assert_eq!(stop["stopped"][0], json!({"toy": "edger", "reached": false}));
    assert_eq!(h.sim.levels(EDGE), [7, 7]);
    // the other toy is unaffected
    assert_eq!(stop["stopped"][1], json!({"toy": "hush2-17", "reached": true}));

    // back in range: it reconnects, is told to stop first, and does not start again by itself
    h.sim.bring_back(EDGE);
    h.until("reconnect and stop", 5, || sim.levels(EDGE) == [0, 0] && app.toy_json("edger").map(|t| t["link"] == "connected").unwrap_or(false)).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(h.sim.levels(EDGE), [0, 0]);
    let t = h.get("/toys/edger").await;
    assert_eq!(t["mayBeRunning"], false, "the stop reaching it clears the warning");
    assert_ne!(t["playlist"]["status"], "playing");
}

#[tokio::test]
async fn sessions_save_load_and_start_nothing_by_themselves() {
    let h = H::new("session").await;
    h.connect_both().await;
    h.ok(Method::PUT, "/toys/edger/playlist", Some(json!({"mode": "once", "items": [{"pat": "alternate", "dur": 30, "level": 2}]}))).await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": [9, 4]}))).await;
    h.ok(Method::PUT, "/session", Some(json!({"length": 7200}))).await;
    let s = h.get("/session").await;
    assert_eq!(s["warnings"][0]["code"], "ends_early");
    h.fails(Method::PUT, "/session", Some(json!({"length": 8 * 3600 + 1})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    let saved = h.post("/session/save", json!({"name": "Evening one"})).await;
    assert_eq!(saved["slug"], "evening-one");
    h.fails(Method::POST, "/session/save", Some(json!({"name": "Evening one"})), StatusCode::CONFLICT, "conflict").await;
    h.post("/session/save", json!({"name": "Evening one", "replace": true})).await;
    h.ok(Method::POST, "/stop", None).await;
    h.ok(Method::PUT, "/session", Some(json!({"length": 0}))).await;
    // loading puts back the playlist and base levels, and starts nothing
    h.ok(Method::POST, "/library/sessions/evening-one/load", None).await;
    let t = h.get("/toys/edger").await;
    assert_eq!((t["base"].clone(), t["playlist"]["items"][0]["pat"].clone(), t["playlist"]["status"].clone()), (json!([9, 4]), json!("alternate"), json!("stopped")));
    assert_eq!(h.get("/session").await["length"], 7200);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.sim.levels(EDGE), [0, 0]);
    // starting plays every connected toy that has something
    h.ok(Method::POST, "/session/start", None).await;
    let sim = h.sim.clone();
    h.until("the session to play", 3, || sim.levels(EDGE) != [0, 0]).await;
    h.ok(Method::POST, "/session/stop", None).await;
    assert_eq!(h.sim.levels(EDGE), [0, 0]);
    // a session that needs a toy this setup does not have is refused whole
    h.fails(Method::DELETE, "/toys/hush2-17", None, StatusCode::CONFLICT, "conflict").await; // still connected
    h.ok(Method::POST, "/toys/hush2-17/disconnect", None).await;
    h.ok(Method::DELETE, "/toys/hush2-17", None).await;
    let e = h.fails(Method::POST, "/library/sessions/evening-one/load", None, StatusCode::CONFLICT, "toy_missing").await;
    assert_eq!(e["error"]["toys"], json!(["hush2-17"]));
}

#[tokio::test]
async fn uploads_become_waveforms_and_patterns_and_never_enable_the_machine() {
    let h = H::new("upload").await;
    let raw = |h: &H, path: &str, body: &str| {
        let req = Request::builder().method(Method::POST).uri(format!("/api/v1{path}")).body(Body::from(body.to_string())).unwrap();
        let r = h.router.clone();
        async move {
            let res = r.oneshot(req).await.unwrap();
            let s = res.status();
            let b = res.into_body().collect().await.unwrap().to_bytes();
            (s, serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null))
        }
    };
    // two level columns make a two-track pattern for the Edge only
    let (s, v) = raw(&h, "/library/patterns/import?format=csv&name=Swell", "time,motor1,motor2\n0,0,20\n1,10,0\n2,20,20\n").await;
    assert_eq!((s, v["pattern"].clone(), v["waveforms"].clone()), (StatusCode::OK, json!("swell"), json!(["swell-motor-1", "swell-motor-2"])));
    let p = h.get("/library/patterns/swell").await;
    assert_eq!((p["toys"].clone(), p["tracks"].as_array().unwrap().len()), (json!(["edge"]), 2));
    // one curve works on the Edge and the Hush, but never the machine
    let (s, v) = raw(&h, "/library/patterns/import?format=funscript&name=Slide", r#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#).await;
    assert_eq!((s, v["pattern"].clone()), (StatusCode::OK, json!("slide")));
    assert_eq!(h.get("/library/patterns/slide").await["toys"], json!(["edge", "hush"]));
    // a second upload of the same name is refused unless asked to replace
    let (s, v) = raw(&h, "/library/patterns/import?format=csv&name=Slide", "t,level\n0,5\n1,6\n").await;
    assert_eq!((s, v["error"]["code"].clone()), (StatusCode::CONFLICT, json!("conflict")));
    let (s, _) = raw(&h, "/library/patterns/import?format=csv&name=Slide&replace=1", "t,level\n0,5\n1,6\n").await;
    assert_eq!(s, StatusCode::OK);
    // bad files get a clear error
    let (s, v) = raw(&h, "/library/waveforms/import?format=mp3&name=x", "abc").await;
    assert_eq!((s, v["error"]["code"].clone()), (StatusCode::UNPROCESSABLE_ENTITY, json!("unsupported_format")));
    let (s, v) = raw(&h, "/library/waveforms/import?format=json&name=x", "{nope").await;
    assert_eq!((s, v["error"]["code"].clone()), (StatusCode::UNPROCESSABLE_ENTITY, json!("invalid_file")));
    let (s, v) = raw(&h, "/library/waveforms/import?format=csv&name=big", &"0,1\n".repeat(400_000)).await;
    assert_eq!((s, v["error"]["code"].clone()), (StatusCode::PAYLOAD_TOO_LARGE, json!("too_large")));
    // the machine can be listed only by saving the pattern explicitly
    h.ok(Method::PUT, "/library/patterns/slide", Some(json!({"name": "Slide", "toys": ["edge", "machine"], "tracks": [{"wf": "slide", "speed": 1, "scale": 100}]}))).await;
    assert_eq!(h.get("/library/patterns/slide").await["toys"], json!(["edge", "machine"]));
    // the library lists them and a file written by hand is found after a restart-time reconcile
    let names: Vec<String> = h.get("/library/patterns").await["items"].as_array().unwrap().iter().map(|e| e["slug"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"swell".to_string()) && names.contains(&"alternate".to_string()));
    // a path cannot escape the library
    h.fails(Method::GET, "/library/patterns/..%2Fpreferences", None, StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    h.fails(Method::GET, "/library/nothing", None, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn settings_are_saved_and_a_token_protects_the_api() {
    let h = H::new("settings").await;
    let s = h.ok(Method::PATCH, "/settings", Some(json!({"ui": {"theme": "dark"}, "safety": {"keepAwake": false}}))).await;
    assert_eq!((s["ui"]["theme"].clone(), s["safety"]["keepAwake"].clone(), s["restartNeeded"].clone()), (json!("dark"), json!(false), json!(false)));
    h.fails(Method::PATCH, "/settings", Some(json!({"toys": []})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    h.fails(Method::PATCH, "/settings", Some(json!({"ui": {"nope": 1}})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    assert_eq!(h.ok(Method::PATCH, "/settings", Some(json!({"port": 4300}))).await["restartNeeded"], true);
    // saved on disk, with the toys we added
    let on_disk: Value = serde_json::from_slice(&std::fs::read(h.root.join("preferences.json")).unwrap()).unwrap();
    assert_eq!((on_disk["ui"]["theme"].clone(), on_disk["port"].clone(), on_disk["toys"].as_array().unwrap().len()), (json!("dark"), json!(4300), 2));
    // the token is never given back
    h.ok(Method::PATCH, "/settings", Some(json!({"token": "s3cret"}))).await;
    assert_eq!(h.router.clone().oneshot(Request::builder().uri("/api/v1/settings").header("Authorization", "Bearer s3cret").body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::OK);
    let (s, v) = h.call(Method::GET, "/state", None).await;
    assert_eq!((s, v["error"]["code"].clone()), (StatusCode::UNAUTHORIZED, json!("unauthorized")));
    let ok = h.router.clone().oneshot(Request::builder().uri("/api/v1/state").header("Authorization", "Bearer s3cret").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let bad = h.router.clone().oneshot(Request::builder().uri("/api/v1/state").header("Authorization", "Bearer wrong").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
    // health stays open
    assert_eq!(h.call(Method::GET, "/health", None).await.0, StatusCode::OK);
    let raw = h.router.clone().oneshot(Request::builder().uri("/api/v1/settings").header("Authorization", "Bearer s3cret").body(Body::empty()).unwrap()).await.unwrap().into_body().collect().await.unwrap().to_bytes();
    assert!(!String::from_utf8_lossy(&raw).contains("s3cret"));
}

#[tokio::test]
async fn the_event_stream_starts_with_the_whole_state_and_then_ticks() {
    let h = H::new("events").await;
    h.connect_both().await;
    let res = h.router.clone().oneshot(Request::builder().uri("/api/v1/events").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let mut body = res.into_body();
    let mut text = String::new();
    let end = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < end && !(text.contains("event: tick") && text.contains("event: state")) {
        if let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_millis(500), body.frame()).await
            && let Some(d) = frame.data_ref() {
                text.push_str(&String::from_utf8_lossy(d));
            }
    }
    assert!(text.starts_with("event: state"), "{text}");
    assert!(text.contains("event: tick"), "{text}");
    // a change is announced as a notice or state message
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": 3}))).await;
}

#[tokio::test]
async fn the_page_is_served_and_unknown_api_paths_are_json_errors() {
    let h = H::new("page").await;
    let res = h.router.clone().oneshot(Request::builder().uri("/").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/html"));
    h.fails(Method::GET, "/nope", None, StatusCode::NOT_FOUND, "not_found").await;
    h.fails(Method::POST, "/toys/edger/connect/x/y", None, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn connect_reports_failure_after_a_few_tries_and_the_toy_keeps_trying() {
    let h = H::new("away").await;
    h.sim.drop_link(HUSH); // out of range and off
    let e = h.fails(Method::POST, "/toys/hush2-17/connect", None, StatusCode::BAD_GATEWAY, "connect_failed").await;
    assert_eq!(e["error"]["retrying"], true);
    assert!(e["error"]["message"].as_str().unwrap().contains("out of range"));
    assert_eq!(h.get("/toys/hush2-17").await["mayBeRunning"], false, "a toy that never connected is not 'maybe running'");
    // it comes back, and connects by itself, stopped
    h.sim.bring_back(HUSH);
    let app = h.app.clone();
    h.until("it connects by itself", 5, || app.toy_json("hush2-17").map(|t| t["link"] == "connected").unwrap_or(false)).await;
    let sim = h.sim.clone();
    h.until("and is told to stop", 3, || sim.log(HUSH).iter().any(|c| c == "Vibrate:0;")).await;
    // disconnecting ends the retries
    h.ok(Method::POST, "/toys/hush2-17/disconnect", None).await;
    assert_eq!(h.get("/toys/hush2-17").await["link"], "disconnected");
}

#[tokio::test]
async fn saved_toys_come_back_by_themselves_when_they_are_online() {
    let h1 = H::new("saved").await;
    // the Hush is saved, but told not to reconnect by itself
    let t = h1.ok(Method::PATCH, "/toys/hush2-17", Some(json!({"autoConnect": false}))).await;
    assert_eq!(t["autoConnect"], false);
    assert_eq!(h1.get("/toys/edger").await["autoConnect"], true, "a toy is saved to reconnect unless told otherwise");
    let prefs: Value = serde_json::from_str(&std::fs::read_to_string(h1.root.join("preferences.json")).unwrap()).unwrap();
    let saved: Vec<Value> = prefs["toys"].as_array().unwrap().iter().map(|t| t["autoConnect"].clone()).collect();
    assert_eq!(saved, [json!(true), json!(false)]);

    // next time: a new program on the same folder, with the Edge not switched on yet
    let (link, sim) = SimLink::demo();
    sim.drop_link(EDGE);
    let app = App::new(Arc::new(link), Store::open(ConfigDir::open(h1.root.clone()).unwrap()));
    app.set_reconnect_wait(Duration::from_millis(300));
    app.run();
    let h2 = H { router: api::router(app.clone()), app: app.clone(), sim: sim.clone(), root: std::path::PathBuf::from("/nonexistent/never-deleted") };
    let names: Vec<String> = h2.get("/toys").await["toys"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["Edger", "Hush2_17"], "both toys are still known");
    assert_eq!(h2.get("/toys/edger").await["maxLevel"], 20);

    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_ne!(h2.get("/toys/edger").await["link"], "connected", "it is not on yet");
    assert_eq!(h2.get("/toys/hush2-17").await["link"], "disconnected", "autoConnect is off for it");
    assert!(sim.log(HUSH).is_empty(), "nothing was sent to a toy that is not set to reconnect");

    // it is switched on: found, connected and stopped without anyone asking
    sim.bring_back(EDGE);
    let a = app.clone();
    h2.until("the Edge to connect by itself", 8, || a.toy_json("edger").map(|t| t["link"] == "connected").unwrap_or(false)).await;
    let s2 = sim.clone();
    h2.until("and be told to stop", 3, || s2.log(EDGE).iter().any(|c| c == "Vibrate:0;")).await;
    assert_eq!(sim.levels(EDGE), [0, 0]);
    assert_eq!(h2.get("/toys/hush2-17").await["link"], "disconnected");
}

#[tokio::test]
async fn auto_connect_can_be_changed_and_only_a_change_acts() {
    let h = H::new("auto").await;
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": false}))).await;
    assert_eq!(h.get("/toys/edger").await["autoConnect"], false);
    // saying the same again does nothing
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": false}))).await;
    assert_eq!(h.get("/toys/edger").await["link"], "disconnected");
    // switching it on starts looking for the toy now
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": true}))).await;
    let app = h.app.clone();
    h.until("the toy to connect after auto-connect was switched on", 5, || app.toy_json("edger").map(|t| t["link"] == "connected").unwrap_or(false)).await;
    // a toy that was disconnected on purpose stays disconnected when the same setting is sent again
    h.ok(Method::POST, "/toys/edger/disconnect", None).await;
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": true}))).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(h.get("/toys/edger").await["link"], "disconnected");
    // the setting is checked
    h.fails(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": "yes"})), StatusCode::BAD_REQUEST, "bad_request").await;
    // it does not disturb a toy that is connected
    h.ok(Method::POST, "/toys/edger/connect", None).await;
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": false}))).await;
    assert_eq!(h.get("/toys/edger").await["link"], "connected");
}

#[tokio::test]
async fn a_lost_link_is_retried_even_when_auto_connect_is_off() {
    let h = H::new("lostauto").await;
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"autoConnect": false}))).await;
    h.ok(Method::POST, "/toys/edger/connect", None).await;
    h.sim.drop_link(EDGE);
    let app = h.app.clone();
    h.until("the link to be seen as lost", 4, || app.toy_json("edger").map(|t| t["link"] == "lost").unwrap_or(false)).await;
    assert_eq!(h.get("/toys/edger").await["mayBeRunning"], true);
    h.sim.bring_back(EDGE);
    h.until("the toy to be reached again and stopped", 8, || app.toy_json("edger").map(|t| t["link"] == "connected" && t["mayBeRunning"] == false).unwrap_or(false)).await;
}

#[tokio::test]
async fn backoff_quiets_every_toy_once_and_refuses_what_would_raise_it() {
    let h = H::new("holds").await;
    h.connect_both().await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": 10}))).await;
    h.post("/toys/edger/run", json!({"levels": 12, "secs": 100})).await;
    let sim = h.sim.clone();
    h.until("the run", 3, || sim.levels(EDGE) == [12, 12]).await;

    let v = h.post("/holds", json!({"kind": "backoff"})).await;
    assert_eq!(v["held"], json!(["edger", "hush2-17"]));
    h.until("quiet", 3, || sim.levels(EDGE) == [0, 0]).await;
    let again = h.post("/holds", json!({"kind": "backoff"})).await;
    assert_eq!(again["held"], json!([]), "pressing it again does nothing");
    assert_eq!(again["kept"][0], json!({"toy": "edger", "kind": "backoff"}));

    assert_eq!(h.get("/toys/edger").await["hold"]["kind"], "backoff");
    h.fails(Method::POST, "/toys/edger/run", Some(json!({"levels": 5, "secs": 5})), StatusCode::CONFLICT, "conflict").await;
    h.fails(Method::PUT, "/toys/edger/base", Some(json!({"levels": 11})), StatusCode::CONFLICT, "conflict").await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": 4}))).await;
    let slug = h.post("/session/save", json!({"name": "Held"})).await["slug"].as_str().unwrap().to_string();
    h.fails(Method::POST, &format!("/library/sessions/{slug}/load"), None, StatusCode::CONFLICT, "conflict").await;

    h.ok(Method::POST, "/stop", None).await;
    assert_eq!(h.get("/toys/edger").await["hold"]["free"], true, "a Backoff counts on through a stop");
    assert_eq!(h.post("/holds/end", json!({})).await["ended"], json!([]), "not before ten seconds");
}

#[tokio::test]
async fn hold_settings_are_kept_in_range_and_saved() {
    let h = H::new("hold-settings").await;
    assert_eq!(h.get("/holds/settings").await, json!({"dir": "below", "amount": 2, "dur": 60, "cool": 90}));
    let v = h.ok(Method::PATCH, "/holds/settings", Some(json!({"dir": "above", "amount": 50}))).await;
    assert_eq!(v, json!({"dir": "above", "amount": 5, "dur": 60, "cool": 90}));
    assert_eq!(h.get("/state").await["holdSettings"], v);
    h.fails(Method::PATCH, "/holds/settings", Some(json!({"nope": 1})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    let saved: Value = serde_json::from_slice(&std::fs::read(h.root.join("preferences.json")).unwrap()).unwrap();
    assert_eq!(saved["holds"], v);
}

#[tokio::test]
async fn a_level_still_waiting_is_never_written_after_a_stop() {
    use lovense_webserver_direct::engine::Effect;
    let h = H::new("stop-race").await;
    h.connect_both().await;
    let sim = h.sim.clone();
    h.until("the stop on connect", 3, || sim.log(EDGE).iter().any(|c| c == "Vibrate:0;")).await;
    let before = h.sim.log(EDGE).len();
    // both are queued before the toy's task has a chance to run
    h.app.dispatch(vec![Effect::Levels { toy: "edger".into(), levels: vec![9, 9] }, Effect::Stop { toy: "edger".into() }]);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(h.sim.levels(EDGE), [0, 0], "{:?}", &h.sim.log(EDGE)[before..]);
}

#[tokio::test]
async fn a_placement_caps_its_toy_and_is_saved() {
    let h = H::new("placements").await;
    h.connect_both().await;
    let file = h.root.join("placements.json");
    assert_eq!(h.get("/placements").await, json!({}));
    assert_eq!(h.ok(Method::PATCH, "/placements", Some(json!({"inner": 13, "outer": 20}))).await, json!({"inner": 13, "outer": 20}));
    h.fails(Method::PATCH, "/placements", Some(json!({"inner": 21})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    h.fails(Method::PATCH, "/toys/edger", Some(json!({"placement": "nowhere"})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;

    let t = h.ok(Method::PATCH, "/toys/edger", Some(json!({"placement": "inner"}))).await;
    assert_eq!((&t["placement"], &t["cap"], &t["maxLevel"]), (&json!("inner"), &json!(13), &json!(20)));
    let v = h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": 18}))).await;
    assert_eq!((&v["applied"], &v["clamped"]), (&json!([13, 13]), &json!(true)));
    h.fails(Method::PATCH, "/placements", Some(json!({"inner": null})), StatusCode::CONFLICT, "conflict").await;
    let saved: Value = serde_json::from_slice(&std::fs::read(h.root.join("preferences.json")).unwrap()).unwrap();
    assert_eq!(saved["toys"][0]["placement"], "inner");

    // a session remembers where each toy was, and loading it puts that back
    let slug = h.post("/session/save", json!({"name": "Placed"})).await["slug"].as_str().unwrap().to_string();
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"placement": ""}))).await;
    assert_eq!(h.get("/toys/edger").await["cap"], 20);
    h.ok(Method::POST, &format!("/library/sessions/{slug}/load"), None).await;
    assert_eq!(h.get("/toys/edger").await["placement"], "inner");

    // a file that cannot be read is never written over
    std::fs::write(&file, "not json").unwrap();
    h.fails(Method::PATCH, "/placements", Some(json!({"outer": 5})), StatusCode::CONFLICT, "conflict").await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
}

#[tokio::test]
async fn the_placement_of_each_toy_is_kept_in_a_file_for_the_audit() {
    let h = H::new("placement-file").await;
    h.connect_both().await;
    let file = h.root.join("audit").join("placement_session_metadata.json");
    let read = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
    h.app.set_placement_file(Some(file.clone()));
    assert_eq!(read(), json!({}), "written as soon as there is a file, and saying that no toy has a placement");

    h.ok(Method::PATCH, "/placements", Some(json!({"inner": 13, "outer": 5}))).await;
    assert_eq!(read(), json!({}), "a placement nobody is in is not in it");
    h.ok(Method::PATCH, "/toys/edger", Some(json!({"placement": "inner"}))).await;
    let app = h.app.clone();
    let seen = || read() == json!({"edger": {"placement": "inner", "standing_max": 13}});
    h.until("the file to follow the toy's edit", 3, &seen).await;
    h.ok(Method::PATCH, "/toys/hush2-17", Some(json!({"placement": "outer"}))).await;
    h.until("and the other toy", 3, || read() == json!({"edger": {"placement": "inner", "standing_max": 13}, "hush2-17": {"placement": "outer", "standing_max": 5}})).await;
    // a limit that changes is followed
    h.ok(Method::PATCH, "/placements", Some(json!({"inner": 9}))).await;
    h.until("and a changed limit", 3, || read()["edger"]["standing_max"] == 9).await;

    // a session starting writes it again, even though nothing changed
    for id in ["edger", "hush2-17"] {
        h.ok(Method::PUT, &format!("/toys/{id}/playlist"), Some(json!({"items": [{"pat": "steady", "dur": 60}]}))).await;
    }
    std::fs::write(&file, "stale").unwrap();
    h.post("/session/start", json!({})).await;
    assert_eq!(read()["edger"], json!({"placement": "inner", "standing_max": 9}));
    // so does a playlist starting
    h.post("/stop", json!({})).await;
    std::fs::write(&file, "stale").unwrap();
    h.ok(Method::POST, "/toys/edger/playlist/play", None).await;
    assert_eq!(read()["hush2-17"], json!({"placement": "outer", "standing_max": 5}));

    // a toy that is taken out of its placement leaves the file
    h.ok(Method::PATCH, "/toys/hush2-17", Some(json!({"placement": ""}))).await;
    h.until("the file to lose it", 3, || read().get("hush2-17").is_none() && read().get("edger").is_some()).await;
    drop(app);
}

#[tokio::test]
async fn an_offline_toy_says_how_long_and_can_be_marked_switched_off() {
    let h = H::new("offline").await;
    h.connect_both().await;
    let t = h.get("/toys/edger").await;
    assert_eq!((&t["offlineSecs"], &t["folded"]), (&Value::Null, &json!(false)), "a connected toy has been offline for no time");

    // the time before it is folded away: kept in range and saved
    assert_eq!(h.get("/settings").await["ui"]["foldOfflineMins"], 60);
    assert_eq!(h.ok(Method::PATCH, "/settings", Some(json!({"ui": {"foldOfflineMins": 5}}))).await["ui"]["foldOfflineMins"], 5);
    assert_eq!(h.ok(Method::PATCH, "/settings", Some(json!({"ui": {"foldOfflineMins": 999999}}))).await["ui"]["foldOfflineMins"], 10080);
    assert_eq!(h.ok(Method::PATCH, "/settings", Some(json!({"ui": {"foldOfflineMins": 0}}))).await["ui"]["foldOfflineMins"], 0);
    h.fails(Method::PATCH, "/settings", Some(json!({"ui": {"foldOfflineMins": "soon"}})), StatusCode::UNPROCESSABLE_ENTITY, "invalid").await;
    let on_disk: Value = serde_json::from_slice(&std::fs::read(h.root.join("preferences.json")).unwrap()).unwrap();
    assert_eq!(on_disk["ui"]["foldOfflineMins"], 0);

    // a toy that drops while playing says so, and stays until it is said to be off
    h.ok(Method::PUT, "/toys/edger/playlist", Some(json!({"items": [{"pat": "steady", "dur": 60}]}))).await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": [10, 10]}))).await;
    h.ok(Method::POST, "/toys/edger/playlist/play", None).await;
    let sim = h.sim.clone();
    h.until("playing", 3, || sim.levels(EDGE) == [7, 7]).await;
    h.sim.drop_link(EDGE);
    let app = h.app.clone();
    h.until("link lost", 3, || app.toy_json("edger").map(|t| t["link"] == "lost").unwrap_or(false)).await;
    let t = h.get("/toys/edger").await;
    assert!(t["offlineSecs"].is_u64(), "{t}");
    assert_eq!((&t["mayBeRunning"], &t["folded"]), (&json!(true), &json!(false)));
    let t = h.ok(Method::POST, "/toys/edger/switched-off", None).await;
    assert_eq!(t["mayBeRunning"], false);
    h.fails(Method::POST, "/toys/nobody/switched-off", None, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn a_toy_that_stops_answering_is_reconnected_and_then_everything_is_stopped() {
    let h = H::new("watchdog").await;
    h.connect_both().await;
    // the real times are 10 and 30 seconds
    h.app.core.lock().unwrap().set_watchdog(2.0, 5.0);
    for toy in ["edger", "hush2-17"] {
        h.ok(Method::PUT, &format!("/toys/{toy}/playlist"), Some(json!({"items": [{"pat": "steady", "dur": 600}]}))).await;
        h.ok(Method::PUT, &format!("/toys/{toy}/base"), Some(json!({"levels": 10}))).await;
        h.ok(Method::POST, &format!("/toys/{toy}/playlist/play"), None).await;
    }
    let sim = h.sim.clone();
    h.until("both running", 3, || sim.levels(EDGE) == [7, 7] && sim.levels(HUSH) == [7]).await;

    // it stays connected and keeps doing what it was told, but says nothing
    h.sim.mute(EDGE, true);
    let app = h.app.clone();
    let watch = move |state: &'static str| {
        let app = app.clone();
        move || app.toy_json("edger").map(|t| t["watchdog"]["state"] == state).unwrap_or(false)
    };
    h.until("it is reconnected", 10, watch("reconnecting")).await;
    h.until("it is an emergency", 10, watch("emergency")).await;
    h.until("the other toy is stopped", 3, || sim.levels(HUSH) == [0]).await;
    assert_eq!(h.sim.levels(EDGE), [7, 7], "nothing can reach it");
    let t = h.get("/toys/edger").await;
    assert_eq!((&t["watchdog"]["state"], &t["folded"]), (&json!("emergency"), &json!(false)));
    let w = h.get("/state").await["warnings"].to_string();
    assert!(w.contains("toy_unreachable") && w.contains("Switch Edger off with its own button"), "{w}");
    assert_eq!(h.get("/toys/hush2-17").await["watchdog"]["state"], "ok");

    // it answers again: it is told to stop, and the watch is over
    h.sim.mute(EDGE, false);
    let app = h.app.clone();
    h.until("it answers", 8, || app.toy_json("edger").map(|t| t["watchdog"]["state"] == "ok").unwrap_or(false)).await;
    h.until("it was told to stop", 3, || sim.levels(EDGE) == [0, 0]).await;
}

#[tokio::test]
async fn the_watchdog_and_log_settings_are_kept_in_range() {
    let h = H::new("safety-settings").await;
    let s = h.get("/settings").await;
    assert_eq!((&s["safety"]["silentSecs"], &s["safety"]["escalateSecs"], &s["safety"]["allowOpenAccess"]), (&json!(10), &json!(30), &json!(false)));
    assert_eq!(s["log"], json!({"maxTotalMb": 100, "maxFileMb": 10, "eventsFile": "~/.denial/lovense-events.jsonl", "placementFile": "~/.denial/placement_session_metadata.json"}), "the logs rotate and never take more than 100 MB");
    let set = |v: Value| h.ok(Method::PATCH, "/settings", Some(json!({"safety": v})));
    let s = set(json!({"silentSecs": 2})).await;
    assert_eq!((&s["safety"]["silentSecs"], &s["safety"]["escalateSecs"]), (&json!(6), &json!(30)), "a shorter silence than the probes allow is a slow reply");
    let s = set(json!({"silentSecs": 60, "escalateSecs": 61})).await;
    assert_eq!((&s["safety"]["silentSecs"], &s["safety"]["escalateSecs"]), (&json!(60), &json!(65)), "escalation comes after the first stage");
    assert_eq!(set(json!({"escalateSecs": 99999})).await["safety"]["escalateSecs"], 600);
    assert_eq!(set(json!({"silentSecs": 0})).await["safety"]["silentSecs"], 0, "0 turns it off");
    let on_disk: Value = serde_json::from_slice(&std::fs::read(h.root.join("preferences.json")).unwrap()).unwrap();
    assert_eq!(on_disk["safety"]["silentSecs"], 0);
}

#[tokio::test]
async fn nothing_starts_while_the_program_is_open_to_the_network_without_a_token() {
    let h = H::new("exposure").await;
    h.connect_both().await;
    h.ok(Method::PUT, "/toys/edger/playlist", Some(json!({"items": [{"pat": "steady", "dur": 60}]}))).await;
    let ip = |a: &str| -> std::net::IpAddr { a.parse().unwrap() };

    // only this computer: nothing to check
    h.app.set_listening(vec![ip("127.0.0.1")]);
    h.ok(Method::POST, "/session/start", None).await;
    h.ok(Method::POST, "/stop", None).await;
    assert!(!h.get("/state").await["warnings"].to_string().contains("open_network"));

    // the Wi-Fi address too, and no token
    h.app.set_listening(vec![ip("127.0.0.1"), ip("192.168.1.133")]);
    let w = h.get("/state").await["warnings"].to_string();
    assert!(w.contains("open_network") && w.contains("192.168.1.133"), "{w}");
    assert!(h.get("/session").await["warnings"].to_string().contains("open_network"));
    for (method, path, body) in [(Method::POST, "/session/start", None), (Method::POST, "/toys/edger/playlist/play", None), (Method::POST, "/toys/edger/run", Some(json!({"levels": 3, "secs": 5})))] {
        let v = h.fails(method, path, body, StatusCode::CONFLICT, "open_network").await;
        assert!(v["error"]["message"].as_str().unwrap().contains("settings set token"), "{v}");
    }
    assert_eq!(h.get("/toys/edger").await["activity"], "idle");
    // what only makes a toy quieter is never refused
    h.ok(Method::POST, "/stop", None).await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": 0}))).await;

    // you may say you know
    h.ok(Method::PATCH, "/settings", Some(json!({"safety": {"allowOpenAccess": true}}))).await;
    h.ok(Method::POST, "/session/start", None).await;
    h.ok(Method::POST, "/stop", None).await;
    assert!(!h.get("/state").await["warnings"].to_string().contains("open_network"));
    h.ok(Method::PATCH, "/settings", Some(json!({"safety": {"allowOpenAccess": false}}))).await;
    h.fails(Method::POST, "/session/start", None, StatusCode::CONFLICT, "open_network").await;

    // or there is a token
    h.app.store.lock().unwrap().prefs.token = Some("s3cret".into());
    assert!(h.app.start_session().is_ok());
}

#[tokio::test]
async fn each_hold_pressed_or_ended_early_is_written_to_the_event_file() {
    let h = H::new("events").await;
    h.connect_both().await;
    h.ok(Method::PUT, "/toys/edger/base", Some(json!({"levels": 10}))).await;
    h.post("/holds", json!({"kind": "defer"})).await; // before there is a file: nothing is written
    let file = h.root.join("audit").join("events.jsonl");
    assert!(!file.exists(), "nothing is written until a file is set");
    h.ok(Method::POST, "/holds/end", None).await;
    h.app.set_event_log(Some(file.clone()));
    h.post("/holds", json!({"kind": "cooldown"})).await;
    h.post("/holds", json!({"kind": "cooldown"})).await; // already in effect: nothing more
    h.post("/toys/edger/holds/end", json!({})).await;
    let lines: Vec<Value> = std::fs::read_to_string(&file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let seen: Vec<(String, String)> = lines.iter().map(|l| (l["event"].as_str().unwrap().into(), l["toy"].as_str().unwrap().into())).collect();
    assert_eq!(seen, [("cooldown".into(), "edger".into()), ("cooldown".into(), "hush2-17".into()), ("cooldown_ended".into(), "edger".into())]);
    assert_eq!(lines[0]["source"], "lovense-webserver-direct");
    assert_eq!(lines[0]["name"], "Edger");
    assert_eq!(lines[0]["base"], json!([10, 10]));
    assert!(lines[0]["ts"].as_str().unwrap().ends_with("+00:00"));
    assert!(lines[0]["levelBefore"].is_array() && lines[0]["levelAfter"].is_array());
}

#[tokio::test]
async fn the_event_file_setting_is_kept_and_needs_a_restart() {
    let h = H::new("events-setting").await;
    let v = h.get("/settings").await;
    assert_eq!(v["log"]["eventsFile"], "~/.denial/lovense-events.jsonl");
    assert_eq!(v["log"]["placementFile"], "~/.denial/placement_session_metadata.json");
    let v = h.ok(Method::PATCH, "/settings", Some(json!({"log": {"eventsFile": ""}}))).await;
    assert_eq!((v["log"]["eventsFile"].clone(), v["restartNeeded"].clone()), (json!(""), json!(true)));
}
