//! Keeps the computer from sleeping while a toy is playing, by holding a systemd sleep inhibitor (the same lock logind gives
//! `systemd-inhibit`). The screen may still lock.
//!
//! logind can refuse the lock (it did from a session that was not an active login, "requires interactive authentication"). Then
//! the command exits at once: that is reported once, not retried for a minute, and shown in the state, because the computer may
//! then sleep in the middle of a session.

use std::time::{Duration, Instant};

use tokio::process::{Child, Command};
use tracing::{info, warn};

const RETRY_AFTER: Duration = Duration::from_secs(60);
/// A command that ends sooner than this was refused rather than finished.
const REFUSED_WITHIN: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Awake {
    child: Option<Child>,
    started: Option<Instant>,
    failed_at: Option<Instant>,
}

impl Awake {
    /// `"holding"`, `"failed"` (wanted, but logind would not give the lock), or `"off"`.
    pub fn status(&self) -> &'static str {
        if self.child.is_some() {
            "holding"
        } else if self.failed_at.is_some_and(|t| t.elapsed() < RETRY_AFTER) {
            "failed"
        } else {
            "off"
        }
    }

    /// Holds the lock while `want` is true and releases it when it is false. Returns a message the first time the lock is refused.
    pub fn update(&mut self, want: bool) -> Option<String> {
        let mut note = None;
        if let Some(c) = &mut self.child {
            if !matches!(c.try_wait(), Ok(None)) {
                // it ended by itself: refused if it did so at once
                let quick = self.started.is_some_and(|s| s.elapsed() < REFUSED_WITHIN);
                self.child = None;
                if quick {
                    self.failed_at = Some(Instant::now());
                    note = Some("The computer may sleep during a session: logind would not give a sleep lock (try `systemd-inhibit --what=sleep --mode=block true` in a terminal).".to_string());
                    warn!("{}", note.as_deref().unwrap_or(""));
                }
            }
        }
        match (want, self.child.is_some()) {
            (true, false) if self.failed_at.is_none_or(|t| t.elapsed() >= RETRY_AFTER) => {
                let spawned = Command::new("systemd-inhibit")
                    // the held command ends when this program does (tail --pid), so a crash cannot leave the lock held
                    .args(["--what=sleep", "--who=lovense-webserver-direct", "--why=A toy session is running", "--mode=block", "tail"])
                    .arg(format!("--pid={}", std::process::id()))
                    .args(["-f", "/dev/null"])
                    .process_group(0)
                    .kill_on_drop(true)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                match spawned {
                    Ok(c) => {
                        self.child = Some(c);
                        self.started = Some(Instant::now());
                        self.failed_at = None;
                    }
                    Err(e) => {
                        self.failed_at = Some(Instant::now());
                        note = Some(format!("The computer may sleep during a session: cannot run systemd-inhibit ({e})."));
                        warn!("{}", note.as_deref().unwrap_or(""));
                    }
                }
            }
            (false, true) => {
                if let Some(mut c) = self.child.take() {
                    // end the whole group: systemd-inhibit and the command it holds
                    if let Some(pid) = c.id() {
                        unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
                    }
                    let _ = c.start_kill();
                    info!("released the sleep inhibitor");
                }
            }
            _ => {}
        }
        if !want {
            self.failed_at = None;
        }
        note
    }
}
