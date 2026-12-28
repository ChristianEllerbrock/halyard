//! The navigation rail at the far left of the main window: "Projects", which opens and
//! closes the view beside it, and the views of the selected project or workspace, as icons
//! with a label below. It is part of the window, not a dock panel, so it
//! cannot be closed, moved or resized and is not in the saved layout. `Workspace` draws it and
//! redraws on every model event but agent output, which covers what the rail shows.

use crate::format::selection_bg;
use crate::state::{AppModel, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::gpui::{
    App, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Rgba, Role,
    StatefulInteractiveElement as _, Styled as _, black, div, prelude::FluentBuilder as _, white,
};

/// Width at 100 % zoom.
const WIDTH: f32 = 76.;

struct Entry {
    id: &'static str,
    icon: IconName,
    label: &'static str,
    action: Action,
    /// Tasks waiting for the user, shown as a count on the entry.
    waiting: usize,
}

enum Action {
    /// Open a center tab.
    Open(OpenTarget),
    /// Open or close the Projects view beside the rail.
    Projects,
}

pub fn rail(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let model = AppModel::global(cx).read(cx);
    let project = model.selected_project();
    let workspace = model.selected_workspace();

    let mut top = vec![Entry {
        id: "rail-projects",
        icon: IconName::Folder,
        label: "Projects",
        action: Action::Projects,
        waiting: 0,
    }];
    let mut bottom = None;
    if model.scope().is_some() {
        top.push(Entry {
            id: "rail-board",
            icon: IconName::SquareKanban,
            label: "Board",
            action: Action::Open(OpenTarget::Board),
            waiting: model.waiting_tasks(cx),
        });
    }
    let settings = |target| Entry {
        id: "rail-settings",
        icon: IconName::Settings,
        label: "Settings",
        action: Action::Open(target),
        waiting: 0,
    };
    // The Graph, Stats and Settings of what is selected: the workspace, or the project.
    let targets = match (workspace, project) {
        (Some(workspace), _) => Some((
            OpenTarget::WorkspaceHistory { workspace },
            OpenTarget::WorkspaceStats { workspace },
            OpenTarget::WorkspaceSettings { workspace },
        )),
        (None, Some(project)) => Some((
            OpenTarget::History { project },
            OpenTarget::Stats { project },
            OpenTarget::ProjectSettings { project },
        )),
        (None, None) => None,
    };
    if let Some((graph, stats, page)) = targets {
        top.push(Entry {
            id: "rail-graph",
            icon: IconName::GitGraph,
            label: "Graph",
            action: Action::Open(graph),
            waiting: 0,
        });
        top.push(Entry {
            id: "rail-stats",
            icon: IconName::ChartColumn,
            label: "Stats",
            action: Action::Open(stats),
            waiting: 0,
        });
        bottom = Some(settings(page));
    }

    div()
        .flex_none()
        .w(zpx(WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .justify_between()
        .py(zpx(8.))
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.border)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(zpx(4.))
                .children(top.into_iter().map(|e| entry(e, cx))),
        )
        .children(bottom.map(|e| entry(e, cx)))
}

fn entry(entry: Entry, cx: &App) -> impl IntoElement + use<> {
    let Entry {
        id,
        icon,
        label,
        action,
        waiting,
    } = entry;
    let theme = cx.theme();
    let model = AppModel::global(cx).read(cx);
    // The displayed tab's entry is highlighted. "Projects" opens a view beside it, so open
    // it only lights up its icon and label and leaves the highlight to the tab's entry.
    let (active, open) = match &action {
        Action::Open(target) => (model.shows(target), None),
        Action::Projects => (false, Some(model.projects_view_open())),
    };
    let color = if active || open == Some(true) {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let selected = selection_bg(theme);
    let hover = theme.list_active.opacity(0.5);
    let badge = badge_text(waiting);
    let spoken = match waiting {
        0 => label.to_string(),
        n => format!("{label}, {n} waiting for you"),
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(spoken)
        .map(|d| match open {
            Some(open) => d.aria_expanded(open),
            None => d.aria_selected(active),
        })
        .relative()
        .mx(zpx(6.))
        .py(zpx(6.))
        .flex()
        .flex_col()
        .items_center()
        .gap(zpx(4.))
        .rounded(zpx(6.))
        .cursor_pointer()
        .when(active, |d| d.bg(selected))
        .when(!active, |d| d.hover(move |d| d.bg(hover)))
        .on_click(move |_, _, cx| {
            AppModel::global(cx).update(cx, |m, cx| match &action {
                Action::Open(target) => m.open(target.clone(), cx),
                Action::Projects => m.toggle_projects_view(cx),
            });
        })
        .child(Icon::new(icon).with_size(zpx(20.)).text_color(color))
        .child(
            div()
                .whitespace_nowrap()
                .text_xs()
                .text_color(color)
                .child(label),
        )
        // On top of the entry, so that it moves neither the icon nor the label.
        .children(badge.map(|text| {
            div()
                .absolute()
                .top(zpx(2.))
                .right(zpx(8.))
                .h(zpx(16.))
                .min_w(zpx(16.))
                .px(zpx(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.warning)
                .text_size(zpx(10.))
                .line_height(zpx(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(readable_on(theme.warning))
                .child(text)
        }))
}

/// What the badge says for `count` tasks: nothing for none, "9+" above 9.
fn badge_text(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=9 => Some(count.to_string()),
        _ => Some("9+".into()),
    }
}

/// Black or white, whichever contrasts more with `background`. The themes' own
/// `warning_foreground` is too faint on their `warning` for a small number.
fn readable_on(background: Hsla) -> Hsla {
    let Rgba { r, g, b, .. } = background.into();
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    // WCAG relative luminance. Above 0.179, black has the higher contrast ratio.
    let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    if luminance > 0.179 { black() } else { white() }
}

#[cfg(test)]
mod tests {
    use super::{badge_text, readable_on};
    use gpui_kit::gpui::{black, rgb, white};

    #[test]
    fn the_badge_counts_up_to_nine() {
        assert_eq!(badge_text(0), None);
        assert_eq!(badge_text(1).as_deref(), Some("1"));
        assert_eq!(badge_text(9).as_deref(), Some("9"));
        assert_eq!(badge_text(10).as_deref(), Some("9+"));
        assert_eq!(badge_text(250).as_deref(), Some("9+"));
    }

    #[test]
    fn the_badge_number_contrasts_with_its_background() {
        assert_eq!(readable_on(rgb(0xfacc15).into()), black());
        assert_eq!(readable_on(rgb(0x3a310e).into()), white());
    }
}
