//! Turning whatever somebody uploaded into pictures the world can serve.
//!
//! Nothing arriving here is stored as it came. Every upload is decoded to
//! pixels and encoded again, which is the point: it strips EXIF — including
//! where the photograph was taken — and it makes anything hidden in the file
//! inert, because the bytes that come out were written from pixels rather than
//! copied from the bytes that went in.
//!
//! Three pictures come out of one upload:
//!
//! - the **full** one, which is what a viewer sees once it has been approved;
//! - a **thumbnail**, for gallery grids and icons;
//! - a **blurred** one, shown in the full one's place while it is waiting to be
//!   approved.
//!
//! The blur is made by shrinking the picture to sixty-four pixels *first* and
//! blurring that. Blurring a large image only hides the detail — sharpening
//! brings much of it back. Throwing the pixels away first means there is
//! nothing left to recover, which matters, because the blurred version is the
//! one strangers are allowed to fetch.

// The upload endpoint picks all of this up in the next step; until then the
// only caller is the test module below.
#![allow(dead_code)]

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, ImageReader};

/// JPEG quality for everything written here. Matches `fetch_art`, so pictures
/// that arrive by upload and pictures that shipped with the server look alike.
const QUALITY: u8 = 82;

/// Longest edge of the stored full-size picture, by what it is for.
pub const BACKGROUND_EDGE: u32 = 1440;
pub const PICTURE_EDGE: u32 = 1024;

/// The largest a picture is ever kept at, whatever it is for.
///
/// Told to the page, which uses it as the floor when it shrinks something too
/// large to send: there is no sense scaling below the size the server would
/// have kept anyway, and no sense sending anything above it.
pub const LARGEST_EDGE: u32 = BACKGROUND_EDGE;

/// Longest edge of a thumbnail.
pub const THUMB_EDGE: u32 = 200;

/// The blur is built from an image shrunk to this, so there is no detail left
/// in it to recover.
const BLUR_SOURCE_EDGE: u32 = 64;
/// …then smoothed back up to this, so it is a soft wash rather than visible
/// squares.
const BLUR_EDGE: u32 = 256;
/// Gaussian radius applied at `BLUR_SOURCE_EDGE`.
const BLUR_SIGMA: f32 = 2.0;

/// What an uploaded picture is going to be used for, which is all that decides
/// how large it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Stretched across a whole desktop, so it is kept larger.
    Background,
    /// A picture object, or an icon.
    Picture,
}

impl Purpose {
    fn edge(self) -> u32 {
        match self {
            Purpose::Background => BACKGROUND_EDGE,
            Purpose::Picture => PICTURE_EDGE,
        }
    }
}

/// How much is allowed in.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,
    /// Total pixels, which is the limit that actually protects the server.
    pub max_pixels: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_bytes: 2 * 1024 * 1024,
            max_pixels: 24_000_000,
        }
    }
}

/// Why an upload was refused. Every one of these is shown to whoever uploaded
/// it, so each says what to do rather than only what went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    TooManyBytes { got: usize, most: usize },
    TooManyPixels { got: u64, most: u64 },
    NotAnImage(String),
    Failed(String),
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaError::TooManyBytes { got, most } => write!(
                f,
                "That picture is {} and the most allowed is {}. A browser \
                 scales a large picture down before sending it; from anything \
                 else, save it smaller or at a lower quality first.",
                bytes_in_words(*got),
                bytes_in_words(*most)
            ),
            MediaError::TooManyPixels { got, most } => write!(
                f,
                "That picture is {got} pixels in all and the most allowed is \
                 {most}. Scaling it down before uploading should bring it under."
            ),
            MediaError::NotAnImage(why) => {
                write!(f, "That does not look like a picture I can read: {why}")
            }
            MediaError::Failed(why) => write!(f, "That picture could not be prepared: {why}"),
        }
    }
}

impl std::error::Error for MediaError {}

pub fn bytes_in_words(count: usize) -> String {
    // Under a kilobyte in bytes: a file sent to somebody can be a few hundred,
    // and "0 KB" says it is empty.
    if count < 1024 {
        return format!("{count} bytes");
    }
    if count >= 1024 * 1024 {
        format!("{:.1} MB", count as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", count as f64 / 1024.0)
    }
}

/// One picture, in the three sizes the world keeps.
#[derive(Debug, Clone)]
pub struct Derived {
    pub full: Vec<u8>,
    pub thumb: Vec<u8>,
    pub blur: Vec<u8>,
    /// What the stored full-size picture is, `image/jpeg` or `image/png`.
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Read an upload and produce the three sizes.
///
/// This is the slow part of an upload — decoding a large photograph takes real
/// time — so callers run it away from the world lock. Nothing here touches the
/// world, on purpose.
pub fn derive(bytes: &[u8], purpose: Purpose, limits: &Limits) -> Result<Derived, MediaError> {
    if bytes.len() > limits.max_bytes {
        return Err(MediaError::TooManyBytes {
            got: bytes.len(),
            most: limits.max_bytes,
        });
    }

    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| MediaError::NotAnImage(e.to_string()))?;

    // The size is read from the header before any pixels are allocated. A
    // 10000x10000 PNG is a few hundred KB on the wire and about 400 MB once
    // decoded, so a limit on bytes alone would let a small upload exhaust the
    // server's memory. This is the check that actually protects it.
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| MediaError::NotAnImage(e.to_string()))?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limits.max_pixels {
        return Err(MediaError::TooManyPixels {
            got: pixels,
            most: limits.max_pixels,
        });
    }

    let image = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| MediaError::NotAnImage(e.to_string()))?
        .decode()
        .map_err(|e| MediaError::NotAnImage(e.to_string()))?;

    // Transparency is kept only when it is actually used. A logo with a
    // see-through background has to stay see-through or it gains a black
    // rectangle; a photograph that merely has an alpha channel does not, and
    // writing it as PNG would cost several times what a JPEG does.
    let transparent = uses_alpha(&image);

    let full = fit(&image, purpose.edge());
    let (full_bytes, content_type) = encode(&full, transparent)?;
    let (thumb_bytes, _) = encode(&fit(&image, THUMB_EDGE), transparent)?;

    // Shrink first, blur second, smooth back up third.
    let blurred = fit(&image, BLUR_SOURCE_EDGE)
        .blur(BLUR_SIGMA)
        .resize(BLUR_EDGE, BLUR_EDGE, image::imageops::FilterType::Triangle);
    // Always opaque: a blur is a stand-in, and leaking the shape of a cut-out
    // through its transparency would be a hole in the point of blurring it.
    let (blur_bytes, _) = encode(&blurred, false)?;

    Ok(Derived {
        full: full_bytes,
        thumb: thumb_bytes,
        blur: blur_bytes,
        content_type,
        width: full.width(),
        height: full.height(),
    })
}

/// Scale down to fit a square of `edge`, keeping the shape. Never scales up:
/// a small picture stays small rather than being blown up into a blurry one.
fn fit(image: &DynamicImage, edge: u32) -> DynamicImage {
    if image.width() <= edge && image.height() <= edge {
        return image.clone();
    }
    // Lanczos, because these come down a long way and cheaper filters turn fine
    // detail into mush — the same reasoning as `fetch_art`.
    image.resize(edge, edge, image::imageops::FilterType::Lanczos3)
}

/// Does this image actually use its alpha channel, or merely have one?
fn uses_alpha(image: &DynamicImage) -> bool {
    if !image.color().has_alpha() {
        return false;
    }
    image.to_rgba8().pixels().any(|p| p.0[3] != u8::MAX)
}

fn encode(image: &DynamicImage, transparent: bool) -> Result<(Vec<u8>, &'static str), MediaError> {
    let mut out = Vec::new();
    if transparent {
        image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .map_err(|e| MediaError::Failed(e.to_string()))?;
        Ok((out, "image/png"))
    } else {
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY);
        encoder
            .encode_image(&image.to_rgb8())
            .map_err(|e| MediaError::Failed(e.to_string()))?;
        Ok((out, "image/jpeg"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    /// A picture with enough variation that shrinking it is visible.
    fn photo(width: u32, height: u32) -> Vec<u8> {
        let mut image = RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8]);
        }
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn with_transparency(width: u32, height: u32, alpha: u8) -> Vec<u8> {
        let mut image = RgbaImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = Rgba([200, 100, (x + y) as u8, alpha]);
        }
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    /// Limits that will not get in the way. The fixtures here are per-pixel
    /// gradients, which PNG cannot compress, so a realistic byte cap would
    /// refuse them for reasons that have nothing to do with what is being
    /// tested.
    fn generous() -> Limits {
        Limits {
            max_bytes: 64 * 1024 * 1024,
            ..Limits::default()
        }
    }

    fn read(bytes: &[u8]) -> DynamicImage {
        image::load_from_memory(bytes).expect("a picture came out")
    }

    #[test]
    fn an_upload_comes_back_in_three_sizes() {
        let made = derive(&photo(800, 600), Purpose::Picture, &Limits::default()).unwrap();
        for (what, bytes) in [
            ("full", &made.full),
            ("thumb", &made.thumb),
            ("blur", &made.blur),
        ] {
            assert!(!bytes.is_empty(), "{what} was empty");
            read(bytes);
        }
    }

    #[test]
    fn a_background_is_kept_larger_than_a_picture() {
        // It is stretched across a whole desktop; a picture object is not.
        let big = photo(1600, 1200);
        let background = derive(&big, Purpose::Background, &generous()).unwrap();
        let picture = derive(&big, Purpose::Picture, &generous()).unwrap();
        assert_eq!(background.width, BACKGROUND_EDGE);
        assert_eq!(picture.width, PICTURE_EDGE);
    }

    #[test]
    fn a_large_picture_is_brought_down_to_size() {
        let made = derive(&photo(2048, 512), Purpose::Picture, &generous()).unwrap();
        assert_eq!(made.width, PICTURE_EDGE);
        assert_eq!(made.height, PICTURE_EDGE / 4, "the shape should be kept");
        assert!(read(&made.thumb).width() <= THUMB_EDGE);
    }

    #[test]
    fn a_small_picture_is_not_blown_up() {
        let made = derive(&photo(40, 30), Purpose::Picture, &Limits::default()).unwrap();
        assert_eq!((made.width, made.height), (40, 30));
    }

    #[test]
    fn too_many_bytes_is_refused_with_something_to_do_about_it() {
        let limits = Limits {
            max_bytes: 100,
            ..Limits::default()
        };
        let refused = derive(&photo(200, 200), Purpose::Picture, &limits).unwrap_err();
        assert!(matches!(refused, MediaError::TooManyBytes { .. }));
        let said = refused.to_string();
        assert!(said.contains("lower quality"), "{said}");
    }

    #[test]
    fn too_many_pixels_is_refused_before_the_pixels_are_allocated() {
        // The check that matters: a picture that is small on the wire and
        // enormous once decoded. Refused on its header, not after taking the
        // memory to prove it.
        let limits = Limits {
            max_pixels: 1_000,
            ..Limits::default()
        };
        let refused = derive(&photo(200, 200), Purpose::Picture, &limits).unwrap_err();
        assert_eq!(
            refused,
            MediaError::TooManyPixels {
                got: 40_000,
                most: 1_000
            }
        );
    }

    #[test]
    fn a_picture_that_only_just_fits_is_allowed() {
        let limits = Limits {
            max_pixels: 40_000,
            ..Limits::default()
        };
        assert!(derive(&photo(200, 200), Purpose::Picture, &limits).is_ok());
    }

    #[test]
    fn something_that_is_not_a_picture_is_refused() {
        for junk in [
            &b"this is a text file"[..],
            &b""[..],
            &b"\x89PNG\r\n\x1a\n truncated"[..],
        ] {
            let refused = derive(junk, Purpose::Picture, &Limits::default()).unwrap_err();
            assert!(
                matches!(refused, MediaError::NotAnImage(_)),
                "{junk:?} gave {refused:?}"
            );
        }
    }

    #[test]
    fn a_see_through_picture_stays_see_through() {
        let made = derive(
            &with_transparency(64, 64, 40),
            Purpose::Picture,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(made.content_type, "image/png");
        assert!(
            read(&made.full).color().has_alpha(),
            "an icon with a cut-out background must keep it"
        );
        // The thumbnail as well, and not as an afterthought: the thumbnail is
        // what the desktop actually draws. A full-size picture that kept its
        // transparency and a thumbnail that did not would look like the bug
        // was only fixed where nobody was looking.
        assert!(
            read(&made.thumb).color().has_alpha(),
            "the thumbnail lost the cut-out the full size kept"
        );
        // And the alpha is genuinely still there, not merely a channel full of
        // 255s that `has_alpha` would report just the same.
        for (name, bytes) in [("full", &made.full), ("thumb", &made.thumb)] {
            let seen = read(bytes).to_rgba8();
            assert!(
                seen.pixels().any(|p| p.0[3] != u8::MAX),
                "the {name} has an alpha channel but nothing see-through in it"
            );
        }
    }

    #[test]
    fn an_alpha_channel_nobody_used_is_dropped() {
        // Writing a photograph as PNG because it happens to carry an unused
        // alpha channel would cost several times what a JPEG does.
        let made = derive(
            &with_transparency(64, 64, 255),
            Purpose::Picture,
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(made.content_type, "image/jpeg");
    }

    #[test]
    fn the_blur_is_never_see_through() {
        // A blur stands in for a picture nobody has approved. Leaking the shape
        // of a cut-out through its transparency would defeat the point.
        let made = derive(
            &with_transparency(200, 200, 40),
            Purpose::Picture,
            &Limits::default(),
        )
        .unwrap();
        assert!(!read(&made.blur).color().has_alpha());
    }

    #[test]
    fn the_blur_keeps_none_of_the_detail() {
        // The claim this rests on: the blurred picture is not a hidden copy of
        // the real one. It is built from a 64-pixel version, so there are
        // fewer than 64x64 pixels' worth of information in it however large it
        // is served.
        let made = derive(&photo(600, 600), Purpose::Picture, &generous()).unwrap();
        let blur = read(&made.blur);
        assert!(blur.width() <= BLUR_EDGE && blur.height() <= BLUR_EDGE);
        assert!(
            made.blur.len() < made.full.len() / 4,
            "a blur should be far smaller than the picture: {} against {}",
            made.blur.len(),
            made.full.len()
        );

        // Neighbouring pixels in the blur are close together in colour, which
        // the original — a fine gradient with wrap-around — is not.
        let sample = blur.to_rgb8();
        let jumps = sample
            .enumerate_pixels()
            .filter(|(x, _, _)| *x > 0)
            .filter(|(x, y, p)| {
                let left = sample.get_pixel(x - 1, *y);
                p.0.iter()
                    .zip(left.0.iter())
                    .any(|(a, b)| a.abs_diff(*b) > 60)
            })
            .count();
        assert!(
            jumps < (sample.width() * sample.height() / 50) as usize,
            "the blur still has {jumps} sharp edges in it"
        );
    }

    #[test]
    fn what_comes_out_was_written_from_pixels_and_not_copied() {
        // This is what makes an upload safe to serve: whatever was hidden in
        // the file that arrived is not in the file that leaves, because the
        // bytes leaving were written from a pixel buffer.
        let mut original = photo(100, 100);
        original.extend_from_slice(b"<script>alert(1)</script> and some EXIF-ish junk");

        let made = derive(&original, Purpose::Picture, &Limits::default()).unwrap();
        for bytes in [&made.full, &made.thumb, &made.blur] {
            assert!(
                !bytes.windows(6).any(|w| w == b"script"),
                "something from the uploaded file survived into the stored one"
            );
        }
    }

    #[test]
    fn a_jpeg_upload_is_read_as_happily_as_a_png() {
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
        encoder
            .encode_image(&read(&photo(300, 200)).to_rgb8())
            .unwrap();
        let made = derive(&jpeg, Purpose::Picture, &Limits::default()).unwrap();
        assert_eq!((made.width, made.height), (300, 200));
    }
}
