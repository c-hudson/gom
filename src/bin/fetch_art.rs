//! Fetch the room background art.
//!
//! GOM ships five backgrounds, one per room type. They are public-domain or
//! CC0 works from the Metropolitan Museum's Open Access collection and from
//! Wikimedia Commons, downloaded once and committed, so a running server never
//! depends on a museum being reachable.
//!
//! Run it from the repository root:
//!
//! ```text
//! cargo run --bin fetch-art              # fetch anything missing
//! cargo run --bin fetch-art -- --force   # fetch everything again
//! cargo run --bin fetch-art -- --doom    # fetch Freedoom, for Doom in a room
//! ```
//!
//! Every fetch checks the work is actually public domain before saving it, and
//! writes a CREDITS.md recording where each came from.

use std::io::Write;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use serde_json::Value;

/// Where the backgrounds are written, relative to the repository root.
const OUT_DIR: &str = "web/assets/backgrounds";

/// Widest a background is stored at.
///
/// The page crops from the centre and these are backdrops, not exhibits, so
/// there is nothing to gain from a large original and megabytes per room to
/// lose. This was 2560 and gave the same argument for not being 4000 — while
/// the server resizes every *uploaded* background to 1440, which meant the art
/// that shipped was larger than anything a player was allowed to send.
///
/// Kept equal to `media::BACKGROUND_EDGE` by hand: this is a separate binary
/// with no library between them to share a constant through.
const MAX_WIDTH: u32 = 1440;

/// JPEG quality. High enough that flat wall tones do not band.
const QUALITY: u8 = 82;

/// Where a picture comes from.
enum Source {
    /// A Metropolitan Museum object, by id. Everything served by their Open
    /// Access API as public domain is CC0.
    Met(u64),
    /// A Wikimedia Commons file, by exact page title.
    Commons(&'static str),
}

/// One background GOM ships.
struct Slot {
    /// File name and the value a room's BACKGROUND attribute holds.
    slug: &'static str,
    /// What kind of room this suits, for the credits file.
    suits: &'static str,
    source: Source,
}

/// The five, chosen for being landscape and for keeping their detail at the
/// edges — the text window sits over the middle of the screen.
const SLOTS: &[Slot] = &[
    Slot {
        slug: "library",
        suits: "a library or study",
        source: Source::Commons("File:Interior of a Library - Google Art Project.jpg"),
    },
    Slot {
        slug: "campfire",
        suits: "a camp fire with figures around it",
        source: Source::Commons(
            "File:Soldiers at a campfire at night - Phillippe-Jaques de Louthenbourg.jpg",
        ),
    },
    Slot {
        slug: "tavern",
        suits: "a bar or tavern",
        // Daubigny, Interior of an Inn.
        source: Source::Met(337000),
    },
    Slot {
        slug: "parlour",
        suits: "a living room with chairs and a sofa",
        // Parlor from the William Moore House, Massachusetts.
        source: Source::Met(6879),
    },
    Slot {
        slug: "hall",
        suits: "a great hall or entrance",
        // Room from the Hart House, Ipswich, Massachusetts.
        source: Source::Met(6887),
    },
];

/// What was learned about a picture while fetching it.
struct Credit {
    slug: &'static str,
    suits: &'static str,
    title: String,
    artist: String,
    date: String,
    license: String,
    source: String,
    page: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let force = std::env::args().any(|a| a == "--force");
    if std::env::args().any(|a| a == "--doom") {
        return fetch_doom(force).await;
    }
    // Re-encode what is already here, without asking a museum for it again.
    // For when the size or the quality above changes: the art does not need
    // fetching a second time, it needs shrinking.
    if std::env::args().any(|a| a == "--reshape") {
        return reshape(&PathBuf::from(OUT_DIR));
    }
    let out = PathBuf::from(OUT_DIR);
    std::fs::create_dir_all(&out)?;

    let client = reqwest::Client::builder()
        // Both APIs ask callers to identify themselves.
        .user_agent("gom-fetch-art/0.1 (GOM server; room background art)")
        .timeout(std::time::Duration::from_secs(120))
        .build()?;

    let mut credits = Vec::new();
    let mut fetched = 0;
    let mut kept = 0;

    for slot in SLOTS {
        let path = out.join(format!("{}.jpg", slot.slug));
        let credit = match &slot.source {
            Source::Met(id) => met_credit(&client, *id, slot).await?,
            Source::Commons(title) => commons_credit(&client, title, slot).await?,
        };

        if path.exists() && !force {
            println!("  {:<9} already here", slot.slug);
            kept += 1;
            credits.push(credit);
            continue;
        }

        print!("  {:<9} fetching… ", slot.slug);
        std::io::stdout().flush().ok();
        let bytes = client
            .get(&credit.source)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;

        let (width, height) = save_scaled(&bytes, &path)?;
        println!("{width}x{height}, {} KiB", path.metadata()?.len() / 1024);
        fetched += 1;
        credits.push(credit);
    }

    write_credits(&out, &credits)?;
    println!("\n{fetched} fetched, {kept} already present. Credits written to {OUT_DIR}/CREDITS.md");
    if fetched == 0 && !force {
        println!("Pass --force to fetch them again.");
    }
    Ok(())
}

/// Decode, shrink if oversized, and write as JPEG.
/// Shrink every background already on disk to the current size and quality.
fn reshape(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for slot in SLOTS {
        let path = dir.join(format!("{}.jpg", slot.slug));
        let Ok(bytes) = std::fs::read(&path) else {
            println!("{}: not here, skipping", slot.slug);
            continue;
        };
        let before = bytes.len();
        let (width, height) = save_scaled(&bytes, &path)?;
        let after = std::fs::metadata(&path)?.len() as usize;
        println!(
            "{}: {}x{}, {} KB -> {} KB",
            slot.slug,
            width,
            height,
            before / 1024,
            after / 1024
        );
    }
    Ok(())
}

fn save_scaled(bytes: &[u8], path: &Path) -> Result<(u32, u32), Box<dyn std::error::Error>> {
    let image = image::load_from_memory(bytes)?;
    let (width, height) = (image.width(), image.height());
    let image = if width > MAX_WIDTH {
        let scaled_height = (height as f64 * MAX_WIDTH as f64 / width as f64).round() as u32;
        // Lanczos, because these are downscaled a long way and cheaper filters
        // turn fine detail — book spines, panelling — into mush.
        image.resize(MAX_WIDTH, scaled_height, FilterType::Lanczos3)
    } else {
        image
    };

    let mut file = std::fs::File::create(path)?;
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, QUALITY);
    encoder.encode_image(&image.to_rgb8())?;
    Ok((image.width(), image.height()))
}

async fn met_credit(
    client: &reqwest::Client,
    id: u64,
    slot: &'static Slot,
) -> Result<Credit, Box<dyn std::error::Error>> {
    let url = format!("https://collectionapi.metmuseum.org/public/collection/v1/objects/{id}");
    let object: Value = client.get(&url).send().await?.error_for_status()?.json().await?;

    // Refuse anything not actually free to use, rather than discovering the
    // problem later in a licence audit.
    if object["isPublicDomain"] != Value::Bool(true) {
        return Err(format!("Met object {id} is not public domain").into());
    }
    let image = object["primaryImage"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Met object {id} has no image"))?;

    Ok(Credit {
        slug: slot.slug,
        suits: slot.suits,
        title: text(&object["title"]),
        artist: {
            let a = text(&object["artistDisplayName"]);
            if a.is_empty() { "Unknown".to_string() } else { a }
        },
        date: text(&object["objectDate"]),
        license: "CC0 1.0 (Met Open Access)".to_string(),
        source: image.to_string(),
        page: text(&object["objectURL"]),
    })
}

async fn commons_credit(
    client: &reqwest::Client,
    title: &str,
    slot: &'static Slot,
) -> Result<Credit, Box<dyn std::error::Error>> {
    let url = format!(
        "https://commons.wikimedia.org/w/api.php?action=query&format=json\
         &titles={}&prop=imageinfo&iiprop=url|extmetadata",
        urlencode(title)
    );
    let body: Value = client.get(&url).send().await?.error_for_status()?.json().await?;
    let page = body["query"]["pages"]
        .as_object()
        .and_then(|pages| pages.values().next())
        .ok_or_else(|| format!("Commons has no page for {title}"))?;
    let info = &page["imageinfo"][0];
    let meta = &info["extmetadata"];

    let license = text(&meta["LicenseShortName"]["value"]);
    // Only public domain: anything with attribution or share-alike terms would
    // put obligations on everyone who runs a GOM server.
    if !license.to_lowercase().contains("public domain") {
        return Err(format!("{title} is {license}, not public domain").into());
    }

    let image = info["url"]
        .as_str()
        .ok_or_else(|| format!("{title} has no file URL"))?
        // The API decorates the URL with its own analytics parameters.
        .split('?')
        .next()
        .unwrap_or_default()
        .to_string();

    Ok(Credit {
        slug: slot.slug,
        suits: slot.suits,
        title: title.trim_start_matches("File:").trim_end_matches(".jpg").to_string(),
        artist: {
            let a = strip_markup(&text(&meta["Artist"]["value"]));
            if a.is_empty() { "Unknown".to_string() } else { a }
        },
        date: strip_markup(&text(&meta["DateTimeOriginal"]["value"])),
        license,
        source: image,
        page: text(&page["title"]).replace(' ', "_"),
    })
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().trim().to_string()
}

/// Commons metadata arrives as small fragments of HTML, and not tidy ones.
///
/// Two habits in particular need undoing: a name is often wrapped in a link
/// *and* repeated as its own text, giving "Unknown authorUnknown author"; and
/// dates carry a trailing Wikidata qualifier, giving
/// "1830sdate QS:P571,+1830-00-00T00:00:00Z/8".
fn strip_markup(html: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    undouble(&trim_qualifier(&text))
}

/// Cut a Wikidata qualifier off the end of a value.
fn trim_qualifier(text: &str) -> String {
    for marker in ["date QS:", "QS:P"] {
        if let Some(at) = text.find(marker) {
            return text[..at].trim().to_string();
        }
    }
    text.to_string()
}

/// Collapse a value that is the same text twice over.
fn undouble(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.len().is_multiple_of(2) && !trimmed.is_empty() {
        let (first, second) = trimmed.split_at(trimmed.len() / 2);
        if first == second {
            return first.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "%20".to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

fn write_credits(dir: &Path, credits: &[Credit]) -> std::io::Result<()> {
    let mut out = String::from(
        "# Room background art\n\n\
         Fetched by `cargo run --bin fetch-art`. Every work here is in the public\n\
         domain or released under CC0, so running a GOM server carries no\n\
         attribution obligation — these credits are recorded because knowing\n\
         where things came from is worth more than the licence requires.\n\n",
    );
    for c in credits {
        out.push_str(&format!(
            "## {}.jpg\n\n\
             Suits {}.\n\n\
             - **Title:** {}\n\
             - **Artist:** {}\n\
             - **Date:** {}\n\
             - **Licence:** {}\n\
             - **Source:** {}\n\
             - **Page:** {}\n\n",
            c.slug,
            c.suits,
            c.title,
            c.artist,
            if c.date.is_empty() { "unknown" } else { &c.date },
            c.license,
            c.source,
            c.page,
        ));
    }
    std::fs::write(dir.join("CREDITS.md"), out)
}

/// Freedoom Phase 2, for Doom in a room.
///
/// Not committed like the art: it is 28 MB, and a server nobody plays Doom on
/// has no use for it. It is BSD-licensed, so a copy may sit beside the server
/// and be served from it.
const FREEDOOM_ZIP: &str =
    "https://github.com/freedoom/freedoom/releases/download/v0.13.0/freedoom-0.13.0.zip";
const FREEDOOM_ENTRY: &str = "freedoom-0.13.0/freedoom2.wad";
/// What the file inside should hash to, so a changed or damaged download is
/// refused rather than handed to C to read.
const FREEDOOM_SHA256: &str = "a8772e088847032510d97ba2312406a6998f21cbab44d4ff10696faa9c0ecd4b";
/// Where `[doom] wad` looks by default.
const FREEDOOM_OUT: &str = "data/doom/freedoom2.wad";

async fn fetch_doom(force: bool) -> Result<(), Box<dyn std::error::Error>> {
    use sha2::Digest;
    let out = PathBuf::from(FREEDOOM_OUT);
    if out.exists() && !force {
        println!("{} is already here. Pass --force to fetch it again.", out.display());
        return Ok(());
    }
    println!("Fetching {FREEDOOM_ZIP}");
    let client = reqwest::Client::builder()
        .user_agent("gom-fetch-art/0.1 (GOM server; Freedoom)")
        .timeout(std::time::Duration::from_secs(600))
        .build()?;
    let zip = client.get(FREEDOOM_ZIP).send().await?.error_for_status()?.bytes().await?;
    let wad = unzip_one(&zip, FREEDOOM_ENTRY)?;
    let hash = sha2::Sha256::digest(&wad);
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    if hex != FREEDOOM_SHA256 {
        return Err(format!("{FREEDOOM_ENTRY} hashed to {hex}, not {FREEDOOM_SHA256}; not saved").into());
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let partial = out.with_extension("wad.partial");
    std::fs::write(&partial, &wad)?;
    std::fs::rename(&partial, &out)?;
    println!("Saved {} ({} bytes). Freedoom is BSD-licensed: https://freedoom.github.io", out.display(), wad.len());
    Ok(())
}

/// One file out of a zip, by name.
///
/// Enough of the format for a release archive and no more: the central
/// directory to find the entry, its local header to find the data, and
/// stored or deflated data. Anything else is refused.
fn unzip_one(zip: &[u8], name: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::Read;
    let u16_at = |at: usize| -> Result<usize, String> {
        zip.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| "truncated zip".to_string())
    };
    let u32_at = |at: usize| -> Result<usize, String> {
        zip.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .ok_or_else(|| "truncated zip".to_string())
    };
    // The end of central directory record, searched for from the end: it is
    // 22 bytes plus a comment of up to 64 KB.
    let end = (0..zip.len().saturating_sub(21))
        .rev()
        .take(22 + 65_536)
        .find(|&at| zip[at..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))
        .ok_or("not a zip")?;
    let entries = u16_at(end + 10)?;
    let mut at = u32_at(end + 16)?;
    for _ in 0..entries {
        if !zip[at..].starts_with(&[0x50, 0x4b, 0x01, 0x02]) {
            return Err("a damaged zip directory".into());
        }
        let method = u16_at(at + 10)?;
        let compressed = u32_at(at + 20)?;
        let size = u32_at(at + 24)?;
        let name_len = u16_at(at + 28)?;
        let extra_len = u16_at(at + 30)?;
        let comment_len = u16_at(at + 32)?;
        let local = u32_at(at + 42)?;
        let this = zip.get(at + 46..at + 46 + name_len).ok_or("truncated zip")?;
        if this == name.as_bytes() {
            let data = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
            let raw = zip.get(data..data + compressed).ok_or("truncated zip")?;
            let mut out = Vec::with_capacity(size);
            match method {
                0 => out.extend_from_slice(raw),
                8 => {
                    flate2::read::DeflateDecoder::new(raw).read_to_end(&mut out)?;
                }
                other => return Err(format!("compression method {other} is not one this reads").into()),
            }
            if out.len() != size {
                return Err("the file came out the wrong size".into());
            }
            return Ok(out);
        }
        at += 46 + name_len + extra_len + comment_len;
    }
    Err(format!("{name} is not in the zip").into())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_stripped() {
        assert_eq!(strip_markup("<a href=\"x\">Rembrandt</a>"), "Rembrandt");
        assert_eq!(strip_markup("  spaced   out  "), "spaced out");
    }

    #[test]
    fn a_doubled_name_is_collapsed() {
        // Commons wraps a name in a link and repeats it as bare text.
        assert_eq!(strip_markup("Unknown authorUnknown author"), "Unknown author");
        // But a genuine repetition of different halves is left alone.
        assert_eq!(strip_markup("Anton von Werner"), "Anton von Werner");
        assert_eq!(strip_markup("abab"), "ab");
    }

    #[test]
    fn a_wikidata_qualifier_is_cut_off_a_date() {
        assert_eq!(
            strip_markup("1830sdate QS:P571,+1830-00-00T00:00:00Z/8"),
            "1830s"
        );
        assert_eq!(strip_markup("ca. 1811"), "ca. 1811");
    }

    #[test]
    fn urls_are_encoded_for_the_api() {
        assert_eq!(
            urlencode("File:A B.jpg"),
            "File%3AA%20B.jpg"
        );
    }

    #[test]
    fn every_slot_has_a_distinct_slug() {
        let mut seen = std::collections::HashSet::new();
        for slot in SLOTS {
            assert!(seen.insert(slot.slug), "{} appears twice", slot.slug);
            assert!(!slot.suits.is_empty());
        }
        assert_eq!(SLOTS.len(), 5);
    }
}
