//! One bounded way to make a large picture small: what the page shows in a bubble or a reply, and the copy a model
//! reads. The file itself is never changed; the caller keeps its path, so the full picture is one read away.
//!
//! A picture is decoded only under [`SIDE`] and [`ALLOC`], one at a time over the whole process ([`DECODING`]), so a
//! message full of camera photos costs one raster of memory. An animated picture and one in a format this build does
//! not decode have no small copy: the caller shows the original, or the computer's own thumbnail.

use std::io::Cursor;
use std::sync::Mutex;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};

use crate::relock::Relock;
use crate::repo_images::decode_raster;

/// A picture with a longer side, or one whose raster needs more memory, is not decoded.
const SIDE: u32 = 16_384;
const ALLOC: u64 = 256 * 1024 * 1024;
/// JPEG qualities tried until the copy fits its bytes; the last one is kept whatever it weighs.
const QUALITIES: [u8; 4] = [88, 80, 70, 58];

static DECODING: Mutex<()> = Mutex::new(());

/// A complete 1×1 PNG, as the shell returns it.
#[cfg(any(test, feature = "test-support"))]
pub const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[cfg(any(test, feature = "test-support"))]
pub fn pixel_png() -> Vec<u8> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    STANDARD.decode(PIXEL_PNG).unwrap()
}

/// A permanent chat attachment must be a complete, decodable raster, even when
/// it is too small to need a thumbnail. Never persist an active document as a picture.
pub fn valid_snapshot(bytes: &[u8]) -> bool {
    let Ok(format) = image::guess_format(bytes) else {
        return false;
    };
    let complete = match format {
        ImageFormat::Png => bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82"),
        ImageFormat::Jpeg => bytes.ends_with(b"\xff\xd9"),
        ImageFormat::Gif => bytes.ends_with(b";"),
        ImageFormat::WebP => bytes.get(4..8).is_some_and(|size| {
            u32::from_le_bytes(size.try_into().unwrap()) as usize == bytes.len() - 8
        }),
        _ => false,
    };
    let _one = DECODING.relock();
    complete && decode_raster(bytes, format, SIDE, ALLOC).is_some()
}

/// The box and the bytes a copy should fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    pub side: u32,
    pub bytes: usize,
}

/// What a model reads. 2000 px is the longest side every backend takes however many pictures a turn carries (Claude
/// refuses a longer one past 20 pictures, Codex and Gemini shrink it themselves), and 1.5 MiB keeps a turn of several
/// pictures under the smallest request limit.
pub const MODEL: Fit = Fit {
    side: 2000,
    bytes: 1536 * 1024,
};
/// What a bubble or a reply shows: sharp at two device pixels in the widest chat column.
pub const SHOWN: Fit = Fit {
    side: 1600,
    bytes: 512 * 1024,
};

#[derive(Debug, PartialEq, Eq)]
pub struct Picture {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub(super) fn sideways(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// The picture's size as it is shown (its EXIF turn applied), read from its header.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let turned = decoder.orientation().is_ok_and(sideways);
    Some(if turned {
        (height, width)
    } else {
        (width, height)
    })
}

/// A PNG or WebP that moves: a copy would keep its first frame only.
fn animated(format: ImageFormat, bytes: &[u8]) -> bool {
    let mark: &[u8] = match format {
        ImageFormat::Png => b"acTL",
        ImageFormat::WebP => b"ANIM",
        _ => return false,
    };
    // Both marks come before the first frame's data.
    let head = &bytes[..bytes.len().min(64 * 1024)];
    head.windows(4).any(|chunk| chunk == mark)
}

/// A smaller copy of the picture that fits `fit`; None when it fits already, moves, does not decode under the bounds,
/// or a copy would not be smaller.
pub fn shrink(bytes: &[u8], fit: Fit) -> Option<Picture> {
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) || animated(format, bytes)
    {
        return None;
    }
    let (width, height) = dimensions(bytes)?;
    if bytes.len() <= fit.bytes && width.max(height) <= fit.side {
        return None;
    }
    let _one = DECODING.relock();
    let (decoded, orientation) = decode_raster(bytes, format, SIDE, ALLOC)?;
    // Shrunk first, so the turn copies the small picture. The box is square, so a quarter turn fits it too.
    let mut small = within(decoded, fit.side, fit.side);
    small.apply_orientation(orientation);
    encoded(small, fit.bytes).filter(|copy| copy.bytes.len() < bytes.len())
}

/// A raster drawn here as a picture of at most about `bytes`.
pub(super) fn encoded(image: DynamicImage, bytes: usize) -> Option<Picture> {
    let (width, height) = (image.width(), image.height());
    let (mime, bytes) = encode(image, bytes)?;
    Some(Picture {
        mime,
        bytes,
        width,
        height,
    })
}

/// Smaller to fit a `width`×`height` box, never larger. A camera-sized picture is first halved fast, then filtered.
pub(super) fn within(image: DynamicImage, width: u32, height: u32) -> DynamicImage {
    if image.width() <= width && image.height() <= height {
        return image;
    }
    let image = if image.width() > 4 * width || image.height() > 4 * height {
        image.thumbnail(2 * width, 2 * height)
    } else {
        image
    };
    image.resize(width, height, FilterType::Triangle)
}

/// The picture over white.
pub(super) fn opaque(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let rgba = image.into_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over =
            |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

/// A picture with no transparent pixel, whatever its color type says (a screenshot is RGBA and opaque).
fn solid(image: &DynamicImage) -> bool {
    match image {
        DynamicImage::ImageRgba8(rgba) => rgba.pixels().all(|pixel| pixel[3] == 255),
        other => !other.color().has_alpha(),
    }
}

/// JPEG at the first quality that fits. A picture with real transparency stays lossless while it fits, and lies on
/// white past that: a model or a bubble reads it the same.
fn encode(image: DynamicImage, bytes: usize) -> Option<(&'static str, Vec<u8>)> {
    if !solid(&image) {
        let mut lossless = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut lossless), ImageFormat::WebP)
            .ok()?;
        if lossless.len() <= bytes {
            return Some(("image/webp", lossless));
        }
    }
    let rgb = opaque(image);
    let mut encoded = Vec::new();
    for quality in QUALITIES {
        encoded.clear();
        JpegEncoder::new_with_quality(&mut encoded, quality)
            .encode_image(&rgb)
            .ok()?;
        if encoded.len() <= bytes {
            break;
        }
    }
    Some(("image/jpeg", encoded))
}

/// A picture PNG cannot pack: its bytes are about its pixels'.
#[cfg(any(test, feature = "test-support"))]
pub fn noisy(width: u32, height: u32, alpha: u8) -> Vec<u8> {
    let mut seed = 7u32;
    let image = image::RgbaImage::from_fn(width, height, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [r, g, b, _] = seed.to_le_bytes();
        image::Rgba([r, g, b, alpha])
    });
    let mut png = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .unwrap();
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Fit = Fit {
        side: 64,
        bytes: 8 * 1024,
    };

    #[test]
    fn permanent_rasters_must_decode_and_fit_the_pixel_limits() {
        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            for red in [0, 255] {
                let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([red, 0, 0, 255]));
                encoder.encode_frame(image::Frame::new(pixels)).unwrap();
            }
        }
        // The viewer gets the original animation, even if it asks for a thumbnail.
        assert!(shrink(&gif, Fit { side: 1, bytes: 1 }).is_none());
        for bytes in [
            gif,
            pixel_png(),
            shrink(&noisy(400, 200, 255), SMALL).unwrap().bytes,
            shrink(
                &noisy(300, 300, 90),
                Fit {
                    side: 32,
                    bytes: 64 * 1024,
                },
            )
            .unwrap()
            .bytes,
        ] {
            assert!(valid_snapshot(&bytes));
            assert!(!valid_snapshot(&bytes[..bytes.len() - 1]));
        }
        let mut corrupt = pixel_png();
        corrupt[43] ^= 0x80;
        assert!(!valid_snapshot(&corrupt));
        assert!(!valid_snapshot(&noisy(SIDE + 1, 1, 255)));
    }

    #[test]
    fn a_large_opaque_picture_becomes_a_jpeg_that_fits() {
        let png = noisy(400, 200, 255);
        assert_eq!(dimensions(&png), Some((400, 200)));
        let copy = shrink(&png, SMALL).unwrap();
        assert_eq!(copy.mime, "image/jpeg");
        assert_eq!((copy.width, copy.height), (64, 32));
        assert_eq!(dimensions(&copy.bytes), Some((64, 32)));
        assert!(copy.bytes.len() <= SMALL.bytes);
    }

    #[test]
    fn transparency_stays_while_it_fits_and_lies_on_white_past_that() {
        let png = noisy(300, 300, 90);
        let roomy = Fit {
            side: 32,
            bytes: 64 * 1024,
        };
        let copy = shrink(&png, roomy).unwrap();
        assert_eq!(copy.mime, "image/webp");
        let tight = Fit {
            side: 64,
            bytes: 2 * 1024,
        };
        assert_eq!(shrink(&png, tight).unwrap().mime, "image/jpeg");
    }

    #[test]
    fn a_picture_that_fits_moves_or_does_not_decode_has_no_copy() {
        assert_eq!(shrink(&noisy(20, 20, 255), SMALL), None);
        assert_eq!(shrink(b"GIF89a and the rest", SMALL), None);
        assert_eq!(shrink(b"not a picture", SMALL), None);
        let mut moving = noisy(400, 200, 255);
        moving.splice(33..33, *b"\0\0\0\0acTL\0\0\0\0");
        assert_eq!(shrink(&moving, SMALL), None);
        let mut cut = noisy(400, 200, 255);
        cut.truncate(200);
        assert_eq!(shrink(&cut, SMALL), None);
    }
}
