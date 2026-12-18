//! Starts and stops the scanner's camera on one worker thread, in the order
//! asked. Both calls block, so they stay off the main thread; on one thread,
//! a stop asked right after a start (Cancel tapped at once) always runs after
//! it, and the camera can never keep running once the scanner is gone.

use std::sync::mpsc::{self, Receiver, Sender};

/// What starts and stops: a capture session on the phone, a fake in tests.
pub trait Camera: Send + 'static {
    fn start(&self);
    fn stop(&self);
}

/// The one worker that runs a camera. Dropping it stops the camera, if it
/// runs, and ends the worker.
pub struct CameraSwitch {
    asks: Option<Sender<bool>>,
}

impl CameraSwitch {
    pub fn new(camera: impl Camera) -> Self {
        let (asks, heard) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("zephium-scan".into())
            .spawn(move || serve(&camera, &heard));
        if let Err(error) = &spawned {
            eprintln!("zephium-mobile: camera thread not started: {error}");
        }
        Self {
            asks: spawned.is_ok().then_some(asks),
        }
    }

    /// Asks for the camera on or off; the latest ask wins.
    pub fn set(&self, on: bool) {
        if let Some(asks) = &self.asks {
            // The worker only ends once this switch is gone.
            let _ = asks.send(on);
        }
    }
}

fn serve(camera: &impl Camera, heard: &Receiver<bool>) {
    let mut running = false;
    while let Ok(mut on) = heard.recv() {
        // Asks that piled up while the camera started or stopped: only the
        // last one counts.
        while let Ok(next) = heard.try_recv() {
            on = next;
        }
        if on != running {
            if on {
                camera.start();
            } else {
                camera.stop();
            }
            running = on;
        }
    }
    if running {
        camera.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;

    /// Notes each call; a start takes a while, as AVFoundation's does.
    struct Fake {
        calls: Arc<Mutex<Vec<&'static str>>>,
        gone: Sender<()>,
    }

    impl Camera for Fake {
        fn start(&self) {
            std::thread::sleep(Duration::from_millis(50));
            self.calls.lock().unwrap().push("start");
        }

        fn stop(&self) {
            self.calls.lock().unwrap().push("stop");
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.gone.send(());
        }
    }

    /// Runs `asks` through a switch, lets the worker settle, drops the
    /// switch, and returns the calls before the drop and all of them once
    /// the worker ended.
    fn run(asks: &[bool]) -> (Vec<&'static str>, Vec<&'static str>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (gone, ended) = mpsc::channel();
        let switch = CameraSwitch::new(Fake {
            calls: Arc::clone(&calls),
            gone,
        });
        for &on in asks {
            switch.set(on);
        }
        // Longer than a start takes, so the worker has done what it was asked.
        std::thread::sleep(Duration::from_millis(200));
        let settled = calls.lock().unwrap().clone();
        drop(switch);
        ended.recv_timeout(Duration::from_secs(5)).unwrap();
        let all = calls.lock().unwrap().clone();
        assert!(all.starts_with(&settled));
        (settled, all)
    }

    /// The camera runs after `calls` when the last one is a start.
    fn left_running(calls: &[&str]) -> bool {
        calls.last() == Some(&"start")
    }

    /// Starts and stops strictly alternate, from a start.
    fn in_order(calls: &[&str]) -> bool {
        calls
            .iter()
            .enumerate()
            .all(|(at, call)| *call == if at % 2 == 0 { "start" } else { "stop" })
    }

    #[test]
    fn cancel_at_once_never_leaves_the_camera_running() {
        for _ in 0..10 {
            // Cancel tapped while the camera still starts: it must end off,
            // with the scanner still alive.
            let (settled, all) = run(&[true, false]);
            assert!(in_order(&settled), "{settled:?}");
            assert!(!left_running(&settled), "{settled:?}");
            assert_eq!(all, settled, "nothing left to stop");
        }
    }

    #[test]
    fn the_last_ask_wins() {
        let (settled, all) = run(&[true, false, true]);
        assert!(in_order(&settled), "{settled:?}");
        assert!(left_running(&settled), "{settled:?}");
        assert_eq!(all.last(), Some(&"stop"), "stopped when dropped");
    }

    #[test]
    fn a_scanner_gone_while_the_camera_runs_stops_it() {
        assert_eq!(run(&[true]), (vec!["start"], vec!["start", "stop"]));
        assert_eq!(run(&[]), (vec![], vec![]));
    }
}
