//! The uncommitted changes in the Inspector, laid out as in GitKraken: what is not staged, what
//! is, and at the bottom the message of the next commit.

use super::*;
use crate::panels::history::DragGhost;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::gpui::{App, DragMoveEvent, relative};
use orch_git::LastCommit;
use orch_runtime::list_some;

/// Setting: the height of the commit box at 100 % zoom.
const HEIGHT_KEY: &str = "inspector.commit_height";
const MIN_HEIGHT: f32 = 220.;
/// What the file lists keep when the commit box is made larger.
const MIN_LISTS: f32 = 180.;
/// Longer first lines are cut off in many places.
const SUMMARY_MAX: usize = 72;

/// What the user set in this view.
pub(super) struct WipOptions {
    /// Replace this commit instead of adding one.
    amend: Option<LastCommit>,
    /// The AI writing the message; dropping it stops the AI.
    writing: Option<Task<()>>,
    /// The folded lists.
    unstaged_folded: bool,
    staged_folded: bool,
    pub(super) filter_open: bool,
    height: f32,
    _save: Option<Task<()>>,
}

impl WipOptions {
    pub(super) fn new(model: &AppModel) -> Self {
        let height = model.setting(HEIGHT_KEY).and_then(|h| h.parse().ok());
        Self {
            amend: None,
            writing: None,
            unstaged_folded: false,
            staged_folded: false,
            filter_open: false,
            height: height.unwrap_or(270.),
            _save: None,
        }
    }

    /// Another project is shown: its last commit is another one.
    pub(super) fn leave_project(&mut self) {
        self.amend = None;
        self.writing = None;
    }
}

/// What dragging the edge of the commit box carries.
struct CommitBoxDrag;

/// The number of files with changes; one can be in both lists.
fn changed_files(state: &WorkingState) -> Vec<String> {
    let mut paths: Vec<String> = state
        .staged
        .iter()
        .chain(&state.unstaged)
        .map(|f| f.path.clone())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// The commit button's text, and whether it can be pressed.
fn commit_button(staged: usize, amend: bool, has_summary: bool) -> (String, bool) {
    match (amend, staged, has_summary) {
        (false, 0, _) => ("Stage changes to commit".into(), false),
        (_, _, false) => ("Type a message to commit".into(), false),
        (true, ..) => ("Amend previous commit".into(), true),
        (_, 1, _) => ("Commit changes to 1 file".into(), true),
        (_, n, _) => (format!("Commit changes to {n} files"), true),
    }
}

impl CommitDetailsView {
    pub(super) fn wip_view(
        &mut self,
        state: &WorkingState,
        branch: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let lists = div()
            .flex_1()
            .min_h_0()
            .px_3()
            .flex()
            .flex_col()
            .child(self.wip_section(false, &state.unstaged, cx))
            .child(self.wip_section(true, &state.staged, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.wip_header(state, branch, cx))
            .child(self.wip_tools(cx))
            .child(lists)
            .child(self.commit_box(state.staged.len(), cx))
            // Dragging the edge resizes the commit box; the view is the whole panel.
            .on_drag_move(
                cx.listener(|this, ev: &DragMoveEvent<CommitBoxDrag>, _, cx| {
                    let zoom = crate::zoom::factor();
                    let height = f32::from(ev.bounds.bottom() - ev.event.position.y) / zoom;
                    let most = f32::from(ev.bounds.size.height) / zoom - MIN_LISTS;
                    this.wip.height = height.min(most).max(MIN_HEIGHT).round();
                    let model = this.model.clone();
                    let height = this.wip.height.to_string();
                    this.wip._save = Some(cx.spawn(async move |_, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(500))
                            .await;
                        model.update(cx, |m, _| {
                            if let Err(e) = m.set_setting(HEIGHT_KEY, Some(&height)) {
                                eprintln!("halyard: could not save {HEIGHT_KEY}: {e:#}");
                            }
                        });
                    }));
                    cx.notify();
                }),
            )
    }

    /// Discard, "2 file changes on develop", all changes in one diff.
    fn wip_header(
        &mut self,
        state: &WorkingState,
        branch: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let files = changed_files(state);
        let project = self.shown.as_ref().map(|s| s.project).unwrap_or_default();
        let n = files.len();
        let title = format!("{n} file {} on", if n == 1 { "change" } else { "changes" });
        let busy = self.busy || self.model.read(cx).switching().is_some();
        div()
            .flex_none()
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("discard-all")
                    .small()
                    .danger()
                    .outline()
                    .icon(IconName::Trash)
                    .tooltip("Discard all changes")
                    .disabled(busy)
                    .on_click(move |_, window, cx| ask_discard(project, files.clone(), window, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_sm()
                    .child(div().flex_none().child(title))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .px(zpx(6.))
                            .rounded_sm()
                            .bg(theme.cyan.opacity(0.3))
                            .child(branch.unwrap_or("no branch").to_string()),
                    ),
            )
            .child(
                Button::new("view-all-changes")
                    .small()
                    .ghost()
                    .icon(IconName::FileDiff)
                    .tooltip("Open all changes in one diff")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let all = OpenTarget::WorkingDiff {
                            project,
                            path: None,
                        };
                        this.model.update(cx, |m, cx| m.preview(all, cx));
                    })),
            )
    }

    /// Sort, Path or Tree, filter; the filter's field once it is asked for.
    fn wip_tools(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let tree = self.mode == ListMode::Tree;
        let filter_open = self.wip.filter_open;
        let mode = |id, icon, label, to: ListMode, cx: &mut Context<Self>| {
            let on = self.mode == to;
            let b = Button::new(id).small().icon(icon).label(label);
            let b = if on { b.primary() } else { b.outline() };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mode = to;
                save_flag(this.model.read(cx), TREE_KEY, to == ListMode::Tree);
                cx.notify();
            }))
        };
        let path = mode("path-mode", IconName::List, "Path", ListMode::Path, cx);
        let in_tree = mode("tree-mode", IconName::ListTree, "Tree", ListMode::Tree, cx);
        let all_open = self.open_default && self.toggled.is_empty();
        let row = div()
            .flex()
            .items_center()
            .child(div().flex_1().flex().child(self.sort_button(cx)))
            .child(div().flex().child(path).child(in_tree))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .when(tree, |d| {
                        d.child(
                            Button::new("expand-all")
                                .xsmall()
                                .ghost()
                                .icon(IconName::ChevronsUpDown)
                                .tooltip(if all_open {
                                    "Collapse all folders"
                                } else {
                                    "Expand all folders"
                                })
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_default = !all_open;
                                    this.toggled.clear();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("filter-toggle")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Search)
                            .tooltip(if filter_open {
                                "Show all files"
                            } else {
                                "Filter files"
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.wip.filter_open = !filter_open;
                                if let Some(f) = this.filter.clone().filter(|_| !filter_open) {
                                    f.update(cx, |f, cx| f.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    ),
            );
        div()
            .flex_none()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(row)
            .children(self.filter.as_ref().filter(|_| filter_open).map(|f| {
                Input::new(f)
                    .small()
                    .cleanable(true)
                    .suffix(Icon::new(IconName::Search).xsmall().text_color(muted))
            }))
    }

    /// "Unstaged files (2)" with its button and its own scrolling list. An open list shares the
    /// height with the other one; a folded list leaves it all to the other.
    fn wip_section(
        &mut self,
        staged: bool,
        files: &[FileChange],
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let theme = cx.theme().clone();
        let (title, all, id, list_id, folded, kind) = if staged {
            (
                "Staged files",
                "Unstage all changes",
                "unstage-all",
                "staged-list",
                self.wip.staged_folded,
                RowKind::Staged,
            )
        } else {
            (
                "Unstaged files",
                "Stage all changes",
                "stage-all",
                "unstaged-list",
                self.wip.unstaged_folded,
                RowKind::Unstaged,
            )
        };
        let head = div()
            .flex_none()
            .h(zpx(34.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id(title)
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_sm()
                    .cursor_pointer()
                    .child(
                        Icon::new(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .xsmall(),
                    )
                    .child(div().truncate().child(format!("{title} ({})", files.len())))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if staged {
                            this.wip.staged_folded = !folded;
                        } else {
                            this.wip.unstaged_folded = !folded;
                        }
                        cx.notify();
                    })),
            )
            .when(!files.is_empty(), |d| {
                let b = Button::new(id).small().outline().label(all);
                let b = if staged { b } else { b.success() };
                d.child(b.disabled(self.busy).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if staged {
                            this.run_op(|r| r.unstage_all(), |_, _| {}, cx);
                        } else {
                            this.run_op(|r| r.stage_all(), |_, _| {}, cx);
                        }
                    },
                )))
            });
        let section = div().flex().flex_col().child(head);
        if folded {
            return section.flex_none();
        }
        section.flex_1().min_h_0().child(
            div()
                .id(list_id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py_1()
                .when(!files.is_empty(), |d| {
                    d.child(self.file_list(files, None, kind, cx))
                }),
        )
    }

    fn commit_box(&mut self, staged: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let summary = self
            .summary
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let left = SUMMARY_MAX as i64 - summary.chars().count() as i64;
        let amend = self.wip.amend.is_some();
        let pushed = self.wip.amend.as_ref().is_some_and(|c| c.pushed);
        let (label, ready) = commit_button(staged, amend, !summary.is_empty());
        let writing = self.wip.writing.is_some();
        let agent = self
            .shown
            .as_ref()
            .and_then(|s| self.model.read(cx).asked_agent(s.project))
            .unwrap_or_default();
        let write = Button::new("write-message")
            .xsmall()
            .ghost()
            .icon(if writing {
                IconName::X
            } else {
                IconName::Sparkles
            })
            .tooltip(if writing {
                "Stop".to_string()
            } else if staged == 0 && !amend {
                "Stage changes to have their message written".to_string()
            } else {
                format!("Write the message with {agent}")
            })
            .disabled(!writing && (self.busy || (staged == 0 && !amend)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if this.wip.writing.take().is_none() {
                    this.write_message(cx);
                }
                cx.notify();
            }));

        let message = div()
            .flex_1()
            .min_h(zpx(70.))
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
            .children(self.summary.as_ref().map(|e| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .pr_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(e).appearance(false)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(if left < 0 { theme.warning } else { muted })
                            .child(left.to_string()),
                    )
                    .child(div().flex_none().pl_1().child(write))
            }))
            .children(self.description.as_ref().map(|e| {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Textarea::new(e).appearance(false).h(relative(1.)))
            }));

        div()
            .flex_none()
            .h(zpx(self.wip.height))
            .max_h(relative(0.7))
            .px_3()
            .pb_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id("commit-box-edge")
                    .flex_none()
                    .h(zpx(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_row_resize()
                    .child(div().w(zpx(90.)).h(zpx(3.)).rounded_full().bg(theme.border))
                    .on_drag(CommitBoxDrag, |_, _, _, cx| cx.new(|_| DragGhost)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_sm()
                    .child(Icon::new(IconName::GitCommitHorizontal).small())
                    .child(div().flex_1().child("Commit"))
                    .when(writing, |d| {
                        d.child(Spinner::new().xsmall()).child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{agent} is writing\u{2026}")),
                        )
                    }),
            )
            .child(
                div().flex_none().child(
                    Checkbox::new("amend")
                        .checked(amend)
                        .label("Amend previous commit")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, on: &bool, _, cx| this.set_amend(*on, cx))),
                ),
            )
            .when(pushed, |d| {
                d.child(div().flex_none().text_xs().text_color(theme.warning).child(
                    "This commit is already on the remote. After amending it, a normal push is \
                     refused.",
                ))
            })
            .child(message)
            .children(self.op_error.as_ref().map(|e| {
                div()
                    .id("commit-error")
                    .flex_none()
                    .max_h(zpx(80.))
                    .overflow_y_scroll()
                    .text_sm()
                    .text_color(theme.red)
                    .child(e.clone())
            }))
            .child(
                div().flex_none().child(
                    Button::new("commit")
                        .success()
                        .w_full()
                        .icon(IconName::GitCommitHorizontal)
                        .label(label)
                        .disabled(self.busy || writing || !ready)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.commit(cx))),
                ),
            )
    }

    /// The message fields, trimmed.
    fn message(&self, cx: &App) -> (String, String) {
        let summary = self.summary.as_ref().map(|e| e.read(cx).value());
        let description = self.description.as_ref().map(|e| e.read(cx).value());
        let text = |v: Option<SharedString>| v.unwrap_or_default().trim().to_string();
        (text(summary), text(description))
    }

    /// Ticking it brings the last commit's message, unless one was already typed; unticking takes
    /// it away again, unless it was changed.
    fn set_amend(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            if let Some(last) = self.wip.amend.take()
                && self.message(cx) == (last.subject, last.body)
            {
                self.fill_inputs = Some(Default::default());
            }
            cx.notify();
            return;
        }
        let Some(root) = self
            .shown
            .as_ref()
            .and_then(|s| self.model.read(cx).project_root(s.project))
        else {
            return;
        };
        let shown = self.shown.clone();
        self._amend = Some(cx.spawn(async move |this, cx| {
            let last = cx
                .background_executor()
                .spawn(async move { Repo::open(&root)?.last_commit() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.shown != shown {
                    return;
                }
                match last {
                    Ok(Some(last)) => {
                        if this.message(cx) == Default::default() {
                            this.fill_inputs = Some((last.subject.clone(), last.body.clone()));
                        }
                        this.wip.amend = Some(last);
                    }
                    Ok(None) => this.op_error = Some("There is no commit to amend yet.".into()),
                    Err(e) => this.op_error = Some(e.to_string()),
                }
                cx.notify();
            });
        }));
    }

    /// Have the AI write summary and description from what is staged; what was typed so far goes
    /// along as a draft.
    fn write_message(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.shown.as_ref().map(|s| s.project) else {
            return;
        };
        self.op_error = None;
        let before = self.message(cx);
        let draft = format!("{}\n\n{}", before.0, before.1);
        let amend = self.wip.amend.is_some();
        let answer = self
            .model
            .read(cx)
            .write_commit_message(project, amend, draft);
        self.wip.writing = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.wip.writing = None;
                match answer {
                    Ok(_) if this.message(cx) != before => {
                        this.op_error = Some(
                            "The written message was not used: you changed yours meanwhile.".into(),
                        );
                    }
                    Ok(message) => this.fill_inputs = Some(message),
                    Err(e) => this.op_error = Some(format!("No message written: {e:#}")),
                }
                cx.notify();
            });
        }));
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let (summary, description) = self.message(cx);
        let Some(msg) = commit_message(&summary, &description) else {
            return;
        };
        let amend = self.wip.amend.as_ref().map(|c| c.id.clone());
        self.run_op(
            move |r| r.commit_staged(&msg, amend.as_deref()),
            |this, _| {
                this.fill_inputs = Some(Default::default());
                this.wip.amend = None;
            },
            cx,
        );
    }
}

fn ask_discard(
    project: orch_core::model::ProjectId,
    files: Vec<String>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let n = files.len();
        let what = if n == 1 {
            "1 file"
        } else {
            &format!("{n} files")
        };
        alert
            .title(format!("Discard all changes in {what}?"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(list_some(&files, 5))
                    .child("Staged changes are discarded too, and new files are deleted.")
                    .child(
                        "\"Undo discard\" above the Graph brings them back, until the branch \
                         moves on or Halyard quits.",
                    ),
            )
            .show_cancel(true)
            .ok_text("Discard all")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                AppModel::global(cx).update(cx, |m, cx| m.discard_changes(project, cx));
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_says_what_is_missing() {
        let b = |n, amend, summary| commit_button(n, amend, summary);
        assert_eq!(b(0, false, true), ("Stage changes to commit".into(), false));
        assert_eq!(b(2, false, false).0, "Type a message to commit");
        assert_eq!(b(1, false, true), ("Commit changes to 1 file".into(), true));
        assert_eq!(b(0, true, true), ("Amend previous commit".into(), true));
        assert!(!b(0, true, false).1);
    }

    #[test]
    fn a_file_in_both_lists_counts_once() {
        let f = |path: &str| FileChange {
            path: path.into(),
            old_path: None,
            status: 'M',
            added: None,
            removed: None,
        };
        let state = WorkingState {
            staged: vec![f("b"), f("a")],
            unstaged: vec![f("a")],
        };
        assert_eq!(changed_files(&state), ["a", "b"]);
    }
}
