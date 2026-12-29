//! Kanban board of the tasks of the selected project, or of all projects of the selected
//! workspace.

use crate::format::fmt_tokens;
use crate::panels::tool_view::{self, ToolKind};
use crate::review::Review;
use crate::state::{AppModel, CenterView, Lane, ModelEvent, OpenTarget};
use crate::steps::Progress;
use crate::zoom::zpx;
use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::{ActiveTheme as _, Icon, Theme};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyElement, AnyView, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, font, px, relative,
};
use orch_core::model::{AgentEventKind, NoteKind, Task, TaskId, TaskState};
use orch_core::task_engine::dependency_met;
use std::collections::HashMap;
use std::time::Duration;

const DONE_LIMIT: usize = 10;
/// Characters of a title or error that a card lays out; its line limit does the visible cut.
const CARD_TEXT_LIMIT: usize = 500;

pub struct BoardPanel {
    model: Entity<AppModel>,
    activity: HashMap<TaskId, (String, DateTime<Utc>)>,
    show_done: bool,
    hovered: Option<TaskId>,
    focus_handle: FocusHandle,
}

impl BoardPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            if let ModelEvent::Agent(e) = event
                && let Some(line) = activity_line(&e.kind)
            {
                this.activity.insert(e.task_id, (line, Utc::now()));
            }
            cx.notify();
        })
        .detach();
        // Tick so elapsed times stay current.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            model,
            activity: HashMap::new(),
            show_done: false,
            hovered: None,
            focus_handle: cx.focus_handle(),
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// `s` as a card shows it: cut far beyond what its lines can hold.
fn card_text(s: &str) -> String {
    if s.chars().count() > CARD_TEXT_LIMIT {
        format!("{}\u{2026}", truncate(s, CARD_TEXT_LIMIT))
    } else {
        s.to_string()
    }
}

/// A failed task's error as one paragraph: the card wraps it itself.
fn error_text(error: Option<&str>) -> String {
    let lines: Vec<&str> = error
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        "Failed".into()
    } else {
        card_text(&lines.join(" "))
    }
}

/// The width at 100 % of a lane narrowed to its header, or `None` for a lane that shares the
/// Board's width: one with cards, and every lane while none has any.
fn narrow_width(lane: Lane, cards: usize, any_cards: bool) -> Option<f32> {
    if cards > 0 || !any_cards {
        return None;
    }
    // Dot, title and count; Queued has its "+" button too.
    Some(match lane {
        Lane::Queued => 134.,
        Lane::Working => 112.,
        Lane::NeedsYou => 125.,
        Lane::InReview => 115.,
        Lane::ReadyToMerge => 155.,
        Lane::Done => 95.,
    })
}

/// A tooltip with all of a text that a card may cut.
pub fn full_text(text: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |window, cx| {
        gpui_kit::component::tooltip::Tooltip::new(text.clone())
            .max_w(zpx(420.))
            .build(window, cx)
    }
}

/// Status text of a queued card, from the titles of its unsatisfied dependencies.
fn waiting_text(unsatisfied_titles: &[&str]) -> String {
    match unsatisfied_titles {
        [] => "Ready to start".into(),
        [one] => format!("Waiting on {}", truncate(one, 30)),
        [first, rest @ ..] => format!("Waiting on {} +{}", truncate(first, 24), rest.len()),
    }
}

/// A dependency title for a chip: cut at 24 characters with an ellipsis.
fn chip_title(title: &str) -> String {
    if title.chars().count() > 24 {
        format!("{}\u{2026}", truncate(title, 24))
    } else {
        title.to_string()
    }
}

/// The board's tasks and what they depend on (which may be in a project not shown).
type TaskInfo = HashMap<TaskId, (Task, Lane)>;

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|p| !p.is_empty())
        .unwrap_or(path)
}

/// One-line description of what an agent is doing, for the card footer.
pub(crate) fn activity_line(kind: &AgentEventKind) -> Option<String> {
    match kind {
        AgentEventKind::ToolStart { name, input, .. } => {
            let info = tool_view::classify(name, input);
            let verb = match info.kind {
                ToolKind::Read => "Reading",
                ToolKind::Write => "Writing",
                ToolKind::Edit => "Editing",
                ToolKind::Run => "Running",
                ToolKind::Search => "Searching",
                ToolKind::List => "Listing",
                ToolKind::Fetch => "Fetching",
                ToolKind::Plan => "Planning",
                // What it is for is in the row above.
                ToolKind::Agent => "Delegating",
                ToolKind::Other => info.label.as_str(),
            };
            let object = match info.kind {
                ToolKind::Read | ToolKind::Write | ToolKind::Edit => info
                    .path
                    .as_deref()
                    .or(info.target.as_deref())
                    .map(|p| file_name(p).to_string()),
                ToolKind::Plan | ToolKind::Agent | ToolKind::Other => None,
                _ => info.target.as_deref().map(|t| truncate(t, 40)),
            };
            Some(match object {
                Some(o) if !o.is_empty() => format!("{verb} {o}"),
                _ => verb.to_string(),
            })
        }
        AgentEventKind::Text { text, .. } => text
            .lines()
            .rev()
            .map(str::trim)
            // The card shows the step on its own.
            .find(|l| !l.is_empty() && crate::steps::parse_line(l).is_none())
            .map(|l| truncate(l, 60)),
        AgentEventKind::Error { message } => Some(message.clone()),
        _ => None,
    }
}

/// Relative time: "now", "5m ago", "3h ago", "2d ago".
pub(crate) fn ago(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - t).num_seconds().max(0);
    if secs < 60 {
        "now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

fn lane_color(lane: Lane, theme: &Theme) -> Hsla {
    match lane {
        Lane::Queued | Lane::Done => theme.muted_foreground,
        Lane::Working => theme.info,
        Lane::NeedsYou => theme.danger,
        Lane::InReview => theme.warning,
        Lane::ReadyToMerge => theme.success,
    }
}

fn lane_icon(lane: Lane) -> IconName {
    match lane {
        // Working draws a spinner instead (see `card`).
        Lane::Working => IconName::LoaderCircle,
        Lane::NeedsYou => IconName::CircleAlert,
        Lane::InReview | Lane::Queued => IconName::Clock,
        Lane::ReadyToMerge => IconName::GitMerge,
        Lane::Done => IconName::CircleCheck,
    }
}

/// The footer's icon and color of a task in review: calm while the orchestrator sees to it,
/// a warning when the user has to.
fn review_look(review: Review, theme: &Theme) -> (IconName, Hsla) {
    match review {
        Review::Reviewing => (IconName::Eye, theme.info),
        Review::Queued => (IconName::Hourglass, theme.muted_foreground),
        Review::Idle => (IconName::CirclePause, theme.warning),
        Review::NoOrchestrator => (IconName::PowerOff, theme.warning),
    }
}

/// "Step 3 of 6 · Run the tests" over a bar: the finished steps full, the current one faded.
fn subagents_row(id: TaskId, titles: &[&str], theme: &Theme) -> impl IntoElement + use<> {
    let text = match titles {
        [one] if !one.is_empty() => format!("Sub-agent: {one}"),
        [_] => "1 sub-agent".to_string(),
        many => format!("{} sub-agents", many.len()),
    };
    // What each is for; narrow lanes cut the text of a single one off, too.
    let whole = SharedString::from(titles.join("\n"));
    div()
        .id(SharedString::from(format!("subagents-{id}")))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx)
        })
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .pl(zpx(28.))
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Icon::new(IconName::Bot).xsmall())
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text),
        )
}

fn progress_row(id: TaskId, p: &Progress, theme: &Theme) -> impl IntoElement + use<> {
    let share = |steps: usize| relative(steps as f32 / p.total as f32);
    let active = usize::from(p.done < p.total);
    let text = p.line();
    let whole = SharedString::from(text.clone());
    div()
        .id(SharedString::from(format!("steps-{id}")))
        // Narrow lanes cut the text off.
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(window, cx)
        })
        .flex()
        .flex_col()
        .gap_1()
        .pl(zpx(28.))
        .text_xs()
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .w_full()
                .h(zpx(4.))
                .rounded_full()
                .overflow_hidden()
                .bg(theme.muted_foreground.opacity(0.25))
                .child(div().h_full().w(share(p.done)).bg(theme.info))
                .child(div().h_full().w(share(active)).bg(theme.info.opacity(0.45))),
        )
}

impl gpui_kit::base::dock::Panel for BoardPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "board"
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(CenterView::Target(OpenTarget::Board), active, cx);
    }
}

impl Panel for BoardPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for BoardPanel {}

impl Focusable for BoardPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BoardPanel {
    /// A note's card: its kind and title, and the button that hands it over.
    fn note_card(&self, task: &Task, cx: &mut Context<Self>) -> AnyElement {
        let id = task.id;
        let theme = cx.theme();
        let m = self.model.read(cx);
        let selected = m.selected_task() == Some(id);
        let handed = m.handed_over(id);
        let bug = task.note.as_ref().is_some_and(|n| n.kind == NoteKind::Bug);
        let (icon, color, kind) = if bug {
            (IconName::Bug, theme.danger, "Bug")
        } else {
            (IconName::StickyNote, theme.info, "Task")
        };
        let muted = theme.muted_foreground;
        let hover_border = muted.opacity(0.5);
        let model = self.model.clone();
        div()
            .id(SharedString::from(format!("card-{id}")))
            .flex()
            .flex_none()
            .flex_col()
            .gap_1p5()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_dashed()
            .border_color(muted.opacity(0.35))
            .when(selected, |el| el.bg(crate::format::selection_bg(theme)))
            .when(!selected, |el| el.hover(|s| s.border_color(hover_border)))
            .cursor_pointer()
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.select_task(Some(id), cx)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(Icon::new(icon).small().text_color(color))
                    .child(crate::format::number_pill(m.task_label(task), theme))
                    .child(div().text_color(color).child(kind))
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(ago(task.updated_at, Utc::now())),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("title-{id}")))
                    .tooltip(full_text(task.title.clone().into()))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(card_text(&task.title)),
            )
            .child(
                div().flex().flex_row().child(
                    Button::new(SharedString::from(format!("hand-{id}")))
                        .xsmall()
                        .icon(IconName::Send)
                        .label(if handed {
                            "Hand over again"
                        } else {
                            "Hand to orchestrator"
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::note_dialog::hand_over(id, cx);
                        }),
                ),
            )
            .into_any_element()
    }

    fn card(
        &self,
        task: &Task,
        lane: Lane,
        info: &TaskInfo,
        dependents: &HashMap<TaskId, Vec<TaskId>>,
        linked: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = task.id;
        let theme = cx.theme();
        let now = Utc::now();
        let selected = self.model.read(cx).selected_task() == Some(id);
        let color = lane_color(lane, theme);
        let wants = self.model.read(cx).credential_request(id);
        let live = if lane == Lane::Working {
            self.activity.get(&id)
        } else {
            None
        };
        // (id, title, whether it no longer holds this task back, lane)
        let deps: Vec<(TaskId, &str, bool, Lane)> = task
            .depends_on
            .iter()
            .filter_map(|d| info.get(d))
            .map(|(d, l)| (d.id, d.title.as_str(), dependency_met(task, d), *l))
            .collect();
        let review = {
            let m = self.model.read(cx);
            m.review(task, cx).filter(|_| lane == Lane::InReview)
        };
        let (icon, status_color) = match review {
            Some(review) => review_look(review, theme),
            None => (lane_icon(lane), color),
        };
        let status = match lane {
            Lane::NeedsYou | Lane::InReview if wants.is_some() => {
                format!(
                    "Needs credentials: {}",
                    wants.as_ref().map_or("", |(_, set)| set)
                )
            }
            Lane::Working => live
                .map(|(l, _)| l.clone())
                .unwrap_or_else(|| "Starting\u{2026}".into()),
            Lane::NeedsYou => error_text(task.error.as_deref()),
            // Without a word on the orchestrator, credentials are wanted (above).
            Lane::InReview => review.map_or("Awaiting review", Review::text).into(),
            Lane::ReadyToMerge => "Merge requested".into(),
            Lane::Done => if task.merged_commit.is_some() {
                "Merged"
            } else if task.state == TaskState::Cancelled {
                "Cancelled"
            } else {
                "Done"
            }
            .into(),
            Lane::Queued if task.held => "Held back".into(),
            Lane::Queued => {
                let titles: Vec<&str> = deps
                    .iter()
                    .filter(|(_, _, met, _)| !met)
                    .map(|(_, t, ..)| *t)
                    .collect();
                waiting_text(&titles)
            }
        };
        let time = live.map(|(_, t)| *t).unwrap_or(task.updated_at);
        let bg = if selected {
            crate::format::selection_bg(theme)
        } else if lane == Lane::NeedsYou {
            theme.danger.opacity(0.08)
        } else {
            theme.secondary
        };
        let related = self.hovered.is_some_and(|h| {
            h != id
                && (task.depends_on.contains(&h)
                    || dependents.get(&id).is_some_and(|v| v.contains(&h)))
        });
        let border = match lane {
            _ if related => theme.info,
            Lane::NeedsYou => theme.danger.opacity(0.6),
            Lane::ReadyToMerge => theme.success.opacity(0.5),
            _ => theme.border,
        };
        let hover_border = theme.muted_foreground.opacity(0.5);
        let avatar_bg = crate::format::agent_color(&task.agent, theme);
        let muted = theme.muted_foreground;
        let (model, beside) = (self.model.clone(), self.model.clone());

        // In a workspace the repository goes with the number, on its own line.
        let repo = self.model.read(cx).repo_name(task.project_id);
        let label = self.model.read(cx).task_label(task);
        let title = div()
            .id(SharedString::from(format!("title-{id}")))
            .tooltip(full_text(task.title.clone().into()))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .line_clamp(3)
            .text_ellipsis()
            .child(card_text(&task.title));
        let (title, title_below) = match repo {
            Some(_) => (
                div().flex_1().into_any_element(),
                Some(title.flex_none().pl(zpx(28.))),
            ),
            None => (title.into_any_element(), None),
        };

        let mut meta: Vec<String> = Vec::new();
        if let Some(d) = task.difficulty {
            meta.push(d.as_str().to_string());
        }
        if let Some(m) = self.model.read(cx).task_model(task) {
            meta.push(m);
        }
        if let Some(c) = task.cost_usd {
            meta.push(format!("${c:.2}"));
        } else if let Some(t) = task.tokens {
            meta.push(fmt_tokens(t));
        }

        // How long the agent of a working task has worked: the same clock as in the Projects view.
        let worked = (lane == Lane::Working)
            .then(|| self.model.read(cx).run_time(id))
            .flatten()
            .map(|(secs, _)| crate::run_clock::fmt_exact(secs));

        let progress = (lane == Lane::Working)
            .then(|| self.model.read(cx).progress(id))
            .flatten()
            .map(|p| progress_row(id, p, theme));

        let subagents = (lane == Lane::Working)
            .then(|| self.model.read(cx).subagents(id))
            .filter(|s| !s.is_empty())
            .map(|s| subagents_row(id, &s, theme));

        let body = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .size(zpx(20.))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(avatar_bg)
                            .text_color(theme.background)
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .child(
                                crate::format::initials(&task.agent)
                                    .chars()
                                    .take(1)
                                    .collect::<String>(),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .pt(px(1.))
                            .child(crate::format::number_pill(label, theme)),
                    )
                    .child(title),
            )
            .children(title_below)
            .when_some(task.branch.clone(), |el, b| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .pl(zpx(28.))
                        .text_xs()
                        .text_color(muted)
                        .child(Icon::new(IconName::GitBranch).xsmall().text_color(muted))
                        .child(
                            div()
                                .min_w_0()
                                .font(font(theme.mono_font_family.clone()))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(b),
                        ),
                )
            })
            .when(!meta.is_empty() || worked.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .pl(zpx(28.))
                        .text_xs()
                        .text_color(muted)
                        .children(meta)
                        .children(worked.map(|time| {
                            div()
                                .flex_none()
                                .ml_auto()
                                .text_color(theme.foreground)
                                .child(time)
                        })),
                )
            })
            .children(progress)
            .children(subagents)
            // Tasks linked across repositories: how far their merges are.
            .when_some(linked, |el, (merged, total)| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .pl(zpx(28.))
                        .text_xs()
                        .text_color(if merged > 0 { theme.warning } else { muted })
                        .child(Icon::new(IconName::GitMerge).xsmall())
                        .child(format!("{merged} of {total} linked tasks merged")),
                )
            })
            .when(!deps.is_empty(), |el| {
                let chip_bg = theme.muted;
                let mut row = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .items_center()
                    .pl(zpx(28.))
                    .text_xs()
                    .child(div().text_color(muted).child("after"));
                for (dep_id, title, done, dep_lane) in deps.iter().take(3) {
                    let (dep_id, done) = (*dep_id, *done);
                    let m = self.model.clone();
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("dep-{id}-{dep_id}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .rounded_sm()
                            .px_1p5()
                            .py(px(1.))
                            .bg(chip_bg)
                            .text_color(if done { muted } else { theme.foreground })
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                m.update(cx, |m, cx| m.select_task(Some(dep_id), cx));
                            })
                            .child(if done {
                                Icon::new(IconName::Check)
                                    .xsmall()
                                    .text_color(theme.success)
                                    .into_any_element()
                            } else {
                                div()
                                    .size(zpx(6.))
                                    .rounded_full()
                                    .bg(lane_color(*dep_lane, theme))
                                    .into_any_element()
                            })
                            .child(chip_title(title)),
                    );
                }
                if deps.len() > 3 {
                    row = row.child(
                        div()
                            .text_color(muted)
                            .child(format!("+{}", deps.len() - 3)),
                    );
                }
                el.child(row)
            });

        // What the user has to act on (why a task failed, how its review stands) wraps rather
        // than being cut off, and shows in full as a tooltip.
        let failed = lane == Lane::NeedsYou;
        let explained: Option<(SharedString, usize)> = if failed {
            let whole = match (&wants, task.error.as_deref()) {
                (None, Some(error)) if !error.trim().is_empty() => error.trim().to_string(),
                _ => status.clone(),
            };
            Some((whole.into(), 3))
        } else {
            review.map(|review| (review.text().into(), 2))
        };
        let status_text = div().flex_1().min_w_0().overflow_hidden();
        let status_text = match explained {
            Some((whole, lines)) => status_text
                .id(SharedString::from(format!("status-{id}")))
                .tooltip(full_text(whole))
                .line_clamp(lines)
                .text_ellipsis()
                .child(status)
                .into_any_element(),
            None => status_text
                .whitespace_nowrap()
                .text_ellipsis()
                .child(status)
                .into_any_element(),
        };
        let icon = if lane == Lane::Working {
            crate::format::spinner(status_color).into_any_element()
        } else {
            Icon::new(icon)
                .xsmall()
                .flex_none()
                .text_color(status_color)
                .into_any_element()
        };
        let status_row = div()
            .flex()
            .flex_row()
            .min_w_0()
            .gap_1()
            .text_color(status_color)
            // By the first line of an error, not the middle of three.
            .map(|el| match failed {
                true => el
                    .items_start()
                    .child(div().flex_none().pt(zpx(2.)).child(icon)),
                false => el.flex_1().items_center().child(icon),
            })
            .child(status_text);
        // An error has a row of its own: beside the time and the buttons it would get a few
        // characters per line in a narrow lane.
        let (above, first) = if failed {
            (Some(status_row), div().flex_1())
        } else {
            (None, status_row)
        };
        let mut footer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(first)
            .child(div().flex_none().text_color(muted).child(ago(time, now)))
            .child(
                Button::new(SharedString::from(format!("beside-{id}")))
                    .ghost()
                    .xsmall()
                    .icon(IconName::PanelRight)
                    .tooltip("Open next to the Inspector")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        beside.update(cx, |m, cx| m.open_beside(id, cx));
                    }),
            );
        if let Some((scope, set)) = wants {
            footer = footer.child(
                Button::new(SharedString::from(format!("credentials-{id}")))
                    .xsmall()
                    .primary()
                    .label("Enter\u{2026}")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        crate::credentials_dialog::ask(scope, Some(set.clone()), window, cx);
                    }),
            );
        }
        if lane == Lane::ReadyToMerge {
            let (m1, m2) = (self.model.clone(), self.model.clone());
            footer = footer
                .child(
                    Button::new(SharedString::from(format!("merge-{id}")))
                        .xsmall()
                        .success()
                        .icon(IconName::GitMerge)
                        .label("Merge")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            m1.update(cx, |m, cx| m.answer_merge(id, true, cx));
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("decline-{id}")))
                        .xsmall()
                        .ghost()
                        .label("Decline")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            m2.update(cx, |m, cx| m.answer_merge(id, false, cx));
                        }),
                );
        }

        let footer = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .children(above)
            .child(footer);

        div()
            .id(SharedString::from(format!("card-{id}")))
            .flex()
            .flex_none()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(bg)
            .overflow_hidden()
            .cursor_pointer()
            .when(!selected, |el| el.hover(|s| s.border_color(hover_border)))
            .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                if *h {
                    this.hovered = Some(id);
                } else if this.hovered == Some(id) {
                    this.hovered = None;
                }
                cx.notify();
            }))
            .on_click(move |_, _, cx| {
                model.update(cx, |m, cx| m.select_task(Some(id), cx));
            })
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

impl Render for BoardPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        if model.scope().is_none() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child("Add a repo to get started")
                .into_any_element();
        }
        let mut tasks: Vec<(Task, Lane)> = model
            .visible_tasks()
            .into_iter()
            .map(|t| (t.clone(), Lane::of(t, model)))
            .collect();
        let empty = tasks.is_empty();
        tasks.sort_by_key(|(t, _)| t.created_at);
        let mut info: TaskInfo = tasks.iter().map(|(t, l)| (t.id, (t.clone(), *l))).collect();
        for d in tasks.iter().flat_map(|(t, _)| &t.depends_on) {
            if !info.contains_key(d)
                && let Some(t) = model.task(*d)
            {
                info.insert(*d, (t.clone(), Lane::of(t, model)));
            }
        }
        let linked = crate::links::merge_progress(info.values().map(|(t, _)| t));
        let mut dependents: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
        for (t, _) in &tasks {
            for d in &t.depends_on {
                dependents.entry(*d).or_default().push(t.id);
            }
        }

        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let hover_bg = cx.theme().list_hover;
        let done_count = tasks.iter().filter(|(_, l)| *l == Lane::Done).count();
        let show_done = self.show_done;
        let any_cards = tasks.iter().any(|(_, l)| show_done || *l != Lane::Done);
        let mut lanes = div()
            .id("board-lanes")
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_x_scroll();
        for lane in Lane::ALL {
            if lane == Lane::Done && !show_done {
                continue;
            }
            let mut items: Vec<&(Task, Lane)> = tasks.iter().filter(|(_, l)| *l == lane).collect();
            let count = items.len();
            if lane == Lane::Done {
                items.sort_by_key(|(t, _)| std::cmp::Reverse(t.updated_at));
                items.truncate(DONE_LIMIT);
            }
            if lane == Lane::Queued {
                // The user's notes first.
                items.sort_by_key(|(t, _)| t.state != TaskState::Note);
            }
            if lane == Lane::NeedsYou {
                // A worker that waits right now comes before what failed.
                items.sort_by_key(|(t, _)| t.state != TaskState::Running);
            }
            // Only worth it for several tasks; one opens with a click on its card.
            let watch: Vec<TaskId> = match lane {
                Lane::Working if count > 1 => items.iter().map(|(t, _)| t.id).collect(),
                _ => Vec::new(),
            };
            let cards: Vec<_> = items
                .into_iter()
                .map(|(t, l)| match t.state {
                    TaskState::Note => self.note_card(t, cx),
                    _ => self.card(t, *l, &info, &dependents, linked.get(&t.id).copied(), cx),
                })
                .collect();
            let dot = lane_color(lane, cx.theme());
            lanes = lanes.child(
                div()
                    .flex()
                    .flex_col()
                    .map(|el| match narrow_width(lane, count, any_cards) {
                        // A minimum, so a wider font widens the lane instead of wrapping.
                        Some(width) => el.flex_none().min_w(zpx(width)),
                        None => el.flex_1().min_w(zpx(180.)),
                    })
                    .h_full()
                    .border_r_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(border)
                            .child(div().size(zpx(8.)).rounded_full().bg(dot))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_sm()
                                    .text_color(foreground)
                                    .child(lane.title()),
                            )
                            .child(div().flex_1())
                            .when(!watch.is_empty(), |d| {
                                d.child(self.open_all(&watch, false))
                                    .child(self.open_all(&watch, true))
                            })
                            .when(lane == Lane::Queued, |d| {
                                d.child(
                                    Button::new("add-note")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Plus)
                                        .tooltip("Add a bug or task")
                                        .on_click(|_, window, cx| {
                                            crate::note_dialog::ask_new(window, cx)
                                        }),
                                )
                            })
                            .child(div().text_xs().text_color(muted).child(count.to_string())),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("lane-{lane:?}")))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_1()
                            .min_h_0()
                            .p_2()
                            .overflow_y_scroll()
                            .children(cards),
                    ),
            );
        }
        let this = cx.entity();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(lanes)
            .when(empty, |el| {
                el.child(
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(muted)
                        .child("Start the orchestrator and describe a goal, or write down a bug or task with + in Queued."),
                )
            })
            .child(
                div()
                    .id("board-done-toggle")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(|s| s.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |b, cx| {
                            b.show_done = !b.show_done;
                            cx.notify();
                        });
                    })
                    .child(Icon::new(IconName::Archive).small().text_color(muted))
                    .child(if show_done { "Hide done" } else { "Done" })
                    .child(done_count.to_string()),
            )
            .into_any_element()
    }
}

impl BoardPanel {
    /// The Working lane's buttons: every thread as a tab, or side by side.
    fn open_all(&self, tasks: &[TaskId], split: bool) -> Button {
        let (model, tasks) = (self.model.clone(), tasks.to_vec());
        let (id, icon, tooltip) = if split {
            (
                "open-all-split",
                IconName::Columns2,
                "Open all side by side",
            )
        } else {
            ("open-all-tabs", IconName::PanelTop, "Open all as tabs")
        };
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(icon)
            .tooltip(tooltip)
            .on_click(move |_, _, cx| {
                let tasks = tasks.clone();
                model.update(cx, |_, cx| {
                    cx.emit(ModelEvent::OpenThreads { tasks, split })
                });
            })
    }

    fn tab_label(&self, _: &App) -> Option<SharedString> {
        Some("Board".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use serde_json::json;

    fn tool(name: &str, input: serde_json::Value) -> Option<String> {
        activity_line(&AgentEventKind::ToolStart {
            id: "1".into(),
            name: name.into(),
            input,
        })
    }

    #[test]
    fn tool_calls_read_as_verbs() {
        assert_eq!(
            tool("Edit", json!({"file_path": "/repo/src/main.rs"})).as_deref(),
            Some("Editing main.rs")
        );
        assert_eq!(
            tool("Bash", json!({"command": "cargo test"})).as_deref(),
            Some("Running cargo test")
        );
        assert_eq!(
            tool("TodoWrite", json!({"todos": []})).as_deref(),
            Some("Planning")
        );
        assert_eq!(
            tool("Read", json!({"file_path": "C:\\repo\\lib.rs"})).as_deref(),
            Some("Reading lib.rs")
        );
    }

    #[test]
    fn text_shows_its_last_line_and_errors_their_message() {
        let text = AgentEventKind::Text {
            text: "first\nsecond\n\n".into(),
            delta: false,
        };
        assert_eq!(activity_line(&text).as_deref(), Some("second"));
        let error = AgentEventKind::Error {
            message: "boom".into(),
        };
        assert_eq!(activity_line(&error).as_deref(), Some("boom"));
    }

    #[test]
    fn waiting_text_names_the_first_unsatisfied_dependency() {
        assert_eq!(waiting_text(&[]), "Ready to start");
        assert_eq!(waiting_text(&["Schema"]), "Waiting on Schema");
        assert_eq!(
            waiting_text(&["Schema", "API", "UI"]),
            "Waiting on Schema +2"
        );
        let long = "x".repeat(40);
        assert_eq!(
            waiting_text(&[&long]),
            format!("Waiting on {}", "x".repeat(30))
        );
        assert_eq!(
            waiting_text(&[&long, "b"]),
            format!("Waiting on {} +1", "x".repeat(24))
        );
    }

    #[test]
    fn only_empty_lanes_beside_full_ones_are_narrow() {
        for lane in Lane::ALL {
            assert_eq!(narrow_width(lane, 1, true), None);
            // An empty Board: all lanes equally wide.
            assert_eq!(narrow_width(lane, 0, false), None);
            // Narrower than a lane with cards can get.
            assert!(narrow_width(lane, 0, true).is_some_and(|w| w < 180.));
        }
        assert!(
            narrow_width(Lane::ReadyToMerge, 0, true) > narrow_width(Lane::Done, 0, true),
            "a lane is as wide as its header needs"
        );
    }

    #[test]
    fn errors_read_as_one_paragraph() {
        assert_eq!(error_text(None), "Failed");
        assert_eq!(error_text(Some(" \n ")), "Failed");
        assert_eq!(
            error_text(Some("could not start:\n\n  no such branch\n")),
            "could not start: no such branch"
        );
    }

    #[test]
    fn card_text_is_cut_far_beyond_three_lines() {
        let title = "t".repeat(CARD_TEXT_LIMIT);
        assert_eq!(card_text(&title), title);
        assert_eq!(
            card_text(&format!("{title}more")),
            format!("{title}\u{2026}")
        );
    }

    #[test]
    fn chip_titles_are_cut_with_an_ellipsis() {
        assert_eq!(chip_title("short"), "short");
        assert_eq!(chip_title(&"y".repeat(24)), "y".repeat(24));
        assert_eq!(
            chip_title(&"y".repeat(25)),
            format!("{}\u{2026}", "y".repeat(24))
        );
    }

    #[test]
    fn ago_rounds_down_to_the_largest_unit() {
        let now = Utc::now();
        let at = |s: i64| ago(now - TimeDelta::seconds(s), now);
        assert_eq!(at(0), "now");
        assert_eq!(at(59), "now");
        assert_eq!(at(60), "1m ago");
        assert_eq!(at(3599), "59m ago");
        assert_eq!(at(3600), "1h ago");
        assert_eq!(at(86_400 * 3), "3d ago");
        // A clock that ran backwards still reads "now".
        assert_eq!(at(-30), "now");
    }
}
