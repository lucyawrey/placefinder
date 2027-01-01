//! How tests wait.

use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

/// Longer than anything takes on a slow computer, so only a hang gets here.
const HANG: Duration = Duration::from_secs(120);

/// Tries `step` until it gives something.
#[track_caller]
pub fn wait_for<T>(mut step: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(done) = step() {
            return done;
        }
        assert!(start.elapsed() < HANG, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Runs the app until `done`.
#[track_caller]
pub fn until(app: &mut App, mut done: impl FnMut(&mut App) -> bool) {
    wait_for(|| {
        let done = done(app);
        if !done {
            app.update();
        }
        done.then_some(())
    });
}

/// Runs the app for `time` on its own clock, however long the frames take.
pub fn run_for(app: &mut App, time: Duration) {
    const FRAME: Duration = Duration::from_millis(10);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
    for _ in 0..time.as_millis() / FRAME.as_millis() {
        app.update();
    }
    app.insert_resource(TimeUpdateStrategy::Automatic);
}
