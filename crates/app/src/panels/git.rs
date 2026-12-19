//! Left dock panel: the selected project's branch, uncommitted changes and recent commits; a click opens a diff tab.

use crate::state::{AppModel, ModelEvent, OpenTarget};
use chrono::{DateTime, Utc};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div,
};
use orch_core::model::ProjectId;
use orch_git::{Commit, FileStatus, Repo};
use std::time::Duration;

const MAX_COMMITS: usize = 50;

struct Snapshot {
    branch: String,
    changes: Vec<FileStatus>,
    commits: Vec<Commit>,
}

fn load(root: std::path::PathBuf) -> Result<Snapshot, String> {
    let run = || -> orch_git::Result<Snapshot> {
        let repo = Repo::open(&root)?;
        Ok(Snapshot {
            branch: repo
                .current_branch()
                .unwrap_or_else(|_| "(no commits)".into()),
            changes: repo.status(&root)?,
            commits: repo.log("HEAD", MAX_COMMITS)?,
        })
    };
    run().map_err(|e| e.to_string())
}

pub struct GitPanel {
    model: Entity<AppModel>,
    /// The project the shown data belongs to.
    project: Option<ProjectId>,
    data: Option<Result<Snapshot, String>>,
    generation: u64,
    _load: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl GitPanel {
    /// Follows the selected project.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| {
            if matches!(
                ev,
                ModelEvent::SelectionChanged
                    | ModelEvent::ProjectsChanged
                    | ModelEvent::TaskChanged(_)
            ) {
                this.refresh(cx);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Self {
            model,
            project: None,
            data: None,
            generation: 0,
            _load: None,
            focus_handle: cx.focus_handle(),
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let selected = self.model.read(cx).selected_project();
        if selected != self.project {
            self.project = selected;
            self.data = None;
        }
        self.generation += 1;
        let generation = self.generation;
        let root = selected.and_then(|id| self.model.read(cx).project_root(id));
        let Some(root) = root else {
            self._load = None;
            cx.notify();
            return;
        };
        self._load = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { load(root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.data = Some(res);
                    cx.notify();
                }
            });
        }));
    }

    fn open(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| m.open(target, cx));
    }
}

fn relative_time(iso: &str) -> String {
    let Ok(t) = DateTime::parse_from_rfc3339(iso) else {
        return String::new();
    };
    let secs = (Utc::now() - t.with_timezone(&Utc)).num_seconds().max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86399 => format!("{}h ago", secs / 3600),
        86400..=2591999 => format!("{}d ago", secs / 86400),
        2592000..=31535999 => format!("{}mo ago", secs / 2592000),
        _ => format!("{}y ago", secs / 31536000),
    }
}

fn status_letter(s: &FileStatus) -> char {
    if s.index == '?' {
        '?'
    } else if s.worktree != ' ' && s.index == ' ' {
        s.worktree
    } else if s.index != ' ' {
        s.index
    } else {
        s.worktree
    }
}

impl gpui_kit::base::dock::Panel for GitPanel {
    fn panel_name(&self) -> &'static str {
        "git"
    }
}

impl Panel for GitPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Git".into())
    }
}

impl EventEmitter<PanelEvent> for GitPanel {}

impl Focusable for GitPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn section_title(text: String, color: Hsla) -> Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(color)
        .child(text)
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mut root = div()
            .id("git-panel")
            .size_full()
            .bg(theme.sidebar)
            .overflow_y_scroll()
            .text_sm()
            .text_color(theme.foreground)
            .flex()
            .flex_col();

        let Some(project) = self.project else {
            return root.child(div().p_3().text_color(muted).child("No project selected"));
        };

        let branch = match &self.data {
            Some(Ok(s)) => s.branch.clone(),
            _ => String::new(),
        };
        root = root.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(theme.mono_font_family.clone())
                        .child(if branch.is_empty() {
                            SharedString::from("Git")
                        } else {
                            SharedString::from(format!("\u{2387} {branch}"))
                        }),
                )
                .child(
                    Button::new("git-refresh")
                        .ghost()
                        .xsmall()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
                ),
        );

        match &self.data {
            None => root.child(div().p_3().text_color(muted).child("Loading…")),
            Some(Err(e)) => root.child(
                div()
                    .p_3()
                    .text_color(theme.red)
                    .child(SharedString::from(e.clone())),
            ),
            Some(Ok(snap)) => {
                let n = snap.changes.len();
                root = root.child(section_title(format!("Changes ({n})"), muted));
                if n == 0 {
                    root = root.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_color(muted)
                            .child("Working tree clean"),
                    );
                } else {
                    root = root.child(
                        div()
                            .id("git-all-changes")
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .child("All changes")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open(
                                    OpenTarget::WorkingDiff {
                                        project,
                                        path: None,
                                    },
                                    cx,
                                )
                            })),
                    );
                }
                for (i, f) in snap.changes.iter().enumerate() {
                    let letter = status_letter(f);
                    let color = match letter {
                        'M' | 'U' => theme.yellow,
                        'A' | '?' => theme.green,
                        'D' => theme.red,
                        'R' | 'C' => theme.blue,
                        _ => muted,
                    };
                    let (dir, name) = match f.path.rsplit_once('/') {
                        Some((d, n)) => (format!("{d}/"), n.to_string()),
                        None => (String::new(), f.path.clone()),
                    };
                    let path = f.path.clone();
                    root = root.child(
                        div()
                            .id(("git-change", i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .child(
                                div()
                                    .w_3()
                                    .flex_none()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(color)
                                    .child(letter.to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(
                                        div()
                                            .flex()
                                            .child(
                                                div()
                                                    .text_color(muted)
                                                    .child(SharedString::from(dir)),
                                            )
                                            .child(SharedString::from(name)),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open(
                                    OpenTarget::WorkingDiff {
                                        project,
                                        path: Some(path.clone()),
                                    },
                                    cx,
                                )
                            })),
                    );
                }

                root = root.child(section_title("Commits".into(), muted));
                if snap.commits.is_empty() {
                    root = root.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_color(muted)
                            .child("No commits yet"),
                    );
                }
                for (i, c) in snap.commits.iter().enumerate() {
                    let commit = c.id.clone();
                    let title = format!("{} {}", c.short, c.subject);
                    root = root.child(
                        div()
                            .id(("git-commit", i))
                            .flex()
                            .items_start()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(muted)
                                    .child(SharedString::from(c.short.clone())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(SharedString::from(c.subject.clone())),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(SharedString::from(format!(
                                                "{} \u{b7} {}",
                                                c.author,
                                                relative_time(&c.date)
                                            ))),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open(
                                    OpenTarget::CommitDiff {
                                        project,
                                        commit: commit.clone(),
                                        title: title.clone(),
                                    },
                                    cx,
                                )
                            })),
                    );
                }
                root
            }
        }
    }
}
