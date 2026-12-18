//! One Bluetooth scan, shared by everything that needs one.
//!
//! The adapter can only scan once at a time: asking a second time is refused ("Operation already in progress"), and a scan
//! that is started and never stopped goes on being refused for every later attempt. Two toys looking for themselves at once
//! did the first; a request given up on half way, between starting a scan and stopping it, did the second.
//!
//! Whoever needs a scan takes a [`ScanHold`]. The first hold starts the scan, later ones share it, and the scan stops when
//! the last hold is gone, **however it is gone**: a hold that is dropped because its task was cancelled still stops the scan.
//! A scan that is already running when asked for is not an error: the radio says it is on, and that is what was wanted.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::sync::Mutex;

/// What the gate turns on and off.
pub trait Radio: Send + Sync + 'static {
    /// Starts scanning. Succeeds if it is scanning afterwards, including when it already was.
    fn start(&self) -> BoxFuture<'_, Result<(), String>>;
    /// Stops scanning, as far as it can; there is nothing to do about a failure.
    fn stop(&self) -> BoxFuture<'_, ()>;
}

pub struct ScanGate<R: Radio> {
    radio: R,
    /// How many holds there are. The scan runs while it is above 0.
    holds: Mutex<usize>,
}

/// A claim on the scan. The scan stays on while any exists.
pub struct ScanHold<R: Radio> {
    gate: Option<Arc<ScanGate<R>>>,
}

impl<R: Radio> ScanGate<R> {
    pub fn new(radio: R) -> Arc<Self> {
        Arc::new(ScanGate { radio, holds: Mutex::new(0) })
    }

    /// Takes a hold, starting the scan if nobody else has. Cancelling this, before or after it returns, never leaves the scan on.
    pub async fn hold(self: &Arc<Self>) -> Result<ScanHold<R>, String> {
        let mut n = self.holds.lock().await;
        // counted before the scan is started, so that being cancelled while it starts still ends in a stop
        *n += 1;
        let hold = ScanHold { gate: Some(self.clone()) };
        if *n == 1 {
            self.radio.start().await?;
        }
        Ok(hold)
    }
}

impl<R: Radio> Drop for ScanHold<R> {
    fn drop(&mut self) {
        let Some(gate) = self.gate.take() else { return };
        // a drop cannot wait, so a task gives the hold back; a hold taken in the meantime sees the count and shares the scan
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.spawn(async move {
            let mut n = gate.holds.lock().await;
            *n = n.saturating_sub(1);
            if *n == 0 {
                gate.radio.stop().await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicUsize, Ordering::SeqCst},
        time::Duration,
    };

    use super::*;

    /// Counts what it is asked, and can be slow to start or refuse.
    #[derive(Default)]
    struct Fake {
        starts: AtomicUsize,
        stops: AtomicUsize,
        slow_ms: u64,
        refuse: bool,
    }

    impl Radio for Arc<Fake> {
        fn start(&self) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async move {
                self.starts.fetch_add(1, SeqCst);
                tokio::time::sleep(Duration::from_millis(self.slow_ms)).await;
                if self.refuse { Err("cannot start looking".into()) } else { Ok(()) }
            })
        }
        fn stop(&self) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                self.stops.fetch_add(1, SeqCst);
            })
        }
    }

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    fn counts(f: &Fake) -> (usize, usize) {
        (f.starts.load(SeqCst), f.stops.load(SeqCst))
    }

    #[tokio::test]
    async fn two_at_once_share_one_scan_and_the_last_to_leave_stops_it() {
        let f = Arc::new(Fake::default());
        let gate = ScanGate::new(f.clone());
        let (a, b) = tokio::join!(gate.hold(), gate.hold());
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(counts(&f), (1, 0));
        drop(a);
        settle().await;
        assert_eq!(counts(&f), (1, 0), "the other still needs it");
        drop(b);
        settle().await;
        assert_eq!(counts(&f), (1, 1));
        // and the next one starts it again
        let c = gate.hold().await.unwrap();
        assert_eq!(counts(&f), (2, 1));
        drop(c);
        settle().await;
        assert_eq!(counts(&f), (2, 2));
    }

    #[tokio::test]
    async fn a_task_cancelled_while_it_holds_the_scan_still_stops_it() {
        let f = Arc::new(Fake::default());
        let gate = ScanGate::new(f.clone());
        let g = gate.clone();
        let task = tokio::spawn(async move {
            let _hold = g.hold().await.unwrap();
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
        settle().await;
        assert_eq!(counts(&f), (1, 0));
        task.abort();
        settle().await;
        assert_eq!(counts(&f), (1, 1), "an abandoned request must not leave the scan on");
    }

    #[tokio::test]
    async fn a_task_cancelled_while_the_scan_is_starting_still_stops_it() {
        let f = Arc::new(Fake { slow_ms: 500, ..Default::default() });
        let gate = ScanGate::new(f.clone());
        let g = gate.clone();
        let task = tokio::spawn(async move { g.hold().await.map(|_| ()) });
        settle().await;
        task.abort();
        settle().await;
        assert_eq!(counts(&f), (1, 1));
        // the gate still works afterwards
        let _h = gate.hold().await.unwrap();
        assert_eq!(counts(&f).0, 2);
    }

    #[tokio::test]
    async fn a_scan_that_cannot_start_is_an_error_and_leaves_nothing_behind() {
        let f = Arc::new(Fake { refuse: true, ..Default::default() });
        let gate = ScanGate::new(f.clone());
        assert_eq!(gate.hold().await.err().as_deref(), Some("cannot start looking"));
        settle().await;
        assert_eq!(*gate.holds.lock().await, 0, "the count is back to nothing");
        assert_eq!(gate.hold().await.err().as_deref(), Some("cannot start looking"), "and it tries again");
        assert_eq!(counts(&f).0, 2);
    }

    #[tokio::test]
    async fn a_hold_taken_while_another_is_leaving_keeps_the_scan_on() {
        let f = Arc::new(Fake::default());
        let gate = ScanGate::new(f.clone());
        for _ in 0..25 {
            let a = gate.hold().await.unwrap();
            drop(a);
            let b = gate.hold().await.unwrap();
            settle().await;
            // whether it was shared or restarted, it is on now: more starts than stops
            let (starts, stops) = counts(&f);
            assert_eq!(starts, stops + 1, "on while held");
            drop(b);
            settle().await;
            let (starts, stops) = counts(&f);
            assert_eq!(starts, stops, "off when nothing holds it");
        }
    }
}
