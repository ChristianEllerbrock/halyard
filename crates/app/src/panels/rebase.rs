//! Center tab: interactive rebase. The commits after the one clicked in the Graph, newest first;
//! each is picked, reworded, squashed or dropped, and dragged to another place. Nothing happens
//! before "Start Rebase".

use super::history::avatar;
use super::projects::switch_error_note;
use crate::avatars::Avatars;
use crate::format::selection_bg;
use crate::rebase_plan::{Action, Plan};
use crate::state::{AppModel, CenterView, ModelEvent, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, Theme};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyElement, App, AppContext as _, Context, DragMoveEvent, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div,
};
use orch_core::model::ProjectId;
use std::collections::HashMap;

const ROW_H: f32 = 34.;
const AVATAR: f32 = 22.;

pub struct RebasePanel {
    project: ProjectId,
    /// The commit to rebase onto.
    commit: String,
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    plan: Option<Plan>,
    error: Option<String>,
    /// The branch is no longer where it was when the user began to arrange the commits.
    stale: bool,
    /// Counts the reads; only the last one is shown.
    read: usize,
    selected: usize,
    /// The row a dragged one is over.
    over: Option<usize>,
    /// The fields of reworded commits, by commit.
    fields: HashMap<String, Entity<TextareaState>>,
    running: bool,
}

/// What dragging a row carries.
struct RowDrag {
    panel: EntityId,
    from: usize,
    subject: SharedString,
}

/// The row's message under the pointer.
struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .max_w(zpx(420.))
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.primary)
            .bg(theme.popover)
            .text_sm()
            .text_color(theme.foreground)
            .truncate()
            .child(self.0.clone())
    }
}

impl RebasePanel {
    pub fn new(project: ProjectId, commit: String, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        cx.observe(&Avatars::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.subscribe(&model, |this, _, ev, cx| match ev {
            ModelEvent::RepoChanged(p) if *p == this.project => this.reload(cx),
            ModelEvent::BranchSwitch => this.on_switched(cx),
            _ => {}
        })
        .detach();
        let mut this = Self {
            project,
            commit,
            model,
            focus_handle: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            plan: None,
            error: None,
            stale: false,
            read: 0,
            selected: 0,
            over: None,
            fields: HashMap::new(),
            running: false,
        };
        this.reload(cx);
        this
    }

    pub fn target(&self) -> OpenTarget {
        OpenTarget::Rebase {
            project: self.project,
            commit: self.commit.clone(),
        }
    }

    fn short(&self) -> String {
        self.commit.chars().take(7).collect()
    }

    /// Read the commits again. What the user arranged stays; if it no longer fits, that is said.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.read += 1;
        let read = self.read;
        let job = self
            .model
            .read(cx)
            .rebase_range(self.project, self.commit.clone());
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.read != read {
                    return;
                }
                let touched = this.plan.as_ref().filter(|p| p.touched());
                match (res, touched) {
                    (Ok(range), Some(plan)) => {
                        this.stale =
                            (&range.head, &range.branch) != (&plan.range.head, &plan.range.branch);
                    }
                    (Err(_), Some(_)) => this.stale = true,
                    (Ok(range), None) => {
                        this.selected = this.selected.min(range.commits.len().saturating_sub(1));
                        this.plan = Some(Plan::new(range));
                        (this.error, this.stale) = (None, false);
                    }
                    (Err(e), None) => {
                        this.plan = None;
                        this.error = Some(format!("{e:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Back to the commits as they are.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.plan = None;
        self.fields.clear();
        self.selected = 0;
        self.reload(cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        let target = self.target();
        self.model.update(cx, |m, cx| m.close_target(target, cx));
    }

    /// The rebase is over: done, or refused with the reason shown above the commits.
    fn on_switched(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        if self.running && model.switching().is_none() {
            self.running = false;
            if model.switch_error(self.project).is_none() {
                self.close(cx);
            }
        }
        cx.notify();
    }

    fn set_action(
        &mut self,
        ix: usize,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) = &mut self.plan else { return };
        let Some(row) = plan.rows.get_mut(ix) else {
            return;
        };
        row.action = action;
        self.selected = ix;
        cx.notify();
        let id = row.commit.id.clone();
        self.sync_fields(window, cx);
        let Some(plan) = &self.plan else { return };
        if action != Action::Reword {
            window.focus(&self.focus_handle, cx);
            return;
        }
        let field = match self.fields.get(&id) {
            Some(field) => field.clone(),
            None => {
                let text = plan.joined_message(ix);
                let field = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .placeholder("Commit message")
                        .default_value(text)
                        .rows(6)
                });
                let commit = id.clone();
                cx.subscribe_in(
                    &field,
                    window,
                    move |this, field, ev: &InputEvent, _, cx| {
                        if matches!(ev, InputEvent::Change) {
                            let text = field.read(cx).value().to_string();
                            let rows = this.plan.iter_mut().flat_map(|p| &mut p.rows);
                            for row in rows.filter(|r| r.commit.id == commit) {
                                row.message = Some(text.clone());
                            }
                            cx.notify();
                        }
                    },
                )
                .detach();
                self.fields.insert(id, field.clone());
                field
            }
        };
        window.focus(&field.focus_handle(cx), cx);
    }

    /// A message nobody edited yet follows what is squashed into its commit.
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = &self.plan else { return };
        for (ix, row) in plan.rows.iter().enumerate() {
            if let Some(field) = self.fields.get(&row.commit.id)
                && row.message.is_none()
            {
                let text = plan.joined_message(ix);
                if *field.read(cx).value() != *text {
                    field.update(cx, |f, cx| f.set_value(text, window, cx));
                }
            }
        }
    }

    fn move_row(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(plan) = &mut self.plan {
            plan.move_row(from, to);
            self.sync_fields(window, cx);
            self.selected = to;
            self.scroll.scroll_to_item(to);
            cx.notify();
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keys belong to a message field while the cursor is in it.
        if !self.focus_handle.is_focused(window) || self.running {
            return;
        }
        let count = self.plan.as_ref().map_or(0, |p| p.rows.len());
        if count == 0 {
            return;
        }
        let (at, keys) = (self.selected, ev.keystroke.modifiers);
        let to = match ev.keystroke.key.as_str() {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(count - 1),
            key if !keys.modified() || keys.shift => {
                if let Some(action) = Action::from_key(key) {
                    self.set_action(at, action, window, cx);
                    // Or the letter would be typed into the message.
                    window.prevent_default();
                    cx.stop_propagation();
                }
                return;
            }
            _ => return,
        };
        if keys.secondary(cx) {
            self.move_row(at, to, window, cx);
        } else {
            self.selected = to;
            self.scroll.scroll_to_item(to);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = &self.plan else { return };
        let Ok(new) = plan.result() else { return };
        let (range, rewrite) = (plan.range.clone(), plan.rewrite(&new));
        let model = self.model.read(cx);
        let tasks = model.tasks_under_way_from(self.project, &range.branch);
        let concerns = crate::rebase::concerns(&range.branch, rewrite, tasks);
        let title = format!("Rebase {}?", range.branch);
        let this = cx.entity().downgrade();
        crate::rebase::ask(title, "Rebase", concerns, window, cx, move |cx| {
            let (range, new) = (range.clone(), new.clone());
            let _ = this.update(cx, |this, cx| {
                if this.running || this.model.read(cx).switching().is_some() {
                    return;
                }
                this.running = true;
                let project = this.project;
                this.model
                    .update(cx, |m, cx| m.rebase_steps(project, range, new, cx));
            });
        });
    }

    /// What there is to say under the commits, and whether the rebase can start.
    fn state(&self, cx: &App) -> (Option<String>, bool) {
        let Some(plan) = &self.plan else {
            return (None, false);
        };
        if self.stale {
            let text = format!(
                "\"{}\" has changed since. Reset lists its commits as they are now.",
                plan.range.branch
            );
            return (Some(text), false);
        }
        if self.running {
            return (Some("Rebasing\u{2026}".into()), false);
        }
        let busy = self.model.read(cx).switching().is_some();
        match plan.result() {
            Err(e) => (Some(e), false),
            Ok(new) => (None, !busy && plan.rewrite(&new).commits > 0),
        }
    }

    fn row(&self, ix: usize, plan: &Plan, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = &plan.rows[ix];
        let c = &row.commit;
        let subject: SharedString = match (&row.message, row.action) {
            (Some(m), Action::Reword) => m.trim(),
            _ => c.message.trim(),
        }
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
        .into();
        let color = action_color(row.action, theme);
        let this = cx.entity().downgrade();
        let current = row.action;
        let choose = Button::new(("rebase-action", ix))
            .small()
            .outline()
            .w(zpx(96.))
            .border_color(color)
            .label(row.action.label())
            .dropdown_caret(true)
            .disabled(self.running)
            .dropdown_menu(move |mut menu, _, _| {
                for action in Action::ALL {
                    let this = this.clone();
                    menu = menu.item(
                        PopupMenuItem::new(action.label())
                            .checked(action == current)
                            .on_click(move |_, window, cx| {
                                let _ = this
                                    .update(cx, |this, cx| this.set_action(ix, action, window, cx));
                            }),
                    );
                }
                menu
            });
        let agent = self
            .model
            .read(cx)
            .task_for_commit_subject(self.project, &subject)
            .map(|t| t.agent.clone());
        let picture = avatar(&c.author, &c.email, agent.as_deref(), AVATAR, theme, cx);
        let into = (row.action == Action::Squash)
            .then(|| plan.target(ix))
            .flatten()
            .map(|t| format!("into {}", plan.rows[t].commit.short));
        let selected = ix == self.selected;
        let hover = theme.list_hover;
        let faded = matches!(row.action, Action::Drop | Action::Squash);
        let line = div()
            .id(("rebase-line", ix))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded_sm()
            .cursor_grab()
            .when(selected, |d| d.bg(selection_bg(theme)))
            .when(!selected, |d| d.hover(move |s| s.bg(hover)))
            .when(row.action == Action::Squash, |d| d.pl(zpx(26.)))
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(faded, |d| d.text_color(theme.muted_foreground))
                    .when(row.action == Action::Drop, |d| d.line_through())
                    .child(subject.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(into),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(c.short.clone()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = ix;
                window.focus(&this.focus_handle, cx);
                cx.notify();
            }))
            .when(!self.running, |d| {
                let drag = RowDrag {
                    panel: cx.entity_id(),
                    from: ix,
                    subject,
                };
                d.on_drag(drag, |drag, _, _, cx| {
                    cx.new(|_| DragLabel(drag.subject.clone()))
                })
            });
        let field = (row.action == Action::Reword)
            .then(|| self.fields.get(&c.id))
            .flatten();
        let count = plan.squashed(ix).len() + 1;
        // Where a dragged row would land.
        let over = (self.over == Some(ix) && cx.has_active_drag()).then(|| {
            let mark = div()
                .absolute()
                .left_0()
                .right_0()
                .h(zpx(2.))
                .bg(theme.primary);
            match self.selected > ix {
                true => mark.top(zpx(-2.)),
                false => mark.bottom(zpx(-2.)),
            }
        });
        div()
            .id(("rebase-row", ix))
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(zpx(ROW_H))
                    .child(choose)
                    .child(line),
            )
            .children(field.map(|field| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pl(zpx(104.))
                    .py_1()
                    .child(Textarea::new(field).disabled(self.running))
                    .when(count > 1, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "Replaces the messages of the {count} commits that become one here."
                                )),
                        )
                    })
            }))
            .children(over)
            .on_drag_move(
                cx.listener(move |this, ev: &DragMoveEvent<RowDrag>, _, cx| {
                    let drag = ev.drag(cx);
                    if drag.panel != cx.entity_id() {
                        return;
                    }
                    let from = drag.from;
                    let inside = ev.bounds.contains(&ev.event.position);
                    let over = match inside {
                        true => (ix != from).then_some(ix),
                        // Another row takes it over, unless the pointer left them all.
                        false if this.over == Some(ix) => None,
                        false => return,
                    };
                    if (this.over, this.selected) != (over, from) {
                        (this.over, this.selected) = (over, from);
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(move |this, drag: &RowDrag, window, cx| {
                this.over = None;
                if drag.panel == cx.entity_id() {
                    this.move_row(drag.from, ix, window, cx);
                    window.focus(&this.focus_handle, cx);
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

fn action_color(action: Action, theme: &Theme) -> Hsla {
    match action {
        Action::Pick => theme.green,
        Action::Reword => theme.blue,
        Action::Squash => theme.yellow,
        Action::Drop => theme.red,
    }
}

fn plural(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

impl gpui_kit::base::dock::Panel for RebasePanel {
    fn panel_name(&self) -> &'static str {
        "rebase"
    }

    fn dump(&self, _: &App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::RebaseInfo {
                project: self.project,
                commit: self.commit.clone(),
            },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(CenterView::Target(self.target()), active, cx);
        if active {
            self.reload(cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(CenterView::Target(self.target()), false, cx);
    }
}

impl Panel for RebasePanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        let name = format!("Rebase onto {}", self.short());
        crate::tab_menu::tab_title(
            SharedString::from(self.model.read(cx).repo_tab(self.project, &name)),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for RebasePanel {}

impl Focusable for RebasePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RebasePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let (note, can_start) = self.state(cx);
        let touched = self.plan.as_ref().is_some_and(|p| p.touched());
        let cancel = |id: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .small()
                .outline()
                .danger()
                .label("Cancel Rebase")
                .disabled(self.running)
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
        };
        let what = self.plan.as_ref().map(|p| {
            format!(
                "Rebasing {} of {} onto",
                plural(p.rows.len(), "commit"),
                p.range.branch
            )
        });
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Interactive Rebase"),
            )
            .children(what.map(|t| div().min_w_0().truncate().text_sm().child(t)))
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .rounded_sm()
                    .bg(selection_bg(&theme))
                    .text_sm()
                    .font_family(theme.mono_font_family.clone())
                    .child(self.short()),
            )
            .child(div().flex_1())
            .child(cancel("rebase-cancel-top", cx));

        let merges = self.plan.as_ref().map_or(0, |p| p.range.merges);
        let empty = self.plan.as_ref().is_some_and(|p| p.rows.is_empty());
        let status = match (&self.error, &self.plan) {
            (Some(e), _) => Some((e.clone(), theme.red)),
            (None, None) => Some(("Loading commits\u{2026}".into(), muted)),
            _ if empty => Some(("The branch has no commits after this one.".into(), muted)),
            _ => None,
        };
        let rows: Vec<AnyElement> = match &self.plan {
            Some(plan) => (0..plan.rows.len())
                .map(|ix| self.row(ix, plan, &theme, cx))
                .collect(),
            None => Vec::new(),
        };
        let list = div()
            .id("rebase-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_3()
            .text_sm()
            .children(status.map(|(text, color)| div().text_color(color).child(text)))
            .children(rows);

        let secondary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let key = |key: String, rest: &'static str| {
            div()
                .flex()
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(key),
                )
                .child(rest)
        };
        let shortcuts = div()
            .flex()
            .flex_wrap()
            .gap_x_3()
            .text_xs()
            .text_color(muted)
            .child(key("P".into(), "ick"))
            .child(key("R".into(), "eword"))
            .child(key("S".into(), "quash"))
            .child(key("D".into(), "rop"))
            .child(key(format!("{secondary} + \u{2191}"), "\u{a0}Move up"))
            .child(key(format!("{secondary} + \u{2193}"), "\u{a0}Move down"));
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(note.map(|n| div().text_sm().text_color(theme.yellow).child(n)))
                    .child(shortcuts),
            )
            .child(
                Button::new("rebase-reset")
                    .small()
                    .outline()
                    .label("Reset")
                    .disabled(self.running || !(touched || self.stale))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                        this.reset(cx)
                    })),
            )
            .child(cancel("rebase-cancel", cx))
            .child(
                Button::new("rebase-start")
                    .small()
                    .primary()
                    .label("Start Rebase")
                    .disabled(!can_start)
                    .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            );

        let hint = |text: String| {
            div()
                .flex_none()
                .px_4()
                .pt_2()
                .text_xs()
                .text_color(muted)
                .child(text)
        };
        div()
            .id("rebase")
            .size_full()
            .bg(theme.background)
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .child(head)
            .children(
                switch_error_note(self.project, "rebase", cx)
                    .map(|e| div().flex_none().px_4().pt_2().child(e)),
            )
            .when(merges > 0, |d| {
                d.child(hint(format!(
                    "{} not kept: the commits line up one after another.",
                    match merges {
                        1 => "1 merge commit is".to_string(),
                        n => format!("{n} merge commits are"),
                    }
                )))
            })
            .child(list)
            .child(foot)
    }
}
