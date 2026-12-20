//! The global settings window: settings that apply to every project (agents for now).
//! One window at a time; opening it again brings the open one to the front. Project
//! settings live with the project (see `panels/project_settings.rs`), not here.

use crate::format::selection_bg;
use crate::panels::SettingsPanel;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::TitleBar;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FontWeight, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, WindowBounds, WindowOptions, div, px,
    size,
};

/// A page of the global settings, listed on the window's left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Agents,
}

impl Section {
    const ALL: [Section; 1] = [Section::Agents];

    fn label(self) -> &'static str {
        match self {
            Section::Agents => "AIs",
        }
    }
}

#[derive(Default)]
struct OpenSettings(Option<AnyWindowHandle>);

impl Global for OpenSettings {}

/// Show the settings window: bring it to the front if open, otherwise open it.
pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenSettings>().and_then(|g| g.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(860.), px(640.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitleBar::title_bar_options()),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = opening.await {
            cx.update(|cx| cx.set_global(OpenSettings(Some(handle))));
        }
    })
    .detach();
}

pub struct SettingsWindow {
    section: Section,
    agents: Entity<SettingsPanel>,
}

impl SettingsWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.set_window_title("Settings");
        Self {
            section: Section::Agents,
            agents: cx.new(|cx| SettingsPanel::new(window, cx)),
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
            Section::Agents => self.agents.clone(),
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
