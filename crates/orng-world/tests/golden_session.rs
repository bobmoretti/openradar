//! The reference recording through the threaded path (reader thread, bounded queue with
//! backpressure, owned records) must give exactly the same world as direct application.

use std::time::{Duration, Instant};

use orng_world::{Playback, Session};

#[test]
fn session_replays_reference_recording() {
    let path = orng_assets::fixture("test/tacview/2024-09-16_19-09-36_converted.zip.acmi");
    let mut session = Session::open(path).unwrap();
    session.set_speed(orng_world::session::MAX_SPEED);
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut peak = 0;
    while session.status().playback != Playback::Ended {
        assert!(Instant::now() < deadline, "timed out: {:?}", session.status());
        // An hour per tick: everything parsed so far is due, so this drains the queue as fast as
        // the reader fills it.
        session.tick(Duration::from_secs(3600));
        peak = peak.max(session.world().entities().len());
        if let Playback::Failed(e) = session.status().playback {
            panic!("{e}");
        }
    }

    let status = session.status();
    assert_eq!(status.parse_errors, 0);
    assert_eq!(status.lines_read, 1_685_755);
    let stats = *session.world().stats();
    assert_eq!(stats.frames, 182_213);
    assert_eq!(stats.updates, 1_499_724);
    assert_eq!(stats.created, 2_410);
    assert_eq!(stats.removes, 2_379);
    assert_eq!(session.world().entities().len(), 31);
    // Ticks batch many frames, so this is a lower bound on the true per-frame peak (540).
    assert!(peak > 0 && peak <= 540, "{peak}");
}
