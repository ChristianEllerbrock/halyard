//! A terminal panel: draws an `orch_pty::TerminalSession` and forwards keyboard input.

use crate::nudge::PromptBox;
use crate::state::{AppModel, ModelEvent};
use crate::zoom::{self, zpx};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dock::Panel;
use gpui_kit::component::h_flex;
use gpui_kit::gpui::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, SharedString,
    Styled as _, Window, canvas, div, font, prelude::FluentBuilder as _, px, rgb,
};
use gpui_kit::gpui::{ElementInputHandler, EntityInputHandler, UTF16Selection};
use orch_core::model::ProjectId;
use orch_core::model::Scope;
use orch_mcp::prompt::Prompt;
use orch_pty::{
    PtyEvent, ScreenPos, ScrollTo, SelectBy, Size, Snapshot, SpawnOptions, TerminalSession,
};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// Key context of a focused terminal. Bindings here outrank the app's global
/// ones (Tab moves focus, Ctrl-C copies on Linux/Windows), so these keys reach
/// the program in the terminal, as in Zed.
const CONTEXT: &str = "Terminal";

gpui_kit::gpui::actions!(
    terminal,
    [
        SendTab,
        SendBackTab,
        SendInterrupt,
        CopySelection,
        PasteText
    ]
);

pub fn init(cx: &mut App) {
    use gpui_kit::gpui::KeyBinding;
    cx.bind_keys([
        KeyBinding::new("tab", SendTab, Some(CONTEXT)),
        KeyBinding::new("shift-tab", SendBackTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-c", SendInterrupt, Some(CONTEXT)),
        // Ctrl-C belongs to the program, so Copy and Paste take Shift where there is no Cmd key.
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", CopySelection, Some(CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-v", PasteText, Some(CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-c", CopySelection, Some(CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-v", PasteText, Some(CONTEXT)),
    ]);
}

const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 18.;
const PADDING: f32 = 6.;

// The same at the current zoom.
fn font_size() -> f32 {
    FONT_SIZE * zoom::factor()
}

/// Whole pixels, so that no gaps show between colored lines.
fn line_height() -> f32 {
    (LINE_HEIGHT * zoom::factor()).round()
}

fn padding() -> f32 {
    PADDING * zoom::factor()
}

/// A program in a terminal, or why it did not start.
struct Program {
    session: Option<Arc<TerminalSession>>,
    error: Option<String>,
    exited: Option<Option<i32>>,
}

impl Program {
    fn start(opts: &SpawnOptions) -> Self {
        let size = Size {
            cols: 100,
            rows: 24,
        };
        let (session, error) = match TerminalSession::spawn(opts, size) {
            Ok(s) => (Some(Arc::new(s)), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        Self {
            session,
            error,
            exited: None,
        }
    }

    /// The user's login shell in the project's folder; without one, where Halyard was started.
    fn shell(project: Option<ProjectId>, cx: &App) -> Self {
        let root = project.and_then(|p| AppModel::global(cx).read(cx).project_root(p));
        Self::start(&SpawnOptions {
            program: std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()),
            args: vec!["-l".into()],
            cwd: root
                .filter(|r| r.is_dir())
                .or_else(crate::workspace::shell_cwd),
            env: vec![],
        })
    }

    /// Take in what happened since the last call. Whether there is something new to draw.
    fn update(&mut self) -> bool {
        let mut dirty = false;
        for ev in self.session.iter().flat_map(|s| s.drain_events()) {
            if let PtyEvent::Exited(code) = ev {
                self.exited = Some(code);
            }
            dirty = true;
        }
        dirty
    }
}

pub struct TerminalPanel {
    title: SharedString,
    program: Program,
    /// Whose orchestrator runs here; `None` in any other terminal.
    orchestrator: Option<Scope>,
    /// The orchestrator's prompt, which is to know what is typed into it.
    prompt: Option<Arc<Prompt>>,
    /// The Shell tab only: the project whose shell is shown, and the shells of the other
    /// projects, which keep running.
    project: Option<ProjectId>,
    hidden: HashMap<Option<ProjectId>, Program>,
    focus_handle: FocusHandle,
    /// Measured at the zoom (in percent) next to it.
    cell_width: Option<(Pixels, u32)>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Text an input method is composing (dead key, IME), not yet sent.
    marked_text: Option<String>,
    /// Wheel movement not yet worth a whole line.
    scroll_rest: f32,
    /// Where the pointer is while text is being selected with the mouse.
    selecting: Option<Point<Pixels>>,
    /// A press that may still be a click for a program that asked for the mouse. Nothing is
    /// selected while it may, and the program hears of it on release.
    press: Option<Press>,
    /// Whether the tab shows a close button (the shared shell's does not).
    closable: bool,
}

/// Where the left button went down, in the session it went down in.
struct Press {
    session: Weak<TerminalSession>,
    /// 0-based column and row.
    cell: (u16, u16),
}

impl TerminalPanel {
    /// The terminal of `scope`'s orchestrator.
    pub fn orchestrator(
        scope: Scope,
        title: impl Into<SharedString>,
        opts: SpawnOptions,
        prompt: Option<Arc<Prompt>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::with(title.into(), Program::start(&opts), cx);
        this.orchestrator = Some(scope);
        this.prompt = prompt;
        this
    }

    fn with(title: SharedString, program: Program, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            title,
            program,
            orchestrator: None,
            prompt: None,
            project: None,
            hidden: HashMap::new(),
            focus_handle: cx.focus_handle(),
            cell_width: None,
            last_bounds: None,
            marked_text: None,
            scroll_rest: 0.,
            selecting: None,
            press: None,
            closable: true,
        };
        this.start_polling(cx);
        this
    }

    /// The Shell tab: a login shell for every project, each in the project's folder. It shows
    /// the one of the selected project and starts it when it is first needed.
    pub fn shell(title: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let project = model.read(cx).selected_project();
        let mut this = Self::with(title.into(), Program::shell(project, cx), cx);
        this.closable = false;
        this.project = project;
        cx.subscribe(&model, |this, model, ev: &ModelEvent, cx| {
            if let ModelEvent::ProjectRemoved(p) = ev {
                this.hidden.remove(&Some(*p));
            }
            this.show_project(model.read(cx).selected_project(), cx);
        })
        .detach();
        this
    }

    fn show_project(&mut self, project: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        let next = self
            .hidden
            .remove(&project)
            .filter(|p| p.session.is_some() && p.exited.is_none())
            .unwrap_or_else(|| Program::shell(project, cx));
        let last = std::mem::replace(&mut self.program, next);
        let left = std::mem::replace(&mut self.project, project);
        // The shell of a project that was removed ends here.
        if left.is_none_or(|p| AppModel::global(cx).read(cx).project_root(p).is_some()) {
            self.hidden.insert(left, last);
        }
        // Fit the other shell to the panel, too.
        self.last_bounds = None;
        self.marked_text = None;
        self.scroll_rest = 0.;
        self.selecting = None;
        self.press = None;
        cx.notify();
    }

    /// The Shell tab (not an orchestrator terminal): the one a restored layout restarts.
    pub fn is_shell(&self) -> bool {
        !self.closable
    }

    pub fn focus_handle_clone(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    #[allow(dead_code)]
    pub fn session(&self) -> Option<&Arc<TerminalSession>> {
        self.program.session.as_ref()
    }

    /// Redraw on new output (~60 fps at most).
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for tick in 0u64.. {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if this.program.update() {
                        cx.notify();
                    }
                    if tick % 3 == 0 {
                        this.scroll_selecting(cx);
                    }
                    for program in this.hidden.values_mut() {
                        program.update();
                    }
                    this.is_shell() || this.program.session.is_some()
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn mono_font(cx: &App) -> Font {
        font(cx.theme().mono_font_family.clone())
    }

    fn cell_width(&mut self, window: &mut Window, cx: &App) -> Pixels {
        let zoom = zoom::percent();
        if let Some((w, at)) = self.cell_width
            && at == zoom
        {
            return w;
        }
        // Other rows and columns fit into the same bounds now.
        self.last_bounds = None;
        let ts = window.text_system();
        let id = ts.resolve_font(&Self::mono_font(cx));
        let w = ts
            .advance(id, px(font_size()), 'm')
            .map(|s| s.width)
            .unwrap_or(px(font_size() * 0.6));
        self.cell_width = Some((w, zoom));
        w
    }

    /// Resize the PTY to fit `bounds`.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell_width: Pixels) {
        if self.last_bounds == Some(bounds) {
            return;
        }
        self.last_bounds = Some(bounds);
        let Some(s) = &self.program.session else {
            return;
        };
        let w = f32::from(bounds.size.width) - 2. * padding();
        let h = f32::from(bounds.size.height) - 2. * padding();
        let cols = (w / f32::from(cell_width)).floor().max(10.) as u16;
        let rows = (h / line_height()).floor().max(3.) as u16;
        s.resize(Size { cols, rows });
    }

    fn send(&mut self, bytes: &[u8]) {
        if let Some(s) = &self.program.session {
            s.clear_selection();
        }
        self.type_bytes(bytes);
    }

    /// Send input to the program: keys and text of the user's, or of a button that types for
    /// them. All of it goes through here (a paste through `paste`), so that an orchestrator's
    /// prompt with unsent text is known. Mouse reports do not count: they write nothing.
    pub fn type_bytes(&self, bytes: &[u8]) {
        if let Some(s) = &self.program.session {
            self.note_typed(s, bytes);
            s.write(bytes.to_vec());
        }
    }

    fn note_typed(&self, session: &TerminalSession, bytes: &[u8]) {
        if let Some(prompt) = &self.prompt {
            prompt.typed(bytes, PromptBox::find(&session.snapshot()).is_some());
        }
    }

    /// The prompt an orchestrator's screen shows; `None` also while an input method composes
    /// text for it.
    pub fn prompt_box(&self) -> Option<PromptBox> {
        let session = self.program.session.as_ref()?;
        PromptBox::find(&session.snapshot()).filter(|_| self.marked_text.is_none())
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.program.session else {
            return;
        };
        let k = &ev.keystroke;
        // Shift-PageUp/PageDown page through the scrollback, as in most terminals.
        if k.modifiers.shift && !k.modifiers.control && !k.modifiers.platform {
            let page = match k.key.as_str() {
                "pageup" => Some(ScrollTo::PageUp),
                "pagedown" => Some(ScrollTo::PageDown),
                _ => None,
            };
            if let Some(page) = page {
                s.scroll(page);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        let app_cursor = s.snapshot().app_cursor;
        if let Some(bytes) = key_to_bytes(ev, app_cursor) {
            s.clear_selection();
            s.scroll(ScrollTo::Bottom);
            self.type_bytes(&bytes);
            cx.stop_propagation();
        }
    }

    /// The wheel goes to a program that asked for mouse reports as wheel buttons; otherwise
    /// it scrolls the history, and on the alternate screen (less, vim) it is sent to the
    /// program as arrow keys if it asked for that, as terminals do.
    fn on_scroll(
        &mut self,
        ev: &gpui_kit::gpui::ScrollEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &self.program.session else {
            return;
        };
        let dy = f32::from(ev.delta.pixel_delta(px(line_height())).y) + self.scroll_rest;
        let lines = (dy / line_height()).trunc();
        self.scroll_rest = dy - lines * line_height();
        if lines == 0. {
            return;
        }
        let lines = lines as i32;
        let snap = s.snapshot();
        if snap.mouse_report {
            // The cell under the pointer, 1-based, as mouse reports count.
            let at = self.screen_pos(ev.position, snap.size);
            let (col, row) = (at.col as u16 + 1, at.row as u16 + 1);
            let report = wheel_report(lines > 0, col, row, snap.sgr_mouse);
            // The program draws other text in the same place.
            s.clear_selection();
            s.write(report.repeat(lines.unsigned_abs() as usize));
        } else if snap.alt_screen {
            if snap.alternate_scroll {
                s.clear_selection();
                let key: &[u8] = match (lines > 0, snap.app_cursor) {
                    (true, true) => b"\x1bOA",
                    (true, false) => b"\x1b[A",
                    (false, true) => b"\x1bOB",
                    (false, false) => b"\x1b[B",
                };
                self.type_bytes(&key.repeat(lines.unsigned_abs() as usize));
            }
        } else {
            s.scroll(ScrollTo::Lines(lines));
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// `position` from the top left cell, and the width of a cell.
    fn in_grid(&self, position: Point<Pixels>) -> (f32, f32, f32) {
        let origin = self.last_bounds.map(|b| b.origin).unwrap_or_default();
        (
            f32::from(position.x - origin.x) - padding(),
            f32::from(position.y - origin.y) - padding(),
            f32::from(self.cell_width.map_or(px(8.), |(w, _)| w)),
        )
    }

    /// The cell of the screen at `position`; the nearest one if it is outside.
    fn screen_pos(&self, position: Point<Pixels>, size: Size) -> ScreenPos {
        let (x, y, cell_width) = self.in_grid(position);
        screen_pos(x, y, cell_width, line_height(), size)
    }

    /// The cell under `position`, if there is one.
    fn grid_cell(&self, position: Point<Pixels>, size: Size) -> Option<(u16, u16)> {
        let (x, y, cell_width) = self.in_grid(position);
        grid_cell(x, y, cell_width, line_height(), size)
    }

    /// A drag selects text, a double click a word, a triple click a line, and Shift extends
    /// the selection. None of these reach the program, so they work in all of them, also in
    /// those that ask for the mouse (Claude Code's full-screen interface). Such a program
    /// hears of a plain click on release (`on_mouse_up`), as only then is it known that it
    /// was no drag. For it, a drag starts when the pointer leaves the cell, so that a hand
    /// that shakes does not select a character instead of clicking.
    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.press = None;
        let Some(s) = &self.program.session else {
            return;
        };
        let snap = s.snapshot();
        if may_be_click(ev.click_count, ev.modifiers, &snap) {
            self.press = self.grid_cell(ev.position, snap.size).map(|cell| Press {
                session: Arc::downgrade(s),
                cell,
            });
        }
        let at = self.screen_pos(ev.position, s.size());
        if ev.modifiers.shift {
            s.select_to(at);
        } else {
            s.select(
                match ev.click_count {
                    0 | 1 => SelectBy::Cell,
                    2 => SelectBy::Word,
                    _ => SelectBy::Line,
                },
                at,
            );
        }
        self.selecting = Some(ev.position);
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.selecting.is_none() {
            return;
        }
        if !ev.dragging() {
            // Released where we were not told.
            self.selecting = None;
            self.press = None;
            return;
        }
        self.selecting = Some(ev.position);
        if let (Some(press), Some(s)) = (&self.press, &self.program.session) {
            if self.grid_cell(ev.position, s.size()) == Some(press.cell) {
                return;
            }
            // It is a drag from here on, also if the pointer comes back. The selection
            // starts where the button went down.
            self.press = None;
        }
        self.select_to_pointer(cx);
    }

    /// Tell a program that asked for the mouse of a plain click.
    fn on_mouse_up(&mut self, ev: &MouseUpEvent) {
        self.selecting = None;
        let (Some(press), Some(s)) = (self.press.take(), &self.program.session) else {
            return;
        };
        // Not to another program than the one that was clicked, nor to one that is gone.
        if !std::ptr::eq(press.session.as_ptr(), Arc::as_ptr(s))
            || self.program.exited.is_some()
            || s.exit_status().is_some()
            || ev.modifiers.modified()
        {
            return;
        }
        let snap = s.snapshot();
        // The program may have stopped asking, or the view moved, since the press.
        if self.grid_cell(ev.position, snap.size) == Some(press.cell)
            && snap.mouse_report
            && snap.display_offset == 0
        {
            s.write(click_report(press.cell, snap.sgr_mouse));
        }
    }

    fn select_to_pointer(&mut self, cx: &mut Context<Self>) {
        if let (Some(position), Some(s)) = (self.selecting, &self.program.session) {
            s.select_to(self.screen_pos(position, s.size()));
            cx.notify();
        }
    }

    /// While selecting above or below the terminal, move the view there.
    fn scroll_selecting(&mut self, cx: &mut Context<Self>) {
        let (Some(position), Some(bounds)) = (self.selecting, self.last_bounds) else {
            return;
        };
        let lines = if position.y < bounds.top() {
            1
        } else if position.y > bounds.bottom() {
            -1
        } else {
            return;
        };
        if let Some(s) = &self.program.session {
            s.scroll(ScrollTo::Lines(lines));
        }
        self.select_to_pointer(cx);
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if let (Some(text), Some(s)) = (text.filter(|t| !t.is_empty()), &self.program.session) {
            s.clear_selection();
            s.scroll(ScrollTo::Bottom);
            self.note_typed(s, b"paste");
            s.paste(&text);
            cx.notify();
        }
    }

    /// A right click copies the selected text and removes the selection, which shows that it
    /// did. It never reaches the program. It ends a drag under way, so that the release of
    /// the left button neither selects nor clicks.
    fn on_right_mouse_down(&mut self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = None;
        self.press = None;
        self.copy(TerminalSession::take_selected_text, cx);
    }

    /// Put the text `selected` gets from the session on the clipboard, if there is any.
    fn copy(&mut self, selected: fn(&TerminalSession) -> Option<String>, cx: &mut Context<Self>) {
        let session = self.program.session.as_deref();
        if let Some(text) = session.and_then(selected) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.notify();
        }
    }
}

/// The cell at (`x`, `y`) from the top left one; the nearest one if there is none.
fn screen_pos(x: f32, y: f32, cell_width: f32, line_height: f32, size: Size) -> ScreenPos {
    let last_col = size.cols.saturating_sub(1) as usize;
    let col = (x / cell_width).max(0.);
    ScreenPos {
        row: ((y / line_height).max(0.) as usize).min(size.rows.saturating_sub(1) as usize),
        col: (col as usize).min(last_col),
        right_half: col as usize > last_col || col.fract() >= 0.5,
    }
}

/// The cell at (`x`, `y`) from the top left one as 0-based column and row; `None` outside
/// the grid.
fn grid_cell(x: f32, y: f32, cell_width: f32, line_height: f32, size: Size) -> Option<(u16, u16)> {
    if x < 0. || y < 0. {
        return None;
    }
    let (col, row) = ((x / cell_width) as u16, (y / line_height) as u16);
    (col < size.cols && row < size.rows).then_some((col, row))
}

/// Whether a press of the left button may turn out to be a click for the program: it asked
/// for the mouse and its screen is in view, the press is not the second or third of a double
/// or triple click, and there is no Shift or other modifier.
fn may_be_click(click_count: usize, modifiers: Modifiers, snap: &Snapshot) -> bool {
    snap.mouse_report && snap.display_offset == 0 && click_count <= 1 && !modifiers.modified()
}

/// Bytes for keys that are not text: named keys, Ctrl and Meta combinations.
/// Text (letters, digits, symbols, Option-composed and IME/dead-key input)
/// returns `None` and reaches the terminal through its input handler instead,
/// as macOS's text system delivers it, like Zed's terminal does.
pub fn key_to_bytes(ev: &KeyDownEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let k = &ev.keystroke;
    let m = &k.modifiers;
    if m.platform {
        return None; // cmd-shortcuts belong to the app
    }
    // Programs that switch cursor keys to application mode (vim, less) expect SS3.
    let arrow = |csi: &'static [u8], ss3: &'static [u8]| Some(if app_cursor { ss3 } else { csi });
    let named: Option<&[u8]> = match k.key.as_str() {
        "enter" => Some(b"\r"),
        "backspace" => Some(b"\x7f"),
        "tab" if m.shift => Some(b"\x1b[Z"),
        "tab" => Some(b"\t"),
        "escape" => Some(b"\x1b"),
        "up" => arrow(b"\x1b[A", b"\x1bOA"),
        "down" => arrow(b"\x1b[B", b"\x1bOB"),
        "right" => arrow(b"\x1b[C", b"\x1bOC"),
        "left" => arrow(b"\x1b[D", b"\x1bOD"),
        "home" => arrow(b"\x1b[H", b"\x1bOH"),
        "end" => arrow(b"\x1b[F", b"\x1bOF"),
        "pageup" => Some(b"\x1b[5~"),
        "pagedown" => Some(b"\x1b[6~"),
        "delete" => Some(b"\x1b[3~"),
        _ => None,
    };
    if let Some(b) = named {
        return Some(b.to_vec());
    }
    if m.control {
        if k.key == "space" {
            return Some(vec![0]);
        }
        if k.key.len() == 1 {
            let c = k.key.as_bytes()[0].to_ascii_lowercase();
            if c.is_ascii_lowercase() {
                return Some(vec![c - b'a' + 1]);
            }
        }
    }
    // Option composes characters on many layouts (German: ⌥L = @, ⌥5 = [);
    // those come in as text. Option acts as Meta only when the layout
    // produced nothing different from the bare key.
    if m.alt && k.key_char.as_deref() == Some(k.key.as_str()) {
        let mut v = vec![0x1b];
        v.extend(k.key.as_bytes());
        return Some(v);
    }
    None
}

fn color(c: orch_pty::Rgb) -> gpui_kit::gpui::Rgba {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32)
}

/// Text input from the platform (typing, IME, dead keys, dictation) goes
/// straight to the PTY. The terminal has no editable buffer of its own, so
/// ranges are empty and only composition (marked text) is tracked.
impl EntityInputHandler for TerminalPanel {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .marked_text
            .as_ref()
            .map_or(0, |t| t.encode_utf16().count());
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_text
            .as_ref()
            .map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked_text = None;
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = None;
        if let Some(s) = &self.program.session
            && !text.is_empty()
        {
            s.clear_selection();
            s.scroll(ScrollTo::Bottom);
            self.type_bytes(text.as_bytes());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked_text = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where the IME candidate window goes: the cursor cell.
        let cell = self.cell_width.map_or(px(8.), |(w, _)| w);
        let (row, col) = self
            .program
            .session
            .as_ref()
            .and_then(|s| s.snapshot().cursor)
            .unwrap_or((0, 0));
        Some(Bounds::new(
            element_bounds.origin
                + gpui_kit::gpui::point(
                    px(padding()) + cell * col as f32,
                    px(padding() + line_height() * row as f32),
                ),
            gpui_kit::gpui::size(cell, px(line_height())),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui_kit::gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl gpui_kit::base::dock::Panel for TerminalPanel {
    fn closable(&self, _: &App) -> bool {
        self.closable
    }

    fn panel_name(&self) -> &'static str {
        "terminal"
    }

    fn dump(&self, _: &gpui_kit::gpui::App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::TerminalInfo {
                shell: self.is_shell(),
            },
        )
    }
}

impl Panel for TerminalPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }

    /// "Status" and "Wrap up" at the right end of the tab bar, while this tab is the active
    /// one.
    fn title_suffix(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // This runs inside an update of the panel, so only its own session is asked:
        // `AppModel::orchestrator_alive` reads the panel and would panic.
        let scope = running_orchestrator(self.orchestrator, self.program.session.as_deref())?;
        let button = |id: &'static str| Button::new(id).xsmall().outline().tab_stop(false);
        // Sent as events: the workspace reads this panel to type the request, which it can
        // only do once the click is done with it.
        let status = button("orchestrator-status")
            .label("Status")
            .tooltip("Ask the orchestrator what is running, what is done and what waits for you")
            .on_click(cx.listener(move |_, _, _, cx| {
                AppModel::global(cx).update(cx, |_, cx| cx.emit(ModelEvent::AskStatus(scope)));
            }));
        let wrap_up = button("wrap-up")
            .label("Wrap up")
            .tooltip(
                "Ask the orchestrator to update the docs and save a handoff note for the next \
                 session",
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                AppModel::global(cx).update(cx, |_, cx| cx.emit(ModelEvent::WrapUp(scope)));
            }));
        Some(h_flex().gap_1().child(status).child(wrap_up))
    }
}

/// The scope whose "Status" and "Wrap up" a terminal offers: an orchestrator's, while its
/// CLI runs.
fn running_orchestrator(
    orchestrator: Option<Scope>,
    session: Option<&TerminalSession>,
) -> Option<Scope> {
    orchestrator.filter(|_| session.is_some_and(|s| s.exit_status().is_none()))
}

impl EventEmitter<PanelEvent> for TerminalPanel {}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cell_width = self.cell_width(window, cx);
        let mono = Self::mono_font(cx);
        let snapshot = self.program.session.as_ref().map(|s| s.snapshot());
        // The terminal sits on the app's own background (as in Zed); cells that
        // use the program's default background are left unpainted.
        let bg = cx.theme().background;
        let selection_bg = cx.theme().selection;
        let default_bg = snapshot.as_ref().map(|s| s.background);
        let scrolled = snapshot
            .as_ref()
            .filter(|s| s.display_offset > 0)
            .map(|s| (s.display_offset, s.history));
        let focused = self.focus_handle.is_focused(window);
        let entity = cx.entity().downgrade();
        let (moved, released) = (entity.clone(), entity.clone());
        let input_entity = cx.entity();
        let focus = self.focus_handle.clone();

        let mut body = div().flex().flex_col();
        if let Some(snap) = &snapshot {
            for (row_ix, row) in snap.rows.iter().enumerate() {
                let mut line = div()
                    .flex()
                    .flex_row()
                    .h(px(line_height()))
                    .whitespace_nowrap();
                let mut col = 0usize;
                for span in row {
                    let len = span.text.chars().count();
                    let cursor_here = focused
                        && snap
                            .cursor
                            .is_some_and(|(r, c)| r == row_ix && c >= col && c < col + len);
                    if cursor_here {
                        // split around the cursor cell so it can be drawn inverted
                        let (r, c) = snap.cursor.expect("checked");
                        let _ = r;
                        let at = c - col;
                        let chars: Vec<char> = span.text.chars().collect();
                        let before: String = chars[..at].iter().collect();
                        let cur: String = chars[at..=at].iter().collect();
                        let after: String = chars[at + 1..].iter().collect();
                        line = line
                            .child(span_el(&before, span, false, default_bg, selection_bg))
                            .child(span_el(&cur, span, true, default_bg, selection_bg))
                            .child(span_el(&after, span, false, default_bg, selection_bg));
                    } else {
                        line =
                            line.child(span_el(&span.text, span, false, default_bg, selection_bg));
                    }
                    col += len;
                }
                body = body.child(line);
            }
        }

        div()
            .id("terminal")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &SendTab, _, _| this.send(b"\t")))
            .on_action(cx.listener(|this, _: &SendBackTab, _, _| this.send(b"\x1b[Z")))
            .on_action(cx.listener(|this, _: &SendInterrupt, _, _| this.send(&[3])))
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                this.copy(TerminalSession::selected_text, cx)
            }))
            .on_action(cx.listener(|this, _: &PasteText, _, cx| this.paste(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(bg)
            .p(px(padding()))
            .font(mono)
            .text_size(px(font_size()))
            .line_height(px(line_height()))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |this, _| this.fit(bounds, cell_width));
                    },
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input_entity.clone()),
                            cx,
                        );
                        // On the window, as a drag may leave the terminal.
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase.bubble() {
                                let _ = moved.update(cx, |this, cx| this.on_mouse_move(ev, cx));
                            }
                        });
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                            if phase.capture() && ev.button == MouseButton::Left {
                                let _ = released.update(cx, |this, _| this.on_mouse_up(ev));
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .when_some(self.program.error.clone(), |el, e| {
                el.child(div().text_color(rgb(0xf14c4c)).child(e))
            })
            .child(body)
            .when_some(scrolled, |el, (offset, history)| {
                el.child(
                    div()
                        .absolute()
                        .top(zpx(6.))
                        .right(zpx(10.))
                        .px_2()
                        .py(zpx(2.))
                        .rounded_md()
                        .bg(cx.theme().secondary)
                        .text_color(cx.theme().muted_foreground)
                        .text_xs()
                        .child(format!("↑ {offset} / {history} lines · type to return")),
                )
            })
            .when_some(self.program.exited, |el, code| {
                el.child(
                    div()
                        .text_color(rgb(0x888888))
                        .font_weight(FontWeight::BOLD)
                        .child(format!(
                            "[process exited{}]",
                            code.map(|c| format!(" with code {c}")).unwrap_or_default()
                        )),
                )
            })
    }
}

fn span_el(
    text: &str,
    span: &orch_pty::Span,
    inverted: bool,
    default_bg: Option<orch_pty::Rgb>,
    selection_bg: gpui_kit::gpui::Hsla,
) -> impl IntoElement {
    let (fg, bg) = if inverted {
        (span.bg, span.fg)
    } else {
        (span.fg, span.bg)
    };
    let paint_bg = inverted || Some(bg) != default_bg;
    div()
        .text_color(color(fg))
        .when(paint_bg, |d| d.bg(color(bg)))
        .when(span.selected && !inverted, |d| d.bg(selection_bg))
        .when(span.bold, |d| d.font_weight(FontWeight::BOLD))
        .when(span.italic, |d| d.italic())
        .when(span.underline, |d| d.underline())
        .child(text.to_string())
}

/// A mouse report for `button` at the 1-based cell (`col`, `row`), SGR-encoded or in the
/// legacy X10 form, where a release is button 3 and coordinates are capped at 223.
fn mouse_report(button: u16, release: bool, col: u16, row: u16, sgr: bool) -> Vec<u8> {
    if sgr {
        let end = if release { 'm' } else { 'M' };
        format!("\x1b[<{button};{col};{row}{end}").into_bytes()
    } else {
        let button = if release { 3 } else { button };
        let enc = |v: u16| (32 + v.min(223)) as u8;
        vec![0x1b, b'[', b'M', enc(button), enc(col), enc(row)]
    }
}

/// A mouse-wheel report for one notch: button 64 up, 65 down.
fn wheel_report(up: bool, col: u16, row: u16, sgr: bool) -> Vec<u8> {
    mouse_report(if up { 64 } else { 65 }, false, col, row, sgr)
}

/// Press and release of the left button at the 0-based `cell`.
fn click_report((col, row): (u16, u16), sgr: bool) -> Vec<u8> {
    let report = |release| mouse_report(0, release, col + 1, row + 1, sgr);
    [report(false), report(true)].concat()
}

#[cfg(test)]
mod tests {
    use super::key_to_bytes;
    use gpui_kit::gpui::{KeyDownEvent, Keystroke, Modifiers};

    fn key(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> Option<Vec<u8>> {
        key_to_bytes(
            &KeyDownEvent {
                keystroke: Keystroke {
                    modifiers,
                    key: key.into(),
                    key_char: key_char.map(Into::into),
                },
                is_held: false,
                prefer_character_input: false,
            },
            false,
        )
    }

    #[test]
    fn arrows_follow_application_cursor_mode() {
        let ev = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: "up".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(key_to_bytes(&ev, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_to_bytes(&ev, true), Some(b"\x1bOA".to_vec()));
    }

    #[test]
    fn printable_named_and_control_keys() {
        let none = Modifiers::default();
        // Text is not a key: it arrives through the input handler.
        assert_eq!(key("a", Some("a"), none), None);
        assert_eq!(key("enter", None, none), Some(b"\r".to_vec()));
        assert_eq!(key("space", Some(" "), none), None);
        assert_eq!(key("up", None, none), Some(b"\x1b[A".to_vec()));
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(key("c", Some("c"), ctrl), Some(vec![3]));
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert_eq!(key("v", Some("v"), cmd), None);
    }

    #[test]
    fn option_composed_characters_are_text_and_option_is_meta_otherwise() {
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        // German layout: Option-L is "@", Option-5 is "[".
        assert_eq!(key("l", Some("@"), alt), None);
        assert_eq!(key("5", Some("["), alt), None);
        // Nothing composed: Meta prefix.
        assert_eq!(key("b", Some("b"), alt), Some(b"\x1bb".to_vec()));
    }
}

#[cfg(all(test, unix))]
mod tab_button_tests {
    use super::running_orchestrator;
    use orch_core::model::ProjectId;
    use orch_core::model::Scope;
    use orch_pty::{Size, SpawnOptions, TerminalSession};
    use std::time::{Duration, Instant};

    #[test]
    fn only_a_running_orchestrator_offers_tab_buttons() {
        let session = TerminalSession::spawn(
            &SpawnOptions {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "read line".into()],
                ..Default::default()
            },
            Size { cols: 80, rows: 24 },
        )
        .unwrap();
        let scope = Scope::Project(ProjectId::default());
        assert_eq!(
            running_orchestrator(Some(scope), Some(&session)),
            Some(scope),
            "a running orchestrator"
        );
        assert_eq!(
            running_orchestrator(None, Some(&session)),
            None,
            "another terminal"
        );
        assert_eq!(
            running_orchestrator(Some(scope), None),
            None,
            "did not start"
        );

        session.write(b"\r".to_vec());
        let deadline = Instant::now() + Duration::from_secs(10);
        while session.exit_status().is_none() {
            assert!(Instant::now() < deadline, "the shell did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            running_orchestrator(Some(scope), Some(&session)),
            None,
            "exited"
        );
    }
}

#[cfg(test)]
mod select_tests {
    use super::screen_pos;
    use orch_pty::{ScreenPos, Size};

    #[test]
    fn finds_the_cell_under_the_pointer() {
        let size = Size { cols: 10, rows: 3 };
        let at = |x, y| screen_pos(x, y, 8., 18., size);
        let pos = |row, col, right_half| ScreenPos {
            row,
            col,
            right_half,
        };
        assert_eq!(at(0., 0.), pos(0, 0, false));
        assert_eq!(at(21., 19.), pos(1, 2, true));
        // Outside: the nearest cell, all of it to the right of the last one.
        assert_eq!(at(-30., -5.), pos(0, 0, false));
        assert_eq!(at(81., 500.), pos(2, 9, true));
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::wheel_report;

    #[test]
    fn sgr_reports_carry_the_button_and_cell() {
        assert_eq!(wheel_report(true, 3, 7, true), b"\x1b[<64;3;7M");
        assert_eq!(wheel_report(false, 1, 1, true), b"\x1b[<65;1;1M");
    }

    #[test]
    fn legacy_reports_offset_by_32_and_cap() {
        assert_eq!(
            wheel_report(true, 1, 2, false),
            vec![0x1b, b'[', b'M', 96, 33, 34]
        );
        assert_eq!(wheel_report(false, 500, 1, false)[4], 255);
    }
}

#[cfg(test)]
mod click_tests {
    use super::{click_report, grid_cell, may_be_click};
    use gpui_kit::gpui::Modifiers;
    use orch_pty::{Size, Snapshot};

    #[test]
    fn only_a_single_unmodified_press_on_a_program_that_asked_may_be_a_click() {
        let asked = Snapshot {
            size: Size { cols: 80, rows: 24 },
            rows: vec![],
            cursor: None,
            background: orch_pty::Rgb { r: 0, g: 0, b: 0 },
            display_offset: 0,
            history: 100,
            alt_screen: false,
            alternate_scroll: false,
            app_cursor: false,
            mouse_report: true,
            sgr_mouse: true,
        };
        let none = Modifiers::default();
        assert!(may_be_click(1, none, &asked));
        assert!(!may_be_click(2, none, &asked));
        assert!(!may_be_click(3, none, &asked));
        for modifiers in [
            Modifiers::shift(),
            Modifiers::control(),
            Modifiers::alt(),
            Modifiers::command(),
            Modifiers::function(),
        ] {
            assert!(!may_be_click(1, modifiers, &asked), "{modifiers:?}");
        }
        let shell = Snapshot {
            mouse_report: false,
            ..asked.clone()
        };
        assert!(!may_be_click(1, none, &shell));
        let scrolled = Snapshot {
            display_offset: 3,
            ..asked
        };
        assert!(!may_be_click(1, none, &scrolled));
    }

    #[test]
    fn a_click_is_in_the_cell_under_the_pointer_or_nowhere() {
        let size = Size { cols: 10, rows: 3 };
        let at = |x, y| grid_cell(x, y, 8., 18., size);
        assert_eq!(at(0., 0.), Some((0, 0)));
        // The right half of a cell is still that cell.
        assert_eq!(at(23.9, 35.9), Some((2, 1)));
        assert_eq!(at(79.9, 53.9), Some((9, 2)));
        // Padding, right of the last column, below the last row.
        assert_eq!(at(-0.5, 0.), None);
        assert_eq!(at(0., -0.5), None);
        assert_eq!(at(80., 0.), None);
        assert_eq!(at(0., 54.), None);
    }

    #[test]
    fn a_click_is_a_press_and_a_release_of_the_left_button() {
        assert_eq!(click_report((2, 6), true), b"\x1b[<0;3;7M\x1b[<0;3;7m");
        assert_eq!(
            click_report((0, 1), false),
            b"\x1b[M \x21\x22\x1b[M#\x21\x22"
        );
        assert_eq!(click_report((500, 0), false)[4], 255);
    }

    /// A real program that asks for the mouse and shows what it reads, escape as `^[`.
    #[cfg(unix)]
    #[test]
    fn a_program_that_asked_for_the_mouse_reads_the_click() {
        use orch_pty::{SpawnOptions, TerminalSession};
        use std::time::{Duration, Instant};

        let script = "stty raw -echo; printf '\\033[?1000h\\033[?1006hready '; cat -u -v";
        let s = TerminalSession::spawn(
            &SpawnOptions {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                ..Default::default()
            },
            Size { cols: 80, rows: 24 },
        )
        .unwrap();
        let wait_for = |text: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !s.text().contains(text) {
                assert!(Instant::now() < deadline, "no {text:?}:\n{}", s.text());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for("ready");
        let snap = s.snapshot();
        assert!(snap.mouse_report && snap.sgr_mouse);
        s.write(click_report((5, 1), snap.sgr_mouse));
        wait_for("ready ^[[<0;6;2M^[[<0;6;2m");
    }
}
