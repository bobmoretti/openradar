//! The TUI thread: terminal setup, input, and drawing from the latest [`View`].

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use orng_acmi::ObjectId;
use orng_world::{Kind, Playback};
use ratatui::{
    Frame,
    crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind},
    layout::{Constraint, Layout},
    style::{Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Cell, Paragraph, Row as TableRow, Table, TableState, Wrap},
};
use rtrb::Producer;
use triple_buffer::Output;

use crate::{Command, View};

pub(crate) fn run(
    mut commands: Producer<Command>,
    mut views: Output<View>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    let mut app = App::default();
    let result = (|| loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if views.update() {
            app.refresh(views.output_buffer());
        }
        let view = views.output_buffer();
        terminal.draw(|frame| draw(frame, &mut app, view))?;
        if event::poll(Duration::from_millis(50))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && let Some(command) = app.handle_key(key, view)
        {
            // Drop input when the command queue is full rather than blocking the TUI.
            let _ = commands.push(command);
            if command == Command::Quit {
                return Ok(());
            }
        }
    })();
    ratatui::restore();
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SortKey {
    #[default]
    Id,
    Kind,
    Name,
    Coalition,
    Altitude,
    Speed,
    Heading,
}

impl SortKey {
    const ALL: [SortKey; 7] = [
        SortKey::Id,
        SortKey::Kind,
        SortKey::Name,
        SortKey::Coalition,
        SortKey::Altitude,
        SortKey::Speed,
        SortKey::Heading,
    ];

    fn next(self) -> SortKey {
        let i = Self::ALL.iter().position(|&k| k == self).unwrap();
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Filter {
    #[default]
    All,
    Aircraft,
    Weapons,
    Ground,
    Sea,
    Other,
}

impl Filter {
    const ALL: [Filter; 6] = [
        Filter::All,
        Filter::Aircraft,
        Filter::Weapons,
        Filter::Ground,
        Filter::Sea,
        Filter::Other,
    ];

    fn next(self) -> Filter {
        let i = Self::ALL.iter().position(|&f| f == self).unwrap();
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn matches(self, kind: Kind) -> bool {
        let aircraft = Kind::FIXED_WING | Kind::ROTORCRAFT;
        let weapons = Kind::WEAPON | Kind::MISSILE | Kind::ROCKET | Kind::BOMB | Kind::PROJECTILE;
        let ground = Kind::GROUND | Kind::VEHICLE | Kind::HUMAN;
        let sea = Kind::SEA | Kind::WATERCRAFT;
        match self {
            Filter::All => true,
            Filter::Aircraft => kind.intersects(aircraft),
            Filter::Weapons => kind.intersects(weapons),
            Filter::Ground => kind.intersects(ground) && !kind.intersects(aircraft),
            Filter::Sea => kind.intersects(sea),
            Filter::Other => !kind.intersects(aircraft | weapons | ground | sea),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct App {
    pub(crate) sort: SortKey,
    pub(crate) descending: bool,
    pub(crate) filter: Filter,
    pub(crate) selected: Option<ObjectId>,
    /// Indices into `View::rows`, filtered and sorted.
    pub(crate) order: Vec<usize>,
    table: TableState,
}

impl App {
    /// Recomputes the visible order and keeps the cursor on the selected object.
    pub(crate) fn refresh(&mut self, view: &View) {
        let rows = &view.rows;
        self.order.clear();
        self.order.extend((0..rows.len()).filter(|&i| self.filter.matches(rows[i].kind)));
        let key = self.sort;
        self.order.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            let ord = match key {
                SortKey::Id => a.id.cmp(&b.id),
                SortKey::Kind => a.kind.label().cmp(b.kind.label()),
                SortKey::Name => a.name.cmp(&b.name),
                SortKey::Coalition => a.coalition.cmp(&b.coalition),
                SortKey::Altitude => a.alt_ft.total_cmp(&b.alt_ft),
                SortKey::Speed => a.cas_kt.total_cmp(&b.cas_kt),
                SortKey::Heading => a.heading.total_cmp(&b.heading),
            };
            ord.then_with(|| a.id.cmp(&b.id))
        });
        if self.descending {
            self.order.reverse();
        }
        let cursor = self
            .selected
            .and_then(|id| self.order.iter().position(|&i| rows[i].id == id));
        self.table.select(cursor);
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent, view: &View) -> Option<Command> {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => Some(Command::Quit),
            KeyCode::Char(' ') => Some(Command::TogglePause),
            KeyCode::Char('+') | KeyCode::Char('=') => Some(Command::Faster),
            KeyCode::Char('-') | KeyCode::Char('_') => Some(Command::Slower),
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.refresh(view);
                None
            }
            KeyCode::Char('r') => {
                self.descending = !self.descending;
                self.refresh(view);
                None
            }
            KeyCode::Char('f') => {
                self.filter = self.filter.next();
                self.refresh(view);
                self.select_cursor(view)
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1, view),
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1, view),
            KeyCode::PageDown => self.move_cursor(20, view),
            KeyCode::PageUp => self.move_cursor(-20, view),
            KeyCode::Home => self.move_cursor(isize::MIN / 2, view),
            KeyCode::End => self.move_cursor(isize::MAX / 2, view),
            _ => None,
        }
    }

    fn move_cursor(&mut self, delta: isize, view: &View) -> Option<Command> {
        if self.order.is_empty() {
            return None;
        }
        let last = self.order.len() as isize - 1;
        let current = self.table.selected().map_or(-1, |c| c as isize);
        let next = if current < 0 && delta > 0 { 0 } else { (current + delta).clamp(0, last) };
        self.table.select(Some(next as usize));
        self.select_cursor(view)
    }

    /// Selects the object under the cursor and notifies the owner if the selection changed.
    fn select_cursor(&mut self, view: &View) -> Option<Command> {
        let id = self
            .table
            .selected()
            .and_then(|c| self.order.get(c))
            .map(|&i| view.rows[i].id);
        (id != self.selected).then(|| {
            self.selected = id;
            Command::Select(id)
        })
    }
}

pub(crate) fn draw(frame: &mut Frame, app: &mut App, view: &View) {
    let [status, body, bottom] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(6),
        Constraint::Length(8),
    ])
    .areas(frame.area());
    let [table_area, detail_area] =
        Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)]).areas(body);

    frame.render_widget(status_widget(view), status);
    draw_table(frame, app, view, table_area);
    frame.render_widget(detail_widget(view), detail_area);

    let [events, help] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(bottom);
    let event_lines: Vec<Line> = view.events.iter().map(|e| Line::raw(e.as_str())).collect();
    frame.render_widget(
        Paragraph::new(event_lines).block(Block::bordered().title(" recent events ")),
        events,
    );
    frame.render_widget(
        Line::from(vec![
            " space ".reversed(),
            " pause  ".into(),
            " +/- ".reversed(),
            " speed  ".into(),
            " ↑↓ ".reversed(),
            " select  ".into(),
            " s ".reversed(),
            format!(" sort: {:?}  ", app.sort).into(),
            " r ".reversed(),
            if app.descending { " descending  " } else { " ascending  " }.into(),
            " f ".reversed(),
            format!(" filter: {:?}  ", app.filter).into(),
            " q ".reversed(),
            " quit".into(),
        ]),
        help,
    );
}

fn status_widget(view: &View) -> Paragraph<'_> {
    let lines = match &view.status {
        None => vec![Line::raw("waiting for the session...")],
        Some(st) => {
            let state = match &st.playback {
                Playback::Starting => "◌ starting".into(),
                Playback::Playing => "▶ playing".green(),
                Playback::Paused => "⏸ paused".yellow(),
                Playback::Ended => "■ ended".cyan(),
                Playback::Failed(e) => format!("✖ failed: {e}").red(),
            };
            let t = st.sim_time.max(0.0);
            let s = &view.stats;
            vec![
                Line::from(vec![
                    state.bold(),
                    format!(
                        "   t = {:.1} s ({:02}:{:02}:{:02})   speed {}×   queue {}",
                        t,
                        (t / 3600.0) as u64,
                        (t / 60.0) as u64 % 60,
                        t as u64 % 60,
                        st.speed,
                        st.queued
                    )
                    .into(),
                ]),
                Line::raw(format!(
                    "objects {} (created {}, removed {})   updates {}   frames {}   events {}   strings {}",
                    view.objects, s.created, s.removes, s.updates, s.frames, s.events, view.strings
                )),
                Line::raw(format!(
                    "applied {:.0}/s   apply {} µs avg, {} µs max   dirty rows kin/vis/locks {}/{}/{} over {} ticks   lines {}   errors: parse {} field {}",
                    view.applied_per_sec,
                    view.apply_avg.as_micros(),
                    view.apply_max.as_micros(),
                    view.dirty[0],
                    view.dirty[1],
                    view.dirty[2],
                    view.ticks,
                    st.lines_read,
                    st.parse_errors,
                    s.malformed_fields
                )),
            ]
        }
    };
    let heading = match &view.title {
        Some(title) => format!(" {title} "),
        None => format!(" orng replay: {} ", view.path),
    };
    Paragraph::new(lines).block(Block::bordered().title(heading))
}

fn draw_table(frame: &mut Frame, app: &mut App, view: &View, area: ratatui::layout::Rect) {
    let arrow = if app.descending { " ▼" } else { " ▲" };
    let header_cell = |key: SortKey, title: &'static str| {
        let text = if app.sort == key { format!("{title}{arrow}") } else { title.to_owned() };
        Cell::from(text)
    };
    let header = TableRow::new([
        header_cell(SortKey::Id, "id"),
        header_cell(SortKey::Kind, "kind"),
        header_cell(SortKey::Name, "name"),
        header_cell(SortKey::Coalition, "coalition"),
        header_cell(SortKey::Altitude, "alt ft"),
        header_cell(SortKey::Speed, "CAS kt"),
        header_cell(SortKey::Heading, "hdg"),
    ])
    .style(Style::new().add_modifier(Modifier::BOLD));
    let rows = app.order.iter().filter_map(|&i| view.rows.get(i)).map(|r| {
        TableRow::new([
            Cell::from(r.id.to_string()),
            Cell::from(r.kind.label()),
            Cell::from(r.name.as_str()),
            Cell::from(r.coalition.as_str()),
            Cell::from(format!("{:>7.0}", r.alt_ft)),
            Cell::from(format!("{:>6.0}", r.cas_kt)),
            Cell::from(format!("{:>3.0}", r.heading)),
        ])
    });
    let widths = [
        Constraint::Length(17),
        Constraint::Length(12),
        Constraint::Min(12),
        Constraint::Length(12),
        Constraint::Length(8),
        Constraint::Length(7),
        Constraint::Length(5),
    ];
    let title = format!(" objects: {} shown of {} ", app.order.len(), view.rows.len());
    let table = Table::new(rows, widths)
        .header(header)
        .block(Block::bordered().title(title))
        .row_highlight_style(Style::new().reversed());
    frame.render_stateful_widget(table, area, &mut app.table);
}

fn detail_widget(view: &View) -> Paragraph<'_> {
    let lines: Vec<Line> = match &view.detail {
        None => vec![Line::raw("select an object with ↑/↓").italic()],
        Some(d) => d
            .fields
            .iter()
            .map(|(k, v)| Line::from(vec![Span::raw(format!("{k:>15} ")).bold(), Span::raw(v.as_str())]))
            .collect(),
    };
    Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(Block::bordered().title(" detail "))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use orng_world::Session;
    use ratatui::{
        Terminal,
        backend::TestBackend,
        crossterm::event::{KeyCode, KeyEvent},
    };

    use super::*;
    use crate::view;

    fn screen_text(terminal: &Terminal<TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn ended_session_view(name: &str) -> View {
        let path = std::env::temp_dir().join(format!("orng-inspector-{name}-{}.acmi", std::process::id()));
        std::fs::write(
            &path,
            "#0\n\
             a1,T=1|2|3048|0|0|0|100|200|90,Type=Air+FixedWing,CallSign=Viper11,Coalition=Blue,CAS=154.3,LockedTarget=b2\n\
             b2,T=1|2|0|0|0|0|300|400|0,Type=Ground+Vehicle,Name=SA-6,Coalition=Red\n\
             c3,T=1|2|0|0|0|0|0|0|0,Type=Weapon+Missile,Name=AIM-120\n\
             0,Event=Destroyed|c3|boom\n",
        )
        .unwrap();
        let mut session = Session::open(&path).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while session.status().playback != Playback::Ended {
            assert!(Instant::now() < deadline);
            session.tick(Duration::from_secs(1));
        }
        let mut v = View::default();
        let window = view::TickWindow::default();
        view::fill(&mut v, &session, Some(ObjectId(0xa1)), &window, Duration::from_secs(1));
        drop(session);
        std::fs::remove_file(path).unwrap();
        v
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    #[test]
    fn renders_status_table_detail_and_events() {
        let view = ended_session_view("render");
        let mut app = App {
            selected: Some(ObjectId(0xa1)),
            ..App::default()
        };
        app.refresh(&view);
        let mut terminal = Terminal::new(TestBackend::new(140, 36)).unwrap();
        terminal.draw(|f| draw(f, &mut app, &view)).unwrap();
        let text = screen_text(&terminal);
        for expected in [
            "■ ended", "objects 3", "Viper11", "SA-6", "AIM-120", "FixedWing", "Missile",
            "10000", "300", "b2 SA-6", "Destroyed c3 \"boom\"", "objects: 3 shown of 3",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn keys_sort_filter_and_select() {
        let view = ended_session_view("keys");
        let mut app = App::default();
        app.refresh(&view);
        let names = |app: &App| -> Vec<&str> { app.order.iter().map(|&i| view.rows[i].name.as_str()).collect() };
        assert_eq!(names(&app), ["Viper11", "SA-6", "AIM-120"], "by id");

        assert_eq!(app.handle_key(key(KeyCode::Down), &view), Some(Command::Select(Some(ObjectId(0xa1)))));
        assert_eq!(app.handle_key(key(KeyCode::Down), &view), Some(Command::Select(Some(ObjectId(0xb2)))));

        app.handle_key(key(KeyCode::Char('s')), &view); // kind
        app.handle_key(key(KeyCode::Char('s')), &view); // name
        assert_eq!(names(&app), ["AIM-120", "SA-6", "Viper11"]);
        app.handle_key(key(KeyCode::Char('r')), &view);
        assert_eq!(names(&app), ["Viper11", "SA-6", "AIM-120"]);

        // Filtering to aircraft drops the selected SA-6, so the selection moves with the cursor.
        let cmd = app.handle_key(key(KeyCode::Char('f')), &view);
        assert_eq!(names(&app), ["Viper11"]);
        assert_eq!(cmd, Some(Command::Select(None)));
        app.handle_key(key(KeyCode::Char('f')), &view);
        assert_eq!(names(&app), ["AIM-120"], "weapons");

        assert_eq!(app.handle_key(key(KeyCode::Char(' ')), &view), Some(Command::TogglePause));
        assert_eq!(app.handle_key(key(KeyCode::Char('+')), &view), Some(Command::Faster));
        assert_eq!(app.handle_key(key(KeyCode::Char('q')), &view), Some(Command::Quit));
    }
}
