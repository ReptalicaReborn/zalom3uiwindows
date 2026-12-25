//! Picture files as Zalo delivers them. A photo sent from its PC or web app may come as JPEG XL,
//! which few other programs can open.

use std::io::Cursor;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use jxl_oxide::integration::JxlDecoder;
use jxl_oxide::{AllocTracker, JpegReconstructionStatus, JxlImage};

/// The most a decoded picture may take. A few bytes can claim to be a picture of any size, and
/// asking for more memory than there is ends the app.
const MAX_DECODED_BYTES: u64 = 512 * 1024 * 1024;
/// The most the JPEG XL decoder may use: it takes about 26 bytes a pixel.
const MAX_JPEG_XL_BYTES: u64 = 1536 * 1024 * 1024;

fn is_jpeg_xl(bytes: &[u8]) -> bool {
    const CODESTREAM: &[u8] = &[0xFF, 0x0A];
    const CONTAINER: &[u8] = b"\0\0\0\x0CJXL \r\n\x87\n";
    bytes.starts_with(CODESTREAM) || bytes.starts_with(CONTAINER)
}

/// The format of a picture that isn't JPEG XL.
pub fn format(bytes: &[u8]) -> Option<ImageFormat> {
    image::guess_format(bytes).ok()
}

/// Decodes a picture, the right way up. Slow for a big photo: call it off the UI thread.
pub fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    if !is_jpeg_xl(bytes) {
        return decode_as(bytes, format(bytes)?);
    }
    // Going through the JPEG takes a quarter of the time and memory.
    match original_jpeg(bytes) {
        Some(jpeg) => decode_as(&jpeg, ImageFormat::Jpeg),
        None => decode_jpeg_xl(bytes),
    }
}

fn decode_as(bytes: &[u8], format: ImageFormat) -> Option<DynamicImage> {
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().ok()?;
    set_limits(&mut decoder)?;
    // Phones store a portrait photo sideways, with a note on how to turn it.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(image)
}

fn decode_jpeg_xl(bytes: &[u8]) -> Option<DynamicImage> {
    // It uses every processor core as it is, and several big photos at once would use up the memory.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut decoder = JxlDecoder::new(Cursor::new(bytes)).ok()?;
    limit_memory(&mut decoder, MAX_JPEG_XL_BYTES)?;
    // This decoder turns it the right way up itself, though it still says how to turn it.
    DynamicImage::from_decoder(decoder).ok()
}

/// How wide and high the photo in a file is once it's the right way up.
pub fn shown_size(file: &Path) -> Option<(u32, u32)> {
    let mut decoder = ImageReader::open(file).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    let is_sideways = matches!(
        decoder.orientation(),
        Ok(Orientation::Rotate90 | Orientation::Rotate90FlipH | Orientation::Rotate270 | Orientation::Rotate270FlipH)
    );
    Some(if is_sideways { (height, width) } else { (width, height) })
}

/// Has the decoder keep to a sane amount of memory. Nothing if the picture is too big for that.
pub fn set_limits(decoder: &mut impl ImageDecoder) -> Option<()> {
    limit_memory(decoder, MAX_DECODED_BYTES)
}

fn limit_memory(decoder: &mut impl ImageDecoder, max_alloc: u64) -> Option<()> {
    if decoder.total_bytes() > MAX_DECODED_BYTES {
        return None;
    }
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(max_alloc);
    decoder.set_limits(limits).ok()
}

/// The very JPEG that a JPEG XL file was made from, if it was made from one without loss.
fn original_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    let memory = AllocTracker::with_limit(MAX_DECODED_BYTES as usize);
    let image = JxlImage::builder().alloc_tracker(memory).read(Cursor::new(bytes)).ok()?;
    if !matches!(image.jpeg_reconstruction_status(), JpegReconstructionStatus::Available) {
        return None;
    }
    let mut jpeg = Vec::new();
    image.reconstruct_jpeg(&mut jpeg).ok()?;
    Some(jpeg)
}

/// A picture as a file to keep, and the extension that goes with it (none if it's no picture). It
/// stays as it is, except for JPEG XL, which becomes something that other programs can open.
pub fn for_keeping(bytes: Vec<u8>) -> (Vec<u8>, Option<&'static str>) {
    let file = if is_jpeg_xl(&bytes) {
        original_jpeg(&bytes).or_else(|| encode(&decode_jpeg_xl(&bytes)?)).unwrap_or(bytes)
    } else {
        bytes
    };
    let extension = if is_jpeg_xl(&file) {
        Some("jxl")
    } else {
        format(&file).and_then(|format| format.extensions_str().first().copied())
    };
    (file, extension)
}

fn encode(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    if image.color().has_alpha() {
        image.to_rgba8().write_to(&mut out, ImageFormat::Png).ok()?;
    } else {
        image.to_rgb8().write_with_encoder(JpegEncoder::new_with_quality(&mut out, 95)).ok()?;
    }
    Some(out.into_inner())
}

/// Pictures for tests, made with the reference encoder (`cjxl`).
#[cfg(test)]
pub(crate) mod samples {
    use base64::prelude::{Engine, BASE64_STANDARD};

    fn bytes(base64: &str) -> Vec<u8> {
        BASE64_STANDARD.decode(base64).unwrap()
    }

    /// 16x8, dark on the left and light on the right.
    pub fn jpeg() -> Vec<u8> {
        bytes(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAA0JCgsKCA0LCgsODg0PEyAVExISEyccHhcgLikxMC4pLSwzOko+MzZGNywtQFdBRkxOUlNS\
             Mj5aYVpQYEpRUk//wAALCAAIABABAREA/8QAFQABAQAAAAAAAAAAAAAAAAAABgf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAA/\
             AAa6v//Z",
        )
    }

    /// [`jpeg`], packed without loss.
    pub fn jpeg_as_jpeg_xl() -> Vec<u8> {
        bytes(
            "AAAADEpYTCANCocKAAAAFGZ0eXBqeGwgAAAAAGp4bCAAAAATanhscAAAAAD/CsFBUNwIAAAAOmpicmTBDSAILQMCAISAJAAAACD7/0QAAAAA\
             8D/ADwAAAAsIgOAAEEpGSUYAAQEAAAEAAQAAAwAAAQZqeGxwgAAAAeBbABAAzAMMdQx1DHX+/w4AABgACAABAAAAAACAgCWJVKhezBUA+G4J\
             vQEAhqSgoOmIMZgCGHDkIy8GbwYAR6NM3xACwwnAUacfAOMDOMoJIAbQNsBIFF4nOwnvGhBGWeRQ0hAZGatz363G+Bu/BcJh/IJQYEadZ84I\
             IKDl4IBQIHBBBJVYnJMKL2qnh53UjQQImwSiKJupiYyVk99W601n3AIJzmdBKHDgKDNnBFA3EXBAKGY3IIJKE0xMhRdxscVOMIICBKKWUfSz\
             hUTGqFhqa+iOMW6xjICwIBRkZZiZM6KvDgg4II/PFBBBBUglpsIDAAAAAAAoSQA=",
        )
    }

    /// 8x16, red above and blue below. It's stored sideways and wasn't made from a JPEG.
    pub fn sideways_jpeg_xl() -> Vec<u8> {
        bytes(
            "AAAADEpYTCANCocKAAAAFGZ0eXBqeGwgAAAAAGp4bCAAAABranhsY/8KwS2QUFwSABKIAgBQAV3lEgAAFSqjjBu8nOv58kOHxbSN6wxttW1h\
             SaLIODZJJ3BIEmu4XWoehgH0MPOI6/qLaX4YI1qFShJnyNx25QW1TsEDYAGARIDEALPuB1kAqlpgAA==",
        )
    }

    /// 4x2, red with a see-through corner.
    pub fn see_through_jpeg_xl() -> Vec<u8> {
        bytes("/woIcLCguBAICBAAaABLGIsVwgnibQX8AKKDWAYzhV6BAPEsiD8RAQ==")
    }

    /// A few bytes that say they're a PNG of 100,000 x 100,000 pixels.
    pub fn enormous_png() -> Vec<u8> {
        bytes("iVBORw0KGgoAAAANSUhEUgABhqAAAYagCAYAAACoUgvIAAAACUlEQVR4nGMAAAABAAFe/335AAAAAElFTkSuQmCC")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, Rgba};

    fn is_near(pixel: Rgba<u8>, [r, g, b]: [u8; 3]) -> bool {
        pixel.0.iter().zip([r, g, b, 255]).all(|(a, b)| a.abs_diff(b) <= 12)
    }

    #[test]
    fn jpeg_xl_photos_are_shown_the_right_way_up() {
        let photo = decode(&samples::jpeg_as_jpeg_xl()).unwrap();
        assert_eq!(photo.dimensions(), (16, 8));
        assert_eq!(photo, decode(&samples::jpeg()).unwrap());

        let sideways = decode(&samples::sideways_jpeg_xl()).unwrap();
        assert_eq!(sideways.dimensions(), (8, 16));
        let (top, bottom) = (sideways.get_pixel(4, 2), sideways.get_pixel(4, 13));
        assert!(is_near(top, [200, 40, 30]) && is_near(bottom, [20, 60, 200]), "{top:?} {bottom:?}");
    }

    #[test]
    fn the_size_of_a_photo_is_as_it_is_shown() {
        // What cameras and photo editors put in front of the picture.
        let with_segment = |jpeg: &[u8], marker: u8, content: &[u8]| {
            let length = u16::try_from(content.len() + 2).unwrap().to_be_bytes();
            [&jpeg[..2], &[0xFF, marker], &length, content, &jpeg[2..]].concat()
        };
        let turned = |orientation: u8| {
            let entry = [&b"\x01\x12\0\x03\0\0\0\x01\0"[..], &[orientation], b"\0\0"].concat();
            let exif = [&b"Exif\0\0MM\0*\0\0\0\x08\0\x01"[..], &entry, b"\0\0\0\0"].concat();
            with_segment(&samples::jpeg(), 0xE1, &exif)
        };
        let size = |photo: Vec<u8>| {
            let id = std::thread::current().id();
            let file = std::env::temp_dir().join(format!("zalo-shown-size-{}-{id:?}", std::process::id()));
            std::fs::write(&file, &photo).unwrap();
            let size = shown_size(&file);
            std::fs::remove_file(&file).unwrap();
            size
        };

        assert_eq!(size(samples::jpeg()), Some((16, 8)));
        for (orientation, expected) in [(1, (16, 8)), (3, (16, 8)), (5, (8, 16)), (6, (8, 16)), (8, (8, 16))] {
            assert_eq!(size(turned(orientation)), Some(expected), "{orientation}");
            assert_eq!(decode(&turned(orientation)).unwrap().dimensions(), expected, "{orientation}");
        }
        let edited = (0..3).fold(turned(6), |photo, _| with_segment(&photo, 0xED, &[0; 60_000]));
        assert_eq!(size(edited), Some((8, 16)));
        assert_eq!(size(b"%PDF-1.7".to_vec()), None);
    }

    #[test]
    fn a_kept_photo_opens_in_other_programs() {
        assert_eq!(for_keeping(samples::jpeg_as_jpeg_xl()), (samples::jpeg(), Some("jpg")));
        assert_eq!(for_keeping(samples::jpeg()), (samples::jpeg(), Some("jpg")));

        let (file, extension) = for_keeping(samples::sideways_jpeg_xl());
        assert_eq!((format(&file), extension), (Some(ImageFormat::Jpeg), Some("jpg")));
        assert_eq!(decode(&file).unwrap().dimensions(), (8, 16));

        let (file, extension) = for_keeping(samples::see_through_jpeg_xl());
        assert_eq!((format(&file), extension), (Some(ImageFormat::Png), Some("png")));
        assert_eq!(decode(&file).unwrap().get_pixel(0, 0).0[3], 0);

        assert_eq!(for_keeping(b"%PDF-1.7".to_vec()), (b"%PDF-1.7".to_vec(), None));
        // What claims to be JPEG XL and isn't stays what it is.
        let broken = [0xFF, 0x0A, 1, 2, 3].to_vec();
        assert_eq!(for_keeping(broken.clone()), (broken, Some("jxl")));
    }

    #[test]
    fn a_picture_that_says_it_is_enormous_is_refused() {
        assert_eq!(format(&samples::enormous_png()), Some(ImageFormat::Png));
        assert!(decode(&samples::enormous_png()).is_none());
        for cut in [3, 40, 90, 138] {
            decode(&samples::sideways_jpeg_xl()[..cut]);
            decode(&samples::jpeg_as_jpeg_xl()[..cut]);
        }
    }
}
