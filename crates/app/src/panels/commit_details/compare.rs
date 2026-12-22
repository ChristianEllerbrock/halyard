//! Two commits in the Inspector: which ones, and the files that differ between them.

use super::*;
use crate::panels::history::avatar;
use gpui_kit::gpui::Div;

impl CommitDetailsView {
    pub(super) fn compare_view(&mut self, c: &Comparison, cx: &mut Context<Self>) -> Div {
        self.ensure_all_files(&c.to.id, cx);
        let source = Source {
            commit: &c.to.id,
            base: Some(&c.base.id),
        };
        let list = self.file_list(&c.files, Some(&source), RowKind::Plain, cx);
        let title = format!("{} \u{2192} {}", c.base.short, c.to.short);
        let all_changes = OpenTarget::CommitDiff {
            project: self.shown.as_ref().map(|s| s.project).unwrap_or_default(),
            commit: c.to.id.clone(),
            base: Some(c.base.id.clone()),
            title: title.clone(),
            path: None,
            old_path: None,
        };
        let commits = div()
            .flex_none()
            .p_2()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(self.compared("From", &c.base, cx))
            .child(self.compared("To", &c.to, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.header(div().child(title), all_changes, cx))
            .child(commits)
            .child(self.files_header(&c.files, cx))
            .child(
                div()
                    // By the pair, so that another one starts at its top.
                    .id(SharedString::from(format!(
                        "files-{}-{}",
                        c.base.id, c.to.id
                    )))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_1()
                    .child(list),
            )
    }

    /// One of the two commits; a click shows it alone.
    fn compared(
        &self,
        label: &'static str,
        d: &CommitDetails,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let agent = self
            .shown
            .as_ref()
            .and_then(|s| {
                self.model
                    .read(cx)
                    .task_for_commit_subject(s.project, &d.subject)
            })
            .map(|t| t.agent.clone());
        let picture = avatar(&d.author, &d.email, agent.as_deref(), 28., &theme, cx);
        let about = format!("{} \u{b7} {} \u{b7} {}", d.short, d.author, when(&d.date));
        let (id, hover) = (d.id.clone(), theme.list_hover);
        div()
            .id(label)
            .px_1()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .child(
                div()
                    .flex_none()
                    .w(zpx(32.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm().child(d.subject.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(about),
                    ),
            )
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.select_commit(id.clone(), cx)),
            )
    }
}
