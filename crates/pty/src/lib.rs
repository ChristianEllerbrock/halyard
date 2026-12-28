//! PTY sessions and terminal emulation for interactive agents.
//!
//! A [`TerminalSession`] runs a program in a pseudo-terminal, feeds its output through
//! alacritty's VT parser and exposes a renderable [`Snapshot`]. No GUI dependency: the app
//! crate draws snapshots; tests read [`TerminalSession::text`].

mod palette;
mod pty;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty;
use anyhow::{Context, Result};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub use palette::Rgb;

/// Terminal size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// What to run.
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PtyEvent {
    /// New output; redraw.
    Output,
    Title(String),
    /// The child exited, with its exit code if it had one.
    Exited(Option<i32>),
}

/// One run of styled cells (consecutive cells with identical style).
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Part of the selected text.
    pub selected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub size: Size,
    /// One entry per visible row.
    pub rows: Vec<Vec<Span>>,
    /// Cursor (row, col) in the viewport, if visible.
    pub cursor: Option<(usize, usize)>,
    pub background: Rgb,
    /// Lines scrolled back from the bottom (0 = following the output).
    pub display_offset: usize,
    /// Lines of scrollback history above the screen.
    pub history: usize,
    /// A full-screen program (less, vim, top) is using the alternate screen.
    pub alt_screen: bool,
    /// The program wants the mouse wheel as arrow keys while on the alternate screen.
    pub alternate_scroll: bool,
    /// Cursor keys must be sent in application mode (`ESC O A` instead of `ESC [ A`).
    pub app_cursor: bool,
    /// The program asked for mouse reports (clicks, drags or motion), so the wheel goes to it
    /// as mouse buttons 4/5 (Claude Code's full-screen interface scrolls this way).
    pub mouse_report: bool,
    /// Mouse reports use the SGR encoding (`ESC [ < b ; x ; y M`).
    pub sgr_mouse: bool,
}

/// How to move the view through the scrollback history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTo {
    /// Lines; positive goes back into history.
    Lines(i32),
    PageUp,
    PageDown,
    Bottom,
}

/// What a selection grows by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectBy {
    Cell,
    Word,
    Line,
}

/// A place on the visible screen: a cell, and which half of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenPos {
    pub row: usize,
    pub col: usize,
    pub right_half: bool,
}

struct Listener {
    events: Sender<PtyEvent>,
    last_output_ms: Arc<AtomicU64>,
    output_since_input: Arc<AtomicBool>,
    started: Instant,
    exit: Arc<Mutex<Option<Option<i32>>>>,
    writer: Arc<OnceLock<EventLoopSender>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup => {
                self.last_output_ms
                    .store(self.started.elapsed().as_millis() as u64, Ordering::Relaxed);
                self.output_since_input.store(true, Ordering::Release);
                let _ = self.events.send(PtyEvent::Output);
            }
            Event::Title(t) => {
                let _ = self.events.send(PtyEvent::Title(t));
            }
            Event::ChildExit(status) => {
                let code = status.code();
                *self.exit.lock().expect("exit lock") = Some(code);
                let _ = self.events.send(PtyEvent::Exited(code));
            }
            Event::PtyWrite(text) => {
                if let Some(w) = self.writer.get() {
                    let _ = w.send(Msg::Input(Cow::Owned(text.into_bytes())));
                }
            }
            _ => {}
        }
    }
}

pub struct TerminalSession {
    term: Arc<FairMutex<Term<Listener>>>,
    writer: EventLoopSender,
    events: Mutex<Receiver<PtyEvent>>,
    size: Mutex<Size>,
    started: Instant,
    last_output_ms: Arc<AtomicU64>,
    /// Set by output, cleared by input. No times are compared: a program can print before
    /// `spawn` returns, and input and output can fall into the same millisecond.
    output_since_input: Arc<AtomicBool>,
    exit: Arc<Mutex<Option<Option<i32>>>>,
    /// The selection as last set with the mouse. The terminal drops its own when the program
    /// clears selected lines, which must not end a drag.
    dragged: Mutex<Option<Selection>>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl TerminalSession {
    pub fn spawn(opts: &SpawnOptions, size: Size) -> Result<Self> {
        let mut env: HashMap<String, String> = opts.env.iter().cloned().collect();
        env.entry("TERM".into())
            .or_insert_with(|| "xterm-256color".into());
        env.entry("COLORTERM".into())
            .or_insert_with(|| "truecolor".into());
        let options = tty::Options {
            shell: Some(tty::Shell::new(opts.program.clone(), opts.args.clone())),
            working_directory: opts.cwd.clone(),
            drain_on_exit: true,
            env,
            #[cfg(target_os = "windows")]
            escape_args: true,
        };
        let window = window_size(size);
        let pty = tty::new(&options, window, NEXT_ID.fetch_add(1, Ordering::Relaxed))
            .with_context(|| format!("could not start '{}' in a terminal", opts.program))?;

        let (tx, rx) = channel();
        let started = Instant::now();
        let last_output_ms = Arc::new(AtomicU64::new(0));
        let output_since_input = Arc::new(AtomicBool::new(false));
        let exit = Arc::new(Mutex::new(None));
        let writer_cell = Arc::new(OnceLock::new());
        let listener = Listener {
            events: tx,
            last_output_ms: last_output_ms.clone(),
            output_since_input: output_since_input.clone(),
            started,
            exit: exit.clone(),
            writer: writer_cell.clone(),
        };
        let config = Config {
            scrolling_history: 10_000,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &size,
            ListenerProxy::wrap(&listener),
        )));
        let event_loop = EventLoop::new(term.clone(), listener, pty::Pty(pty), true, false)?;
        let writer = event_loop.channel();
        let _ = writer_cell.set(writer.clone());
        event_loop.spawn();

        Ok(Self {
            term,
            writer,
            events: Mutex::new(rx),
            size: Mutex::new(size),
            started,
            last_output_ms,
            output_since_input,
            exit,
            dragged: Mutex::new(None),
        })
    }

    /// Send raw bytes (keystrokes, pasted text) to the program.
    pub fn write(&self, bytes: impl Into<Vec<u8>>) {
        self.output_since_input.store(false, Ordering::Release);
        let _ = self.writer.send(Msg::Input(Cow::Owned(bytes.into())));
    }

    /// Send pasted text, marked as such if the program asked for that.
    pub fn paste(&self, text: &str) {
        let bracketed = self
            .term
            .lock()
            .mode()
            .contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE);
        self.write(paste_bytes(text, bracketed));
    }

    pub fn resize(&self, size: Size) {
        let mut current = self.size.lock().expect("size lock");
        if *current == size || size.cols == 0 || size.rows == 0 {
            return;
        }
        *current = size;
        self.term.lock().resize(size);
        let _ = self.writer.send(Msg::Resize(window_size(size)));
    }

    pub fn size(&self) -> Size {
        *self.size.lock().expect("size lock")
    }

    /// Events since the last call (non-blocking).
    pub fn drain_events(&self) -> Vec<PtyEvent> {
        self.events
            .lock()
            .expect("events lock")
            .try_iter()
            .collect()
    }

    /// `Some(code)` once the program exited.
    pub fn exit_status(&self) -> Option<Option<i32>> {
        *self.exit.lock().expect("exit lock")
    }

    /// Time since the program last produced output.
    pub fn idle_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_output_ms.load(Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last)
    }

    /// True if the program produced output after the most recent input.
    pub fn output_since_input(&self) -> bool {
        self.output_since_input.load(Ordering::Acquire)
    }

    /// The visible screen as plain text, trailing spaces trimmed per line.
    pub fn text(&self) -> String {
        self.snapshot()
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end()
            .to_string()
    }

    pub fn snapshot(&self) -> Snapshot {
        let term = self.term.lock();
        let content = term.renderable_content();
        let size = *self.size.lock().expect("size lock");
        let colors = content.colors;
        let offset = content.display_offset as i32;
        let selection = content.selection;
        let mut rows: Vec<Vec<Span>> = vec![Vec::new(); size.rows as usize];
        for indexed in content.display_iter {
            let row = (indexed.point.line.0 + offset) as usize;
            let Some(spans) = rows.get_mut(row) else {
                continue;
            };
            let cell = indexed.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut fg = palette::resolve(cell.fg, colors, true);
            let mut bg = palette::resolve(cell.bg, colors, false);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let italic = cell.flags.contains(Flags::ITALIC);
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES);
            let selected = selection.is_some_and(|range| {
                let mut second = indexed.point;
                second.column += 1;
                range.contains(indexed.point)
                    || (cell.flags.contains(Flags::WIDE_CHAR) && range.contains(second))
            });
            let ch = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            match spans.last_mut() {
                Some(s)
                    if s.fg == fg
                        && s.bg == bg
                        && s.bold == bold
                        && s.italic == italic
                        && s.underline == underline
                        && s.selected == selected =>
                {
                    s.text.push(ch)
                }
                _ => spans.push(Span {
                    text: ch.to_string(),
                    fg,
                    bg,
                    bold,
                    italic,
                    underline,
                    selected,
                }),
            }
        }
        let cursor_visible = content
            .mode
            .contains(alacritty_terminal::term::TermMode::SHOW_CURSOR);
        let cp = content.cursor.point;
        let cursor_row = cp.line.0 + offset;
        let cursor =
            (cursor_visible && cursor_row >= 0 && (cursor_row as usize) < size.rows as usize)
                .then_some((cursor_row as usize, cp.column.0));
        let mode = content.mode;
        Snapshot {
            size,
            rows,
            cursor,
            background: palette::resolve_named_bg(colors),
            display_offset: content.display_offset,
            history: {
                use alacritty_terminal::grid::Dimensions as _;
                term.history_size()
            },
            alt_screen: mode.contains(alacritty_terminal::term::TermMode::ALT_SCREEN),
            alternate_scroll: mode.contains(alacritty_terminal::term::TermMode::ALTERNATE_SCROLL),
            app_cursor: mode.contains(alacritty_terminal::term::TermMode::APP_CURSOR),
            mouse_report: mode.intersects(alacritty_terminal::term::TermMode::MOUSE_MODE),
            sgr_mouse: mode.contains(alacritty_terminal::term::TermMode::SGR_MOUSE),
        }
    }

    /// Move the view through the scrollback history (the program is not told).
    pub fn scroll(&self, to: ScrollTo) {
        use alacritty_terminal::grid::Scroll;
        let scroll = match to {
            ScrollTo::Lines(n) => Scroll::Delta(n),
            ScrollTo::PageUp => Scroll::PageUp,
            ScrollTo::PageDown => Scroll::PageDown,
            ScrollTo::Bottom => Scroll::Bottom,
        };
        self.term.lock().scroll_display(scroll);
    }

    /// Start a new selection. By cell, nothing is selected until it is extended.
    pub fn select(&self, by: SelectBy, at: ScreenPos) {
        let ty = match by {
            SelectBy::Cell => SelectionType::Simple,
            SelectBy::Word => SelectionType::Semantic,
            SelectBy::Line => SelectionType::Lines,
        };
        let mut term = self.term.lock();
        let (point, side) = grid_place(&term, at);
        let selection = Selection::new(ty, point, side);
        *self.dragged.lock().expect("selection lock") = Some(selection.clone());
        term.selection = Some(selection);
    }

    /// Extend the selection to `to`. Does nothing without one.
    pub fn select_to(&self, to: ScreenPos) {
        let mut term = self.term.lock();
        let mut dragged = self.dragged.lock().expect("selection lock");
        let Some(mut selection) = term.selection.take().or_else(|| dragged.take()) else {
            return;
        };
        let (point, side) = grid_place(&term, to);
        selection.update(point, side);
        *dragged = Some(selection.clone());
        term.selection = Some(selection);
    }

    pub fn clear_selection(&self) {
        let mut term = self.term.lock();
        *self.dragged.lock().expect("selection lock") = None;
        term.selection = None;
    }

    /// Whether any cell is selected, a blank one too (which `selected_text` leaves out).
    pub fn has_selection(&self) -> bool {
        let term = self.term.lock();
        term.selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// The selected text, `None` if nothing is selected. A line the terminal wrapped is one
    /// line, and the blanks programs fill up lines with are left out.
    pub fn selected_text(&self) -> Option<String> {
        let text = self.term.lock().selection_to_string()?;
        let lines: Vec<_> = text.lines().map(str::trim_end).collect();
        Some(lines.join("\n")).filter(|t| !t.is_empty())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.writer.send(Msg::Shutdown);
    }
}

/// In brackets, a program takes line breaks as text instead of running each line. The pasted
/// text must not be able to end the brackets itself, so it loses its escape characters.
/// Without brackets, a line break is what the Enter key sends.
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\n");
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", text.replace(['\x1b', '\x03'], "")).into_bytes()
    } else {
        text.replace('\n', "\r").into_bytes()
    }
}

/// The place in the grid, which counts lines from the top of the unscrolled screen.
fn grid_place(term: &Term<Listener>, at: ScreenPos) -> (Point, Side) {
    let row = at.row.min(term.screen_lines() - 1) as i32;
    let line = Line(row - term.grid().display_offset() as i32);
    let column = Column(at.col.min(term.columns() - 1));
    let side = if at.right_half {
        Side::Right
    } else {
        Side::Left
    };
    (Point::new(line, column), side)
}

fn window_size(size: Size) -> WindowSize {
    WindowSize {
        num_lines: size.rows,
        num_cols: size.cols,
        cell_width: 8,
        cell_height: 16,
    }
}

/// `Term` needs its own listener value; forward to the same channel.
struct ListenerProxy;
impl ListenerProxy {
    fn wrap(l: &Listener) -> Listener {
        Listener {
            events: l.events.clone(),
            last_output_ms: l.last_output_ms.clone(),
            output_since_input: l.output_since_input.clone(),
            started: l.started,
            exit: l.exit.clone(),
            writer: l.writer.clone(),
        }
    }
}

/// Decides when an interactive agent has finished its turn.
#[derive(Debug, Clone)]
pub struct CompletionDetector {
    /// Consider the turn done after this much silence following output.
    pub idle: Duration,
    /// Text that, when visible on screen, means the turn is done.
    pub sentinel: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Completion {
    Running,
    Exited(Option<i32>),
    Sentinel,
    Idle,
}

impl CompletionDetector {
    pub fn check(&self, s: &TerminalSession) -> Completion {
        if let Some(code) = s.exit_status() {
            return Completion::Exited(code);
        }
        if let Some(sentinel) = &self.sentinel
            && s.text().contains(sentinel.as_str())
        {
            return Completion::Sentinel;
        }
        if s.output_since_input() && s.idle_for() >= self.idle {
            return Completion::Idle;
        }
        Completion::Running
    }
}
