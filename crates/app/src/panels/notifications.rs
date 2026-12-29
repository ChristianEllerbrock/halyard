//! The Notifications page of the settings dialog.

use crate::notify::Notifier;
use crate::panels::settings_ui as ui;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::gpui::{Context, IntoElement, ParentElement as _, Render, Window};

#[derive(Default)]
pub struct NotificationsPanel {
    /// Why the last change was not saved, and whether it was the Dock count.
    error: Option<(bool, String)>,
}

impl NotificationsPanel {
    fn set(&mut self, badge: bool, on: bool, cx: &mut Context<Self>) {
        let saved = Notifier::global(cx).update(cx, |n, cx| {
            if badge {
                n.set_badges(on, cx)
            } else {
                n.set_notifies(on, cx)
            }
        });
        self.error = saved.err().map(|e| (badge, format!("not saved: {e:#}")));
        cx.notify();
    }
}

impl Render for NotificationsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let about = if cfg!(target_os = "macos") {
            "While another app is in front. Halyard must also be allowed in System Settings > \
             Notifications."
        } else {
            "While another app is in front."
        };
        let mut rows = vec![ui::row(
            ui::label("Notify when a task needs you", Some(about), &theme),
            Switch::new("notify-system")
                .checked(Notifier::notifies(cx))
                .accessibility_label("Notify when a task needs you")
                .on_click(cx.listener(|this, on: &bool, _, cx| this.set(false, *on, cx))),
        )];
        if cfg!(target_os = "macos") {
            rows.push(ui::row(
                ui::label(
                    "Count on the Dock icon",
                    Some(
                        "How many tasks wait for you, in all projects. Halyard must be allowed \
                         in System Settings > Notifications, with badges on.",
                    ),
                    &theme,
                ),
                Switch::new("notify-badge")
                    .checked(Notifier::badges(cx))
                    .accessibility_label("Count on the Dock icon")
                    .on_click(cx.listener(|this, on: &bool, _, cx| this.set(true, *on, cx))),
            ));
        }
        if let Some((badge, e)) = &self.error {
            let at = usize::from(*badge).min(rows.len() - 1);
            let row = rows.remove(at).child(ui::error(e.clone(), &theme));
            rows.insert(at, row);
        }
        ui::page("notification-settings").child(
            ui::column()
                .child(ui::title("Notifications", None, &theme))
                .child(ui::card(rows, &theme)),
        )
    }
}
