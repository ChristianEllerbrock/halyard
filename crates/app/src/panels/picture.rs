//! A PNG, JPEG, GIF or WebP file shown as a picture, in a file tab or in the diff tab of one:
//! fitted to the tab and never enlarged, or at its real size to scroll around in.
//! Reading and decoding happen off the UI thread.

use crate::avatars::picture_format;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, ImageFormat, ImageSource, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Render, RenderImage,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img, px,
};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageReader};
use std::io::Cursor;
use std::sync::Arc;

/// The largest picture file shown.
pub const MAX_BYTES: u64 = 30 * 1024 * 1024;
/// Longer sides are more than a texture can hold.
const MAX_SIDE: u32 = 16_384;
/// 200 MB once decoded; a 48 megapixel photo still fits.
const MAX_PIXELS: u64 = 50_000_000;
/// All frames of an animation together; later frames are left out.
const MAX_ANIMATION_PIXELS: u64 = 100_000_000;

/// Whether the name says it is a picture this can show. SVG is text.
pub fn has_picture_name(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ["png", "jpg", "jpeg", "gif", "webp"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

/// A decoded picture.
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    /// Size of the file.
    pub bytes: u64,
}

impl Picture {
    /// "1920 × 1080 · 245 KB", for a header.
    pub fn info(&self) -> String {
        let size = match self.bytes {
            b if b < 1024 => format!("{b} B"),
            b if b < 1024 * 1024 => format!("{} KB", b.div_ceil(1024)),
            b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        };
        format!("{} \u{d7} {} \u{b7} {size}", self.width, self.height)
    }
}

pub fn too_large(bytes: u64) -> String {
    format!(
        "File too large to show ({:.1} MB)",
        bytes as f64 / (1024.0 * 1024.0)
    )
}

const BROKEN: &str = "The picture cannot be shown: the file is broken or not a PNG, JPEG, GIF \
                      or WebP picture";

fn check_size(width: u32, height: u32) -> Result<(), String> {
    let pixels = u64::from(width) * u64::from(height);
    if width > MAX_SIDE || height > MAX_SIDE || pixels > MAX_PIXELS {
        return Err(format!(
            "File too large to show ({width} \u{d7} {height} pixels)"
        ));
    }
    Ok(())
}

/// Decode a picture file, or say why it cannot be shown. Blocks.
pub fn decode(bytes: &[u8]) -> Result<Picture, String> {
    let len = bytes.len() as u64;
    if len > MAX_BYTES {
        return Err(too_large(len));
    }
    let format = picture_format(bytes).ok_or(BROKEN)?;
    let kind = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Gif => image::ImageFormat::Gif,
        _ => image::ImageFormat::WebP,
    };
    // The size is in the file's header: check it before any pixel is decoded.
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), kind)
        .into_dimensions()
        .map_err(|_| BROKEN)?;
    check_size(width, height)?;
    let frames = frames(bytes, kind).map_err(|_| BROKEN)?;
    let Some(first) = frames.first() else {
        return Err(BROKEN.into());
    };
    // As shown: a photo may be stored lying on its side.
    let (width, height) = first.buffer().dimensions();
    Ok(Picture {
        image: Arc::new(RenderImage::new(frames)),
        width,
        height,
        bytes: len,
    })
}

/// The frames, with blue and red swapped as the renderer wants them.
fn frames(bytes: &[u8], kind: image::ImageFormat) -> image::ImageResult<Vec<image::Frame>> {
    let cursor = Cursor::new(bytes);
    let animation = match kind {
        image::ImageFormat::Gif => Some(image::codecs::gif::GifDecoder::new(cursor)?.into_frames()),
        image::ImageFormat::WebP => {
            let decoder = image::codecs::webp::WebPDecoder::new(cursor)?;
            decoder.has_animation().then(|| decoder.into_frames())
        }
        _ => None,
    };
    let mut frames = Vec::new();
    match animation {
        Some(animation) => {
            let mut pixels = 0;
            for frame in animation {
                let frame = frame?;
                let (w, h) = frame.buffer().dimensions();
                pixels += u64::from(w) * u64::from(h);
                if pixels > MAX_ANIMATION_PIXELS && !frames.is_empty() {
                    break;
                }
                frames.push(frame);
            }
        }
        None => {
            let mut decoder = ImageReader::with_format(Cursor::new(bytes), kind).into_decoder()?;
            let orientation = decoder.orientation()?;
            let mut picture = DynamicImage::from_decoder(decoder)?;
            picture.apply_orientation(orientation);
            frames.push(image::Frame::new(picture.into_rgba8()));
        }
    }
    for frame in &mut frames {
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    Ok(frames)
}

/// What a tab shows instead of text for a picture file: the picture, or why it cannot.
pub type Shown = Option<Result<Entity<PictureView>, String>>;

/// Put a newly read picture into `shown`, keeping the view (and its size mode) there is.
pub fn put<T: 'static>(shown: &mut Shown, read: Result<Box<Picture>, String>, cx: &mut Context<T>) {
    match (read, shown.as_ref()) {
        (Ok(picture), Some(Ok(view))) => view.update(cx, |v, cx| v.set(*picture, cx)),
        (Ok(picture), _) => {
            let view = cx.new(|cx| PictureView::new(*picture, cx));
            // The tab's header says which size is shown.
            cx.observe(&view, |_, _, cx| cx.notify()).detach();
            *shown = Some(Ok(view));
        }
        (Err(why), _) => *shown = Some(Err(why)),
    }
}

/// The header's button between the two sizes.
pub fn size_button(view: &Entity<PictureView>, cx: &App) -> Button {
    let actual = view.read(cx).actual;
    let view = view.clone();
    Button::new("picture-size")
        .ghost()
        .xsmall()
        .label(if actual { "Fit" } else { "Actual size" })
        .tooltip(if actual {
            "Fit the picture into the tab"
        } else {
            "Show the picture at its real size"
        })
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle(cx)))
}

/// The picture of a tab, below its header.
pub struct PictureView {
    picture: Picture,
    /// At its real size, scrollable, instead of fitted.
    actual: bool,
}

impl PictureView {
    pub fn new(picture: Picture, cx: &mut Context<Self>) -> Self {
        // The window keeps a texture of every picture drawn until it is told otherwise.
        cx.on_release(|this, cx| cx.drop_image(this.picture.image.clone(), None))
            .detach();
        Self {
            picture,
            actual: false,
        }
    }

    /// The file changed.
    pub fn set(&mut self, picture: Picture, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.picture, picture);
        cx.drop_image(old.image, None);
        cx.notify();
    }

    pub fn info(&self) -> String {
        self.picture.info()
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.actual = !self.actual;
        cx.notify();
    }
}

impl Render for PictureView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let image = img(ImageSource::Render(self.picture.image.clone()));
        let area = div()
            .id(if self.actual {
                "picture-actual"
            } else {
                "picture-fit"
            })
            .size_full()
            .p_3()
            .cursor_pointer()
            .bg(cx.theme().background)
            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)));
        if self.actual {
            // One pixel of the picture to one of the interface, whatever the zoom.
            area.overflow_scroll().child(
                image
                    .w(px(self.picture.width as f32))
                    .h(px(self.picture.height as f32))
                    .flex_none(),
            )
        } else {
            // `img` gives its box the picture's shape, and the layout never makes such a
            // box lower than its width over that ratio, whatever its height says. This
            // ratio takes that floor away; `object_fit` keeps the shape when painting.
            area.child(
                image
                    .size_full()
                    .aspect_ratio(f32::MAX)
                    .object_fit(ObjectFit::ScaleDown),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(width, height, image::Rgb([200, 10, 30]))
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decodes_the_four_formats() {
        use image::ImageFormat::{Gif, Jpeg, Png, WebP};
        for format in [Png, Jpeg, Gif, WebP] {
            let picture = decode(&encoded(7, 3, format)).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!((picture.width, picture.height), (7, 3), "{format:?}");
        }
        // Blue and red are swapped for the renderer.
        let png = decode(&encoded(1, 1, Png)).unwrap();
        assert_eq!(png.image.as_bytes(0).unwrap(), [30, 10, 200, 255]);
    }

    #[test]
    fn says_why_a_picture_is_not_shown() {
        assert_eq!(decode(b"<svg/>").err().unwrap(), BROKEN);
        let mut cut = encoded(20, 20, image::ImageFormat::Png);
        cut.truncate(40);
        assert_eq!(decode(&cut).err().unwrap(), BROKEN);
        let wide = encoded(MAX_SIDE + 1, 1, image::ImageFormat::Png);
        assert!(decode(&wide).err().unwrap().starts_with("File too large"));
        assert!(check_size(8064, 6048).is_ok());
        assert!(check_size(8000, 8000).is_err());
        let huge = vec![0; MAX_BYTES as usize + 1];
        assert_eq!(decode(&huge).err().unwrap(), too_large(MAX_BYTES + 1));
    }

    #[test]
    fn names_and_info() {
        assert!(has_picture_name("a/b.PNG"));
        assert!(has_picture_name("x.jpeg"));
        assert!(!has_picture_name("x.svg"));
        assert!(!has_picture_name("png"));
        let picture = decode(&encoded(2, 1, image::ImageFormat::Png)).unwrap();
        assert!(picture.info().starts_with("2 \u{d7} 1 \u{b7} "));
    }
}
