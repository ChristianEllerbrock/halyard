//! The What's new page of the settings dialog: the repository's CHANGELOG.md.

use crate::panels::build_number;
use gpui_kit::component::text::TextView;
use gpui_kit::gpui::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};

const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");
const NEXT: &str = "Next build";

/// The builds' names and Markdown texts, newest first. A released build calls what was still
/// "Next build" by its number; an empty section is left out.
fn sections(changelog: &str, build: Option<u32>) -> Vec<(String, String)> {
    changelog
        .split("\n## ")
        .skip(1)
        .filter_map(|section| {
            let (title, text) = section.split_once('\n')?;
            let title = match build {
                Some(n) if title.trim() == NEXT => format!("Build {n}"),
                _ => title.trim().to_string(),
            };
            let text = text.trim();
            (!text.is_empty()).then(|| (title, text.to_string()))
        })
        .collect()
}

pub struct ChangelogPanel {
    sections: Vec<(SharedString, SharedString)>,
}

impl Default for ChangelogPanel {
    fn default() -> Self {
        let sections = sections(CHANGELOG, build_number())
            .into_iter()
            .map(|(title, text)| (title.into(), text.into()))
            .collect();
        Self { sections }
    }
}

impl Render for ChangelogPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("changelog")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("What's new"),
            )
            .children(self.sections.iter().enumerate().map(|(i, (title, text))| {
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_1()
                    .pt_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                    .child(TextView::markdown(("changes", i), text.clone()))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_changelog_by_build() {
        let log = "# Changelog\n\nIntro\n\n## Next build\n\n- a\n- b\n\n## Build 7 (x)\n\n- c\n";
        let names =
            |build| -> Vec<String> { sections(log, build).into_iter().map(|(t, _)| t).collect() };
        assert_eq!(names(None), ["Next build", "Build 7 (x)"]);
        assert_eq!(names(Some(8)), ["Build 8", "Build 7 (x)"]);
        assert_eq!(sections(log, None)[0].1, "- a\n- b");
        assert_eq!(
            sections("# C\n\n## Next build\n\n## Build 7\n\n- c\n", None).len(),
            1
        );
    }

    #[test]
    fn the_changelog_reaches_back_to_the_first_build() {
        let all = sections(CHANGELOG, None);
        assert!(all.last().unwrap().0.starts_with("Build 1 "));
    }
}
