//! Downloaded pictures (avatars, photos, stickers), decoded by the app instead of by GPUI so their
//! memory can be given back.
//!
//! Drawing `img(Arc<gpui::Image>)` makes GPUI decode the picture at full size into an app-wide
//! asset map and copy it into the window's GPU texture atlas, and nothing ever evicts either copy:
//! every photo, sticker and avatar seen since launch stayed in memory (500+ MB after browsing a few
//! chats with photos). Here instead:
//! - pictures are decoded off the UI thread and scaled down to the size the UI draws them at;
//! - [`PictureStore`] keeps them under a memory budget, dropping the ones not drawn recently (least
//!   recently drawn first) and freeing their GPU textures;
//! - a dropped picture is decoded again from the disk cache when it's drawn again, and keeps its
//!   size meanwhile so the chat layout doesn't jump.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{RenderImage, Window};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, Frame, Frames, ImageFormat, RgbaImage};

use crate::image_file;

/// A decoded picture, ready for `img(ImageSource::Render(..))`.
pub type Picture = Arc<RenderImage>;

/// Longest side, in pixels, pictures are decoded at: chat photos are drawn at most 280x360 logical
/// pixels, stickers 148 and avatars under 100, so this covers 2x display scaling.
pub const MAX_SIDE: u32 = 720;
/// Longest side for the photo viewer, which fills the window.
pub const VIEWER_MAX_SIDE: u32 = 2560;
/// A chat's wallpaper, drawn behind the messages.
pub const WALLPAPER_MAX_SIDE: u32 = 1920;
/// Decoded pictures not drawn in the last [`RECENTLY_DRAWN`] are dropped once all decoded pictures
/// together pass this. Each also has a GPU copy of the same size while it's kept.
pub const BUDGET_BYTES: usize = 32 * 1024 * 1024;
/// Pictures drawn this recently are kept even over budget: they're on screen, or were a moment ago.
const RECENTLY_DRAWN: Duration = Duration::from_secs(3);

/// Limits for animated GIF / WebP pictures (stickers, GIF messages).
#[derive(Debug, Clone, Copy)]
struct AnimationLimits {
    /// Frames are scaled to fit this.
    max_side: u32,
    /// An animation that would need more than this keeps only its first frame.
    max_bytes: usize,
    max_frames: usize,
}

const ANIMATION_LIMITS: AnimationLimits = AnimationLimits {
    max_side: 360,
    max_bytes: 24 * 1024 * 1024,
    max_frames: 400,
};

/// A decoded picture and what the store needs to know about it.
#[derive(Clone)]
pub struct Decoded {
    pub picture: Picture,
    /// Width and height of the source picture, before scaling down.
    pub source_size: (u32, u32),
    /// Bytes of decoded pixels, all frames together.
    pub bytes: usize,
    /// The longest side it was decoded for.
    pub max_side: u32,
    /// Whether the source was bigger than `max_side` and was scaled down.
    pub scaled: bool,
}

impl std::fmt::Debug for Decoded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoded")
            .field("source_size", &self.source_size)
            .field("bytes", &self.bytes)
            .field("max_side", &self.max_side)
            .field("scaled", &self.scaled)
            .finish()
    }
}

/// Decodes picture bytes (PNG, JPEG, GIF, WebP, JPEG XL), scaled to fit `max_side`. Animated GIF and
/// WebP keep their frames within [`ANIMATION_LIMITS`]. Slow for big photos: call it off the UI thread.
pub fn decode(bytes: &[u8], max_side: u32) -> Option<Decoded> {
    decode_with(bytes, max_side, ANIMATION_LIMITS)
}

fn decode_with(bytes: &[u8], max_side: u32, limits: AnimationLimits) -> Option<Decoded> {
    let animated = match image_file::format(bytes) {
        Some(ImageFormat::Gif) => GifDecoder::new(Cursor::new(bytes)).ok().and_then(|mut d| {
            image_file::set_limits(&mut d)?;
            decode_animation(d.into_frames(), max_side, limits)
        }),
        Some(ImageFormat::WebP) => WebPDecoder::new(Cursor::new(bytes))
            .ok()
            .filter(|d| d.has_animation())
            .and_then(|mut d| {
                image_file::set_limits(&mut d)?;
                decode_animation(d.into_frames(), max_side, limits)
            }),
        _ => None,
    };
    animated.or_else(|| decode_still(bytes, max_side))
}

fn decode_still(bytes: &[u8], max_side: u32) -> Option<Decoded> {
    let mut image = image_file::decode(bytes)?;
    let source_size = (image.width(), image.height());
    let scaled = source_size.0.max(source_size.1) > max_side;
    if scaled {
        // Box-filtered integer downscale: fast, and sharp enough for large reductions.
        image = image.thumbnail(max_side, max_side);
    }
    let buffer = to_bgra(image.into_rgba8());
    Some(finish(vec![Frame::new(buffer)], source_size, max_side, scaled))
}

/// Scales `(src_w, src_h)` to fit completely inside `(max_w, max_h)` without cropping or
/// stretching, preserving the exact aspect ratio.
pub fn fit_in_box(src_w: u32, src_h: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    let max_w = max_w.max(1.0);
    let max_h = max_h.max(1.0);
    if src_w == 0 || src_h == 0 {
        return (max_w, max_h);
    }
    let sw = src_w as f32;
    let sh = src_h as f32;
    let scale = (max_w / sw).min(max_h / sh);
    ((sw * scale).max(1.0), (sh * scale).max(1.0))
}

/// The frames of an animation, scaled down; `None` for a single frame (decode it as a still), a
/// broken file, or an animation too big for `limits` (its first frame is shown still instead).
fn decode_animation(frames: Frames<'_>, max_side: u32, limits: AnimationLimits) -> Option<Decoded> {
    let side = max_side.min(limits.max_side);
    let mut out: Vec<Frame> = Vec::new();
    let mut total = 0usize;
    let mut source_size = (0, 0);
    let mut scaled = false;
    for frame in frames {
        let frame = frame.ok()?;
        if out.len() >= limits.max_frames {
            return None;
        }
        let (left, top, delay) = (frame.left(), frame.top(), frame.delay());
        let buffer = frame.into_buffer();
        if out.is_empty() {
            source_size = buffer.dimensions();
        }
        let (w, h) = buffer.dimensions();
        let buffer = if w.max(h) > side {
            scaled = true;
            let (tw, th) = fit(w, h, side);
            image::imageops::thumbnail(&buffer, tw, th)
        } else {
            buffer
        };
        total += buffer.as_raw().len();
        if total > limits.max_bytes {
            return None;
        }
        out.push(Frame::from_parts(to_bgra(buffer), left, top, delay));
    }
    // Recorded as decoded for `max_side` (not the smaller animation side), so asking again for the
    // same size doesn't fetch it again.
    (out.len() > 1).then(|| finish(out, source_size, max_side, scaled))
}

/// `max_side` is the size the caller asked for.
fn finish(frames: Vec<Frame>, source_size: (u32, u32), max_side: u32, scaled: bool) -> Decoded {
    let bytes = frames.iter().map(|f| f.buffer().as_raw().len()).sum();
    Decoded {
        picture: Arc::new(RenderImage::new(frames)),
        source_size,
        bytes,
        max_side,
        scaled,
    }
}

/// `w x h` scaled to fit a `side x side` box, keeping the aspect ratio.
fn fit(w: u32, h: u32, side: u32) -> (u32, u32) {
    if w >= h {
        (side, ((h as u64 * side as u64) / w.max(1) as u64).max(1) as u32)
    } else {
        (((w as u64 * side as u64) / h.max(1) as u64).max(1) as u32, side)
    }
}

/// GPUI uploads `RenderImage` pixels as BGRA.
fn to_bgra(mut buffer: RgbaImage) -> RgbaImage {
    for px in buffer.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    buffer
}

/// How many seconds to wait before a picture that couldn't be loaded is tried again: about a minute
/// in all. A photo that was just sent can't be had until Zalo has processed it.
const RETRY_DELAYS: [u32; 5] = [2, 4, 8, 15, 30];
const SECOND: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 1000 });

/// A picture that couldn't be loaded so far.
#[derive(Debug, Default)]
pub struct Failure {
    tries: usize,
    max_side: u32,
    /// When it's worth another try. Nothing once it was tried often enough.
    retry_at: Option<Instant>,
}

impl Failure {
    /// It failed again, at `now`. Returns how long to wait before the next try, if there is one.
    pub fn count(&mut self, max_side: u32, now: Instant) -> Option<Duration> {
        let delay = RETRY_DELAYS.get(self.tries).map(|&seconds| seconds * SECOND);
        self.tries += 1;
        self.max_side = max_side;
        self.retry_at = delay.map(|delay| now + delay);
        delay
    }

    pub fn will_retry(&self) -> bool {
        self.retry_at.is_some()
    }

    fn is_due(&self) -> bool {
        self.retry_at.is_some_and(|at| at <= Instant::now())
    }
}

/// Why there's no picture to draw (yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Loading,
    Failed,
    /// Data saver leaves it to the user to load it.
    HeldBack,
}

struct Entry {
    decoded: Decoded,
    last_drawn: Cell<Instant>,
}

/// A picture dropped to save memory, remembered so it can come back the same size.
#[derive(Debug, Clone, Copy)]
struct Dropped {
    source_size: (u32, u32),
    max_side: u32,
}

/// The app's decoded pictures by URL, kept under [`BUDGET_BYTES`].
#[derive(Default)]
pub struct PictureStore {
    entries: HashMap<String, Entry>,
    bytes: usize,
    dropped: HashMap<String, Dropped>,
    /// Pictures asked for while drawing, and how big; fetched after the frame.
    wanted: RefCell<HashMap<String, u32>>,
    /// Dropped pictures whose GPU textures haven't been freed yet (that needs the window).
    to_release: Vec<Picture>,
}

impl PictureStore {
    /// The picture for `url`, if it's loaded. Marks it as drawn; a dropped picture is queued to be
    /// fetched again (see [`Self::take_wanted`]).
    pub fn get(&self, url: &str) -> Option<Picture> {
        if let Some(entry) = self.entries.get(url) {
            entry.last_drawn.set(Instant::now());
            return Some(entry.decoded.picture.clone());
        }
        if let Some(dropped) = self.dropped.get(url) {
            self.want(url, dropped.max_side);
        }
        None
    }

    /// Asks for a picture that isn't loaded.
    pub fn want(&self, url: &str, max_side: u32) {
        self.wanted.borrow_mut().entry(url.to_string()).or_insert(max_side);
    }

    /// Asks for a picture that couldn't be loaded before, if it's time for another try.
    pub fn want_again(&self, url: &str, failure: &Failure) {
        if failure.is_due() {
            self.want(url, failure.max_side);
        }
    }

    /// Whether `url` was downloaded, even if it's been dropped from memory since.
    pub fn known(&self, url: &str) -> bool {
        self.entries.contains_key(url) || self.dropped.contains_key(url)
    }

    /// Width and height of the source picture, also for a dropped one.
    pub fn source_size(&self, url: &str) -> Option<(u32, u32)> {
        self.entries
            .get(url)
            .map(|e| e.decoded.source_size)
            .or_else(|| self.dropped.get(url).map(|d| d.source_size))
    }

    /// Whether `url` has to be fetched to draw it at `max_side`: it isn't loaded, or it was loaded
    /// smaller (the photo viewer wants a bigger copy of a chat thumbnail).
    pub fn needs_fetch(&self, url: &str, max_side: u32) -> bool {
        match self.entries.get(url) {
            Some(e) => e.decoded.scaled && e.decoded.max_side < max_side,
            None => true,
        }
    }


    pub fn insert(&mut self, url: String, decoded: Decoded) {
        self.dropped.remove(&url);
        self.wanted.borrow_mut().remove(&url);
        self.bytes += decoded.bytes;
        let entry = Entry {
            decoded,
            last_drawn: Cell::new(Instant::now()),
        };
        if let Some(old) = self.entries.insert(url, entry) {
            self.bytes -= old.decoded.bytes;
            self.to_release.push(old.decoded.picture);
        }
    }

    /// Pictures asked for since the last call, and how big.
    pub fn take_wanted(&self) -> Vec<(String, u32)> {
        self.wanted.borrow_mut().drain().collect()
    }

    /// Drops the least recently drawn pictures until the store is within [`BUDGET_BYTES`].
    pub fn enforce_budget(&mut self) {
        self.enforce_budget_at(Instant::now(), BUDGET_BYTES);
    }

    fn enforce_budget_at(&mut self, now: Instant, budget: usize) {
        if self.bytes <= budget {
            return;
        }
        let mut idle: Vec<(Instant, String)> = self
            .entries
            .iter()
            .map(|(url, e)| (e.last_drawn.get(), url))
            .filter(|(drawn, _)| now.saturating_duration_since(*drawn) >= RECENTLY_DRAWN)
            .map(|(drawn, url)| (drawn, url.clone()))
            .collect();
        idle.sort_by_key(|(drawn, _)| *drawn);
        for (_, url) in idle {
            if self.bytes <= budget {
                break;
            }
            self.drop_picture(&url);
        }
    }

    /// Keeps only the pictures `keep` says yes to (e.g. small avatars while hidden to the tray).
    pub fn retain(&mut self, keep: impl Fn(&Decoded) -> bool) {
        let gone: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| !keep(&e.decoded))
            .map(|(url, _)| url.clone())
            .collect();
        for url in gone {
            self.drop_picture(&url);
        }
        self.entries.shrink_to_fit();
    }

    /// Drops every picture (Clear media cache). Those on screen are fetched again.
    pub fn clear(&mut self) {
        self.retain(|_| false);
    }

    fn drop_picture(&mut self, url: &str) {
        if let Some(entry) = self.entries.remove(url) {
            self.bytes -= entry.decoded.bytes;
            self.dropped.insert(
                url.to_string(),
                Dropped {
                    source_size: entry.decoded.source_size,
                    max_side: entry.decoded.max_side,
                },
            );
            self.to_release.push(entry.decoded.picture);
        }
    }

    /// Frees the GPU textures of dropped pictures. Call with the window that drew them.
    pub fn release_textures(&mut self, window: &mut Window) {
        for picture in self.to_release.drain(..) {
            let _ = window.drop_image(picture);
        }
    }

    /// Forgets pending texture releases: the window is closing and its textures go with it.
    pub fn forget_textures(&mut self) {
        self.to_release.clear();
        self.to_release.shrink_to_fit();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Bytes of decoded pixels held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, DynamicImage, Rgba};

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut img = RgbaImage::new(w, h);
        for px in img.pixels_mut() {
            *px = Rgba([10, 20, 30, 255]);
        }
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn gif(frames: u32, side: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut out);
            let frames = (0..frames).map(|i| {
                let shade = (i * 40 % 256) as u8;
                let buf = RgbaImage::from_pixel(side, side, Rgba([shade, 0, 0, 255]));
                Frame::from_parts(buf, 0, 0, Delay::from_numer_denom_ms(100, 1))
            });
            enc.encode_frames(frames).unwrap();
        }
        out
    }

    fn decoded(bytes: usize) -> Decoded {
        Decoded {
            picture: Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(1, 1))])),
            source_size: (640, 480),
            bytes,
            max_side: MAX_SIDE,
            scaled: false,
        }
    }

    #[test]
    fn big_pictures_are_scaled_down_keeping_their_shape() {
        let d = decode(&png(1440, 720), 720).unwrap();
        assert_eq!(d.source_size, (1440, 720));
        assert!(d.scaled);
        assert_eq!(d.bytes, 720 * 360 * 4);
        assert_eq!(d.max_side, 720);
    }

    #[test]
    fn small_pictures_keep_their_size_and_are_bgra() {
        let d = decode(&png(100, 50), 720).unwrap();
        assert!(!d.scaled);
        assert_eq!(d.bytes, 100 * 50 * 4);
        let frame = d.picture.as_bytes(0).unwrap();
        assert_eq!(&frame[..4], &[30, 20, 10, 255]);
    }

    #[test]
    fn not_a_picture_decodes_to_nothing() {
        assert!(decode(b"<html>nope</html>", 720).is_none());
        // Nor does an animation that says it's bigger than any screen.
        let mut enormous = gif(2, 16);
        enormous[6..10].fill(0xFF);
        assert!(decode(&enormous, 720).is_none());
    }

    #[test]
    fn photos_in_jpeg_xl_are_shown() {
        let photo = decode(&image_file::samples::jpeg_as_jpeg_xl(), 720).unwrap();
        assert_eq!(photo.source_size, (16, 8));
        let preview = decode(&image_file::samples::sideways_jpeg_xl(), 8).unwrap();
        assert_eq!((preview.source_size, preview.bytes), ((8, 16), 4 * 8 * 4));
    }

    #[test]
    fn animations_keep_their_frames_within_limits() {
        let limits = AnimationLimits { max_side: 360, max_bytes: 1 << 20, max_frames: 100 };
        let d = decode_with(&gif(3, 16), 720, limits).unwrap();
        assert_eq!(d.picture.frame_count(), 3);
        assert_eq!(d.bytes, 3 * 16 * 16 * 4);

        // Frames are scaled to the animation side, but it counts as decoded for what was asked.
        let limits = AnimationLimits { max_side: 8, max_bytes: 1 << 20, max_frames: 100 };
        let d = decode_with(&gif(3, 16), 720, limits).unwrap();
        assert!(d.scaled);
        assert_eq!(d.bytes, 3 * 8 * 8 * 4);
        let mut store = PictureStore::default();
        store.insert("sticker".into(), d);
        assert!(!store.needs_fetch("sticker", 720));
    }

    #[test]
    fn animations_too_big_show_their_first_frame_still() {
        let limits = AnimationLimits { max_side: 360, max_bytes: 2 * 16 * 16 * 4, max_frames: 100 };
        let d = decode_with(&gif(3, 16), 720, limits).unwrap();
        assert_eq!(d.picture.frame_count(), 1);
        let limits = AnimationLimits { max_side: 360, max_bytes: 1 << 20, max_frames: 2 };
        assert_eq!(decode_with(&gif(3, 16), 720, limits).unwrap().picture.frame_count(), 1);
    }

    #[test]
    fn over_budget_drops_least_recently_drawn_but_not_what_is_on_screen() {
        let mut store = PictureStore::default();
        store.insert("a".into(), decoded(400));
        store.insert("b".into(), decoded(400));
        store.insert("c".into(), decoded(400));
        // "a" drawn last, "b" before it, "c" never since insertion.
        let t0 = Instant::now();
        store.entries["c"].last_drawn.set(t0);
        store.entries["b"].last_drawn.set(t0 + Duration::from_secs(1));
        store.entries["a"].last_drawn.set(t0 + Duration::from_secs(2));

        // Everything was drawn within RECENTLY_DRAWN: nothing goes, even over budget.
        store.enforce_budget_at(t0 + Duration::from_secs(2), 500);
        assert_eq!(store.len(), 3);

        store.enforce_budget_at(t0 + Duration::from_secs(60), 900);
        assert_eq!(store.len(), 2);
        assert!(store.get("c").is_none());
        assert!(store.known("c"));
        assert_eq!(store.source_size("c"), Some((640, 480)));
        assert_eq!(store.bytes(), 800);
        assert_eq!(store.to_release.len(), 1);
    }

    #[test]
    fn a_dropped_picture_is_wanted_again_when_drawn_and_comes_back() {
        let mut store = PictureStore::default();
        store.insert("a".into(), decoded(100));
        store.clear();
        assert!(store.known("a"));
        assert!(store.needs_fetch("a", MAX_SIDE));

        assert!(store.get("a").is_none());
        assert_eq!(store.take_wanted(), vec![("a".to_string(), MAX_SIDE)]);
        assert!(store.take_wanted().is_empty());

        store.insert("a".into(), decoded(100));
        assert!(store.get("a").is_some());
        assert!(store.take_wanted().is_empty());
        assert!(!store.needs_fetch("a", MAX_SIDE));
    }

    #[test]
    fn unknown_pictures_are_not_wanted() {
        let store = PictureStore::default();
        assert!(store.get("never-downloaded").is_none());
        assert!(store.take_wanted().is_empty());
        assert!(!store.known("never-downloaded"));
    }

    #[test]
    fn a_scaled_thumbnail_is_fetched_again_for_the_viewer() {
        let mut store = PictureStore::default();
        let mut thumb = decoded(100);
        thumb.scaled = true;
        store.insert("a".into(), thumb);
        assert!(!store.needs_fetch("a", MAX_SIDE));
        assert!(store.needs_fetch("a", VIEWER_MAX_SIDE));

        // Replacing it frees the old copy's texture.
        let mut big = decoded(1000);
        big.max_side = VIEWER_MAX_SIDE;
        store.insert("a".into(), big);
        assert_eq!(store.bytes(), 1000);
        assert_eq!(store.to_release.len(), 1);
        assert!(!store.needs_fetch("a", VIEWER_MAX_SIDE));
    }

    #[test]
    fn fit_in_box_preserves_aspect_without_overflow_for_16_9_and_9_16() {
        // 16:9 photo in a wide 1120x500 lightbox stage: constrained by height (500px), not width.
        let (w, h) = fit_in_box(1920, 1080, 1120.0, 500.0);
        assert!(w <= 1120.01 && h <= 500.01);
        assert!((h - 500.0).abs() < 0.5);
        assert!(((w / h) - (16.0 / 9.0)).abs() < 0.01);

        // 9:16 portrait photo in a wide 1120x500 stage: height = 500, width ≈ 281.25 (never cropped).
        let (pw, ph) = fit_in_box(1080, 1920, 1120.0, 500.0);
        assert!(pw <= 1120.01 && ph <= 500.01);
        assert!((ph - 500.0).abs() < 0.5);
        assert!(((pw / ph) - (9.0 / 16.0)).abs() < 0.01);

        // 16:9 photo in a narrow 380x600 stage: constrained by width (380px).
        let (nw, nh) = fit_in_box(1920, 1080, 380.0, 600.0);
        assert!((nw - 380.0).abs() < 0.5);
        assert!(nh <= 600.01);
        assert!(((nw / nh) - (16.0 / 9.0)).abs() < 0.01);
    }
}
