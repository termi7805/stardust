pub mod keys;
pub mod screen;

use std::{
    borrow::Cow,
    collections::HashMap,
    io,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{Config, Osc52, TermMode},
    tty::{self, Options, Pty},
    vte::ansi::Rgb,
};
use async_channel::Receiver;
use stardust_system::{family::Family, shell::Launch};
use stardust_texts::t;

use screen::{Screen, is_misleading};

const HISTORY: usize = 5000;
const REPLIES: u32 = 64;
const LEAST: (u16, u16) = (2, 10);
const MOST: (u16, u16) = (400, 600);
const HASTY: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub rows: u16,
    pub columns: u16,
    pub cell: (u16, u16),
}

impl Size {
    pub fn fitting(width: f32, height: f32, cell: (f32, f32)) -> Self {
        let fits = |whole: f32, one: f32, least: u16, most: u16| {
            ((whole / one).floor() as u16).clamp(least, most)
        };
        Self {
            rows: fits(height, cell.1, LEAST.0, MOST.0),
            columns: fits(width, cell.0, LEAST.1, MOST.1),
            cell: (cell.0.round() as u16, cell.1.round() as u16),
        }
    }

    fn window(self) -> WindowSize {
        let (cell_width, cell_height) = self.cell;
        WindowSize { num_lines: self.rows, num_cols: self.columns, cell_width, cell_height }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows.into()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

struct Shared {
    wake: async_channel::Sender<()>,
    input: OnceLock<EventLoopSender>,
    replies: AtomicU32,
    size: Mutex<Size>,
    ended: OnceLock<Option<i32>>,
}

impl Shared {
    fn reply(&self, text: String) {
        let allowed = self.replies.fetch_add(1, Ordering::Relaxed) < REPLIES;
        if let Some(input) = self.input.get().filter(|_| allowed) {
            let _ = input.send(Msg::Input(Cow::Owned(text.into_bytes())));
        }
    }

    fn size(&self) -> Size {
        *self.size.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone)]
struct Ears(Arc<Shared>);

impl EventListener for Ears {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => return self.0.reply(text),
            Event::TextAreaSizeRequest(answer) => {
                return self.0.reply(answer(self.0.size().window()));
            }
            Event::ColorRequest(index, answer) => {
                let [r, g, b] = screen::known(index);
                return self.0.reply(answer(Rgb { r, g, b }));
            }
            Event::ChildExit(status) => drop(self.0.ended.set(status.code())),
            Event::Exit => drop(self.0.ended.set(None)),
            Event::Wakeup => {}
            Event::ClipboardStore(..)
            | Event::ClipboardLoad(..)
            | Event::Title(_)
            | Event::ResetTitle
            | Event::Bell
            | Event::MouseCursorDirty
            | Event::CursorBlinkingChange => return,
        }
        let _ = self.0.wake.try_send(());
    }
}

static ENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(vec![]);

pub fn wait() {
    let left = || {
        let ending = ENDING.lock().unwrap_or_else(PoisonError::into_inner);
        ending.iter().any(|ending| !ending.is_finished())
    };
    while left() {
        thread::sleep(Duration::from_millis(5));
    }
}

pub struct Shell {
    term: Arc<FairMutex<Term<Ears>>>,
    shared: Arc<Shared>,
    family: Family,
    apart: Option<String>,
    started: Instant,
    work: Option<Work>,
}

type Work = JoinHandle<(EventLoop<Pty, Ears>, alacritty_terminal::event_loop::State)>;

fn pid(pty: &Pty) -> io::Result<u32> {
    #[cfg(unix)]
    return Ok(pty.child().id());
    #[cfg(windows)]
    return pty.child_watcher().pid().map(|pid| pid.get()).ok_or(io::ErrorKind::NotFound.into());
}

fn options(folder: &Path, program: Option<(String, Vec<String>)>) -> Options {
    let variables = [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "stardust"),
        ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
    ];
    Options {
        shell: program.map(|(program, args)| tty::Shell::new(program, args)),
        working_directory: Some(folder.into()),
        drain_on_exit: true,
        env: HashMap::from(variables.map(|(name, value)| (name.into(), value.into()))),
        #[cfg(windows)]
        escape_args: true,
    }
}

impl Shell {
    pub fn start(launch: Launch, size: Size) -> io::Result<(Self, Receiver<()>)> {
        let Launch { folder, shell: program, apart } = launch;
        if !folder.is_dir() {
            return Err(io::Error::other(t!(terminal.no_folder)));
        }
        let (wake, woken) = async_channel::bounded(1);
        let shared = Arc::new(Shared {
            wake,
            input: OnceLock::new(),
            replies: AtomicU32::new(0),
            size: Mutex::new(size),
            ended: OnceLock::new(),
        });
        let config =
            Config { scrolling_history: HISTORY, osc52: Osc52::Disabled, ..Config::default() };
        let ears = Ears(shared.clone());
        let term = Arc::new(FairMutex::new(Term::new(config, &size, ears.clone())));
        let pty = tty::new(&options(&folder, program), size.window(), 0)?;
        let family = Family::of(pid(&pty)?);
        let work = EventLoop::new(term.clone(), ears, pty, true, false)?;
        let _ = shared.input.set(work.channel());
        let work = Some(work.spawn());
        Ok((Self { term, shared, family, apart, started: Instant::now(), work }, woken))
    }

    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if let Some(input) = self.shared.input.get().filter(|_| !bytes.is_empty()) {
            let _ = input.send(Msg::Input(bytes));
        }
    }

    pub fn typed(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Bottom);
        term.selection = None;
        drop(term);
        self.write(bytes);
    }

    pub fn refreshed(&self) {
        self.shared.replies.store(0, Ordering::Relaxed);
    }

    pub fn ended(&self) -> Option<Option<i32>> {
        self.shared.ended.get().copied()
    }

    pub fn hasty(&self) -> bool {
        self.started.elapsed() < HASTY
    }

    pub fn running(&self) -> Vec<String> {
        match (&self.apart, self.ended()) {
            (_, Some(_)) => vec![],
            (Some(system), None) => vec![system.clone()],
            (None, None) => self.family.running(),
        }
    }

    pub fn resize(&self, size: Size) {
        let mut now = self.shared.size.lock().unwrap_or_else(PoisonError::into_inner);
        if *now == size {
            return;
        }
        *now = size;
        drop(now);
        self.term.lock().resize(size);
        if let Some(input) = self.shared.input.get().filter(|_| self.ended().is_none()) {
            let _ = input.send(Msg::Resize(size.window()));
        }
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    pub fn screen(&self) -> Screen {
        Screen::read(&self.term.lock())
    }

    pub fn scroll(&self, scroll: Scroll) {
        self.term.lock().scroll_display(scroll);
    }

    pub fn press(&self, row: usize, column: usize, right: bool, clicks: usize, extend: bool) {
        let mut term = self.term.lock();
        let (point, side) = spot(&term, row, column, right);
        let kind = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        match term.selection.as_mut().filter(|_| extend) {
            Some(selection) => selection.update(point, side),
            None => term.selection = Some(Selection::new(kind, point, side)),
        }
    }

    pub fn stretch(&self, row: usize, column: usize, right: bool) {
        let mut term = self.term.lock();
        let (point, side) = spot(&term, row, column, right);
        if let Some(selection) = &mut term.selection {
            selection.update(point, side);
        }
    }

    pub fn select_all(&self) {
        let mut term = self.term.lock();
        let first = Point::new(term.topmost_line(), Column(0));
        let last = Point::new(term.bottommost_line(), term.last_column());
        let mut all = Selection::new(SelectionType::Simple, first, Side::Left);
        all.update(last, Side::Right);
        term.selection = Some(all);
    }

    pub fn selected(&self) -> Option<String> {
        let text = self.term.lock().selection_to_string()?;
        let text: String = text.chars().filter(|c| !is_misleading(*c)).collect();
        Some(text).filter(|text| !text.is_empty())
    }

    pub fn end(&mut self) {
        let Some(work) = self.work.take() else { return };
        let (family, shared) = (self.family.clone(), self.shared.clone());
        let end = move || {
            family.end();
            if let Some(input) = shared.input.get() {
                let _ = input.send(Msg::Shutdown);
            }
            drop(work.join());
        };
        let mut ending = ENDING.lock().unwrap_or_else(PoisonError::into_inner);
        ending.retain(|ending| !ending.is_finished());
        ending.push(thread::spawn(end));
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.end();
    }
}

fn spot(term: &Term<Ears>, row: usize, column: usize, right: bool) -> (Point, Side) {
    let row = row.min(term.screen_lines() - 1) as i32;
    let line = Line(row - term.grid().display_offset() as i32);
    let side = if right { Side::Right } else { Side::Left };
    (Point::new(line, Column(column).min(term.last_column())), side)
}

#[cfg(all(test, unix))]
mod tests;
