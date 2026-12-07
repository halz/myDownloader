//! Getting a cover into the shape the providers accept.

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader};
use std::io::Cursor;

/// Long edge the providers get at most.
pub const MAX_EDGE: u32 = 1568;
/// A cover that cannot be decoded is sent as it is only up to this size.
const MAX_ORIGINAL: usize = 5 * 1024 * 1024;
/// Largest image (pixels) that is decoded. A scan at 600 dpi is about 25
/// million; this leaves room for bigger ones but not for decompression bombs.
const MAX_PIXELS: u64 = 50_000_000;
/// Longest side of an image that is decoded.
const MAX_SIDE: u32 = 20_000;
/// Memory the decoder may allocate for one image.
const MAX_ALLOC: u64 = 224 * 1024 * 1024;

/// One decode at a time: with two covers read in parallel the worst case
/// would otherwise be twice the limit.
static DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `(mime type, bytes)` for the request. Normally a JPEG scaled to at most
/// 1568 px on the long edge; when the image cannot be decoded but is already
/// a format the providers accept and small enough, the original bytes.
pub fn prepare_cover(bytes: &[u8]) -> Result<(String, Vec<u8>), String> {
    let _one_at_a_time = DECODE.lock().unwrap_or_else(|e| e.into_inner());
    match decode(bytes) {
        Ok(img) => {
            let img = if img.width().max(img.height()) > MAX_EDGE {
                img.resize(MAX_EDGE, MAX_EDGE, FilterType::Lanczos3)
            } else {
                img
            };
            let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
            let mut out = Vec::new();
            JpegEncoder::new_with_quality(&mut out, 85)
                .encode_image(&rgb)
                .map_err(|e| format!("The cover image could not be re-encoded: {e}"))?;
            Ok(("image/jpeg".into(), out))
        }
        Err(e) if e.starts_with("the image is too large") => {
            Err(format!("The cover image cannot be used: {e}"))
        }
        Err(e) => match sniff(bytes) {
            Some(mime) if bytes.len() <= MAX_ORIGINAL => Ok((mime.into(), bytes.to_vec())),
            Some(_) => Err(format!(
                "The cover image could not be decoded ({e}) and is too large to send as it is"
            )),
            None => Err(format!(
                "The cover image is in a format that cannot be read ({e})"
            )),
        },
    }
}

fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut r = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    // The size is known from the header: refuse before anything is allocated.
    if let Ok((w, h)) = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
    {
        if w.max(h) > MAX_SIDE || (w as u64) * (h as u64) > MAX_PIXELS {
            return Err(format!("the image is too large to read ({w} x {h} pixels)"));
        }
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    r.limits(limits);
    r.decode().map_err(|e| e.to_string())
}

fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if b.starts_with(b"GIF8") {
        Some("image/gif")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 255) as u8, (y % 255) as u8, 90, 255])
        });
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn large_covers_are_scaled_and_become_jpeg() {
        let (mime, data) = prepare_cover(&png(3000, 2000)).unwrap();
        assert_eq!(mime, "image/jpeg");
        let img = image::load_from_memory(&data).unwrap();
        assert_eq!((img.width(), img.height()), (1568, 1045));
        let (_, small) = prepare_cover(&png(100, 150)).unwrap();
        let img = image::load_from_memory(&small).unwrap();
        assert_eq!((img.width(), img.height()), (100, 150));
    }

    // the limits keep the memory of one decode bounded
    const _: () = assert!(MAX_ALLOC <= 256 * 1024 * 1024);
    const _: () = assert!(MAX_PIXELS * 4 <= 256 * 1024 * 1024);
    const _: () = assert!(MAX_SIDE <= 20_000);

    #[test]
    fn oversized_images_are_refused_before_they_are_decoded() {
        // 20001 x 1 pixels: tiny to build, over the side limit
        let img = image::GrayImage::from_pixel(MAX_SIDE + 1, 1, image::Luma([7]));
        let mut out = Vec::new();
        DynamicImage::ImageLuma8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        assert!(
            out.len() < MAX_ORIGINAL,
            "sendable as it is, but must not be"
        );
        let e = prepare_cover(&out).unwrap_err();
        assert!(e.contains("too large"), "{e}");
    }

    #[test]
    fn undecodable_covers() {
        let mut broken = png(50, 50);
        broken.truncate(broken.len() / 2);
        // truncated PNG: decoding fails, the original is small enough
        let (mime, data) = prepare_cover(&broken).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(data.len(), broken.len());
        assert!(prepare_cover(b"not an image at all")
            .unwrap_err()
            .contains("cannot be read"));
    }
}
