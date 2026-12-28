//! An agent's Markdown with clickable file names (`file_links`). What a link leads to is
//! checked when it is clicked: web links open as anywhere, a file of the project opens in a
//! tab, and nothing else happens.

use crate::file_links::{LinkCache, Places, is_web};
use crate::state::{AppModel, OpenTarget};
use gpui_kit::component::text::TextView;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::gpui::{AppContext as _, ClickEvent, Context, ElementId, MouseButton, SharedString};

/// Rendered Markdown that opens the files it links to in Halyard.
pub fn markdown(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    places: &Places,
) -> TextView {
    let (clicked, hovered) = (places.clone(), places.clone());
    TextView::markdown(id, text)
        .on_link_click(move |url, event, _, cx| {
            let opens = match event {
                ClickEvent::Mouse(click) => {
                    matches!(click.up.button, MouseButton::Left | MouseButton::Middle)
                }
                ClickEvent::Keyboard(_) => true,
                ClickEvent::Touch(click) => !click.long_press,
            };
            if !opens {
                return;
            }
            if is_web(url) {
                cx.open_url(url);
            } else if let (Some(project), Some(path)) = (clicked.project, clicked.link_target(url))
            {
                let target = OpenTarget::File {
                    project,
                    path,
                    rev: None,
                };
                AppModel::global(cx).update(cx, |m, cx| m.open(target, cx));
            }
        })
        .link_tooltip(move |url, window, cx| Tooltip::new(hovered.tooltip(url)).build(window, cx))
}

/// Work out the links of `jobs` (key, text) off the UI thread and put them into the cache
/// that `cache` finds in the panel. `jobs` were announced with `LinkCache::want`.
pub fn work_out<T, K, S>(
    places: Places,
    jobs: Vec<(K, String)>,
    state: S,
    cache: fn(&mut T) -> &mut LinkCache<K, S>,
    cx: &mut Context<T>,
) where
    T: 'static,
    K: std::hash::Hash + Eq + Copy + Send + 'static,
    S: PartialEq + Copy + 'static,
{
    if jobs.is_empty() {
        return;
    }
    cx.spawn(async move |this, cx| {
        let done = cx
            .background_spawn(async move {
                jobs.into_iter()
                    .map(|(key, text)| {
                        let linked = places.linkify(&text);
                        (key, text, linked)
                    })
                    .collect::<Vec<_>>()
            })
            .await;
        let _ = this.update(cx, |this, cx| {
            for (key, text, linked) in done {
                cache(this).store(key, text, state, linked);
            }
            cx.notify();
        });
    })
    .detach();
}
