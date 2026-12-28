//! Thread panel: one task's agent conversation, with a follow-up input.
//!
//! Drawn like Zed's agent panel: your messages in a bordered box, the agent's answers as
//! plain Markdown, each tool call as one compact line (icon, verb, target) that opens to
//! show what matters for that tool: an edit's diff, a written file, a command's output.
//! Runs of reads and searches fold into one line. See docs/ui-design.md.

use crate::file_links::{LinkCache, Places};
use crate::format::fmt_tokens;
use crate::panels::code::language_for_path;
use crate::panels::linked;
use crate::panels::tool_view::{
    DiffLine, ToolInfo, ToolKind, classify, clean_output, diff_lines, group_summary, head, relative,
};
use crate::state::{AppModel, CenterView, ModelEvent};
use crate::steps;
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use orch_core::model::{AgentEvent, AgentEventKind, Task, TaskId, TaskState};
use std::collections::HashSet;

const TOOL_OUTPUT_MAX: usize = 20_000;
/// Lines shown before "Show all".
const OUTPUT_LINES: usize = 14;
const CONTENT_LINES: usize = 20;
const DIFF_LINES: usize = 40;
/// Lines of what a sub-agent was asked, before "Show all".
const SUBAGENT_PROMPT_LINES: usize = 4;
/// Lines of a prompt shown before "Show more".
const PROMPT_LINES: usize = 10;
/// The brief's place among the items' links.
const BRIEF_LINKS: usize = usize::MAX;

enum Item {
    /// A prompt or follow-up; `open` shows all of a long one.
    User {
        text: String,
        open: bool,
    },
    Assistant(String),
    /// Shows its text unless the user closed it.
    Thinking {
        text: String,
        open: bool,
    },
    Tool {
        id: String,
        info: Box<ToolInfo>,
        output: Option<String>,
        done: bool,
        is_error: bool,
        open: bool,
        /// Show every line instead of the first few.
        full: bool,
        /// A sub-agent whose end the CLI reports: its call may end long before it does.
        reported: bool,
    },
    Result {
        success: bool,
        cost_usd: Option<f64>,
        tokens: Option<u64>,
    },
    Error(String),
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// Whether the thread shows the task's description where the conversation starts: until a
/// prompt was recorded, which then says it.
fn shows_brief(description: &str, has_prompt: bool) -> bool {
    !has_prompt && !description.trim().is_empty()
}

/// The box around what the agent was asked.
fn prompt_bubble(theme: &Theme) -> Div {
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_color(theme.foreground)
}

/// Whether a tool line opens to show anything.
fn expandable(info: &ToolInfo, output: &Option<String>) -> bool {
    let has_output = output.as_deref().is_some_and(|o| !o.trim().is_empty());
    match info.kind {
        ToolKind::Edit => info.old.is_some() || info.new.is_some() || has_output,
        ToolKind::Write => info.content.is_some() || has_output,
        ToolKind::Plan => !info.steps.is_empty(),
        ToolKind::Other => info.raw.is_some() || has_output,
        ToolKind::Run | ToolKind::Agent => true,
        _ => has_output,
    }
}

pub struct ThreadPanel {
    task: TaskId,
    items: Vec<Item>,
    /// For each item, the sub-agent's call it belongs to; `None`: the agent's own.
    parents: Vec<Option<usize>>,
    seen: HashSet<u64>,
    /// Groups of reads/searches the user opened, by their first item.
    open_groups: HashSet<usize>,
    /// The messages with the files they name turned into links, by item.
    links: LinkCache<usize, TaskState>,
    /// The line about pictures that were not kept.
    kept_note: Option<String>,
    scroll: ScrollHandle,
    input: Entity<InputState>,
    send_error: Option<String>,
    focus_handle: FocusHandle,
    /// False while docked at a side: only the center's tabs report their view (the
    /// workspace keeps this current).
    in_center: bool,
}

impl ThreadPanel {
    pub fn task(&self) -> TaskId {
        self.task
    }

    /// Whether the panel sits in the center; leaving it withdraws its view. True when it
    /// just moved into the center (its view is reported by the caller then).
    pub fn set_in_center(&mut self, in_center: bool, cx: &mut Context<Self>) -> bool {
        if self.in_center == in_center {
            return false;
        }
        self.in_center = in_center;
        if !in_center {
            AppModel::report_view(CenterView::Thread(self.task), false, cx);
        }
        in_center
    }

    /// For a panel made for a side dock: it never reported a view, so none is withdrawn (the
    /// center may show the same task).
    pub fn at_side(mut self) -> Self {
        self.in_center = false;
        self
    }

    /// Whether the follow-up box holds text that was not sent.
    pub fn has_draft(&self, cx: &App) -> bool {
        !self.input.read(cx).value().trim().is_empty()
    }

    pub fn new(task: TaskId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Send a follow-up\u{2026}"));
        let mut this = Self {
            task,
            items: Vec::new(),
            parents: Vec::new(),
            seen: Default::default(),
            open_groups: Default::default(),
            links: Default::default(),
            kept_note: None,
            scroll: ScrollHandle::new(),
            input: input.clone(),
            send_error: None,
            focus_handle: cx.focus_handle(),
            in_center: true,
        };
        for e in model.read(cx).events(task) {
            this.push_event(e);
        }
        // A brief is read from its start.
        if this.brief(cx).is_none() {
            this.scroll.scroll_to_bottom();
        }
        this.sync_enabled(window, cx);
        this.relink(cx);
        this.read_kept_note(cx);
        // While the agent works, the header's time counts up: redraw once a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    let m = AppModel::global(cx);
                    if m.read(cx)
                        .task(this.task)
                        .is_some_and(|t| t.state == TaskState::Running)
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.subscribe_in(
            &model,
            window,
            move |this, _, ev: &ModelEvent, window, cx| {
                match ev {
                    ModelEvent::Agent(e) if e.task_id == this.task => {
                        // The prompt that replaces the brief is followed from wherever
                        // the brief was read.
                        let follow = this.at_bottom() || this.brief(cx).is_some();
                        if this.push_event(e.clone()) {
                            this.relink(cx);
                            if follow {
                                this.scroll.scroll_to_bottom();
                            }
                        }
                    }
                    ModelEvent::TaskChanged(t) if *t == this.task => {
                        this.sync_enabled(window, cx);
                        this.relink(cx);
                        this.read_kept_note(cx);
                    }
                    _ => return,
                }
                cx.notify();
            },
        )
        .detach();

        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.send(window, cx);
            }
        })
        .detach();
        this
    }

    /// The task's description, while there is no conversation to show it.
    fn brief(&self, cx: &App) -> Option<String> {
        let has_prompt = self
            .items_of(None)
            .into_iter()
            .any(|ix| matches!(self.items[ix], Item::User { .. }));
        let model = AppModel::global(cx);
        let description = &model.read(cx).task(self.task)?.description;
        shows_brief(description, has_prompt).then(|| description.clone())
    }

    fn places(&self, cx: &App) -> Places {
        let model = AppModel::global(cx);
        let model = model.read(cx);
        let task = model.task(self.task);
        Places {
            worktree: task
                .and_then(|t| t.worktree.as_ref())
                .map(|w| w.to_string_lossy().into_owned()),
            root: task.and_then(|t| model.project_root(t.project_id)),
            project: task.map(|t| t.project_id),
            task: Some(self.task),
            kept: model.kept_dir(self.task),
        }
    }

    /// Read which pictures of the task were not kept.
    fn read_kept_note(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = AppModel::global(cx).read(cx).kept_dir(self.task) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let note = cx
                .background_spawn(async move { orch_runtime::kept::note(&dir) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.kept_note = note;
                cx.notify();
            });
        })
        .detach();
    }

    /// Find the files named by messages that are complete and new, or were worked out in
    /// another state of the task (after a merge the project's copies open).
    fn relink(&mut self, cx: &mut Context<Self>) {
        let Some(state) = AppModel::global(cx)
            .read(cx)
            .task(self.task)
            .map(|t| t.state)
        else {
            return;
        };
        let running = state == TaskState::Running;
        // The last item of the agent, and of each sub-agent, may still be growing.
        let mut followed = HashSet::new();
        let mut jobs = Vec::new();
        for (ix, item) in self.items.iter().enumerate().rev() {
            let growing = followed.insert(self.parents[ix]) && running;
            let text = match item {
                Item::User { text, .. } => text,
                Item::Assistant(text) if !growing => text,
                Item::Tool {
                    info,
                    output: Some(report),
                    done: true,
                    ..
                } if info.kind == ToolKind::Agent => report,
                _ => continue,
            };
            if self.links.want(ix, text, state) {
                jobs.push((ix, text.clone()));
            }
        }
        if let Some(brief) = self.brief(cx)
            && self.links.want(BRIEF_LINKS, &brief, state)
        {
            jobs.push((BRIEF_LINKS, brief));
        }
        linked::work_out(self.places(cx), jobs, state, |this| &mut this.links, cx);
    }

    fn at_bottom(&self) -> bool {
        let max = self.scroll.max_offset();
        let off = self.scroll.offset();
        f32::from(max.y) <= 0. || f32::from(-off.y) >= f32::from(max.y) - 8.
    }

    fn can_send(&self, cx: &App) -> bool {
        AppModel::global(cx)
            .read(cx)
            .task(self.task)
            .is_some_and(|t| t.state == TaskState::Review)
    }

    fn sync_enabled(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.can_send(cx);
        self.input.update(cx, |i, cx| i.set_disabled(!enabled, cx));
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let task = self.task;
        let model = AppModel::global(cx);
        match model.update(cx, |m, _| m.send_message(task, text)) {
            Ok(()) => {
                self.send_error = None;
                self.input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            Err(e) => self.send_error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    /// Fold one event into the item list. Returns false if it was already present.
    fn push_event(&mut self, e: AgentEvent) -> bool {
        if !self.seen.insert(e.seq) {
            return false;
        }
        self.fold(None, e.kind);
        true
    }

    fn add(&mut self, parent: Option<usize>, item: Item) {
        self.items.push(item);
        self.parents.push(parent);
    }

    /// The latest item of the agent, or of the sub-agent at `parent`.
    fn last_of(&self, parent: Option<usize>) -> Option<usize> {
        self.parents.iter().rposition(|p| *p == parent)
    }

    /// The tool call with this id.
    fn call(&self, call: &str) -> Option<usize> {
        let is_it = |i: &Item| matches!(i, Item::Tool { id, .. } if id == call);
        self.items.iter().rposition(is_it)
    }

    /// Fold what the agent did, or the sub-agent at `parent`.
    fn fold(&mut self, parent: Option<usize>, kind: AgentEventKind) {
        let last = self.last_of(parent).map(|ix| &mut self.items[ix]);
        match kind {
            AgentEventKind::Subagent { id, event } => {
                let parent = self.call(&id).or(parent);
                self.fold(parent, *event);
            }
            AgentEventKind::SubagentStarted { id } => {
                if let Some(ix) = self.call(&id)
                    && let Item::Tool { reported, .. } = &mut self.items[ix]
                {
                    *reported = true;
                }
            }
            AgentEventKind::SubagentEnded { id, success, text } => {
                let Some(ix) = self.call(&id) else {
                    return;
                };
                if let Item::Tool {
                    output,
                    done,
                    is_error,
                    ..
                } = &mut self.items[ix]
                {
                    *done = true;
                    *is_error = !success;
                    *output = text;
                }
            }
            AgentEventKind::SessionStarted { .. } => {}
            AgentEventKind::UserMessage { text } => {
                // A new run: a sub-agent whose end never came is not part of it.
                for item in &mut self.items {
                    if let Item::Tool { info, done, .. } = item
                        && info.kind == ToolKind::Agent
                    {
                        *done = true;
                    }
                }
                self.add(parent, Item::User { text, open: false })
            }
            AgentEventKind::Text { text, delta } => match last {
                Some(Item::Assistant(prev)) if delta => prev.push_str(&text),
                _ => self.add(parent, Item::Assistant(text)),
            },
            // Consecutive thinking reads as one block.
            AgentEventKind::Thinking { text, delta } => match last {
                Some(Item::Thinking { text: prev, .. }) => {
                    if !delta && !prev.is_empty() && !text.is_empty() {
                        prev.push_str("\n\n");
                    }
                    prev.push_str(&text);
                }
                _ => self.add(parent, Item::Thinking { text, open: true }),
            },
            AgentEventKind::ToolStart { id, name, input } => {
                let info = classify(&name, &input);
                // Changes are worth seeing right away; lookups stay folded.
                let open = match info.kind {
                    ToolKind::Edit => info.old.is_some() || info.new.is_some(),
                    ToolKind::Write => info.content.is_some(),
                    ToolKind::Plan => true,
                    _ => false,
                };
                self.add(
                    parent,
                    Item::Tool {
                        id,
                        info: Box::new(info),
                        output: None,
                        done: false,
                        is_error: false,
                        open,
                        full: false,
                        reported: false,
                    },
                );
            }
            AgentEventKind::ToolEnd {
                id,
                output,
                is_error: err,
                ..
            } => {
                if let Some(ix) = self.call(&id)
                    && let Item::Tool {
                        output: out,
                        done,
                        is_error,
                        open,
                        reported,
                        ..
                    } = &mut self.items[ix]
                {
                    // What this call returned says only that a sub-agent was started, or
                    // repeats its report in the words meant for the agent.
                    if *reported && !err {
                        return;
                    }
                    *out = output.map(|o| truncate(&clean_output(&o), TOOL_OUTPUT_MAX));
                    *done = true;
                    *is_error = err;
                    if err {
                        *open = true;
                    }
                }
            }
            AgentEventKind::Result {
                success,
                cost_usd,
                input_tokens,
                output_tokens,
                ..
            } => {
                let tokens = (input_tokens.is_some() || output_tokens.is_some())
                    .then(|| input_tokens.unwrap_or(0) + output_tokens.unwrap_or(0));
                self.add(
                    parent,
                    Item::Result {
                        success,
                        cost_usd,
                        tokens,
                    },
                );
            }
            AgentEventKind::Error { message } => self.add(parent, Item::Error(message)),
        }
    }

    /// Whether the task's agent is working now.
    fn running(&self, cx: &App) -> bool {
        AppModel::global(cx)
            .read(cx)
            .task(self.task)
            .is_some_and(|t| t.state == TaskState::Running)
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        match self.items.get_mut(ix) {
            Some(Item::Thinking { open, .. })
            | Some(Item::Tool { open, .. })
            | Some(Item::User { open, .. }) => *open = !*open,
            _ => return,
        }
        cx.notify();
    }

    fn toggle_full(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(Item::Tool { full, .. }) = self.items.get_mut(ix) {
            *full = !*full;
            cx.notify();
        }
    }

    fn toggle_group(&mut self, first: usize, cx: &mut Context<Self>) {
        if !self.open_groups.remove(&first) {
            self.open_groups.insert(first);
        }
        cx.notify();
    }
}

fn state_dot(s: TaskState) -> &'static str {
    match s {
        TaskState::Running => "●",
        TaskState::Review | TaskState::Done => "✓",
        TaskState::Failed => "✗",
        _ => "○",
    }
}

fn state_label(s: TaskState) -> String {
    match s {
        TaskState::Backlog => "Queued".into(),
        TaskState::Running => "Working".into(),
        TaskState::Review => "In review".into(),
        TaskState::Done => "Done".into(),
        TaskState::Failed => "Failed".into(),
        other => format!("{other:?}"),
    }
}

impl gpui_kit::base::dock::Panel for ThreadPanel {
    fn panel_name(&self) -> &'static str {
        "thread"
    }

    fn dump(&self, _: &gpui_kit::gpui::App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::ThreadInfo { task: self.task },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if self.in_center {
            AppModel::report_view(CenterView::Thread(self.task), active, cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.in_center {
            AppModel::report_view(CenterView::Thread(self.task), false, cx);
        }
    }
}

impl Panel for ThreadPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for ThreadPanel {}

impl Focusable for ThreadPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn mono_box(theme: &Theme) -> Div {
    div()
        .w_full()
        .px_2()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .flex()
        .flex_col()
}

fn chevron(open: bool, theme: &Theme) -> Div {
    div().w(zpx(14.)).flex_none().child(
        Icon::new(if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .xsmall()
        .text_color(theme.muted_foreground),
    )
}

/// The clickable line of a tool, a group or thinking.
fn line_row(
    id: impl Into<gpui_kit::gpui::ElementId>,
    theme: &Theme,
) -> gpui_kit::gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_1()
        .py_0p5()
        .rounded_md()
        .text_sm()
        .text_color(theme.foreground)
}

impl ThreadPanel {
    fn show_all_link(
        &self,
        ix: usize,
        full: bool,
        total: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(("show-all", ix))
            .mt_1()
            .text_xs()
            .text_color(theme.link)
            .cursor_pointer()
            .child(if full {
                "Show less".to_string()
            } else {
                format!("Show all {total} lines")
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_full(ix, cx)))
            .into_any_element()
    }

    /// Text in a mono box, cut to `max` lines unless shown in full.
    #[allow(clippy::too_many_arguments)]
    fn text_block(
        &self,
        ix: usize,
        text: &str,
        max: usize,
        full: bool,
        error: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (shown, total) = if full {
            (text.trim_end().to_string(), text.lines().count())
        } else {
            head(text, max)
        };
        // A failure is marked by the box's border; its text stays readable.
        let border = if error { theme.danger } else { theme.border };
        div()
            .flex()
            .flex_col()
            .child(
                mono_box(theme)
                    .border_color(border)
                    .text_color(theme.muted_foreground)
                    .child(shown),
            )
            .when(total > max, |d| {
                d.child(self.show_all_link(ix, full, total, theme, cx))
            })
            .into_any_element()
    }

    fn diff_block(
        &self,
        ix: usize,
        info: &ToolInfo,
        full: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lines = diff_lines(
            info.old.as_deref().unwrap_or(""),
            info.new.as_deref().unwrap_or(""),
        );
        let total = lines.len();
        let shown = if full { total } else { total.min(DIFF_LINES) };
        let mut b = mono_box(theme).px_0().py_1();
        for line in lines.into_iter().take(shown) {
            let (sign, text, fg, bg) = match line {
                DiffLine::Same(t) => (" ", t, theme.muted_foreground, None),
                DiffLine::Removed(t) => ("-", t, theme.red, Some(theme.red.opacity(0.12))),
                DiffLine::Added(t) => ("+", t, theme.green, Some(theme.green.opacity(0.12))),
            };
            b = b.child(
                div()
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_color(fg)
                    .when_some(bg, |d, bg| d.bg(bg))
                    .child(div().flex_none().child(sign))
                    .child(div().flex_1().min_w_0().child(text)),
            );
        }
        div()
            .flex()
            .flex_col()
            .child(b)
            .when(total > DIFF_LINES, |d| {
                d.child(self.show_all_link(ix, full, total, theme, cx))
            })
            .into_any_element()
    }

    fn content_block(
        &self,
        ix: usize,
        info: &ToolInfo,
        full: bool,
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = info.content.as_deref().unwrap_or("");
        let (shown, total) = if full {
            (content.to_string(), content.lines().count())
        } else {
            head(content, CONTENT_LINES)
        };
        let path = info.path.as_deref().unwrap_or("");
        let md = if path.ends_with(".md") || path.ends_with(".markdown") {
            shown
        } else {
            let lang = match language_for_path(path) {
                "text" => "",
                l => l,
            };
            format!("```{lang}\n{shown}\n```")
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .text_sm()
                    .child(linked::markdown(("write", ix), md, places)),
            )
            .when(total > CONTENT_LINES, |d| {
                d.child(self.show_all_link(ix, full, total, theme, cx))
            })
            .into_any_element()
    }

    fn plan_block(info: &ToolInfo, theme: &Theme) -> AnyElement {
        let mut list = div().flex().flex_col().gap_0p5().pl_1().text_sm();
        for (title, status) in &info.steps {
            let (mark, color, done) = match status.as_str() {
                s if steps::is_done(s) => ("\u{2713}", theme.green, true),
                s if steps::is_active(s) => ("\u{25cf}", theme.yellow, false),
                _ => ("\u{25cb}", theme.muted_foreground, false),
            };
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(div().flex_none().text_color(color).child(mark))
                    .child(
                        div()
                            .text_color(if done {
                                theme.muted_foreground
                            } else {
                                theme.foreground
                            })
                            .when(done, |d| d.line_through())
                            .child(title.clone()),
                    ),
            );
        }
        list.into_any_element()
    }

    /// What an open tool line shows below it.
    #[allow(clippy::too_many_arguments)]
    fn tool_body(
        &self,
        ix: usize,
        info: &ToolInfo,
        output: Option<&str>,
        is_error: bool,
        full: bool,
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let output = output.filter(|o| !o.trim().is_empty());
        // A failed change shows why it failed, under what it tried.
        let failure = |this: &Self, cx: &mut Context<Self>| {
            (is_error && output.is_some()).then(|| {
                this.text_block(
                    ix,
                    output.unwrap_or(""),
                    OUTPUT_LINES,
                    true,
                    true,
                    theme,
                    cx,
                )
            })
        };
        let body = match info.kind {
            ToolKind::Edit if info.old.is_some() || info.new.is_some() => {
                let diff = self.diff_block(ix, info, full, theme, cx);
                let fail = failure(self, cx);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(diff)
                    .children(fail)
                    .into_any_element()
            }
            ToolKind::Write if info.content.is_some() => {
                let content = self.content_block(ix, info, full, places, theme, cx);
                let fail = failure(self, cx);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(content)
                    .children(fail)
                    .into_any_element()
            }
            ToolKind::Run => self.text_block(
                ix,
                output.unwrap_or(if is_error { "" } else { "(no output)" }),
                OUTPUT_LINES,
                full,
                is_error,
                theme,
                cx,
            ),
            ToolKind::Plan => Self::plan_block(info, theme),
            ToolKind::Agent => {
                self.subagent_body(ix, info, output, is_error, full, places, theme, cx)
            }
            ToolKind::Other if info.raw.is_some() => {
                let raw = self.text_block(
                    ix,
                    info.raw.as_deref().unwrap_or(""),
                    OUTPUT_LINES,
                    full,
                    false,
                    theme,
                    cx,
                );
                let out =
                    output.map(|o| self.text_block(ix, o, OUTPUT_LINES, full, is_error, theme, cx));
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(raw)
                    .children(out)
                    .into_any_element()
            }
            _ => self.text_block(ix, output?, OUTPUT_LINES, full, is_error, theme, cx),
        };
        Some(body)
    }

    /// The items of the agent, or of the sub-agent at `parent`.
    fn items_of(&self, parent: Option<usize>) -> Vec<usize> {
        (0..self.items.len())
            .filter(|ix| self.parents[*ix] == parent)
            .collect()
    }

    /// At the right of a sub-agent's line: the tool it uses now, or how many it used.
    fn subagent_doing(&self, ix: usize, working: bool) -> Option<String> {
        let mut tools = self.items_of(Some(ix)).into_iter().filter_map(|i| {
            let Item::Tool { info, .. } = &self.items[i] else {
                return None;
            };
            Some(info)
        });
        if !working {
            return match tools.count() {
                0 => None,
                1 => Some("1 tool call".into()),
                n => Some(format!("{n} tool calls")),
            };
        }
        let info = tools.next_back()?;
        let target = info.target.as_deref().unwrap_or_default();
        let target = match info.path.as_deref() {
            Some(path) if path == target => path.rsplit('/').next().unwrap_or(path),
            _ => target,
        };
        Some(truncate(format!("{} {target}", info.label).trim(), 40))
    }

    /// A sub-agent's line opened: what it was asked, what it did, and its report.
    #[allow(clippy::too_many_arguments)]
    fn subagent_body(
        &self,
        ix: usize,
        info: &ToolInfo,
        report: Option<&str>,
        is_error: bool,
        full: bool,
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let prompt = info
            .content
            .as_deref()
            .map(|p| self.text_block(ix, p, SUBAGENT_PROMPT_LINES, full, false, theme, cx));
        let items = self.items_of(Some(ix));
        // Some CLIs send the report as its last message, too.
        let said = items.last().and_then(|i| match &self.items[*i] {
            Item::Assistant(text) => Some(text.trim()),
            _ => None,
        });
        let report = report.filter(|r| Some(r.trim()) != said).map(|r| {
            if is_error {
                self.text_block(ix, r, OUTPUT_LINES, true, true, theme, cx)
            } else {
                let text = self.links.shown(ix, r).to_string();
                linked::markdown(("report", ix), text, places).into_any_element()
            }
        });
        let list = self.list(&items, places, theme, cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pl_3()
            .border_l_1()
            .border_color(theme.border)
            .children(prompt)
            .children(list)
            .children(report)
            .into_any_element()
    }

    /// The items at `ixs`, runs of reads and searches folded into one line.
    fn list(
        &self,
        ixs: &[usize],
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut els = Vec::new();
        let mut at = 0;
        while at < ixs.len() {
            let quiet = ixs[at..].iter().take_while(|i| self.quiet(**i).is_some());
            let n = quiet.count();
            if n >= 2 {
                els.push(self.group(&ixs[at..at + n], places, theme, cx));
                at += n;
                continue;
            }
            els.extend(self.item(ixs[at], places, theme, cx));
            at += 1;
        }
        els
    }

    /// One tool call: a compact line, and below it what it did when opened.
    #[allow(clippy::too_many_arguments)]
    fn tool_item(
        &self,
        ix: usize,
        info: &ToolInfo,
        output: Option<&str>,
        done: bool,
        is_error: bool,
        open: bool,
        full: bool,
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_open = expandable(info, &output.map(str::to_string));
        let icon = match info.kind {
            ToolKind::Read => IconName::FileText,
            ToolKind::Write => IconName::FilePlus,
            ToolKind::Edit => IconName::FilePen,
            ToolKind::Run => IconName::SquareTerminal,
            ToolKind::Search => IconName::Search,
            ToolKind::List => IconName::FolderSearch,
            ToolKind::Fetch => IconName::Globe,
            ToolKind::Plan => IconName::ListTodo,
            ToolKind::Agent => IconName::Bot,
            ToolKind::Other => IconName::Wrench,
        };
        let is_path = info.path.is_some() && info.target == info.path;
        let target = info.target.as_deref().map(|t| match info.path.as_deref() {
            // Paths show relative to the worktree, also inside a target ("TODO  in src").
            Some(p) => t.replace(p, relative(p, places.worktree.as_deref())),
            None => t.to_string(),
        });
        let file = is_path
            .then(|| info.path.as_deref().and_then(|p| places.open_target(p)))
            .flatten();
        let hover = theme.list_hover;
        let model = AppModel::global(cx);
        let link = theme.link;
        let is_agent = info.kind == ToolKind::Agent;
        // One whose end never came is not working on after the task's run.
        let working = !done && (!is_agent || self.running(cx));
        let doing = is_agent.then(|| self.subagent_doing(ix, working)).flatten();
        let row = line_row(("tool", ix), theme)
            .when(can_open, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(ix, cx)))
            })
            .child(if can_open {
                chevron(open, theme)
            } else {
                div().w(zpx(14.)).flex_none()
            })
            .child(Icon::new(icon).small().text_color(if is_error {
                theme.danger
            } else {
                theme.muted_foreground
            }))
            .child(div().flex_none().child(info.label.clone()))
            .when_some(target, |d, t| {
                let text = div()
                    .id(("tool-target", ix))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t);
                d.child(match file {
                    Some(target) => text
                        .cursor_pointer()
                        .hover(move |s| s.text_color(link).underline())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            model.update(cx, |m, cx| m.open(target.clone(), cx));
                        })
                        .into_any_element(),
                    None => text.into_any_element(),
                })
            })
            .child(div().flex_1())
            .when_some(doing, |d, text| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(text),
                )
            })
            .when(working, |d| {
                d.child(crate::format::spinner(theme.muted_foreground))
            })
            .when(is_error, |d| {
                d.child(
                    Icon::new(IconName::CircleX)
                        .xsmall()
                        .text_color(theme.danger),
                )
            });
        let body = (open && can_open)
            .then(|| self.tool_body(ix, info, output, is_error, full, places, theme, cx))
            .flatten();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(row)
            .when_some(body, |d, b| d.child(div().pl(zpx(22.)).child(b)))
            .into_any_element()
    }

    fn item(
        &self,
        ix: usize,
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let red = theme.danger;
        let el = match &self.items[ix] {
            Item::User { text, open } => {
                let text = self.links.shown(ix, text);
                // Long prompts stop after a few lines until opened.
                let (shown, total) = if *open {
                    (text.to_string(), text.lines().count())
                } else {
                    head(text, PROMPT_LINES)
                };
                let link = theme.link;
                prompt_bubble(theme)
                    .child(linked::markdown(("user", ix), shown, places))
                    .when(total > PROMPT_LINES, |d| {
                        d.child(
                            div()
                                .id(("user-more", ix))
                                .mt_1()
                                .text_xs()
                                .text_color(link)
                                .cursor_pointer()
                                .child(if *open {
                                    "Show less".to_string()
                                } else {
                                    format!("Show more ({total} lines)")
                                })
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.toggle(ix, cx)
                                })),
                        )
                    })
                    .into_any_element()
            }
            Item::Assistant(text) => div()
                .w_full()
                .px_1()
                .child(linked::markdown(
                    ("md", ix),
                    self.links.shown(ix, text).to_string(),
                    places,
                ))
                .into_any_element(),
            Item::Thinking { text, open } => {
                if text.trim().is_empty() {
                    return None;
                }
                let hover = theme.list_hover;
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        line_row(("think", ix), theme)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .text_color(theme.muted_foreground)
                            .on_click(
                                cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(ix, cx)),
                            )
                            .child(chevron(*open, theme))
                            .child(Icon::new(IconName::Brain).small())
                            .child("Thinking"),
                    )
                    .when(*open, |d| {
                        d.child(
                            div()
                                .ml(zpx(10.))
                                .pl_3()
                                .border_l_1()
                                .border_color(theme.border)
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(text.clone()),
                        )
                    })
                    .into_any_element()
            }
            Item::Tool {
                info,
                output,
                done,
                is_error,
                open,
                full,
                ..
            } => self.tool_item(
                ix,
                info,
                output.as_deref(),
                *done,
                *is_error,
                *open,
                *full,
                places,
                theme,
                cx,
            ),
            // The run's numbers are in the header; only a failure is marked where it happened.
            Item::Result { success: true, .. } => return None,
            Item::Result { .. } => div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_1()
                .text_sm()
                .text_color(red)
                .child(Icon::new(IconName::CircleX).small())
                .child("Failed")
                .into_any_element(),
            Item::Error(msg) => div()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(red)
                .text_color(red)
                .text_sm()
                .child(msg.clone())
                .into_any_element(),
        };
        Some(el)
    }

    /// The kind of the tool at `ix`, if it only looks around and did not fail.
    fn quiet(&self, ix: usize) -> Option<ToolKind> {
        match self.items.get(ix) {
            Some(Item::Tool {
                info,
                is_error: false,
                ..
            }) if info.kind.is_quiet() => Some(info.kind),
            _ => None,
        }
    }

    /// Two or more reads/searches in a row as one line.
    fn group(
        &self,
        ixs: &[usize],
        places: &Places,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let first = ixs[0];
        let kinds: Vec<ToolKind> = ixs.iter().filter_map(|i| self.quiet(*i)).collect();
        let open = self.open_groups.contains(&first);
        let running = ixs
            .iter()
            .any(|i| matches!(&self.items[*i], Item::Tool { done: false, .. }));
        let hover = theme.list_hover;
        let row = line_row(("group", first), theme)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle_group(first, cx)))
            .child(chevron(open, theme))
            .child(
                Icon::new(IconName::Search)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(group_summary(&kinds))
            .child(div().flex_1())
            .when(running, |d| {
                d.child(crate::format::spinner(theme.muted_foreground))
            });
        let mut el = div().flex().flex_col().gap_1().child(row);
        if open {
            let mut inner = div().flex().flex_col().gap_1().pl(zpx(22.));
            for i in ixs {
                if let Some(item) = self.item(*i, places, theme, cx) {
                    inner = inner.child(item);
                }
            }
            el = el.child(inner);
        }
        el.into_any_element()
    }

    fn scroll_to_start(&mut self, cx: &mut Context<Self>) {
        self.scroll
            .set_offset(gpui_kit::gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn header(&self, t: &Task, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let mut meta = vec![t.agent.clone()];
        if let Some(m) = AppModel::global(cx).read(cx).task_model(t) {
            meta.push(m);
        }
        meta.push(t.branch.clone().unwrap_or_else(|| "no branch".into()));
        meta.push(state_label(t.state));
        // Totals over all runs (the first one and each follow-up). The time is the same
        // clock as in the Projects view, counting up while the agent works.
        let (mut tokens, mut cost) = (None::<u64>, None::<f64>);
        let time = AppModel::global(cx).read(cx).run_time(t.id);
        for it in &self.items {
            if let Item::Result {
                cost_usd,
                tokens: tok,
                ..
            } = it
            {
                if let Some(t) = tok {
                    tokens = Some(tokens.unwrap_or(0) + t);
                }
                if let Some(c) = cost_usd {
                    cost = Some(cost.unwrap_or(0.) + c);
                }
            }
        }
        if let Some((secs, _)) = time {
            meta.push(crate::run_clock::fmt_duration(secs));
        }
        if let Some(t) = tokens {
            meta.push(fmt_tokens(t));
        }
        if let Some(c) = cost {
            meta.push(format!("${c:.2}"));
        }
        if let Some((_, runs @ 2..)) = time {
            meta.push(format!("{runs} runs"));
        }
        let title = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(crate::format::number_pill(
                        AppModel::global(cx).read(cx).task_label(t),
                        theme,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} {}", state_dot(t.state), t.title)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(meta.join(" \u{b7} ")),
            );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(title)
            .child(
                Button::new("scroll-start")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .tooltip("Scroll to start")
                    .on_click(cx.listener(|this, _, _, cx| this.scroll_to_start(cx))),
            )
            .child(
                Button::new("scroll-end")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowDown)
                    .tooltip("Scroll to bottom")
                    .on_click(cx.listener(|this, _, _, cx| this.scroll_to_end(cx))),
            )
    }
}

impl Render for ThreadPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let model = AppModel::global(cx);
        let task = model.read(cx).task(self.task).cloned();
        let enabled = task.as_ref().is_some_and(|t| t.state == TaskState::Review);
        let places = self.places(cx);

        let own = self.items_of(None);
        let brief = self.brief(cx).map(|b| {
            let text = self.links.shown(BRIEF_LINKS, &b).to_string();
            prompt_bubble(&theme).child(linked::markdown("brief", text, &places))
        });
        let list = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_3()
            .children(brief)
            .children(self.list(&own, &places, &theme, cx))
            .when_some(self.kept_note.clone(), |d, note| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
            });

        let red = theme.danger;
        let footer = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .when_some(self.send_error.clone(), |d, e| {
                d.child(div().text_sm().text_color(red).child(e))
            })
            .when(!enabled, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Follow-ups are possible once the agent finishes (task in review)."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.input).disabled(!enabled)),
                    )
                    .child(
                        Button::new("send")
                            .label("Send")
                            .disabled(!enabled)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(task.as_ref(), |d, t| d.child(self.header(t, &theme, cx)))
            .child(
                div()
                    .id("thread-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(list),
            )
            .child(footer)
    }
}

impl ThreadPanel {
    fn tab_label(&self, cx: &App) -> Option<SharedString> {
        let model = AppModel::global(cx);
        let name = match model.read(cx).task(self.task) {
            // A side dock is narrow: the number leaves room for the close button, and the
            // header shows the title.
            Some(t) if !self.in_center => {
                format!("{} {}", state_dot(t.state), model.read(cx).task_label(t))
            }
            Some(t) => format!(
                "{} {} {}",
                state_dot(t.state),
                model.read(cx).task_label(t),
                truncate(&t.title, 30)
            ),
            None => "Thread".to_string(),
        };
        Some(name.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brief_shows_until_a_prompt_says_it() {
        assert!(shows_brief("Fix the login", false));
        assert!(!shows_brief("Fix the login", true));
        assert!(!shows_brief("", false));
        assert!(!shows_brief(" \n", false));
    }
}
