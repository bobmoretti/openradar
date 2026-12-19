//! Terminal inspector for a playback [`Session`]: shows status, every object and the selected
//! object's details, and controls playback.
//!
//! The TUI runs on its own thread in the same process. It never touches the session: it sends
//! [`Command`]s through a wait-free queue and reads [`View`] snapshots that the session's owner
//! publishes through a wait-free triple buffer. The host calls [`Host::pump`] once per tick.

mod ui;
mod view;

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use orng_acmi::ObjectId;
use orng_world::{Session, TickStats};
use rtrb::{Consumer, RingBuffer};
use triple_buffer::{Input, TripleBuffer};

pub use view::{Detail, Row, View};

/// Requests from the TUI to the session's owner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    TogglePause,
    Faster,
    Slower,
    Select(Option<ObjectId>),
    Quit,
}

/// How often the owner publishes a fresh view.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(66);

/// The session owner's end of the inspector.
pub struct Host {
    commands: Consumer<Command>,
    views: Input<View>,
    thread: Option<JoinHandle<io::Result<()>>>,
    stop: Arc<AtomicBool>,
    selected: Option<ObjectId>,
    title: Option<String>,
    quit: bool,
    last_publish: Instant,
    ticks: view::TickWindow,
}

/// Starts the inspector on its own thread. The terminal is taken over until [`Host::finish`] (or
/// until the `Host` is dropped).
pub fn spawn() -> io::Result<Host> {
    let (command_tx, commands) = RingBuffer::new(256);
    let (views, view_rx) = TripleBuffer::new(&View::default()).split();
    let stop = Arc::new(AtomicBool::new(false));
    let ui_stop = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("inspector".into())
        .spawn(move || ui::run(command_tx, view_rx, ui_stop))?;
    Ok(Host {
        commands,
        views,
        thread: Some(thread),
        stop,
        selected: None,
        title: None,
        quit: false,
        last_publish: Instant::now() - PUBLISH_INTERVAL,
        ticks: view::TickWindow::default(),
    })
}

impl Host {
    /// Sets a custom border title for the top status box (e.g. TRTT server address & clients).
    /// When `None`, defaults to `"orng replay: <path>"`.
    pub fn set_title(&mut self, title: Option<String>) {
        self.title = title;
    }

    /// Applies pending commands to the session and publishes a view when one is due. Call once
    /// per tick, after [`Session::tick`] and before clearing dirty bits. Returns false once the
    /// inspector asked to quit or has exited.
    pub fn pump(&mut self, session: &mut Session, tick: TickStats) -> bool {
        while let Ok(command) = self.commands.pop() {
            match command {
                Command::TogglePause => session.toggle_paused(),
                Command::Faster => session.set_speed(session.speed() * 2.0),
                Command::Slower => session.set_speed(session.speed() / 2.0),
                Command::Select(id) => self.selected = id,
                Command::Quit => self.quit = true,
            }
        }
        self.ticks.record(tick, session.world().entities().dirty());
        if self.last_publish.elapsed() >= PUBLISH_INTERVAL {
            let window = self.last_publish.elapsed();
            let buf = self.views.input_buffer_mut();
            view::fill(buf, session, self.selected, &self.ticks, window);
            buf.title = self.title.clone();
            self.views.publish();
            self.ticks = view::TickWindow::default();
            self.last_publish = Instant::now();
        }
        !self.quit && !self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Closes the inspector and restores the terminal, returning the inspector's error if it
    /// failed.
    pub fn finish(mut self) -> io::Result<()> {
        self.stop_thread()
    }

    fn stop_thread(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        match self.thread.take().map(|t| t.join()) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err(io::Error::other("inspector thread panicked")),
            None => Ok(()),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.stop_thread();
    }
}
