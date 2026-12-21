//! The global settings window: settings that apply to every project (agents for now).
//! One window at a time; opening it again brings the open one to the front. Project
//! settings live with the project (see `panels/project_settings.rs`), not here.

use crate::format::selection_bg;
use crate::panels::{AboutPanel, SettingsPanel, ToolsPanel};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::TitleBar;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FontWeight, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, WindowBounds, WindowOptions,
    div, px, size,
};

/// A page of the global settings, listed on the window's left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Agents,
    Tools,
    About,
}

impl Section {
    const ALL: [Section; 3] = [Section::Agents, Section::Tools, Section::About];

    fn label(self) -> &'static str {
        match self {
            Section::Agents => "AIs",
            Section::Tools => "Tools",
            Section::About => "About",
        }
    }
}

/// The open window and its content (its root view is the kit's, not `SettingsWindow`).
struct OpenSettings(AnyWindowHandle, WeakEntity<SettingsWindow>);

impl Global for OpenSettings {}

/// Show the settings window: bring it to the front if open, otherwise open it on About.
pub fn open(cx: &mut App) {
    open_with(None, cx);
}

/// Like `open`, but also shows `section` (in a window that is already open too).
pub fn open_at(section: Section, cx: &mut App) {
    open_with(Some(section), cx);
}

fn open_with(section: Option<Section>, cx: &mut App) {
    let open = cx.try_global::<OpenSettings>().map(|g| (g.0, g.1.clone()));
    if let Some((handle, view)) = open
        && handle
            .update(cx, |_, window, cx| {
                if let Some(section) = section {
                    let _ = view.update(cx, |this, cx| {
                        this.section = section;
                        cx.notify();
                    });
                }
                window.activate_window();
            })
            .is_ok()
    {
        return;
    }
    let section = section.unwrap_or(Section::About);
    let bounds = Bounds::centered(None, size(px(860.), px(640.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitleBar::title_bar_options()),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| SettingsWindow::new(section, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, view)) = opening.await {
            cx.update(|cx| cx.set_global(OpenSettings(handle, view.downgrade())));
        }
    })
    .detach();
}

pub struct SettingsWindow {
    section: Section,
    agents: Entity<SettingsPanel>,
    tools: Entity<ToolsPanel>,
    about: Entity<AboutPanel>,
}

impl SettingsWindow {
    fn new(section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.set_window_title("Settings");
        Self {
            section,
            agents: cx.new(|cx| SettingsPanel::new(window, cx)),
            tools: cx.new(|_| ToolsPanel::new()),
            about: cx.new(AboutPanel::new),
        }
    }

    fn nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut col = div()
            .w(px(200.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .p_2()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("ALL PROJECTS"),
            );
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

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content = match self.section {
            Section::Agents => self.agents.clone().into_any_element(),
            Section::Tools => self.tools.clone().into_any_element(),
            Section::About => self.about.clone().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                TitleBar::new()
                    .bg(theme.title_bar)
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    ),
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
