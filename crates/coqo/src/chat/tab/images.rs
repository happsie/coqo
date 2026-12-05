// SPDX-License-Identifier: Apache-2.0

//! Images in a prompt (#745).
//!
//! - **In:** image files dropped on the chat tab, and an image pasted into
//!   the composer (a screenshot). Another dropped file becomes an
//!   `@`-mention.
//! - **Prepared:** PNG, JPEG, GIF and WebP only. An image larger than
//!   [`MAX_EDGE`] on its long edge is downscaled (Claude downscales it
//!   anyway), and one still over [`MAX_BYTES`] is re-encoded as JPEG.
//! - **Shown:** a row of thumbnail chips above the prompt field, each with a
//!   remove button; sent images show as thumbnails in the user's bubble,
//!   fetched from the daemon (`agents/image`) by their `coqo-blob:` hash.
//! - **Sent:** as ACP image blocks before the text. Without the provider's
//!   image capability nothing is added, and the chat says why.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use coqo_protocol::methods::agents::{ContentBlock, ImageData, ImageParams};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, DispatchPhase, DragMoveEvent, ExternalPaths, Focusable as _, Image,
        ImageFormat as GpuiFormat, InteractiveElement as _, IntoElement, MouseUpEvent, ObjectFit,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
        StyledImage as _, Window, canvas, div, img, prelude::FluentBuilder as _, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, tooltip},
};
use image::{DynamicImage, ImageFormat, imageops::FilterType};

use super::ChatTab;

/// Images are downscaled to at most this many pixels on the long edge:
/// Claude downscales larger ones itself, so more only costs bytes.
pub const MAX_EDGE: u32 = 1568;
/// The most bytes an image may have once prepared (5 MB as base64).
pub const MAX_BYTES: usize = 3_750_000;
/// At most this many images go with one prompt.
pub const MAX_IMAGES: usize = 20;

/// An image ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub mime_type: &'static str,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Whether `path` names an image Claude can read, by its extension.
pub fn is_image_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp"
        )
    })
}

/// Check `bytes` and fit them to what Claude takes: see the module docs.
pub fn prepare(bytes: &[u8]) -> Result<Prepared, String> {
    let format = image::guess_format(bytes).map_err(|_| "it isn't an image".to_owned())?;
    let mime_type = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::WebP => "image/webp",
        other => {
            return Err(format!(
                "{} images can't be sent; use PNG, JPEG, GIF or WebP",
                other
                    .extensions_str()
                    .first()
                    .unwrap_or(&"these")
                    .to_uppercase()
            ));
        }
    };
    let (width, height) = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|e| format!("it can't be read ({e})"))?;
    if width.max(height) <= MAX_EDGE && bytes.len() <= MAX_BYTES {
        return Ok(Prepared {
            mime_type,
            bytes: bytes.to_vec(),
            width,
            height,
        });
    }
    let mut image = image::load_from_memory_with_format(bytes, format)
        .map_err(|e| format!("it can't be read ({e})"))?;
    if width.max(height) > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, FilterType::CatmullRom);
    }
    let (mime_type, bytes) = if format == ImageFormat::Jpeg {
        ("image/jpeg", jpeg(&image)?)
    } else {
        let png = png(&image)?;
        if png.len() <= MAX_BYTES {
            ("image/png", png)
        } else {
            ("image/jpeg", jpeg(&image)?)
        }
    };
    if bytes.len() > MAX_BYTES {
        return Err("it is too large to send, even downscaled".into());
    }
    Ok(Prepared {
        mime_type,
        bytes,
        width: image.width(),
        height: image.height(),
    })
}

fn png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("it can't be encoded ({e})"))?;
    Ok(out.into_inner())
}

fn jpeg(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    DynamicImage::ImageRgb8(image.to_rgb8())
        .write_with_encoder(encoder)
        .map_err(|e| format!("it can't be encoded ({e})"))?;
    Ok(out)
}

fn gpui_format(mime_type: &str) -> GpuiFormat {
    match mime_type {
        "image/jpeg" => GpuiFormat::Jpeg,
        "image/gif" => GpuiFormat::Gif,
        "image/webp" => GpuiFormat::Webp,
        _ => GpuiFormat::Png,
    }
}

/// An image waiting in the composer.
#[derive(Clone, Debug)]
pub struct PendingImage {
    pub id: u64,
    pub name: SharedString,
    /// What is sent: an image with data, or a stored one by reference (a
    /// recalled prompt's).
    pub block: ContentBlock,
    /// Its size, for the tooltip, if known.
    pub detail: Option<String>,
    /// Its thumbnail, made once.
    pub thumb: Option<Shown>,
}

/// An image ready to draw, and its width over its height.
#[derive(Clone, Debug)]
pub struct Shown {
    pub image: Arc<Image>,
    pub ratio: f32,
}

impl Shown {
    fn new(mime_type: &str, bytes: Vec<u8>) -> Self {
        let ratio = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok())
            .map_or(1.0, |(w, h)| w as f32 / h.max(1) as f32);
        Self {
            image: Arc::new(Image::from_bytes(gpui_format(mime_type), bytes)),
            ratio,
        }
    }

    /// The image of a block that carries its data.
    fn of(block: &ContentBlock) -> Option<Self> {
        match block {
            ContentBlock::Image {
                mime_type, data, ..
            } if !data.is_empty() => Some(Self::new(mime_type, STANDARD.decode(data).ok()?)),
            _ => None,
        }
    }
}

/// The key of an image's thumbnail: its hash, or for one that carries its
/// data, a hash of that.
fn thumb_key(block: &ContentBlock) -> Option<String> {
    use std::hash::{Hash as _, Hasher as _};
    match block {
        ContentBlock::Image { data, .. } if !data.is_empty() => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            data.hash(&mut h);
            Some(format!("inline:{:x}", h.finish()))
        }
        _ => block.image_hash().map(str::to_owned),
    }
}

/// The thumbnail of a sent image.
#[derive(Clone, Debug)]
pub enum Thumb {
    Loading,
    Ready(Shown),
    Failed,
}

/// The composer's images and the thumbnails of stored ones.
#[derive(Debug, Default)]
pub struct Images {
    pub pending: Vec<PendingImage>,
    next: u64,
    /// Images being read or prepared.
    pub preparing: usize,
    pub thumbs: HashMap<String, Thumb>,
    /// The files of an OS drag over the tab, until they are dropped.
    pub drop_over: Option<Vec<PathBuf>>,
}

impl Images {
    fn push(&mut self, name: SharedString, block: ContentBlock, detail: Option<String>) {
        self.next += 1;
        let thumb = Shown::of(&block);
        self.pending.push(PendingImage {
            id: self.next,
            name,
            block,
            detail,
            thumb,
        });
    }

    /// The thumbnail of the image `block` shows, if there is one yet.
    fn thumb(&self, block: &ContentBlock) -> Option<Shown> {
        match self.thumbs.get(&thumb_key(block)?) {
            Some(Thumb::Ready(shown)) => Some(shown.clone()),
            _ => None,
        }
    }
}

fn kilobytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

#[cfg(test)]
impl ChatTab {
    /// Images waiting in the composer.
    pub fn pending_images(&self) -> Vec<ContentBlock> {
        self.images
            .pending
            .iter()
            .map(|i| i.block.clone())
            .collect()
    }

    /// Thumbnails of stored images fetched so far.
    pub fn ready_thumbs(&self) -> usize {
        self.images
            .thumbs
            .values()
            .filter(|t| matches!(t, Thumb::Ready(_)))
            .count()
    }

    /// Whether the chat knows its session's provider: the session's info
    /// and the providers are both in. A dropped or pasted image is checked
    /// against it.
    pub fn knows_provider(&self) -> bool {
        self.provider().is_some()
    }

    /// The error or notice the chat shows.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Images in the composer without reading them (screenshots).
    pub fn set_preview_images(&mut self, images: Vec<(&str, ContentBlock, &str)>) {
        for (name, block, detail) in images {
            self.images
                .push(name.to_owned().into(), block, Some(detail.to_owned()));
        }
    }
}

impl ChatTab {
    /// Whether the session's provider takes images in prompts.
    pub(super) fn takes_images(&self) -> bool {
        self.provider()
            .and_then(|p| p.capabilities)
            .is_some_and(|c| c.images)
    }

    fn refuse_images(&mut self, cx: &mut Context<Self>) -> bool {
        if self.takes_images() {
            return false;
        }
        let name = self.provider_label();
        self.error = Some(format!("{name} doesn't take images"));
        cx.notify();
        true
    }

    /// A file drag from the OS moved in the window: note whether it is over
    /// the tab.
    pub(super) fn drag_files(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        cx: &mut Context<Self>,
    ) {
        let over = event.bounds.contains(&event.event.position);
        let paths = over.then(|| event.drag(cx).paths().to_vec());
        if paths != self.images.drop_over {
            self.images.drop_over = paths;
            cx.notify();
        }
    }

    /// The drag left the window.
    pub(super) fn drag_files_gone(&mut self, cx: &mut Context<Self>) {
        if self.images.drop_over.take().is_some() {
            cx.notify();
        }
    }

    /// Takes the drop of files the tab noted in [`Self::drag_files`]. Not
    /// GPUI's `on_drop`: that needs the target hovered, and a file drag from
    /// the OS doesn't count as mouse input, so after typing in the composer
    /// the drop would be lost.
    pub(super) fn render_drop_listener(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || !cx.has_active_drag() {
                        return;
                    }
                    let Some(this) = this.upgrade() else {
                        return;
                    };
                    let paths = this.update(cx, |this, _| this.images.drop_over.take());
                    if let Some(paths) = paths {
                        cx.stop_active_drag(window);
                        this.update(cx, |this, cx| this.drop_paths(&paths, window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// Whether files are being dragged over the tab.
    pub(super) fn dropping_files(&self) -> bool {
        self.images.drop_over.is_some()
    }

    /// Files dropped on the tab: images are attached, other files
    /// mentioned.
    pub(super) fn drop_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (images, files): (Vec<_>, Vec<_>) = paths.iter().partition(|p| is_image_path(p));
        for path in files {
            if path.is_file() {
                self.mention_path(path, window, cx);
            }
        }
        if images.is_empty() || self.refuse_images(cx) {
            return;
        }
        for path in images {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "image".into());
            let path = path.clone();
            self.add_image(
                name,
                move || std::fs::read(&path).map_err(|e| e.to_string()),
                cx,
            );
        }
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    /// An image pasted into the composer.
    pub(super) fn paste_image(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let Some(image) = item.entries().iter().find_map(|e| match e {
            coqo_ui::gpui::ClipboardEntry::Image(image) => Some(image.bytes.clone()),
            _ => None,
        }) else {
            return;
        };
        if self.refuse_images(cx) {
            return;
        }
        self.add_image("Pasted image".into(), move || Ok(image), cx);
    }

    /// Read and prepare an image off the main thread, then add it.
    fn add_image(
        &mut self,
        name: String,
        read: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.images.pending.len() + self.images.preparing >= MAX_IMAGES {
            self.error = Some(format!("At most {MAX_IMAGES} images go with one message"));
            cx.notify();
            return;
        }
        self.images.preparing += 1;
        let work = cx
            .background_executor()
            .spawn(async move { read().and_then(|bytes| prepare(&bytes)) });
        cx.spawn(async move |this, cx| {
            let prepared = work.await;
            this.update(cx, |this, cx| {
                this.images.preparing -= 1;
                match prepared {
                    Ok(p) => {
                        let detail =
                            format!("{}×{} · {}", p.width, p.height, kilobytes(p.bytes.len()));
                        let block = ContentBlock::Image {
                            mime_type: p.mime_type.into(),
                            data: STANDARD.encode(&p.bytes),
                            uri: None,
                        };
                        this.images.push(name.into(), block, Some(detail));
                    }
                    Err(why) => this.error = Some(format!("{name} wasn't attached: {why}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Drop the composer's image `id`.
    pub(super) fn remove_image(&mut self, id: u64, cx: &mut Context<Self>) {
        self.images.pending.retain(|i| i.id != id);
        cx.notify();
    }

    /// The composer's images, to send; the composer keeps none.
    pub(super) fn take_images(&mut self) -> Vec<PendingImage> {
        std::mem::take(&mut self.images.pending)
    }

    /// Put `images` back in the composer (a send that failed).
    pub(super) fn give_back_images(&mut self, images: Vec<PendingImage>) {
        if self.images.pending.is_empty() {
            self.images.pending = images;
        }
    }

    /// The composer shows the images of a recalled prompt.
    pub(super) fn recall_images(&mut self, content: &[ContentBlock]) {
        self.images.pending.clear();
        for block in content {
            if matches!(block, ContentBlock::Image { .. }) {
                self.images.push("Image".into(), block.clone(), None);
            }
        }
    }

    /// Fetch the thumbnails of stored images the transcript or the
    /// composer shows that aren't fetched yet.
    pub(super) fn fetch_thumbs(&mut self, cx: &mut Context<Self>) {
        let transcript = self.transcript.entries.iter().filter_map(|e| match e {
            super::Entry::User { content } => Some(content.as_slice()),
            _ => None,
        });
        // The composer's own images carry their thumbnail; a recalled one
        // is fetched.
        let pending = self
            .images
            .pending
            .iter()
            .filter(|i| i.thumb.is_none())
            .map(|i| std::slice::from_ref(&i.block));
        let mut wanted = Vec::new();
        for block in transcript.chain(pending).flatten() {
            let Some(key) = thumb_key(block) else {
                continue;
            };
            if self.images.thumbs.contains_key(&key) {
                continue;
            }
            match Shown::of(block) {
                Some(shown) => {
                    self.images.thumbs.insert(key, Thumb::Ready(shown));
                }
                None => wanted.push(key),
            }
        }
        let Some(daemon) = Self::daemon(cx).filter(|_| !wanted.is_empty()) else {
            return;
        };
        for hash in wanted {
            self.images.thumbs.insert(hash.clone(), Thumb::Loading);
            let request = daemon
                .read(cx)
                .request::<ImageData>(ImageParams { hash: hash.clone() });
            cx.spawn(async move |this, cx| {
                let thumb = match request.await {
                    Ok(r) => STANDARD.decode(r.data).ok().map_or(Thumb::Failed, |bytes| {
                        Thumb::Ready(Shown::new(&r.mime_type, bytes))
                    }),
                    Err(_) => Thumb::Failed,
                };
                this.update(cx, |this, cx| {
                    this.images.thumbs.insert(hash, thumb);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// The composer's image chips, above the prompt field.
    pub(super) fn render_image_chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.images.pending.is_empty() && self.images.preparing == 0 {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let chips = self.images.pending.iter().map(|image| {
            let id = image.id;
            let tip = match &image.detail {
                Some(detail) => format!("{} · {detail}", image.name),
                None => image.name.to_string(),
            };
            let thumb = image
                .thumb
                .clone()
                .or_else(|| self.images.thumb(&image.block));
            div()
                .id(("chat-image", id))
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .pl(px(3.))
                .pr(px(4.))
                .py(px(3.))
                .rounded(px(10.))
                .bg(p.raised_top.hsla())
                .text_size(px(11.5))
                .text_color(p.text_muted.hsla())
                .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                .child(
                    div()
                        .size(px(18.))
                        .flex_none()
                        .rounded(px(6.))
                        .overflow_hidden()
                        .bg(p.surface_strong.hsla())
                        .when_some(thumb, |d, thumb| {
                            d.child(img(thumb.image).size_full().object_fit(ObjectFit::Cover))
                        }),
                )
                .child(div().max_w(px(140.)).truncate().child(image.name.clone()))
                .child(
                    div()
                        .id(("chat-image-remove", id))
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(16.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.surface_strong.hsla()))
                        .tooltip(|_, cx| tooltip("Remove", cx))
                        .child(icon(Icon::X, px(10.), p.text_subtle.hsla()))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_image(id, cx))),
                )
        });
        let preparing = (self.images.preparing > 0).then(|| {
            div()
                .id("chat-image-preparing")
                .test_support()
                .px(px(9.))
                .py(px(3.))
                .rounded(px(10.))
                .bg(p.raised_top.hsla())
                .text_size(px(11.5))
                .text_color(p.text_subtle.hsla())
                .child("Attaching…")
        });
        Some(
            div()
                .id("chat-images")
                .test_support()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .text_size(m.text_sm)
                .children(chips)
                .children(preparing)
                .into_any_element(),
        )
    }

    /// The thumbnails of a sent prompt's images, in its bubble.
    pub(super) fn render_sent_images(
        &self,
        ix: usize,
        content: &[ContentBlock],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let images: Vec<&ContentBlock> = content
            .iter()
            .filter(|b| matches!(b, ContentBlock::Image { .. }))
            .collect();
        if images.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let p = t.palette.clone();
        let thumbs = images.into_iter().enumerate().map(|(n, block)| {
            let thumb = self.images.thumb(block);
            let frame = div()
                .id(("chat-sent-image", ix * 1000 + n))
                .test_support()
                .h(px(96.))
                .rounded(px(10.))
                .overflow_hidden();
            match thumb {
                // As wide as its shape asks, up to 240 px.
                Some(thumb) => frame
                    .w(px((96. * thumb.ratio).clamp(48., 240.)))
                    .child(img(thumb.image).size_full().object_fit(ObjectFit::Cover)),
                // Loading, or gone: a placeholder of the same height.
                None => frame
                    .w(px(96.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.sage.alpha(0.22))
                    .child(icon(Icon::Image, px(18.), p.text_subtle.hsla())),
            }
        });
        Some(
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(6.))
                .children(thumbs)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let image = RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, ((x * y) % 256) as u8])
        });
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_small_image_is_sent_as_it_is() {
        let bytes = encoded(40, 30, ImageFormat::Png);
        let p = prepare(&bytes).unwrap();
        assert_eq!((p.mime_type, p.width, p.height), ("image/png", 40, 30));
        assert_eq!(p.bytes, bytes);
    }

    #[test]
    fn a_large_image_is_downscaled_keeping_its_shape() {
        let p = prepare(&encoded(3136, 1000, ImageFormat::Png)).unwrap();
        assert_eq!((p.width, p.height), (MAX_EDGE, 500));
        assert!(p.bytes.len() <= MAX_BYTES);
        let jpeg = prepare(&encoded(2000, 4000, ImageFormat::Jpeg)).unwrap();
        assert_eq!(jpeg.mime_type, "image/jpeg");
        assert_eq!((jpeg.width, jpeg.height), (784, MAX_EDGE));
    }

    #[test]
    fn other_files_are_refused() {
        assert!(prepare(b"just text").is_err());
        let err = prepare(b"BM\0\0\0\0\0\0\0\0\0\0\0\0").unwrap_err();
        assert!(err.contains("PNG, JPEG, GIF or WebP"), "{err}");
    }

    #[test]
    fn image_paths_are_known_by_extension() {
        assert!(is_image_path(Path::new("/tmp/Shot.PNG")));
        assert!(is_image_path(Path::new("a.jpeg")));
        assert!(!is_image_path(Path::new("src/main.rs")));
        assert!(!is_image_path(Path::new("logo.svg")));
    }
}
