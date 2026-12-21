//! Playback with background parsing, single-pass keyframe indexing, and fast timeline seeking.
//!
//! A reader thread sends owned records through a single-producer/single-consumer ring while a
//! parallel indexer thread builds sparse [`World`] keyframes (including rolling trail history)
//! and compressed segment chunks in a single pass. Once indexed, [`Session::seek`] jumps to any
//! timestamp forward or backward in milliseconds without re-reading disk.

use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use orng_acmi::{Lines, OwnedRecord, Record, parse_line};
use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::{Kind, MotionSmoother, World, source};

/// Records the reader may parse ahead of the clock (~1.8 MB; about 4 s of a busy recording at
/// 16x). When full, the reader waits; records are never dropped.
pub const QUEUE_CAPACITY: usize = 16 * 1024;

/// Maximum lookahead records buffered ahead of `sim_now` when motion smoothing is enabled.
const MAX_LOOKAHEAD_RECORDS: usize = QUEUE_CAPACITY / 2;
/// Base lookahead time horizon (seconds) ahead of `sim_now` for exact per-entity interpolation.
const BASE_LOOKAHEAD_HORIZON_S: f64 = 1.5;
/// Maximum lookahead time horizon (seconds) at high playback speeds.
const MAX_LOOKAHEAD_HORIZON_S: f64 = 4.0;
/// Short capped extrapolation fallback (seconds) for sparse entities whose update gap exceeds
/// the lookahead horizon.
const REPLAY_MAX_EXTRAP_S: f32 = 0.5;

pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 64.0;

/// Initial simulation-time span per keyframe segment during background indexing.
const INITIAL_SEGMENT_INTERVAL_S: f64 = 30.0;
/// Cap on keyframes before widening segment duration so multi-hour missions stay memory-bounded.
const MAX_SEGMENTS_BEFORE_WIDEN: usize = 120;

enum Item {
    /// Record with its recording timestamp.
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

#[derive(Default)]
struct IndexShared {
    stop: AtomicBool,
    /// `f64::to_bits` of the latest timestamp scanned so far (`NaN` until first frame).
    scanned_end_bits: AtomicU64,
    result: Mutex<Option<Arc<TimelineIndex>>>,
}

impl IndexShared {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            scanned_end_bits: AtomicU64::new(f64::NAN.to_bits()),
            result: Mutex::new(None),
        }
    }
}

/// Kind of tactical event highlighted on the replay timeline scrubber.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineEventKind {
    /// A missile entered the recording.
    Launch,
    /// A non-munition tactical unit was destroyed.
    Kill,
}

/// One notable combat event positioned on the replay timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineEvent {
    pub time: f64,
    pub kind: TimelineEventKind,
    pub label: String,
}

struct Segment {
    start_time: f64,
    /// World state (including rolling trail history) right before this segment's first frame.
    keyframe: World,
    /// Fast-deflated logical ACMI lines (one `\n`-terminated record per line) in this segment.
    compressed_lines: Vec<u8>,
}

/// Completed single-pass index of a recording enabling instant seeking and timeline event markers.
struct TimelineIndex {
    start_time: Option<f64>,
    end_time: Option<f64>,
    segments: Vec<Segment>,
    events: Vec<TimelineEvent>,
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
    /// Earliest frame timestamp in the recording, once indexed.
    pub start_time: Option<f64>,
    /// Final frame timestamp in the recording, once indexed.
    pub end_time: Option<f64>,
    /// True once background indexing has completed and seeking is available.
    pub indexed: bool,
    pub speed: f64,
    /// Records parsed but not yet due.
    pub queued: usize,
    pub lines_read: u64,
    pub parse_errors: u64,
}

/// Results of one [`Session::tick`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickStats {
    pub applied: usize,
    pub apply_time: Duration,
}

/// Position inside [`TimelineIndex`] where streaming should resume lazily after a seek.
#[derive(Clone, Copy)]
struct ResumeCursor {
    seg_idx: usize,
    line_idx: usize,
}

pub struct Session {
    path: PathBuf,
    world: World,
    queue: Consumer<Item>,
    lookahead: VecDeque<Item>,
    smoother: Option<MotionSmoother>,
    reader: Option<JoinHandle<()>>,
    reader_shared: Arc<ReaderStats>,
    indexer: Option<JoinHandle<()>>,
    index_shared: Arc<IndexShared>,
    index: Option<Arc<TimelineIndex>>,
    resume_cursor: Option<ResumeCursor>,
    sim_now: Option<f64>,
    speed: f64,
    paused: bool,
    finished: Option<Playback>,
}

impl Session {
    /// Opens a recording (plain or zipped ACMI) and starts parsing and indexing it in the
    /// background.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let source = source::open(&path)?;
        let (producer, queue) = RingBuffer::new(QUEUE_CAPACITY);
        let reader_shared = Arc::new(ReaderStats::default());
        let rs = Arc::clone(&reader_shared);
        let reader = std::thread::Builder::new()
            .name("acmi-reader".into())
            .spawn(move || read(source, producer, &rs))?;

        let index_shared = Arc::new(IndexShared::new());
        let is = Arc::clone(&index_shared);
        let index_path = path.clone();
        let indexer = std::thread::Builder::new()
            .name("acmi-indexer".into())
            .spawn(move || build_index(&index_path, &is))
            .ok();

        Ok(Self {
            path,
            world: World::new(),
            queue,
            lookahead: VecDeque::new(),
            smoother: None,
            reader: Some(reader),
            reader_shared,
            indexer,
            index_shared,
            index: None,
            resume_cursor: None,
            sim_now: None,
            speed: 1.0,
            paused: false,
            finished: None,
        })
    }

    /// Enables cache-friendly per-entity lookahead interpolation (with short capped extrapolation
    /// fallback) so [`World::display_kinematics`] moves smoothly between discrete ACMI frames.
    pub fn enable_smoothing(&mut self) {
        if self.smoother.is_none() {
            let mut smoother = MotionSmoother::new();
            if !self.world.entities().is_empty() {
                let t = self.sim_now.unwrap_or_else(|| self.world.time());
                smoother.reset(&mut self.world, t);
            }
            self.smoother = Some(smoother);
        }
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

    /// Returns true once the background indexer has finished and seeking is ready.
    pub fn is_indexed(&mut self) -> bool {
        self.poll_index();
        self.index.is_some()
    }

    /// Notable combat events (missile launches and destructions) extracted during indexing.
    pub fn timeline_events(&self) -> &[TimelineEvent] {
        self.index.as_deref().map_or(&[], |idx| &idx.events)
    }

    /// Jumps directly to `target_time` (clamped to the recording's span), restoring exact
    /// [`World`] state and rolling trail history from the nearest keyframe.
    ///
    /// Returns `false` if the recording has not finished indexing yet or contains no frames.
    pub fn seek(&mut self, target_time: f64) -> bool {
        self.poll_index();
        let Some(index) = self.index.clone() else {
            return false;
        };
        let (Some(start), Some(end)) = (index.start_time, index.end_time) else {
            return false;
        };
        if index.segments.is_empty() {
            return false;
        }

        let target = target_time.clamp(start, end);
        self.stop_reader();
        self.lookahead.clear();

        // Find the latest segment whose start_time <= target.
        let seg_idx = index
            .segments
            .partition_point(|s| s.start_time <= target)
            .saturating_sub(1);
        let seg = &index.segments[seg_idx];

        let mut world = seg.keyframe.clone();
        let mut resume_line: Option<usize> = None;
        let mut line_idx = 0usize;
        let mut cur_time = seg.start_time;

        let decoder = DeflateDecoder::new(&seg.compressed_lines[..]);
        let mut reader = BufReader::new(decoder);
        let mut line = String::new();
        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            let cur_idx = line_idx;
            line_idx += 1;

            let trimmed = line.trim_end_matches(['\r', '\n']);
            let Ok(Some(record)) = parse_line(trimmed) else {
                continue;
            };
            if let Record::Frame(t) = record {
                if t > target {
                    resume_line = Some(cur_idx);
                    break;
                }
                cur_time = t;
            }
            if cur_time <= target {
                world.apply(&record);
            }
        }

        self.world = world;
        self.sim_now = Some(target);
        if let Some(smoother) = &mut self.smoother {
            smoother.reset(&mut self.world, target);
        }

        let next_cursor = if let Some(line) = resume_line {
            Some(ResumeCursor {
                seg_idx,
                line_idx: line,
            })
        } else if seg_idx + 1 < index.segments.len() {
            Some(ResumeCursor {
                seg_idx: seg_idx + 1,
                line_idx: 0,
            })
        } else {
            None
        };

        self.resume_cursor = next_cursor;
        if next_cursor.is_none() {
            self.finished = Some(Playback::Ended);
        } else {
            self.finished = None;
        }
        true
    }

    /// Advances the clock by `dt` of wall time (scaled by speed, unless paused or finished) and
    /// applies every queued record that is now due.
    pub fn tick(&mut self, dt: Duration) -> TickStats {
        let start = Instant::now();
        self.poll_index();

        // Lazily spawn the segment reader once playback resumes after a seek, avoiding thread
        // churn during live scrubber dragging or paused stepping.
        if !self.paused
            && self.finished.is_none()
            && let Some(cursor) = self.resume_cursor.take()
            && let Some(index) = self.index.clone()
        {
            self.spawn_index_reader(index, cursor);
        }

        if let Some(now) = &mut self.sim_now
            && self.finished.is_none()
            && !self.paused
        {
            *now += dt.as_secs_f64() * self.speed;
        }

        let mut applied = 0;
        if self.smoother.is_some() {
            // 1. Apply all due records from the lookahead buffer first.
            while let Some(front) = self.lookahead.front() {
                let now = self.sim_now.unwrap_or(f64::NEG_INFINITY);
                match front {
                    Item::Record(t, _) if *t > now && self.sim_now.is_none() => {
                        self.sim_now = Some(*t);
                    }
                    Item::Record(t, _) if *t > now => break,
                    Item::Record(..) => {
                        if let Some(Item::Record(_, record)) = self.lookahead.pop_front() {
                            self.world.apply_owned(&record);
                            applied += 1;
                        }
                    }
                    Item::End => {
                        let _ = self.lookahead.pop_front();
                        self.finished = Some(Playback::Ended);
                    }
                    Item::Failed(_) => {
                        if let Some(Item::Failed(message)) = self.lookahead.pop_front() {
                            self.finished = Some(Playback::Failed(message));
                        }
                    }
                }
            }

            // 2. If the lookahead emptied (e.g. startup or high-speed jump), drain remaining due
            //    items directly from the reader ring buffer.
            if self.lookahead.is_empty() {
                applied += self.drain_due_from_queue();
            }

            if self.finished.is_some() {
                self.sim_now = Some(self.world.time());
            }

            // 3. Sync smoother with authoritative world updates, top up lookahead, and evaluate
            //    the L1-resident `InterpSeg` array into `world.display_kin`.
            if let (Some(smoother), Some(now)) = (self.smoother.as_mut(), self.sim_now) {
                smoother.sync_world(
                    &mut self.world,
                    now,
                    self.lookahead.iter().filter_map(|item| match item {
                        Item::Record(t, rec) => Some((*t, rec)),
                        _ => None,
                    }),
                );

                if self.finished.is_none() {
                    let horizon = now
                        + (BASE_LOOKAHEAD_HORIZON_S * self.speed.max(1.0))
                            .clamp(BASE_LOOKAHEAD_HORIZON_S, MAX_LOOKAHEAD_HORIZON_S);
                    while self.lookahead.len() < MAX_LOOKAHEAD_RECORDS {
                        let should_pull = match self.queue.peek() {
                            Ok(Item::Record(t, _)) => *t <= horizon,
                            Ok(Item::End | Item::Failed(_)) => true,
                            Err(_) => false,
                        };
                        if !should_pull {
                            break;
                        }
                        let Ok(item) = self.queue.pop() else {
                            break;
                        };
                        if let Item::Record(t, ref rec) = item
                            && t > now
                        {
                            smoother.ingest_lookahead(&self.world, t, rec);
                        }
                        self.lookahead.push_back(item);
                    }
                }

                let max_extrap_s = if self.paused || self.finished.is_some() {
                    0.0
                } else {
                    REPLAY_MAX_EXTRAP_S
                };
                smoother.evaluate(&mut self.world, now, max_extrap_s);
            }
        } else {
            applied += self.drain_due_from_queue();
            if self.finished.is_some() {
                // Freeze the clock at the last frame instead of running past the end.
                self.sim_now = Some(self.world.time());
            }
        }
        TickStats {
            applied,
            apply_time: start.elapsed(),
        }
    }

    fn drain_due_from_queue(&mut self) -> usize {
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
        applied
    }

    pub fn status(&self) -> Status {
        let playback = match (&self.finished, self.sim_now) {
            (Some(done), _) => done.clone(),
            (None, None) => Playback::Starting,
            (None, Some(_)) if self.paused => Playback::Paused,
            (None, Some(_)) => Playback::Playing,
        };
        let (start_time, end_time, indexed) = if let Some(idx) = &self.index {
            (idx.start_time, idx.end_time, true)
        } else {
            let scanned = f64::from_bits(self.index_shared.scanned_end_bits.load(Ordering::Relaxed));
            (None, scanned.is_finite().then_some(scanned), false)
        };
        Status {
            playback,
            sim_time: self.sim_now.unwrap_or(0.0),
            start_time,
            end_time,
            indexed,
            speed: self.speed,
            queued: self.queue.slots() + self.lookahead.len(),
            lines_read: self.reader_shared.lines.load(Ordering::Relaxed),
            parse_errors: self.reader_shared.parse_errors.load(Ordering::Relaxed),
        }
    }

    fn poll_index(&mut self) {
        if self.index.is_some() {
            return;
        }
        if let Ok(guard) = self.index_shared.result.try_lock()
            && let Some(idx) = guard.as_ref()
        {
            self.index = Some(Arc::clone(idx));
            if let Some(handle) = self.indexer.take() {
                let _ = handle.join();
            }
        }
    }

    fn stop_reader(&mut self) {
        self.reader_shared.stop.store(true, Ordering::Relaxed);
        let (_dummy_p, dummy_c) = RingBuffer::new(1);
        // Dropping the old consumer immediately unblocks a full ring-buffer producer.
        self.queue = dummy_c;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }

    fn spawn_index_reader(&mut self, index: Arc<TimelineIndex>, cursor: ResumeCursor) {
        self.stop_reader();
        let (producer, queue) = RingBuffer::new(QUEUE_CAPACITY);
        let prev_lines = self.reader_shared.lines.load(Ordering::Relaxed);
        let prev_errors = self.reader_shared.parse_errors.load(Ordering::Relaxed);
        let reader_shared = Arc::new(ReaderStats {
            stop: AtomicBool::new(false),
            lines: AtomicU64::new(prev_lines),
            parse_errors: AtomicU64::new(prev_errors),
        });
        let rs = Arc::clone(&reader_shared);
        let reader = std::thread::Builder::new()
            .name("acmi-index-reader".into())
            .spawn(move || read_from_index(&index, cursor, producer, &rs))
            .ok();
        self.queue = queue;
        self.reader_shared = reader_shared;
        self.reader = reader;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.reader_shared.stop.store(true, Ordering::Relaxed);
        self.index_shared.stop.store(true, Ordering::Relaxed);
        let (_dummy_p, dummy_c) = RingBuffer::new(1);
        self.queue = dummy_c;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(indexer) = self.indexer.take() {
            let _ = indexer.join();
        }
    }
}

/// Reader thread: parse every line, tag it with its frame time and queue it.
fn read(source: Box<dyn BufRead + Send>, mut queue: Producer<Item>, shared: &ReaderStats) {
    let mut lines = Lines::new(source);
    let mut time = f64::NEG_INFINITY;
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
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

/// Reader thread after a seek: streams directly from in-memory compressed segments without disk I/O.
fn read_from_index(
    index: &TimelineIndex,
    cursor: ResumeCursor,
    mut queue: Producer<Item>,
    shared: &ReaderStats,
) {
    for (offset, seg) in index.segments[cursor.seg_idx..].iter().enumerate() {
        let skip_lines = if offset == 0 { cursor.line_idx } else { 0 };
        let decoder = DeflateDecoder::new(&seg.compressed_lines[..]);
        let mut reader = BufReader::new(decoder);
        let mut line = String::new();
        let mut line_idx = 0usize;
        let mut time = seg.start_time;

        loop {
            if shared.stop.load(Ordering::Relaxed) {
                return;
            }
            line.clear();
            let read_len = match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    let _ = push(
                        &mut queue,
                        Item::Failed(format!("decompressing timeline segment: {e}")),
                        shared,
                    );
                    return;
                }
            };
            let _ = read_len;
            let cur_idx = line_idx;
            line_idx += 1;

            let trimmed = line.trim_end_matches(['\r', '\n']);
            let Ok(Some(record)) = parse_line(trimmed) else {
                continue;
            };
            if let Record::Frame(t) = record {
                time = t;
            }
            if cur_idx < skip_lines {
                continue;
            }
            let item = Item::Record(time, record.to_owned());
            if !push(&mut queue, item, shared) {
                return;
            }
        }
    }
    let _ = push(&mut queue, Item::End, shared);
}

/// Background single-pass indexer: scans the recording once to capture full duration, sparse
/// [`World`] keyframes (including trail history), compressed segment chunks, and combat events.
fn build_index(path: &Path, shared: &IndexShared) {
    let Ok(source) = source::open(path) else {
        return;
    };
    let mut lines = Lines::new(source);
    let mut world = World::new();
    let mut segments: Vec<Segment> = Vec::new();
    let mut events: Vec<TimelineEvent> = Vec::new();

    let mut start_time: Option<f64> = None;
    let mut end_time: Option<f64> = None;
    let mut cur_time = 0.0_f64;

    let mut seg_interval = INITIAL_SEGMENT_INTERVAL_S;
    let mut seg_start: Option<f64> = None;
    let mut seg_keyframe: Option<World> = None;
    let mut seg_encoder: Option<DeflateEncoder<Vec<u8>>> = None;

    let mut line_count = 0u64;
    loop {
        if line_count & 0x3ff == 0 && shared.stop.load(Ordering::Relaxed) {
            return;
        }
        line_count += 1;

        let line = match lines.next_line() {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => return,
        };
        let Ok(Some(record)) = parse_line(line) else {
            continue;
        };

        if let Record::Frame(t) = record {
            if start_time.is_none() {
                start_time = Some(t);
            }
            end_time = Some(t);
            cur_time = t;
            shared
                .scanned_end_bits
                .store(t.to_bits(), Ordering::Relaxed);

            let should_split = match seg_start {
                None => true,
                Some(s0) => t - s0 >= seg_interval,
            };
            if should_split {
                if let (Some(s0), Some(kf), Some(enc)) =
                    (seg_start.take(), seg_keyframe.take(), seg_encoder.take())
                {
                    if let Ok(compressed_lines) = enc.finish() {
                        segments.push(Segment {
                            start_time: s0,
                            keyframe: kf,
                            compressed_lines,
                        });
                    }
                    if segments.len() >= MAX_SEGMENTS_BEFORE_WIDEN {
                        seg_interval *= 2.0;
                    }
                }
                seg_start = Some(t);
                seg_keyframe = Some(world.clone());
                seg_encoder = Some(DeflateEncoder::new(Vec::new(), Compression::fast()));
            }
        }

        // Write every logical line after the first frame into the active compressed segment.
        if let Some(enc) = seg_encoder.as_mut() {
            let _ = enc.write_all(line.as_bytes());
            let _ = enc.write_all(b"\n");
        }

        // Capture combat timeline events before/after applying to the indexing world.
        match &record {
            Record::Global(g) => {
                if let Some(ev) = &g.event
                    && (ev.name.eq_ignore_ascii_case("Destroyed")
                        || ev.name.eq_ignore_ascii_case("HasBeenDestroyed"))
                {
                    maybe_push_kill_event(&world, cur_time, ev, &mut events);
                }
                world.apply(&record);
            }
            Record::Update(id, _) => {
                let prev_was_missile = world
                    .entities()
                    .row_of(*id)
                    .is_some_and(|r| world.entities().visual()[r].kind.contains(Kind::MISSILE));
                world.apply(&record);
                if !prev_was_missile
                    && let Some(row) = world.entities().row_of(*id)
                    && world.entities().visual()[row].kind.contains(Kind::MISSILE)
                {
                    let m = world.entities().meta()[row];
                    let v = world.entities().visual()[row];
                    let name = first_non_empty(&[world.str(m.name), world.str(m.callsign)])
                        .unwrap_or("Missile");
                    let coal = world.str(v.coalition);
                    let label = if coal.is_empty() {
                        format!("Launch: {name}")
                    } else {
                        format!("Launch: {name} ({coal})")
                    };
                    events.push(TimelineEvent {
                        time: cur_time,
                        kind: TimelineEventKind::Launch,
                        label,
                    });
                }
            }
            _ => world.apply(&record),
        }
    }

    if shared.stop.load(Ordering::Relaxed) {
        return;
    }

    if let (Some(s0), Some(kf), Some(enc)) = (seg_start, seg_keyframe, seg_encoder)
        && let Ok(compressed_lines) = enc.finish()
    {
        segments.push(Segment {
            start_time: s0,
            keyframe: kf,
            compressed_lines,
        });
    }

    let index = Arc::new(TimelineIndex {
        start_time,
        end_time,
        segments,
        events,
    });
    if let Ok(mut guard) = shared.result.lock() {
        *guard = Some(index);
    }
}

fn maybe_push_kill_event(
    world: &World,
    time: f64,
    ev: &orng_acmi::Event<&str>,
    out: &mut Vec<TimelineEvent>,
) {
    let primary_id = ev.object_ids().next();
    let target_label = if let Some(id) = primary_id
        && let Some(row) = world.entities().row_of(id)
    {
        let kind = world.entities().visual()[row].kind;
        // Skip munition / decoy self-destructions so red kill ticks reflect tactical losses.
        if kind.intersects(
            Kind::MISSILE
                | Kind::ROCKET
                | Kind::BOMB
                | Kind::CHAFF
                | Kind::FLARE
                | Kind::DECOY
                | Kind::PROJECTILE
                | Kind::EXPLOSION,
        ) {
            return;
        }
        let m = world.entities().meta()[row];
        let v = world.entities().visual()[row];
        let name = first_non_empty(&[world.str(m.callsign), world.str(m.name), world.str(m.pilot)])
            .unwrap_or("Contact");
        let coal = world.str(v.coalition);
        if coal.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({coal})")
        }
    } else if !ev.text.is_empty() {
        ev.text.to_owned()
    } else if let Some(id) = primary_id {
        format!("{id}")
    } else {
        "Contact".to_owned()
    };

    out.push(TimelineEvent {
        time,
        kind: TimelineEventKind::Kill,
        label: format!("Destroyed: {target_label}"),
    });
}

fn first_non_empty<'a>(candidates: &[&'a str]) -> Option<&'a str> {
    candidates.iter().copied().find(|s| !s.trim().is_empty())
}

/// Waits for queue capacity. Returns false if the consumer has disconnected.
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
    use crate::ObjectId;

    fn recording(name: &str, text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "orng-session-{name}-{}.acmi",
            std::process::id()
        ));
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Ticks until `done` holds, failing after a few seconds instead of hanging.
    fn tick_until(s: &mut Session, dt: Duration, done: impl Fn(&mut Session) -> bool) {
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
        assert_eq!(
            s.world().entities().kinematics()[0].pos[0],
            4.0,
            "#11 not due yet"
        );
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
        tick_until(&mut s, Duration::from_secs(1), |s| {
            s.status().playback == Playback::Ended
        });
        assert!(s.world().entities().is_empty());
        assert_eq!(s.status().sim_time, 20.0, "clock stops at the end");
        assert_eq!(s.status().lines_read, 9);
        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn seeks_forward_and_backward_with_trails_and_timeline_events() {
        let mut text = String::from(
            "FileType=text/acmi/tacview\nFileVersion=2.1\n\
             0,ReferenceLongitude=0,ReferenceLatitude=0\n",
        );
        // 80 seconds of flight so multiple 30s segments are created.
        for t in (0..=80).step_by(2) {
            text.push_str(&format!("#{t}\n"));
            if t == 0 {
                text.push_str(
                    "a1,T=1|2|5000|0|0,Type=Air+FixedWing,CallSign=Viper11,Coalition=U.S.\n",
                );
            } else {
                text.push_str(&format!("a1,T=|||{}|0\n", t * 200));
            }
            if t == 20 {
                text.push_str(
                    "b2,T=1|2|5000|4000|0,Type=Weapon+Missile,Name=AIM-120C,Coalition=U.S.\n",
                );
            }
            if t == 50 {
                text.push_str("0,Event=Destroyed|a1|hit\n");
            }
        }
        let path = recording("seek", &text);
        let mut s = Session::open(&path).unwrap();
        tick_until(&mut s, Duration::ZERO, |s| s.is_indexed());

        let st = s.status();
        assert_eq!(st.start_time, Some(0.0));
        assert_eq!(st.end_time, Some(80.0));

        // Timeline events captured launch + kill.
        let events = s.timeline_events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, TimelineEventKind::Launch);
        assert_eq!(events[0].time, 20.0);
        assert!(events[0].label.contains("AIM-120C"));
        assert_eq!(events[1].kind, TimelineEventKind::Kill);
        assert_eq!(events[1].time, 50.0);
        assert!(events[1].label.contains("Viper11"));

        // Seek forward to t = 64s (segment 2): position & rolling trail immediately populated.
        assert!(s.seek(64.0));
        assert_eq!(s.status().sim_time, 64.0);
        let row = s.world().entities().row_of(ObjectId(0xa1)).unwrap();
        assert_eq!(s.world().entities().kinematics()[row].pos[0], 12_800.0);
        let trail = s.world().trails().get(ObjectId(0xa1)).unwrap();
        assert!(
            trail.len() >= 25,
            "expected full trail history populated on seek, got {} samples",
            trail.len()
        );
        assert_eq!(trail.back().unwrap().time, 64.0);

        // Seek backward to t = 12s (before missile launch at t=20s): missile must be absent.
        assert!(s.seek(12.0));
        assert_eq!(s.status().sim_time, 12.0);
        assert!(s.world().entities().row_of(ObjectId(0xb2)).is_none());
        let row = s.world().entities().row_of(ObjectId(0xa1)).unwrap();
        assert_eq!(s.world().entities().kinematics()[row].pos[0], 2_400.0);
        assert_eq!(
            s.world().trails().get(ObjectId(0xa1)).unwrap().back().unwrap().time,
            12.0
        );

        // Resume playback from t = 12s and advance to t = 22s -> missile appears cleanly.
        s.set_paused(false);
        s.set_speed(10.0);
        tick_until(&mut s, Duration::from_millis(200), |s| {
            s.status().sim_time >= 22.0 && s.world().entities().row_of(ObjectId(0xb2)).is_some()
        });
        assert!(s.world().entities().row_of(ObjectId(0xb2)).is_some());

        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn counts_parse_errors_and_keeps_going() {
        let path = recording("errors", "#1\nzz,T=1|2|3\n#oops\na1,T=1|2|3|4|5\n");
        let mut s = Session::open(&path).unwrap();
        tick_until(&mut s, Duration::from_secs(1), |s| {
            s.status().playback == Playback::Ended
        });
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
    fn smoothed_replay_interpolates_between_frames_and_resets_on_seek() {
        let text = "FileType=text/acmi/tacview\nFileVersion=2.2\n\
                    0,ReferenceLongitude=0,ReferenceLatitude=0\n\
                    #10.0\na1,T=0|0|5000|0|0|0|1000|2000|350,Type=Air+FixedWing,CAS=200\n\
                    #11.0\na1,T=||||||1200|2000|10\n\
                    #12.0\na1,T=||||||1400|2000|30\n";
        let path = recording("smooth", text);
        let mut s = Session::open(&path).unwrap();
        s.enable_smoothing();
        // Wait until the reader has queued all frames and #10.0 is applied.
        tick_until(&mut s, Duration::ZERO, |s| {
            s.world().entities().len() == 1 && s.status().lines_read >= 9
        });
        // One zero-dt tick ensures #11.0/#12.0 are pulled into lookahead once parsed.
        s.tick(Duration::ZERO);
        s.world_mut().clear_dirty();

        // Advance halfway between #10.0 and #11.0: authoritative world stays at 1000,
        // while display_kinematics smoothly reaches 1100 and heading 0/360.
        s.tick(Duration::from_millis(500));
        s.world_mut().clear_dirty();
        assert_eq!(s.world().entities().kinematics()[0].pos[0], 1000.0);
        let dk = s.world().display_kinematics()[0];
        assert!((dk.pos[0] - 1100.0).abs() < 1e-2, "got {:?}", dk.pos);
        let hdg_err = ((dk.heading - 0.0).rem_euclid(360.0)).min(360.0 - (dk.heading - 0.0).rem_euclid(360.0));
        assert!(hdg_err < 1e-2, "heading={}", dk.heading);
        assert!((s.world().display_time() - 10.5).abs() < 1e-6);

        // Advance to t=11.5 (between #11.0 and #12.0): display reaches 1300, heading 20.
        s.tick(Duration::from_secs(1));
        s.world_mut().clear_dirty();
        let dk2 = s.world().display_kinematics()[0];
        assert!((dk2.pos[0] - 1300.0).abs() < 1e-2, "got {:?}", dk2.pos);
        assert!((dk2.heading - 20.0).abs() < 1e-2, "heading={}", dk2.heading);

        // Seek back to 10.0 once indexed: display snaps cleanly to exact seek state.
        tick_until(&mut s, Duration::ZERO, |s| s.is_indexed());
        assert!(s.seek(10.0));
        assert_eq!(s.world().display_kinematics()[0].pos[0], 1000.0);

        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_file_is_an_error() {
        assert!(Session::open("definitely/not/here.acmi").is_err());
    }
}
