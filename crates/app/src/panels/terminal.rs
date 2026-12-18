//! A terminal panel: draws an `orch_pty::TerminalSession` and forwards keyboard input.

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, Font, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render,
    SharedString, Styled as _, Window, canvas, div, font, prelude::FluentBuilder as _, px, rgb,
};
use orch_pty::{PtyEvent, Size, SpawnOptions, TerminalSession};
use std::sync::Arc;
use std::time::Duration;

const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 18.;
const PADDING: f32 = 6.;

pub struct TerminalPanel {
    title: SharedString,
    session: Option<Arc<TerminalSession>>,
    error: Option<String>,
    exited: Option<Option<i32>>,
    focus_handle: FocusHandle,
    cell_width: Option<Pixels>,
    last_bounds: Option<Bounds<Pixels>>,
}

impl TerminalPanel {
    pub fn new(title: impl Into<SharedString>, opts: SpawnOptions, cx: &mut Context<Self>) -> Self {
        let (session, error) = match TerminalSession::spawn(
            &opts,
            Size {
                cols: 100,
                rows: 24,
            },
        ) {
            Ok(s) => (Some(Arc::new(s)), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        let mut this = Self {
            title: title.into(),
            session,
            error,
            exited: None,
            focus_handle: cx.focus_handle(),
            cell_width: None,
            last_bounds: None,
        };
        this.start_polling(cx);
        this
    }

    /// The user's login shell in `cwd`.
    pub fn shell(
        title: impl Into<SharedString>,
        cwd: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        Self::new(
            title,
            SpawnOptions {
                program,
                args: vec!["-l".into()],
                cwd,
                env: vec![],
            },
            cx,
        )
    }

    pub fn focus_handle_clone(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    #[allow(dead_code)]
    pub fn session(&self) -> Option<&Arc<TerminalSession>> {
        self.session.as_ref()
    }

    /// Redraw on new output (~60 fps at most).
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    let Some(s) = &this.session else { return false };
                    let mut dirty = false;
                    for ev in s.drain_events() {
                        match ev {
                            PtyEvent::Output | PtyEvent::Title(_) => dirty = true,
                            PtyEvent::Exited(code) => {
                                this.exited = Some(code);
                                dirty = true;
                            }
                        }
                    }
                    if dirty {
                        cx.notify();
                    }
                    true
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
        if let Some(w) = self.cell_width {
            return w;
        }
        let ts = window.text_system();
        let id = ts.resolve_font(&Self::mono_font(cx));
        let w = ts
            .advance(id, px(FONT_SIZE), 'm')
            .map(|s| s.width)
            .unwrap_or(px(FONT_SIZE * 0.6));
        self.cell_width = Some(w);
        w
    }

    /// Resize the PTY to fit `bounds`.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell_width: Pixels) {
        if self.last_bounds == Some(bounds) {
            return;
        }
        self.last_bounds = Some(bounds);
        let Some(s) = &self.session else { return };
        let w = f32::from(bounds.size.width) - 2. * PADDING;
        let h = f32::from(bounds.size.height) - 2. * PADDING;
        let cols = (w / f32::from(cell_width)).floor().max(10.) as u16;
        let rows = (h / LINE_HEIGHT).floor().max(3.) as u16;
        s.resize(Size { cols, rows });
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.session else { return };
        if let Some(bytes) = key_to_bytes(ev) {
            s.write(bytes);
            cx.stop_propagation();
        }
    }
}

/// Translate a keystroke to the bytes a terminal program expects.
pub fn key_to_bytes(ev: &KeyDownEvent) -> Option<Vec<u8>> {
    let k = &ev.keystroke;
    let m = &k.modifiers;
    if m.platform {
        return None; // cmd-shortcuts belong to the app
    }
    let named: Option<&[u8]> = match k.key.as_str() {
        "enter" => Some(b"\r"),
        "backspace" => Some(b"\x7f"),
        "tab" if m.shift => Some(b"\x1b[Z"),
        "tab" => Some(b"\t"),
        "escape" => Some(b"\x1b"),
        "up" => Some(b"\x1b[A"),
        "down" => Some(b"\x1b[B"),
        "right" => Some(b"\x1b[C"),
        "left" => Some(b"\x1b[D"),
        "home" => Some(b"\x1b[H"),
        "end" => Some(b"\x1b[F"),
        "pageup" => Some(b"\x1b[5~"),
        "pagedown" => Some(b"\x1b[6~"),
        "delete" => Some(b"\x1b[3~"),
        _ => None,
    };
    if let Some(b) = named {
        return Some(b.to_vec());
    }
    if m.control && k.key.len() == 1 {
        let c = k.key.as_bytes()[0].to_ascii_lowercase();
        if c.is_ascii_lowercase() {
            return Some(vec![c - b'a' + 1]);
        }
    }
    if k.key == "space" {
        return Some(b" ".to_vec());
    }
    let text = k.key_char.clone()?;
    if m.alt {
        let mut v = vec![0x1b];
        v.extend(text.as_bytes());
        return Some(v);
    }
    Some(text.into_bytes())
}

fn color(c: orch_pty::Rgb) -> gpui_kit::gpui::Rgba {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32)
}

impl gpui_kit::base::dock::Panel for TerminalPanel {
    fn panel_name(&self) -> &'static str {
        "terminal"
    }
}

impl Panel for TerminalPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }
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
        let snapshot = self.session.as_ref().map(|s| s.snapshot());
        let bg = snapshot
            .as_ref()
            .map(|s| color(s.background))
            .unwrap_or(rgb(0x1e1e1e));
        let focused = self.focus_handle.is_focused(window);
        let entity = cx.entity().downgrade();

        let mut body = div().flex().flex_col();
        if let Some(snap) = &snapshot {
            for (row_ix, row) in snap.rows.iter().enumerate() {
                let mut line = div()
                    .flex()
                    .flex_row()
                    .h(px(LINE_HEIGHT))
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
                            .child(span_el(&before, span, false))
                            .child(span_el(&cur, span, true))
                            .child(span_el(&after, span, false));
                    } else {
                        line = line.child(span_el(&span.text, span, false));
                    }
                    col += len;
                }
                body = body.child(line);
            }
        }

        div()
            .id("terminal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(
                gpui_kit::gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus_handle.focus(window, cx);
                }),
            )
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(bg)
            .p(px(PADDING))
            .font(mono)
            .text_size(px(FONT_SIZE))
            .line_height(px(LINE_HEIGHT))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |this, _| this.fit(bounds, cell_width));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(self.error.clone(), |el, e| {
                el.child(div().text_color(rgb(0xf14c4c)).child(e))
            })
            .child(body)
            .when_some(self.exited, |el, code| {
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

fn span_el(text: &str, span: &orch_pty::Span, inverted: bool) -> impl IntoElement {
    let (fg, bg) = if inverted {
        (span.bg, span.fg)
    } else {
        (span.fg, span.bg)
    };
    div()
        .text_color(color(fg))
        .bg(color(bg))
        .when(span.bold, |d| d.font_weight(FontWeight::BOLD))
        .when(span.italic, |d| d.italic())
        .when(span.underline, |d| d.underline())
        .child(text.to_string())
}
