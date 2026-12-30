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

use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, DynamicImage, ImageFormat, ImageReader, RgbaImage};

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
    /// The most an animated GIF may weigh. Its own number, because an
    /// animation is many pictures and two megabytes holds very few of them.
    pub max_animation_bytes: usize,
    /// Longest edge an animation is kept at. Smaller than a still, because
    /// every frame is stored and every frame is sent.
    pub animation_edge: u32,
    /// The most frames an animation may have.
    pub max_frames: usize,
    /// The most pixels, summed over every frame, an animation may make the
    /// server decode. Frames and size are each limited on their own; this is
    /// what stops the two together from meaning three hundred full-screen
    /// frames. The default is about 300 frames of 700 × 700.
    pub animation_work: u64,
    /// JPEG quality pictures are stored at: the server's `media.quality`.
    pub quality: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_bytes: 2 * 1024 * 1024,
            max_pixels: 24_000_000,
            max_animation_bytes: 8 * 1024 * 1024,
            animation_edge: 480,
            max_frames: 300,
            animation_work: 150_000_000,
            quality: QUALITY,
        }
    }
}

/// An animated thumbnail larger than this is kept as its first frame instead:
/// an icon is on everybody's desktop, and it is meant to be small.
const MOST_ANIMATED_THUMB: usize = 1024 * 1024;

/// Why an upload was refused. Every one of these is shown to whoever uploaded
/// it, so each says what to do rather than only what went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    TooManyBytes { got: usize, most: usize },
    TooManyPixels { got: u64, most: u64 },
    TooManyFrames { got: usize, most: usize },
    TooMuchAnimation,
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
            MediaError::TooManyFrames { got, most } => write!(
                f,
                "That animation has {got} frames and the most allowed is {most}. \
                 Trim it or save it shorter."
            ),
            MediaError::TooMuchAnimation => write!(
                f,
                "That animation is too large to prepare: too many frames for \
                 how big each one is. Save it smaller or shorter."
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
    /// What the stored full-size picture is: `image/jpeg`, `image/png`, or
    /// `image/gif` for an animation. The thumbnail is the same kind.
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
    /// For an animation, its first frame as a still PNG, for anything that
    /// wants one picture rather than many — the describer, above all.
    pub poster: Option<Vec<u8>>,
    /// How many frames. One for a still.
    pub frames: usize,
}

/// A GIF's shape, read from its blocks without decoding any of it: the size of
/// its canvas, and how many frames it has.
///
/// Walked by hand because the decoder's own count costs decoding every frame,
/// and the point is to refuse a file before that work is done. `None` for
/// anything that is not a well-formed GIF, which then goes the ordinary way
/// and is refused or read as a still there.
fn gif_shape(bytes: &[u8]) -> Option<(u32, u32, usize)> {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) || bytes.len() < 13 {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    let table = |packed: u8| if packed & 0x80 != 0 { 3usize << ((packed & 7) + 1) } else { 0 };
    let skip_blocks = |mut at: usize| -> Option<usize> {
        loop {
            let len = *bytes.get(at)? as usize;
            at += 1 + len;
            if len == 0 {
                return Some(at);
            }
        }
    };
    let mut at = 13 + table(bytes[10]);
    let mut frames = 0;
    loop {
        match *bytes.get(at)? {
            // An extension: its label, then data in blocks.
            0x21 => at = skip_blocks(at + 2)?,
            // A frame: nine bytes of descriptor, perhaps a colour table, the
            // code size, then the picture in blocks.
            0x2C => {
                let packed = *bytes.get(at + 9)?;
                at = skip_blocks(at + 10 + table(packed) + 1)?;
                frames += 1;
            }
            0x3B => return Some((width, height, frames)),
            _ => return None,
        }
    }
}

/// Read an upload and produce the three sizes.
///
/// This is the slow part of an upload — decoding a large photograph takes real
/// time — so callers run it away from the world lock. Nothing here touches the
/// world, on purpose.
pub fn derive(bytes: &[u8], purpose: Purpose, limits: &Limits) -> Result<Derived, MediaError> {
    // An animation, for somewhere that shows one. A background is a still
    // whatever it came as: something moving behind everything, all the time,
    // is tiring, and it is the largest picture there is.
    if purpose == Purpose::Picture
        && let Some((width, height, frames)) = gif_shape(bytes)
        && frames > 1
    {
        return derive_animation(bytes, width, height, frames, limits);
    }
    // A GIF is sent as it is — a browser does not shrink one, since that
    // would flatten it — so it is allowed what an animation is. Only its
    // first frame is read here, and the pixel limit below still applies.
    let most = if gif_shape(bytes).is_some() {
        limits.max_bytes.max(limits.max_animation_bytes)
    } else {
        limits.max_bytes
    };
    if bytes.len() > most {
        return Err(MediaError::TooManyBytes {
            got: bytes.len(),
            most,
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
    let (full_bytes, content_type) = encode(&full, transparent, limits.quality)?;
    let (thumb_bytes, _) = encode(&fit(&image, THUMB_EDGE), transparent, limits.quality)?;

    // Shrink first, blur second, smooth back up third.
    let blurred = fit(&image, BLUR_SOURCE_EDGE)
        .blur(BLUR_SIGMA)
        .resize(BLUR_EDGE, BLUR_EDGE, image::imageops::FilterType::Triangle);
    // Always opaque: a blur is a stand-in, and leaking the shape of a cut-out
    // through its transparency would be a hole in the point of blurring it.
    let (blur_bytes, _) = encode(&blurred, false, limits.quality)?;

    Ok(Derived {
        full: full_bytes,
        thumb: thumb_bytes,
        blur: blur_bytes,
        content_type,
        width: full.width(),
        height: full.height(),
        poster: None,
        frames: 1,
    })
}

/// Writes an animation a frame at a time, keeping only what changed.
///
/// A GIF made well stores each frame as the part that differs from the one
/// before, with everything that did not change left see-through. Writing every
/// frame whole instead made a 3 MB upload into an 8 MB file. So each opaque
/// frame is compared with the last: cropped to the box that changed, with
/// unchanged pixels inside it made transparent, and drawn over what is there.
///
/// "Unchanged" is within a few levels, not exact. A GIF whose frames each have
/// their own palette gives the same background slightly different colours
/// every frame, and an exact comparison found every pixel changed. It is
/// compared against what is on screen, not the frame before, so a slow fade
/// still gets there, in steps a few levels apart.
///
/// A frame that is itself partly see-through cannot be drawn over the last
/// one — the last one would show through its holes — so it is written whole,
/// and cleared once shown, and the frame after it is written whole too.
struct Animator {
    encoder: gif::Encoder<Vec<u8>>,
    width: u32,
    height: u32,
    speed: i32,
    /// What is on screen once the last frame is shown, when the next may be
    /// drawn over it.
    previous: Option<RgbaImage>,
}

/// How far apart, per channel, two colours may be and still count as the same
/// pixel left alone.
const UNCHANGED: u8 = 6;

fn same(a: &image::Rgba<u8>, b: &image::Rgba<u8>) -> bool {
    a.0.iter().zip(b.0.iter()).all(|(x, y)| x.abs_diff(*y) <= UNCHANGED)
}

impl Animator {
    fn new(shape: &RgbaImage, speed: i32) -> Result<Self, MediaError> {
        let failed = |e: gif::EncodingError| MediaError::Failed(e.to_string());
        let (width, height) = (shape.width(), shape.height());
        let mut encoder =
            gif::Encoder::new(Vec::new(), width as u16, height as u16, &[]).map_err(failed)?;
        encoder.set_repeat(gif::Repeat::Infinite).map_err(failed)?;
        Ok(Animator { encoder, width, height, speed, previous: None })
    }

    fn add(&mut self, frame: &RgbaImage, delay: u16) -> Result<(), MediaError> {
        let failed = |e: gif::EncodingError| MediaError::Failed(e.to_string());
        let see_through = frame.pixels().any(|p| p.0[3] < 128);
        let (left, top, mut pixels, width, height) = match (&self.previous, see_through) {
            (Some(previous), false) => {
                // The box around everything that changed.
                let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
                for (x, y, pixel) in frame.enumerate_pixels() {
                    if !same(previous.get_pixel(x, y), pixel) {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                }
                if x0 == u32::MAX {
                    // Nothing changed: one see-through pixel, which is only
                    // the pause.
                    (0, 0, vec![0u8; 4], 1, 1)
                } else {
                    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
                    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
                    for y in y0..=y1 {
                        for x in x0..=x1 {
                            let pixel = frame.get_pixel(x, y);
                            if same(previous.get_pixel(x, y), pixel) {
                                pixels.extend_from_slice(&[0, 0, 0, 0]);
                            } else {
                                pixels.extend_from_slice(&pixel.0);
                            }
                        }
                    }
                    (x0, y0, pixels, w, h)
                }
            }
            _ => (0, 0, frame.as_raw().clone(), self.width, self.height),
        };
        let mut written =
            gif::Frame::from_rgba_speed(width as u16, height as u16, &mut pixels, self.speed);
        written.left = left as u16;
        written.top = top as u16;
        written.delay = delay;
        written.dispose = if see_through {
            gif::DisposalMethod::Background
        } else {
            gif::DisposalMethod::Keep
        };
        self.encoder.write_frame(&written).map_err(failed)?;
        self.previous = if see_through {
            None
        } else {
            // What is on screen now: the last of it, with what changed
            // painted in — not simply this frame, or the few levels allowed
            // each time would add up to a drift nobody chose.
            let mut shown = self.previous.take().unwrap_or_else(|| frame.clone());
            for (x, y, pixel) in frame.enumerate_pixels() {
                if !same(shown.get_pixel(x, y), pixel) {
                    shown.put_pixel(x, y, *pixel);
                }
            }
            Some(shown)
        };
        Ok(())
    }

    fn finish(self) -> Result<Vec<u8>, MediaError> {
        self.encoder
            .into_inner()
            .map_err(|e| MediaError::Failed(e.to_string()))
    }
}

/// An animated GIF, kept animated.
///
/// Rebuilt frame by frame, like a still is rebuilt from pixels: every frame is
/// decoded, shrunk and written into a new GIF with the delay it had. Nothing
/// of the file that arrived survives but the pictures and their timing — no
/// comments, no application blocks, nothing hidden in either — and only one
/// frame is ever held at a time, so three hundred frames cost the memory of
/// one.
///
/// Refused before any decoding for too many bytes, too many frames, a canvas
/// over the pixel limit, or too much of both at once.
fn derive_animation(
    bytes: &[u8],
    width: u32,
    height: u32,
    frames: usize,
    limits: &Limits,
) -> Result<Derived, MediaError> {
    if bytes.len() > limits.max_animation_bytes {
        return Err(MediaError::TooManyBytes {
            got: bytes.len(),
            most: limits.max_animation_bytes,
        });
    }
    if frames > limits.max_frames {
        return Err(MediaError::TooManyFrames {
            got: frames,
            most: limits.max_frames,
        });
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limits.max_pixels {
        return Err(MediaError::TooManyPixels {
            got: pixels,
            most: limits.max_pixels,
        });
    }
    if pixels * frames as u64 > limits.animation_work {
        return Err(MediaError::TooMuchAnimation);
    }

    let decoder =
        GifDecoder::new(Cursor::new(bytes)).map_err(|e| MediaError::NotAnImage(e.to_string()))?;

    let mut full: Option<Animator> = None;
    // Faster and coarser: a thumbnail is 200 pixels on a desktop icon.
    let mut thumb: Option<Animator> = None;
    let mut first: Option<DynamicImage> = None;
    let mut count = 0;
    for frame in decoder.into_frames() {
        let frame = frame.map_err(|e| MediaError::NotAnImage(e.to_string()))?;
        count += 1;
        // The count read from the blocks was a promise; this keeps it.
        if count > limits.max_frames {
            return Err(MediaError::TooManyFrames {
                got: count,
                most: limits.max_frames,
            });
        }
        let (ms, per) = frame.delay().numer_denom_ms();
        let hundredths = ((ms / per.max(1) + 5) / 10).min(u16::MAX as u32) as u16;
        let image = DynamicImage::ImageRgba8(frame.into_buffer());
        let big = fit_frame(&image, limits.animation_edge);
        full.get_or_insert(Animator::new(&big, 10)?).add(&big, hundredths)?;
        let small = fit_frame(&image, THUMB_EDGE);
        thumb.get_or_insert(Animator::new(&small, 20)?).add(&small, hundredths)?;
        if first.is_none() {
            first = Some(image);
        }
    }
    let (Some(first), Some(full), Some(thumb)) = (first, full, thumb) else {
        return Err(MediaError::NotAnImage("an animation with no frames".into()));
    };
    let size = (full.width, full.height);
    let full = full.finish()?;
    let mut thumb = thumb.finish()?;

    // An icon that would weigh too much stays still: its first frame, as a GIF
    // like the rest, so everything about this picture is one kind of file.
    if thumb.len() > MOST_ANIMATED_THUMB {
        let small = fit(&first, THUMB_EDGE).to_rgba8();
        let mut still = Animator::new(&small, 10)?;
        still.add(&small, 0)?;
        thumb = still.finish()?;
    }

    // The blur and the poster from the first frame, and both still: a blur
    // that moved would show, in its movement, some of what it is there to hide.
    let blurred = fit(&first, BLUR_SOURCE_EDGE)
        .blur(BLUR_SIGMA)
        .resize(BLUR_EDGE, BLUR_EDGE, image::imageops::FilterType::Triangle);
    let (blur, _) = encode(&blurred, false, limits.quality)?;
    // Always a PNG, so whatever reads it is told one thing: a frame of a GIF
    // has at most 256 colours, which PNG keeps exactly and cheaply.
    let (poster, _) = encode(&fit(&first, PICTURE_EDGE), true, limits.quality)?;

    Ok(Derived {
        full,
        thumb,
        blur,
        content_type: "image/gif",
        width: size.0,
        height: size.1,
        poster: Some(poster),
        frames: count,
    })
}

/// A frame of an animation scaled down to fit, by nearest neighbour.
///
/// Not smoothed like a still, on purpose. A GIF frame has at most 256 colours,
/// and smoothing blends them into thousands of new ones — which then have to
/// be crushed back into 256 by a slow, lossy quantiser, making the file twice
/// as slow to prepare and twice as large (measured: 8 s and 8.5 MB against 4 s
/// and 3.8 MB for 300 frames). Nearest neighbour makes no new colours, so each
/// frame's palette is kept exactly, and pixel art stays crisp.
fn fit_frame(image: &DynamicImage, edge: u32) -> RgbaImage {
    if image.width() <= edge && image.height() <= edge {
        return image.to_rgba8();
    }
    image
        .resize(edge, edge, image::imageops::FilterType::Nearest)
        .to_rgba8()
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

fn encode(
    image: &DynamicImage,
    transparent: bool,
    quality: u8,
) -> Result<(Vec<u8>, &'static str), MediaError> {
    let mut out = Vec::new();
    if transparent {
        image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .map_err(|e| MediaError::Failed(e.to_string()))?;
        Ok((out, "image/png"))
    } else {
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
        encoder
            .encode_image(&image.to_rgb8())
            .map_err(|e| MediaError::Failed(e.to_string()))?;
        Ok((out, "image/jpeg"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{AnimationDecoder, Frame, Rgb, RgbImage, Rgba, RgbaImage};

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

    /// An animated GIF: `frames` frames of `edge` × `edge`, each a different
    /// colour, a tenth of a second apart, with a comment block in it that
    /// nothing should keep.
    fn animation(frames: usize, edge: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new_with_speed(&mut out, 30);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for n in 0..frames {
                let mut image = RgbaImage::new(edge, edge);
                for (x, y, pixel) in image.enumerate_pixels_mut() {
                    *pixel = Rgba([(n * 40 % 256) as u8, (x % 256) as u8, (y % 256) as u8, 255]);
                }
                let delay = image::Delay::from_numer_denom_ms(100, 1);
                encoder.encode_frame(Frame::from_parts(image, 0, 0, delay)).unwrap();
            }
        }
        // A comment extension, straight after the header and screen
        // descriptor: 21 FE, then blocks.
        let secret = b"where this was made";
        let mut comment = vec![0x21, 0xFE, secret.len() as u8];
        comment.extend_from_slice(secret);
        comment.push(0);
        let at = 13 + if out[10] & 0x80 != 0 { 3 << ((out[10] & 7) + 1) } else { 0 };
        out.splice(at..at, comment);
        out
    }

    fn frames_of(bytes: &[u8]) -> Vec<image::Frame> {
        GifDecoder::new(Cursor::new(bytes))
            .unwrap()
            .into_frames()
            .collect_frames()
            .unwrap()
    }

    #[test]
    fn a_gif_is_measured_without_being_decoded() {
        let gif = animation(3, 40);
        assert_eq!(gif_shape(&gif), Some((40, 40, 3)));
        assert_eq!(gif_shape(b"GIF89a"), None);
        assert_eq!(gif_shape(&photo(10, 10)), None);
        // Cut short: not a well-formed GIF, so not an animation either.
        assert_eq!(gif_shape(&gif[..gif.len() / 2]), None);
    }

    #[test]
    fn an_animation_stays_animated_and_comes_out_new() {
        // Small, because making a GIF is slow in a test build: every frame is
        // quantised to 256 colours. The edge is lowered to match.
        let gif = animation(3, 240);
        let limits = Limits { animation_edge: 120, ..generous() };
        let derived = derive(&gif, Purpose::Picture, &limits).unwrap();
        assert_eq!(derived.content_type, "image/gif");
        assert_eq!(derived.frames, 3);
        let frames = frames_of(&derived.full);
        assert_eq!(frames.len(), 3);
        // Shrunk to the animation edge, and each frame keeps its delay.
        assert_eq!((derived.width, derived.height), (120, 120));
        assert_eq!(frames[0].buffer().width(), 120);
        for frame in &frames {
            assert_eq!(frame.delay().numer_denom_ms(), (100, 1));
        }
        // The icon moves too, at icon size.
        let thumbs = frames_of(&derived.thumb);
        assert_eq!(thumbs.len(), 3);
        assert_eq!(thumbs[0].buffer().width(), THUMB_EDGE);
        // Nothing of the file that arrived but its pictures.
        let secret = b"where this was made";
        assert!(gif.windows(secret.len()).any(|w| w == secret), "the fixture lost its comment");
        assert!(!derived.full.windows(secret.len()).any(|w| w == secret), "the comment survived");
        // The blur and the poster are one still picture each.
        assert_eq!(read(&derived.blur).width(), BLUR_EDGE);
        let poster = derived.poster.expect("no poster");
        assert!(poster.starts_with(b"\x89PNG"), "the poster is not a PNG");
    }

    /// Frames from the given pictures, a tenth of a second apart.
    fn animation_of(pictures: Vec<RgbaImage>) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new_with_speed(&mut out, 30);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for picture in pictures {
                let delay = image::Delay::from_numer_denom_ms(100, 1);
                encoder.encode_frame(Frame::from_parts(picture, 0, 0, delay)).unwrap();
            }
        }
        out
    }

    #[test]
    fn an_animation_that_mostly_stands_still_is_stored_as_what_moves() {
        // A busy picture that never changes, with one small square moving
        // across it: the way most animations actually are.
        let mut pictures = Vec::new();
        for n in 0..10u32 {
            let mut picture = RgbaImage::new(100, 100);
            for (x, y, pixel) in picture.enumerate_pixels_mut() {
                // Busy, but in at most 256 colours, as a GIF with one
                // palette for every frame is.
                *pixel = Rgba([(x % 16 * 16) as u8, (y % 16 * 16) as u8, 90, 255]);
            }
            for y in 40..50 {
                for x in n * 8..n * 8 + 10 {
                    picture.put_pixel(x, y, Rgba([240, 0, 90, 255]));
                }
            }
            pictures.push(picture);
        }
        let limits = Limits { animation_edge: 100, ..generous() };
        let derived = derive(&animation_of(pictures.clone()), Purpose::Picture, &limits).unwrap();
        let frames = frames_of(&derived.full);
        assert_eq!(frames.len(), 10);
        // Every frame after the first is the strip that changed, not the
        // whole picture again — and together they still show the square
        // where it was.
        let whole = derived.full.len();
        let one = {
            let alone = derive(&animation_of(pictures[..2].to_vec()), Purpose::Picture, &limits).unwrap();
            alone.full.len()
        };
        assert!(whole < one * 3, "ten frames took {whole} bytes, two took {one}");
        let last = frames.last().unwrap().buffer();
        assert_eq!(last.get_pixel(76, 45).0, [240, 0, 90, 255], "the square is not where it moved to");
        assert_ne!(last.get_pixel(5, 45).0, [240, 0, 90, 255], "the square left a trail");
    }

    #[test]
    fn a_see_through_animation_does_not_show_the_frame_before() {
        // A dot on nothing, moving: each frame must show one dot, not all of
        // them so far.
        let mut pictures = Vec::new();
        for n in 0..3u32 {
            let mut picture = RgbaImage::new(30, 30);
            for y in 10..20 {
                for x in n * 10..n * 10 + 5 {
                    picture.put_pixel(x, y, Rgba([200, 0, 0, 255]));
                }
            }
            pictures.push(picture);
        }
        let limits = Limits { animation_edge: 30, ..generous() };
        let derived = derive(&animation_of(pictures), Purpose::Picture, &limits).unwrap();
        let frames = frames_of(&derived.full);
        assert_eq!(frames.len(), 3);
        let last = frames[2].buffer();
        assert!(last.get_pixel(22, 15).0[3] > 0, "the dot is not where it should be");
        assert_eq!(last.get_pixel(2, 15).0[3], 0, "the first frame's dot shows through");
    }

    #[test]
    fn a_background_is_kept_still_whatever_it_came_as() {
        let derived = derive(&animation(3, 60), Purpose::Background, &generous()).unwrap();
        assert_ne!(derived.content_type, "image/gif");
        assert_eq!(derived.frames, 1);
        assert!(derived.poster.is_none());
    }

    #[test]
    fn a_gif_of_one_frame_is_a_still() {
        let derived = derive(&animation(1, 60), Purpose::Picture, &generous()).unwrap();
        assert_ne!(derived.content_type, "image/gif");
        assert!(derived.poster.is_none());
    }

    #[test]
    fn an_animation_too_long_or_too_heavy_is_refused_before_it_is_decoded() {
        let limits = Limits { max_frames: 2, ..generous() };
        assert_eq!(
            derive(&animation(3, 20), Purpose::Picture, &limits).unwrap_err(),
            MediaError::TooManyFrames { got: 3, most: 2 }
        );
        let limits = Limits { max_animation_bytes: 100, ..generous() };
        assert!(matches!(
            derive(&animation(3, 20), Purpose::Picture, &limits).unwrap_err(),
            MediaError::TooManyBytes { most: 100, .. }
        ));
        let limits = Limits { max_pixels: 100, ..generous() };
        assert!(matches!(
            derive(&animation(3, 20), Purpose::Picture, &limits).unwrap_err(),
            MediaError::TooManyPixels { got: 400, .. }
        ));
        // Each limit met on its own, and still too much together.
        let limits = Limits { animation_work: 1000, ..generous() };
        assert_eq!(
            derive(&animation(3, 20), Purpose::Picture, &limits).unwrap_err(),
            MediaError::TooMuchAnimation
        );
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
