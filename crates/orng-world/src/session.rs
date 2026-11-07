//! Playback: a reader thread parses a recording ahead of time and hands owned records to the
//! owner thread through a wait-free single-producer/single-consumer ring. The owner thread owns
//! the [`World`] and the clock, and each [`Session::tick`] applies every record that is due.

use std::{
    io::{self, BufRead},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use orng_acmi::{Lines, OwnedRecord, Record, parse_line};
use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::{World, source};

/// Records the reader may parse ahead of the clock (~1.8 MB; about 4 s of a busy recording at
/// 16x). When full, the reader waits; records are never dropped.
pub const QUEUE_CAPACITY: usize = 16 * 1024;

pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 64.0;

enum Item {
    /// A record and the recording time it happens at.
    Record(f64, OwnedRecord),
    End,
    Failed(String),
}

#[derive(Default)]
struct ReaderStats {
    stop: AtomicBool,
    lines: AtomicU64,
    parse_errors: AtomicU64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playback {
    /// Waiting for the first record.
    Starting,
    Playing,
    Paused,
    /// The whole recording has been applied.
    Ended,
    Failed(String),
}

/// A snapshot of playback state for display.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub playback: Playback,
    /// Recording time, seconds.
    pub sim_time: f64,
    pub speed: f64,
    /// Records parsed but not yet due.
    pub queued: usize,
    pub lines_read: u64,
    pub parse_errors: u64,
}

/// What one [`Session::tick`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickStats {
    pub applied: usize,
    pub apply_time: Duration,
}

pub struct Session {
    path: PathBuf,
    world: World,
    queue: Consumer<Item>,
    reader: Option<JoinHandle<()>>,
    shared: Arc<ReaderStats>,
    sim_now: Option<f64>,
    speed: f64,
    paused: bool,
    finished: Option<Playback>,
}

impl Session {
    /// Opens a recording (plain or zipped ACMI) and starts parsing it in the background.
    /// Playback starts paused at the first frame or playing, per `paused`.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let source = source::open(&path)?;
        let (producer, queue) = RingBuffer::new(QUEUE_CAPACITY);
        let shared = Arc::new(ReaderStats::default());
        let reader_shared = Arc::clone(&shared);
        let reader = std::thread::Builder::new()
            .name("acmi-reader".into())
            .spawn(move || read(source, producer, &reader_shared))?;
        Ok(Self {
            path,
            world: World::new(),
            queue,
            reader: Some(reader),
            shared,
            sim_now: None,
            speed: 1.0,
            paused: false,
            finished: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    /// For consumers that clear dirty bits or rebuild lock edges.
    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn toggle_paused(&mut self) {
        self.paused = !self.paused;
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(MIN_SPEED, MAX_SPEED);
    }

    /// Advances the clock by `dt` of wall time (scaled by speed, unless paused or finished) and
    /// applies every queued record that is now due.
    pub fn tick(&mut self, dt: Duration) -> TickStats {
        let start = Instant::now();
        if let Some(now) = &mut self.sim_now
            && self.finished.is_none()
            && !self.paused
        {
            *now += dt.as_secs_f64() * self.speed;
        }

        let mut applied = 0;
        while let Ok(item) = self.queue.peek() {
            let now = self.sim_now.unwrap_or(f64::NEG_INFINITY);
            match item {
                // The clock starts at the first frame; records before it (header, globals) are
                // tagged -inf and always due.
                Item::Record(t, _) if *t > now && self.sim_now.is_none() => self.sim_now = Some(*t),
                Item::Record(t, _) if *t > now => break,
                Item::Record(..) => {
                    if let Ok(Item::Record(_, record)) = self.queue.pop() {
                        self.world.apply_owned(&record);
                        applied += 1;
                    }
                }
                Item::End => {
                    let _ = self.queue.pop();
                    self.finished = Some(Playback::Ended);
                }
                Item::Failed(message) => {
                    self.finished = Some(Playback::Failed(message.clone()));
                    let _ = self.queue.pop();
                }
            }
        }
        if self.finished.is_some() {
            // Freeze the clock at the last frame instead of running past the end.
            self.sim_now = Some(self.world.time());
        }
        TickStats {
            applied,
            apply_time: start.elapsed(),
        }
    }

    pub fn status(&self) -> Status {
        let playback = match (&self.finished, self.sim_now) {
            (Some(done), _) => done.clone(),
            (None, None) => Playback::Starting,
            (None, Some(_)) if self.paused => Playback::Paused,
            (None, Some(_)) => Playback::Playing,
        };
        Status {
            playback,
            sim_time: self.sim_now.unwrap_or(0.0),
            speed: self.speed,
            queued: self.queue.slots(),
            lines_read: self.shared.lines.load(Ordering::Relaxed),
            parse_errors: self.shared.parse_errors.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// Reader thread: parse every line, tag it with its frame time and queue it.
fn read(source: Box<dyn BufRead + Send>, mut queue: Producer<Item>, shared: &ReaderStats) {
    let mut lines = Lines::new(source);
    let mut time = f64::NEG_INFINITY;
    loop {
        let item = match lines.next_line() {
            Ok(Some(line)) => {
                shared.lines.fetch_add(1, Ordering::Relaxed);
                match parse_line(line) {
                    Ok(Some(record)) => {
                        if let Record::Frame(t) = record {
                            time = t;
                        }
                        Item::Record(time, record.to_owned())
                    }
                    Ok(None) => continue,
                    Err(_) => {
                        shared.parse_errors.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
            }
            Ok(None) => Item::End,
            Err(e) => Item::Failed(format!("reading recording: {e}")),
        };
        let last = !matches!(item, Item::Record(..));
        if !push(&mut queue, item, shared) || last {
            return;
        }
    }
}

/// Waits while the queue is full. Returns false if the session went away.
fn push(queue: &mut Producer<Item>, mut item: Item, shared: &ReaderStats) -> bool {
    loop {
        match queue.push(item) {
            Ok(()) => return true,
            Err(PushError::Full(back)) => {
                if shared.stop.load(Ordering::Relaxed) || queue.is_abandoned() {
                    return false;
                }
                item = back;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording(name: &str, text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("orng-session-{name}-{}.acmi", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Ticks until `done` holds, failing after a few seconds instead of hanging.
    fn tick_until(s: &mut Session, dt: Duration, done: impl Fn(&Session) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(s) {
            assert!(Instant::now() < deadline, "timed out: {:?}", s.status());
            s.tick(dt);
            std::thread::yield_now();
        }
    }

    const TEXT: &str = "FileType=text/acmi/tacview\nFileVersion=2.1\n\
                        0,ReferenceLongitude=0,ReferenceLatitude=0\n\
                        #10\na1,T=1|2|3|4|5,Type=Air+FixedWing\n\
                        #11\na1,T=|||40|\n\
                        #20\n-a1\n";

    #[test]
    fn plays_in_recording_time() {
        let path = recording("time", TEXT);
        let mut s = Session::open(&path).unwrap();
        // The reader may not have queued the #10 update yet when the frame itself is applied.
        tick_until(&mut s, Duration::ZERO, |s| s.world().entities().len() == 1);
        assert_eq!(s.status().playback, Playback::Playing);
        assert_eq!(s.status().sim_time, 10.0, "clock starts at the first record");
        assert_eq!(s.world().entities().kinematics()[0].pos, [4.0, 5.0]);

        s.tick(Duration::from_millis(500));
        assert_eq!(s.world().entities().kinematics()[0].pos[0], 4.0, "#11 not due yet");
        s.set_speed(2.0);
        s.tick(Duration::from_millis(250));
        assert_eq!(s.world().entities().kinematics()[0].pos[0], 40.0);

        s.set_paused(true);
        s.tick(Duration::from_secs(100));
        assert_eq!(s.status().playback, Playback::Paused);
        assert_eq!(s.world().entities().len(), 1);

        s.set_paused(false);
        s.set_speed(1000.0);
        assert_eq!(s.speed(), MAX_SPEED);
        tick_until(&mut s, Duration::from_secs(1), |s| s.status().playback == Playback::Ended);
        assert!(s.world().entities().is_empty());
        assert_eq!(s.status().sim_time, 20.0, "clock stops at the end");
        assert_eq!(s.status().lines_read, 9);
        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn counts_parse_errors_and_keeps_going() {
        let path = recording("errors", "#1\nzz,T=1|2|3\n#oops\na1,T=1|2|3|4|5\n");
        let mut s = Session::open(&path).unwrap();
        tick_until(&mut s, Duration::from_secs(1), |s| s.status().playback == Playback::Ended);
        assert_eq!(s.status().parse_errors, 2);
        assert_eq!(s.world().entities().len(), 1);
        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dropping_a_session_stops_a_blocked_reader() {
        // More records than the queue holds, never ticked: the reader must notice and exit.
        let mut text = String::from("#0\n");
        for i in 0..QUEUE_CAPACITY * 2 {
            text.push_str(&format!("{:x},T=1|2|3|4|5\n", i + 1));
        }
        let path = recording("drop", &text);
        let s = Session::open(&path).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        drop(s);
        assert!(start.elapsed() < Duration::from_secs(1));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_file_is_an_error() {
        assert!(Session::open("definitely/not/here.acmi").is_err());
    }
}
