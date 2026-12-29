//! The global settings: a dialog over the main window with the settings that apply to every
//! project. Opening it again only switches the page of the open one. Project settings live with the project (see `panels/project_settings.rs`), not here.

use crate::format::selection_bg;
use crate::panels::{
    AboutPanel, AppearancePanel, ChangelogPanel, GitPanel, NotificationsPanel, SettingsPanel,
    ToolsPanel,
};
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, FontWeight, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
};

/// A page of the global settings, listed on the dialog's left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Notifications,
    Agents,
    Git,
    Tools,
    Changelog,
    About,
}

impl Section {
    const ALL: [Section; 7] = [
        Section::Appearance,
        Section::Notifications,
        Section::Agents,
        Section::Git,
        Section::Tools,
        Section::Changelog,
        Section::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Notifications => "Notifications",
            Section::Agents => "AIs",
            Section::Git => "Git",
            Section::Tools => "Tools",
            Section::Changelog => "What's new",
            Section::About => "About",
        }
    }
}

/// The open dialog, the window it is in, and its content.
struct OpenSettings(DialogId, AnyWindowHandle, WeakEntity<SettingsView>);

impl Global for OpenSettings {}

/// Show the settings over the main window, on About.
pub fn open(window: &mut Window, cx: &mut App) {
    open_at(Section::About, window, cx);
}

/// Show the settings on `section`, in the dialog that is open already if there is one.
pub fn open_at(section: Section, window: &mut Window, cx: &mut App) {
    let shown = cx
        .try_global::<OpenSettings>()
        .filter(|open| open.1 == window.window_handle())
        .and_then(|open| open.2.upgrade());
    if let Some(view) = shown {
        view.update(cx, |this, cx| {
            this.section = section;
            cx.notify();
        });
        return;
    }
    let view = cx.new(|cx| SettingsView::new(section, window, cx));
    let content = view.downgrade();
    let id = window.open_dialog(cx, move |dialog, window, _| {
        // The pages scroll, so they need a fixed height: less in a small window.
        let height = zpx(640.).min(window.viewport_size().height * 0.85);
        dialog
            .width(zpx(860.))
            .centered()
            .p_0()
            // Return must not close it.
            .on_ok(|_, _, _| false)
            .on_close(|_, _, cx| forget(cx))
            .child(div().h(height).child(view.clone()))
    });
    cx.set_global(OpenSettings(id, window.window_handle(), content));
}

/// Close the settings if they are open in this window.
pub fn close(window: &mut Window, cx: &mut App) {
    if cx
        .try_global::<OpenSettings>()
        .is_some_and(|open| open.1 == window.window_handle())
    {
        let open = cx.remove_global::<OpenSettings>();
        window.close_dialog_by_id(open.0, cx);
    }
}

fn forget(cx: &mut App) {
    if cx.has_global::<OpenSettings>() {
        cx.remove_global::<OpenSettings>();
    }
}

pub struct SettingsView {
    section: Section,
    appearance: Entity<AppearancePanel>,
    notifications: Entity<NotificationsPanel>,
    agents: Entity<SettingsPanel>,
    git: Entity<GitPanel>,
    tools: Entity<ToolsPanel>,
    changelog: Entity<ChangelogPanel>,
    about: Entity<AboutPanel>,
}

impl SettingsView {
    fn new(section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            section,
            appearance: cx.new(|_| AppearancePanel::default()),
            notifications: cx.new(|_| NotificationsPanel::default()),
            agents: cx.new(|cx| SettingsPanel::new(window, cx)),
            git: cx.new(|_| GitPanel::default()),
            tools: cx.new(|_| ToolsPanel::new()),
            changelog: cx.new(|_| ChangelogPanel::default()),
            about: cx.new(AboutPanel::new),
        }
    }

    fn nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut col = div()
            .w(zpx(200.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            // Follows the dialog's corner.
            .rounded_bl(theme.radius_lg)
            .p_2()
            .flex()
            .flex_col()
            .gap_0p5();
        for section in Section::ALL {
            let selected = section == self.section;
            let hover = theme.list_hover;
            col = col.child(
                div()
                    .id(SharedString::from(section.label()))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .map(|d| {
                        if selected {
                            d.bg(selection_bg(&theme))
                        } else {
                            d.hover(move |s| s.bg(hover))
                        }
                    })
                    .child(section.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = section;
                        cx.notify();
                    })),
            );
        }
        col
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = match self.section {
            Section::Appearance => self.appearance.clone().into_any_element(),
            Section::Notifications => self.notifications.clone().into_any_element(),
            Section::Agents => self.agents.clone().into_any_element(),
            Section::Git => self.git.clone().into_any_element(),
            Section::Tools => self.tools.clone().into_any_element(),
            Section::Changelog => self.changelog.clone().into_any_element(),
            Section::About => self.about.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(theme.foreground)
            .child(
                // The dialog's close button is on the right of this row.
                div()
                    .flex_none()
                    .h(zpx(40.))
                    .px_4()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(self.nav(cx))
                    .child(div().flex_1().min_w_0().h_full().child(content)),
            )
    }
}
