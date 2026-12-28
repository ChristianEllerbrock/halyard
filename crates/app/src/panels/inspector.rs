//! Right dock panel: details and actions for the selected task.

use super::commit_details::CommitDetailsView;
use super::linked;
use crate::file_links::{LinkCache, Places};
use crate::format::{fmt_tokens, state_label};
use crate::state::{AppModel, ModelEvent, OpenTarget};
use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::{AgentMode, TaskId, TaskState};
use orch_git::{DiffStat, MergeOutcome};

const MAX_RESULT: usize = 1000;

/// A task as it was when its diff was measured: it is measured again when this changes.
type SizeKey = (TaskId, DateTime<Utc>);

#[derive(Clone)]
struct Msg {
    text: String,
    error: bool,
}

#[allow(dead_code)]
pub struct InspectorPanel {
    model: Entity<AppModel>,
    shown: Option<TaskId>,
    message: Option<Msg>,
    /// The size line of the shown task's diff, `None` while it loads or if it cannot be read.
    size: Option<(SizeKey, Option<String>)>,
    /// The folded sections the user opened; kept for every task while Halyard runs.
    details_open: bool,
    result_open: bool,
    merging: bool,
    /// Task results with the files they name turned into links.
    links: LinkCache<TaskId, TaskState>,
    commit_details: Entity<CommitDetailsView>,
    focus_handle: FocusHandle,
}

impl InspectorPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |_, _, ev: &ModelEvent, cx| {
            if !matches!(ev, ModelEvent::Agent(_)) {
                cx.notify();
            }
        })
        .detach();
        Self {
            model,
            shown: None,
            message: None,
            size: None,
            details_open: false,
            result_open: false,
            merging: false,
            links: Default::default(),
            commit_details: cx.new(CommitDetailsView::new),
            focus_handle: cx.focus_handle(),
        }
    }

    fn links_mut(&mut self) -> &mut LinkCache<TaskId, TaskState> {
        &mut self.links
    }

    fn set_msg(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.message = Some(Msg {
            text: text.into(),
            error,
        });
        cx.notify();
    }

    fn cancel(&mut self, id: TaskId, cx: &mut Context<Self>) {
        match self.model.update(cx, |m, _| m.cancel_task(id)) {
            Ok(()) => self.set_msg("Cancelled", false, cx),
            Err(e) => self.set_msg(format!("{e:#}"), true, cx),
        }
    }

    fn start(&mut self, id: TaskId, cx: &mut Context<Self>) {
        match self.model.update(cx, |m, _| m.release_task(id)) {
            Ok(task) => match (task.state, task.error) {
                (TaskState::Backlog, Some(e)) => self.set_msg(e, true, cx),
                (TaskState::Backlog, None) => {
                    self.set_msg("Starts when its dependencies are done", false, cx)
                }
                _ => self.set_msg("Starting", false, cx),
            },
            Err(e) => self.set_msg(format!("{e:#}"), true, cx),
        }
    }

    fn retry(&mut self, id: TaskId, cx: &mut Context<Self>) {
        match self.model.update(cx, |m, _| m.retry_task(id)) {
            Ok(()) => self.set_msg("Retrying", false, cx),
            Err(e) => self.set_msg(format!("{e:#}"), true, cx),
        }
    }

    fn merge(&mut self, id: TaskId, cx: &mut Context<Self>) {
        if self.merging {
            return;
        }
        self.merging = true;
        self.set_msg("Merging…", false, cx);
        let job = self.model.read(cx).merge_task_async(id);
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |this, cx| {
                this.merging = false;
                match res {
                    Ok(MergeOutcome::Merged { .. }) => this.set_msg("Merged ✓", false, cx),
                    Ok(MergeOutcome::UpToDate) => this.set_msg("Nothing to merge", false, cx),
                    Ok(MergeOutcome::Conflict { files }) => {
                        this.set_msg(format!("Conflict in: {}", files.join(", ")), true, cx)
                    }
                    Err(e) => this.set_msg(format!("{e:#}"), true, cx),
                }
            });
        })
        .detach();
    }

    /// Measure the diff off the UI thread, unless that was done for the task as it is now.
    fn want_size(&mut self, key: SizeKey, cx: &mut Context<Self>) {
        if self.size.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        self.size = Some((key, None));
        let job = self.model.read(cx).diff_stat_async(key.0);
        cx.spawn(async move |this, cx| {
            let line = job.await.ok().map(|stat| size_line(&stat));
            let _ = this.update(cx, |this, cx| {
                // An answer for another task, or for this one as it was, is dropped.
                if let Some((k, shown)) = &mut this.size
                    && *k == key
                {
                    *shown = line;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn relative_time(t: DateTime<Utc>) -> String {
    let secs = (Utc::now() - t).num_seconds().max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}

/// The state as the Inspector says it: a held task in the queue says that too.
fn status_words(state: TaskState, held: bool) -> &'static str {
    if held && state == TaskState::Backlog {
        "Queued, held back"
    } else {
        state_label(state)
    }
}

/// "3 files, +14 −4". Binary files count as files and have no lines.
fn size_line(stat: &[DiffStat]) -> String {
    let sum = |lines: fn(&DiffStat) -> Option<u32>| -> u64 {
        stat.iter().filter_map(lines).map(u64::from).sum()
    };
    match stat.len() {
        0 => "No changes".into(),
        n => format!(
            "{n} {}, +{} −{}",
            if n == 1 { "file" } else { "files" },
            sum(|f| f.added),
            sum(|f| f.removed)
        ),
    }
}

/// The clickable line over a folded section.
fn fold_header(id: &'static str, label: &'static str, open: bool, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .text_sm()
        .cursor_pointer()
        .child(
            Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .xsmall()
            .text_color(theme.muted_foreground),
        )
        .child(label)
}

fn field(label: &'static str, value: impl IntoElement, muted: Hsla) -> gpui_kit::gpui::Div {
    div()
        .flex()
        .flex_row()
        .gap_2()
        .child(
            div()
                .w_24()
                .flex_none()
                .text_xs()
                .text_color(muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().text_sm().child(value))
}

impl gpui_kit::base::dock::Panel for InspectorPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "inspector"
    }
}

impl Panel for InspectorPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Inspector".into())
    }
}

impl EventEmitter<PanelEvent> for InspectorPanel {}

impl Focusable for InspectorPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl InspectorPanel {
    fn render_body(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let model = self.model.clone();
        let (selected, task, pending) = {
            let m = model.read(cx);
            let sel = m.selected_task();
            (
                sel,
                sel.and_then(|id| m.task(id)).cloned(),
                sel.is_some_and(|id| m.merge_pending(id)),
            )
        };
        if selected != self.shown {
            self.shown = selected;
            self.message = None;
            self.size = None;
        }
        let (Some(id), Some(task)) = (selected, task) else {
            return div()
                .size_full()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Select a task to see details.")
                .into_any_element();
        };
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();

        let label = self.model.read(cx).task_label(&task);
        let mode = match task.mode {
            AgentMode::Headless => "headless",
            AgentMode::Interactive => "interactive",
            AgentMode::Acp => "ACP",
        };
        let mut col = div()
            .id("inspector-body")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_1p5()
                    .child(
                        div()
                            .pt(crate::zoom::zpx(2.))
                            .child(crate::format::number_pill(label, &theme)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD)
                            .child(task.title.clone()),
                    ),
            );
        let places = Places {
            worktree: task
                .worktree
                .as_ref()
                .map(|w| w.to_string_lossy().into_owned()),
            root: self.model.read(cx).project_root(task.project_id),
            project: Some(task.project_id),
            task: Some(id),
            kept: self.model.read(cx).kept_dir(id),
        };
        if task.state == TaskState::Note {
            return col
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("note-hand-over")
                                .primary()
                                .label("Hand to orchestrator")
                                .on_click(move |_, _, cx| crate::note_dialog::hand_over(id, cx)),
                        )
                        .child(Button::new("note-edit").label("Edit note").on_click(
                            move |_, window, cx| crate::note_dialog::ask_edit(id, window, cx),
                        )),
                )
                .child(field("State", "note, not planned yet", muted))
                .child(field("Kind", orch_runtime::note_kind(&task), muted))
                .child(field("Created", relative_time(task.created_at), muted))
                .child(linked::markdown(
                    "inspector-note",
                    task.description,
                    &places,
                ))
                .into_any_element();
        }
        col = col.child(
            div()
                .text_sm()
                .font_weight(gpui_kit::gpui::FontWeight::MEDIUM)
                .child(status_words(task.state, task.held)),
        );
        // Also on a queued task that could not start, not only on a failed one.
        if let Some(e) = &task.error {
            col = col.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.red)
                    .child(e.clone()),
            );
        }
        if let Some((scope, set)) = self.model.read(cx).credential_request(id) {
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.warning)
                            .child(format!("Needs credentials: {set}")),
                    )
                    .child(
                        Button::new("enter-credentials")
                            .small()
                            .primary()
                            .label("Enter\u{2026}")
                            .on_click(move |_, window, cx| {
                                let set = Some(set.clone());
                                crate::credentials_dialog::ask(scope, set, window, cx)
                            }),
                    ),
            );
        }
        if pending {
            col = col.child(
                div()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.warning)
                    .bg(theme.warning.opacity(0.15))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child("The orchestrator wants to merge this task."),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                Button::new("merge-approve")
                                    .primary()
                                    .label("Approve")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.model.update(cx, |m, cx| m.answer_merge(id, true, cx));
                                    })),
                            )
                            .child(Button::new("merge-decline").label("Decline").on_click(
                                cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.model.update(cx, |m, cx| m.answer_merge(id, false, cx));
                                }),
                            )),
                    ),
            );
        }

        let state = task.state;
        let can_cancel = matches!(
            state,
            TaskState::Backlog | TaskState::Running | TaskState::Review
        );
        let can_start = state == TaskState::Backlog && task.held;
        let can_retry = matches!(state, TaskState::Failed | TaskState::Cancelled);
        let can_merge = state == TaskState::Review;
        let can_diff =
            matches!(state, TaskState::Review | TaskState::Done) && task.branch.is_some();

        let mut actions = div().flex().flex_row().flex_wrap().gap_2();
        if can_start {
            actions = actions.child(
                Button::new("act-start")
                    .label("Start")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.start(id, cx))),
            );
        }
        if can_cancel {
            actions = actions.child(
                Button::new("act-cancel")
                    .label("Cancel")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.cancel(id, cx))),
            );
        }
        if can_retry {
            actions = actions.child(
                Button::new("act-retry")
                    .label("Retry")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.retry(id, cx))),
            );
        }
        if can_merge {
            actions = actions.child(
                Button::new("act-merge")
                    .primary()
                    .label("Merge")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.merge(id, cx))),
            );
        }
        if can_diff {
            actions = actions.child(Button::new("act-open-diff").label("Open diff").on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.model
                        .update(cx, |m, cx| m.open(OpenTarget::TaskDiff { task: id }, cx));
                }),
            ));
        }
        if can_cancel || can_retry || can_merge || can_diff {
            col = col.child(actions);
        }
        if let Some(msg) = &self.message {
            let color = if msg.error {
                theme.red
            } else {
                theme.foreground
            };
            col = col.child(div().text_sm().text_color(color).child(msg.text.clone()));
        }

        if can_diff {
            self.want_size((id, task.updated_at), cx);
        } else {
            self.size = None;
        }
        if let Some((_, Some(line))) = &self.size {
            col = col.child(div().text_xs().text_color(muted).child(line.clone()));
        }

        col = col
            .child(field("Agent", task.agent.clone(), muted))
            .child(field(
                "Model",
                self.model
                    .read(cx)
                    .task_model(&task)
                    .unwrap_or_else(|| "default".into()),
                muted,
            ))
            .child(field(
                "Difficulty",
                task.difficulty.map_or("not set", |d| d.as_str()),
                muted,
            ));
        if let Some(b) = &task.base {
            col = col.child(field(
                "Merges into",
                div().font_family(mono.clone()).child(b.clone()),
                muted,
            ));
        }
        col = col.child(field(
            "Depends on",
            if task.depends_on.is_empty() {
                "none".to_string()
            } else {
                task.depends_on.len().to_string()
            },
            muted,
        ));
        if let Some(c) = task.cost_usd {
            col = col.child(field("Cost", format!("${c:.4}"), muted));
        }
        if let Some(t) = task.tokens {
            col = col.child(field("Tokens", fmt_tokens(t), muted));
        }
        col = col.child(field("Updated", relative_time(task.updated_at), muted));
        if let Some(n) = &task.note {
            let text = match n.text.as_str() {
                "" => n.title.clone(),
                text => format!("**{}**\n\n{text}", n.title),
            };
            col = col.child(field(
                "Your note",
                linked::markdown("inspector-note", text, &places),
                muted,
            ));
        }

        col = col.child(
            fold_header("inspector-details", "Details", self.details_open, &theme).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.details_open = !this.details_open;
                    cx.notify();
                }),
            ),
        );
        if self.details_open {
            col = col.child(field("Mode", mode, muted));
            if let Some(b) = &task.branch {
                col = col.child(field(
                    "Branch",
                    div().font_family(mono.clone()).child(b.clone()),
                    muted,
                ));
            }
            if let Some(w) = &task.worktree {
                col = col.child(field(
                    "Worktree",
                    div()
                        .font_family(mono.clone())
                        .text_ellipsis_start()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(w.display().to_string()),
                    muted,
                ));
            }
            if let Some(s) = &task.session_id {
                col = col.child(field(
                    "Session",
                    s.chars().take(8).collect::<String>(),
                    muted,
                ));
            }
            col = col.child(field("Created", relative_time(task.created_at), muted));
        }

        if let Some(r) = &task.result {
            col = col.child(
                fold_header("inspector-result-fold", "Result", self.result_open, &theme).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.result_open = !this.result_open;
                        cx.notify();
                    }),
                ),
            );
            if self.result_open {
                let r: String = r.chars().take(MAX_RESULT).collect();
                if self.links.want(id, &r, task.state) {
                    let jobs = vec![(id, r.clone())];
                    linked::work_out(places.clone(), jobs, task.state, Self::links_mut, cx);
                }
                let shown = self.links.shown(id, &r).to_string();
                col = col.child(div().min_w_0().text_sm().child(linked::markdown(
                    "inspector-result",
                    shown,
                    &places,
                )));
            }
        }
        col.into_any_element()
    }
}

impl Render for InspectorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Side docks sit on the lighter panel surface, as in Zed.
        let bg = cx.theme().sidebar;
        if self.model.read(cx).selected_commit().is_some() {
            return div()
                .size_full()
                .bg(bg)
                .child(self.commit_details.clone())
                .into_any_element();
        }
        let body = self.render_body(cx);
        div().size_full().bg(bg).child(body).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{size_line, status_words};
    use orch_core::model::TaskState;
    use orch_git::DiffStat;

    fn file(added: Option<u32>, removed: Option<u32>) -> DiffStat {
        DiffStat {
            path: "a".into(),
            added,
            removed,
        }
    }

    #[test]
    fn says_how_big_a_diff_is() {
        assert_eq!(size_line(&[]), "No changes");
        assert_eq!(size_line(&[file(Some(2), Some(0))]), "1 file, +2 −0");
        let three = [
            file(Some(10), Some(1)),
            file(Some(4), Some(3)),
            file(None, None),
        ];
        assert_eq!(size_line(&three), "3 files, +14 −4");
    }

    #[test]
    fn says_that_a_queued_task_is_held() {
        assert_eq!(status_words(TaskState::Backlog, true), "Queued, held back");
        assert_eq!(status_words(TaskState::Backlog, false), "Queued");
        assert_eq!(status_words(TaskState::Cancelled, true), "Cancelled");
    }
}
