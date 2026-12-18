use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use clap::Parser;
use lovense_webserver_direct::{
    api,
    app::App,
    audit,
    config::ConfigDir,
    link::{ToyLink, sim::SimLink},
    logging::RotatingLog,
    net,
    store::Store,
};
use tokio::net::TcpListener;
use tracing::{info, warn};
use tracing_subscriber::{EnvFilter, Registry, fmt, prelude::*, reload};

/// A logging layer that can be added after start-up, once the preferences (and so the log sizes) have been read.
type BoxedLayer = Box<dyn tracing_subscriber::Layer<Registry> + Send + Sync + 'static>;

/// A web console for Lovense toys, driven directly over Bluetooth, with no Lovense app.
///
/// Everything is saved in ~/.config/lovense-webserver-direct/. Settings given here apply to this run only; the rest is
/// changed in the page and saved in preferences.json.
#[derive(Parser, Debug)]
#[command(version)]
struct Cli {
    /// Where preferences and saved files live. Default: $XDG_CONFIG_HOME/lovense-webserver-direct, else ~/.config/lovense-webserver-direct.
    #[arg(long, env = "LOVENSE_CONFIG_DIR")]
    config_dir: Option<PathBuf>,
    /// Port to listen on (default from preferences.json: 4100).
    #[arg(long, env = "PORT")]
    port: Option<u16>,
    /// Address to listen on; repeat for several (default 0.0.0.0, every network interface). "wifi" means the Wi-Fi interface's address, "loopback" this computer only.
    #[arg(long)]
    bind: Vec<String>,
    /// Where the log files go (default ~/.logs/lovense-webserver-direct). They rotate and never take more than 100 MB in all (log.maxTotalMb).
    #[arg(long, env = "LOVENSE_LOG_DIR")]
    log_dir: Option<PathBuf>,
    /// File that each Backoff, Defer and Cooldown press is written to, one JSON line each (default log.eventsFile in preferences.json,
    /// ~/.denial/lovense-events.jsonl; "none" turns it off). Off with --sim unless given.
    #[arg(long, env = "LOVENSE_EVENTS_FILE")]
    events_file: Option<String>,
    /// File that the placement of each toy that has one is written to, for an audit to read when a session starts (default
    /// log.placementFile in preferences.json, `~/.denial/placement_session_metadata.json`; `none` turns it off; not used with
    /// --sim unless this is given).
    #[arg(long, env = "LOVENSE_PLACEMENT_FILE")]
    placement_file: Option<String>,
    /// Which Bluetooth adapter to use: its address (AA:BB:..) or a name like hci0. Default: the first.
    #[arg(long, env = "LOVENSE_ADAPTER")]
    adapter: Option<String>,
    /// Use two simulated toys instead of Bluetooth, to try the page and the API without hardware.
    #[arg(long)]
    sim: bool,
}

fn default_log_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".logs").join("lovense-webserver-direct"))
}

/// Turns a configured bind entry into an address.
fn resolve_bind(entry: &str, port: u16, wifi: &Option<net::WifiInfo>) -> Option<SocketAddr> {
    let ip: IpAddr = match entry {
        "wifi" => IpAddr::V4(wifi.as_ref()?.ip),
        "all" | "any" => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        "loopback" | "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        other => other.parse().ok()?,
    };
    Some(SocketAddr::new(ip, port))
}

/// Waits for Ctrl-C, or for SIGTERM, which is how systemd and `kill` ask a program to stop.
async fn shutdown_signal() {
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
        return;
    }
    tokio::signal::ctrl_c().await.ok();
}

#[tokio::main]
async fn main() -> Result<()> {
    // The terminal logger starts now, so anything that goes wrong while reading the preferences is shown. The file logger is
    // added below once the preferences have said how big the files may be.
    let (file_slot, file_handle) = reload::Layer::new(None::<BoxedLayer>);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::registry().with(file_slot).with(fmt::layer().with_target(false)).with(filter).init();
    let cli = Cli::parse();

    let root = cli.config_dir.or_else(ConfigDir::default_path).context("no home directory: use --config-dir")?;
    let dir = ConfigDir::open(root).context("cannot create the config folder")?;
    let store = Store::open(dir.clone());
    // `saved` is what preferences.json holds; the command line only changes this run
    let mut prefs = store.prefs.clone();
    if let Some(p) = cli.port {
        prefs.port = p;
    }
    if !cli.bind.is_empty() {
        prefs.bind = cli.bind;
    }

    let log_note = match cli.log_dir.or_else(default_log_dir) {
        Some(log_dir) => match RotatingLog::open(&log_dir, prefs.log.max_file_mb * 1_000_000, prefs.log.max_total_mb * 1_000_000) {
            Ok(log) => {
                let layer: BoxedLayer = Box::new(fmt::layer().with_ansi(false).with_target(false).with_writer(log.clone()));
                match file_handle.reload(Some(layer)) {
                    Ok(()) => {
                        info!("logging to {} (never more than {} MB in all)", log.dir().display(), prefs.log.max_total_mb);
                        format!("{} (rotating, at most {} MB)", log.dir().display(), prefs.log.max_total_mb)
                    }
                    Err(e) => format!("off: {e}"),
                }
            }
            Err(e) => {
                warn!("file logging is off: cannot use {}: {e}", log_dir.display());
                format!("off: cannot use {}", log_dir.display())
            }
        },
        None => "off: no home directory".to_string(),
    };

    let link: Arc<dyn ToyLink> = if cli.sim {
        info!("toys: simulated (an Edge 2 and a Hush 2)");
        Arc::new(SimLink::demo().0)
    } else {
        #[cfg(feature = "bluetooth")]
        {
            let adapter = cli.adapter.or_else(|| store.prefs.links.first().map(|l| l.adapter.clone())).unwrap_or_default();
            Arc::new(lovense_webserver_direct::link::bluez::BluezLink::new(adapter))
        }
        #[cfg(not(feature = "bluetooth"))]
        {
            anyhow::bail!("this build has no Bluetooth support; use --sim to try it");
        }
    };

    let wifi = net::detect_wifi();
    match &wifi {
        Some(w) => info!("Wi-Fi interface {} at {}", w.iface, w.ip),
        None => warn!("no Wi-Fi interface found; the page is only reachable from this computer"),
    }
    let mut addrs: Vec<SocketAddr> = Vec::new();
    for entry in &prefs.bind {
        match resolve_bind(entry, prefs.port, &wifi) {
            Some(addr) if !addrs.contains(&addr) => addrs.push(addr),
            Some(_) => {}
            None => warn!("cannot listen on {entry:?}: no such address"),
        }
    }
    // a listener on every address already covers the specific ones, and binding both would fail with "address in use"
    if addrs.iter().any(|a| a.ip() == IpAddr::V4(Ipv4Addr::UNSPECIFIED)) {
        addrs.retain(|a| !a.is_ipv4() || a.ip().is_unspecified());
    }
    let mut listeners = Vec::new();
    for addr in addrs {
        match TcpListener::bind(addr).await {
            Ok(l) => listeners.push((addr, l)),
            Err(e) => warn!("cannot listen on {addr}: {e}"),
        }
    }
    anyhow::ensure!(!listeners.is_empty(), "could not listen on any address; check --bind and that port {} is free", prefs.port);

    // where the page can be reached from other computers, if anywhere
    let lan_url = wifi.as_ref().filter(|w| listeners.iter().any(|(a, _)| a.ip().is_unspecified() || a.ip() == IpAddr::V4(w.ip))).map(|w| format!("http://{}:{}/", w.ip, prefs.port));
    let app = App::new(link, store);
    app.set_listening(listeners.iter().map(|(a, _)| a.ip()).collect());
    // a file named on the command line wins, `none` turns it off, and a trial run (--sim) writes nothing unless told to
    let resolve = |flag: Option<&str>, saved: &str| match flag {
        Some(p) if p.eq_ignore_ascii_case("none") => None,
        Some(p) => audit::expand_home(p),
        None if cli.sim => None,
        None => audit::expand_home(saved),
    };
    let events_path = resolve(cli.events_file.as_deref(), &prefs.log.events_file);
    let placement_path = resolve(cli.placement_file.as_deref(), &prefs.log.placement_file);
    let events_note = match &events_path {
        Some(p) => {
            info!("recording Backoff, Defer and Cooldown in {}", p.display());
            p.display().to_string()
        }
        None => "off".to_string(),
    };
    app.set_event_log(events_path);
    match &placement_path {
        Some(p) => info!("keeping each toy's placement in {} for the audit", p.display()),
        None => info!("not writing a placement file"),
    }
    app.set_placement_file(placement_path);
    app.run();
    let router = api::router(app.clone());
    let mut servers = Vec::new();
    for (addr, listener) in listeners {
        info!("listening on http://{addr}/");
        let r = router.clone();
        servers.push(tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, r).await {
                warn!("server on {addr} stopped: {e}");
            }
        }));
    }

    println!();
    println!("  Lovense console is running.");
    println!("  Open   http://localhost:{}/", prefs.port);
    if let Some(url) = &lan_url {
        println!("  Also   {url}   (anyone on the network can reach it; there is no password unless a token is set)");
    }
    println!("  Saved  {}", dir.root.display());
    println!("  Logs   {log_note}");
    println!("  Events {events_note}");
    println!();

    shutdown_signal().await;
    info!("shutting down: stopping every toy");
    // every toy that can be reached is told to stop before the program ends
    match tokio::time::timeout(Duration::from_secs(6), app.stop_all()).await {
        Ok(r) => {
            let unreached: Vec<String> = r["stopped"].as_array().into_iter().flatten().filter(|s| s["reached"] == false).map(|s| s["toy"].to_string()).collect();
            if !unreached.is_empty() {
                warn!("the stop did not reach: {}. Switch them off on the toy.", unreached.join(", "));
            }
        }
        Err(_) => warn!("stopping the toys took too long; check that they are off"),
    }
    let w = app.core.lock().map(|c| c.workspace());
    if let (Ok(w), Ok(s)) = (w, app.store.lock()) {
        let _ = s.save_workspace(&w);
    }
    Ok(())
}
