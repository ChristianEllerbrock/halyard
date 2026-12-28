//! The What's new page of the settings dialog: the repository's CHANGELOG.md.

use crate::panels::build_number;
use crate::panels::settings_ui as ui;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextView;
use gpui_kit::gpui::{Context, IntoElement, ParentElement as _, Render, SharedString, Window};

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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let builds = self.sections.iter().enumerate().map(|(i, (title, text))| {
            let notes = ui::block().child(TextView::markdown(("changes", i), text.clone()));
            ui::section(title.clone(), None, ui::card([notes], &theme), &theme)
        });
        ui::page("changelog").child(
            ui::column()
                .child(ui::title("What's new", None, &theme))
                .children(builds),
        )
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
