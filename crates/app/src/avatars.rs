//! Pictures of commit authors from Gravatar, for the Graph. Gravatar finds one by the SHA-256
//! of the email address; the address itself is not sent. Pictures stay in memory, so each
//! author is asked for once per run, and only when a commit of theirs is on screen.

use crate::state::AppModel;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, Global, Image, ImageFormat, SharedString,
};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Setting: "off" asks nobody.
const KEY: &str = "graph.gravatar";
const AT_ONCE: usize = 4;
const MAX_BYTES: u64 = 512 * 1024;
/// How long to leave the server alone after a failure (offline, blocked by a proxy).
const PAUSE: Duration = Duration::from_secs(5 * 60);

enum Slot {
    Asked,
    /// The author has no picture.
    Nothing,
    Picture(Arc<Image>),
}

pub struct Avatars {
    base: SharedString,
    https_only: bool,
    slots: HashMap<String, Slot>,
    queue: VecDeque<String>,
    running: usize,
    paused_until: Option<Instant>,
}

struct GlobalAvatars(Entity<Avatars>);
impl Global for GlobalAvatars {}

pub fn init(cx: &mut App) {
    let (mut base, mut https_only) = ("https://gravatar.com".to_string(), true);
    // To try it against a server on this machine; not in released builds.
    if cfg!(debug_assertions)
        && let Ok(local) = std::env::var("HALYARD_GRAVATAR_URL")
    {
        (base, https_only) = (local, false);
    }
    let avatars = cx.new(|_| Avatars {
        base: base.into(),
        https_only,
        slots: HashMap::new(),
        queue: VecDeque::new(),
        running: 0,
        paused_until: None,
    });
    cx.set_global(GlobalAvatars(avatars));
}

fn url(base: &str, email: &str) -> String {
    // 64 pixels: sharp at the Graph's size on a high-resolution display.
    let hash = orch_update::sha256_hex(email);
    format!("{base}/avatar/{hash}?s=64&d=404&r=g")
}

/// Whether Gravatar can have a picture: GitHub's stand-in addresses belong to nobody there.
fn worth_asking(email: &str) -> bool {
    email.contains('@') && !email.ends_with("@users.noreply.github.com")
}

/// The kind of picture these first bytes are of: PNG, JPEG, GIF or WebP.
pub(crate) fn picture_format(bytes: &[u8]) -> Option<ImageFormat> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => ImageFormat::Gif,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => ImageFormat::Webp,
        _ => return None,
    })
}

fn picture(bytes: Vec<u8>) -> Option<Image> {
    Some(Image::from_bytes(picture_format(&bytes)?, bytes))
}

impl Avatars {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalAvatars>().0.clone()
    }

    pub fn enabled(cx: &App) -> bool {
        AppModel::global(cx).read(cx).setting(KEY).as_deref() != Some("off")
    }

    pub fn set_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        let model = AppModel::global(cx);
        if let Err(e) = model.read(cx).set_setting(KEY, (!on).then_some("off")) {
            tracing::warn!("the Gravatar setting was not saved: {e:#}");
        }
        self.paused_until = None;
        if !on {
            for email in self.queue.drain(..) {
                self.slots.remove(&email);
            }
        }
        cx.notify();
    }

    /// The picture of the person with this email (`format::person_key`), if it is here. Asks
    /// for it the first time; observers hear when it arrives.
    pub fn get(&mut self, email: &str, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        match self.slots.get(email) {
            Some(Slot::Picture(image)) => return Some(image.clone()),
            Some(_) => return None,
            None => {}
        }
        let paused = self.paused_until.is_some_and(|t| Instant::now() < t);
        if !paused && worth_asking(email) {
            self.slots.insert(email.to_string(), Slot::Asked);
            self.queue.push_back(email.to_string());
            self.pump(cx);
        }
        None
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        while self.running < AT_ONCE {
            let Some(email) = self.queue.pop_front() else {
                return;
            };
            self.running += 1;
            let (url, https_only) = (url(&self.base, &email), self.https_only);
            cx.spawn(async move |this, cx| {
                let answer = cx
                    .background_spawn(async move {
                        orch_update::fetch_small(&url, https_only, MAX_BYTES)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| this.answered(email, answer, cx));
            })
            .detach();
        }
    }

    fn answered(
        &mut self,
        email: String,
        answer: anyhow::Result<Option<Vec<u8>>>,
        cx: &mut Context<Self>,
    ) {
        self.running -= 1;
        match answer {
            Ok(bytes) => {
                let slot = match bytes.and_then(picture) {
                    Some(image) => Slot::Picture(Arc::new(image)),
                    None => Slot::Nothing,
                };
                self.slots.insert(email, slot);
                cx.notify();
            }
            Err(e) => {
                tracing::debug!("no answer from Gravatar: {e:#}");
                // Forgotten, so that they are asked for again after the pause.
                self.paused_until = Some(Instant::now() + PAUSE);
                self.slots.remove(&email);
                for email in self.queue.drain(..) {
                    self.slots.remove(&email);
                }
            }
        }
        self.pump(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_with_a_hash_only() {
        // SHA-256 of "myemailaddress@example.com", the example of Gravatar's documentation.
        assert_eq!(
            url("https://gravatar.com", "myemailaddress@example.com"),
            "https://gravatar.com/avatar/84059b07d4be67b806386c0aad8070a23f18836bbaae342275dc0a83414c32ee?s=64&d=404&r=g"
        );
        assert!(worth_asking("jane@example.com"));
        assert!(!worth_asking("jane doe"));
        assert!(!worth_asking("1+jane@users.noreply.github.com"));
    }

    #[test]
    fn takes_only_pictures() {
        assert!(picture(b"<html>".to_vec()).is_none());
        assert!(picture(vec![]).is_none());
        assert!(picture(vec![0xff, 0xd8, 0xff, 0xe0]).is_some());
    }
}
