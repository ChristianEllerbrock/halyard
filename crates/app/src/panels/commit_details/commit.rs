//! A commit in the Inspector, laid out as in GitKraken: its message, who made it, and the files
//! it changed.

use super::*;
use crate::panels::history::{DragGhost, avatar};
use gpui_kit::gpui::{Div, DragMoveEvent, relative};

/// Setting: the height of the message box at 100 % zoom.
const HEIGHT_KEY: &str = "inspector.message_height";
const DEFAULT_HEIGHT: f32 = 120.;
const MIN_HEIGHT: f32 = 48.;
/// What the rest keeps when the message box is made larger.
const MIN_REST: f32 = 260.;
const HEADER: f32 = 40.;
const EDGE: f32 = 12.;

pub(super) fn saved_height(model: &AppModel) -> f32 {
    let saved = model.setting(HEIGHT_KEY).and_then(|h| h.parse().ok());
    saved.unwrap_or(DEFAULT_HEIGHT)
}

/// What dragging the lower edge of the message box carries.
struct MessageBoxDrag;

/// The message box's height with its edge dragged to `y` below the top of a view that is
/// `view` high, all at 100 % zoom.
fn dragged_height(y: f32, view: f32) -> f32 {
    // The box begins one gap below the header; the pointer holds the middle of the edge.
    let height = y - HEADER - EDGE - EDGE / 2.;
    height.min(view - MIN_REST).max(MIN_HEIGHT).round()
}

impl CommitDetailsView {
    pub(super) fn commit_view(&mut self, d: &CommitDetails, cx: &mut Context<Self>) -> Div {
        self.ensure_all_files(&d.id, cx);
        let source = Source {
            commit: &d.id,
            base: None,
        };
        let list = self.file_list(&d.files, Some(&source), RowKind::Plain, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.commit_header(d, cx))
            .child(self.message_box(d, cx))
            .child(self.author_row(d, cx))
            .child(self.files_header(&d.files, cx))
            .child(
                div()
                    // By commit, so that another one starts at its top.
                    .id(SharedString::from(format!("files-{}", d.id)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_1()
                    .child(list),
            )
            // Dragging the edge resizes the message box; the view is the whole panel.
            .on_drag_move(
                cx.listener(|this, ev: &DragMoveEvent<MessageBoxDrag>, _, cx| {
                    let zoom = crate::zoom::factor();
                    let y = f32::from(ev.event.position.y - ev.bounds.top()) / zoom;
                    let view = f32::from(ev.bounds.size.height) / zoom;
                    this.message_height = dragged_height(y, view);
                    this.save_height(HEIGHT_KEY, this.message_height, cx);
                    cx.notify();
                }),
            )
    }

    /// "commit: 26dec7a", and all changes in one diff.
    fn commit_header(&self, d: &CommitDetails, cx: &mut Context<Self>) -> Div {
        let all_changes = OpenTarget::CommitDiff {
            project: self.shown.as_ref().map(|s| s.project).unwrap_or_default(),
            commit: d.id.clone(),
            base: None,
            title: format!("{} {}", d.short, d.subject),
            path: None,
            old_path: None,
        };
        let muted = cx.theme().muted_foreground;
        let title = div()
            .flex()
            .gap_1()
            .child(div().text_color(muted).child("commit:"))
            .child(d.short.clone());
        self.header(title, all_changes, cx)
    }

    /// A line with `title` in the middle, and a button that shows `all_changes`.
    pub(super) fn header(
        &self,
        title: Div,
        all_changes: OpenTarget,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex_none()
            .h(zpx(HEADER))
            .px_3()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_sm()
            // As wide as the button, so that the text is in the middle.
            .child(div().flex_none().w(zpx(24.)))
            .child(div().flex_1().flex().justify_center().child(title))
            .child(
                div().flex_none().w(zpx(24.)).flex().justify_end().child(
                    Button::new("view-all-changes")
                        .small()
                        .ghost()
                        .icon(IconName::FileDiff)
                        .tooltip("Open all changes in one diff")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let t = all_changes.clone();
                            this.model.update(cx, |m, cx| m.preview(t, cx));
                        })),
                ),
            )
    }

    /// The message in a frame that scrolls, and its edge to drag.
    fn message_box(&self, d: &CommitDetails, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let body = d.body.trim();
        div()
            .flex_none()
            .h(zpx(self.message_height + 2. * EDGE))
            .max_h(relative(0.6))
            .px_3()
            .pt(zpx(EDGE))
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("message-{}", d.id)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .flex()
                    .flex_col()
                    // flex_none: in the scrolling box, lines must keep their wrapped height
                    // instead of shrinking onto each other.
                    .child(div().flex_none().text_base().child(d.subject.clone()))
                    .when(!body.is_empty(), |b| {
                        b.child(div().flex_none().h(zpx(6.)))
                            .children(body.lines().map(|l| {
                                div()
                                    .flex_none()
                                    .min_h(zpx(8.))
                                    .text_sm()
                                    .child(l.to_string())
                            }))
                    }),
            )
            .child(
                div()
                    .id("message-box-edge")
                    .flex_none()
                    .h(zpx(EDGE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_row_resize()
                    .child(div().w(zpx(90.)).h(zpx(3.)).rounded_full().bg(theme.border))
                    .on_drag(MessageBoxDrag, |_, _, _, cx| cx.new(|_| DragGhost)),
            )
    }

    /// Picture, name and time, the parents at the right, and the Halyard task that made it.
    fn author_row(&self, d: &CommitDetails, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let task = self
            .shown
            .as_ref()
            .and_then(|s| {
                self.model
                    .read(cx)
                    .task_for_commit_subject(s.project, &d.subject)
            })
            .map(|t| (t.id, t.agent.clone(), t.title.clone()));
        let agent = task.as_ref().map(|(_, agent, _)| agent.as_str());
        let picture = avatar(&d.author, &d.email, agent, 34., &theme, cx);

        let line = |text: String| div().truncate().text_xs().text_color(muted).child(text);
        let who = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().truncate().text_sm().child(d.author.clone()))
            .child(line(format!("authored {}", when(&d.date))))
            .when(d.committer != d.author, |w| {
                w.child(line(format!("committed by {}", d.committer)))
            });

        let mut parents = div().flex_none().flex().flex_col().items_end().text_xs();
        for (i, p) in d.parents.iter().enumerate() {
            let short: String = p.chars().take(d.short.len().max(7)).collect();
            let full = p.clone();
            parents = parents.child(
                div()
                    .flex()
                    .gap_1()
                    .when(i == 0, |r| {
                        let label = if d.parents.len() == 1 {
                            "parent:"
                        } else {
                            "parents:"
                        };
                        r.child(div().text_color(muted).child(label))
                    })
                    .child(
                        div()
                            .id(("parent", i))
                            .cursor_pointer()
                            .text_color(theme.blue)
                            .hover(|s| s.underline())
                            .child(short)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.select_commit(full.clone(), cx)
                            })),
                    ),
            );
        }

        div()
            .flex_none()
            .px_3()
            .pb_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(picture)
                    .child(who)
                    .child(parents),
            )
            .children(task.map(|(id, agent, title)| {
                div()
                    .id("commit-task")
                    .truncate()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(theme.blue)
                    .hover(|s| s.underline())
                    .child(format!("Halyard task: {agent} \u{b7} {title}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model.update(cx, |m, cx| m.select_task(Some(id), cx));
                    }))
            }))
    }

    /// "✎ 2 modified + 1 added" and the line totals; sort, Path or Tree, "View all files"; the
    /// filter's field once it is asked for.
    pub(super) fn files_header(&mut self, files: &[FileChange], cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let (_, added, removed) = totals(files);
        let counts = Counts::of(files);
        let mut summary = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3();
        for (n, status, label) in [
            (counts.modified, 'M', "modified"),
            (counts.added, 'A', "added"),
            (counts.deleted, 'D', "deleted"),
            (counts.renamed, 'R', "renamed"),
        ] {
            if n > 0 {
                summary = summary.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(status_icon(status))
                                .xsmall()
                                .text_color(status_color(status, &theme)),
                        )
                        .child(format!("{n} {label}")),
                );
            }
        }
        if counts.is_empty() {
            summary = summary.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("No changed files"),
            );
        }
        let summary = div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .child(summary)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap_1()
                    .text_xs()
                    .child(div().text_color(theme.green).child(format!("+{added}")))
                    .child(
                        div()
                            .text_color(theme.red)
                            .child(format!("\u{2212}{removed}")),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .children(self.expand_button(cx))
                    .child(self.filter_button(cx)),
            );
        let tools = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(self.sort_button(cx))
            .child(self.mode_switch(cx))
            .child(
                Checkbox::new("view-all-files")
                    .checked(self.view_all)
                    .label("View all files")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.view_all = *checked;
                        save_flag(this.model.read(cx), VIEW_ALL_KEY, *checked);
                        // All files start folded; only the changes start open.
                        this.open_default = !*checked;
                        this.toggled.clear();
                        cx.notify();
                    })),
            );
        div()
            .flex_none()
            .mx_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(summary)
            .child(tools)
            .children(self.filter_field(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_box_follows_the_pointer_within_limits() {
        assert_eq!(dragged_height(258., 800.), 200.);
        assert_eq!(dragged_height(10., 800.), MIN_HEIGHT);
        assert_eq!(dragged_height(790., 800.), 800. - MIN_REST);
        // A very low window still shows a little of the message.
        assert_eq!(dragged_height(200., 200.), MIN_HEIGHT);
    }
}
