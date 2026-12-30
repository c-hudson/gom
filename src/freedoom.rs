//! Freedoom Phase 2: the game data Doom in a room plays.
//!
//! Not built into the server as the page is. It is 28 MB, a server nobody plays
//! Doom on has no use for it, and it is BSD-licensed and published at a fixed
//! address — so it is fetched the first time somebody wants it, and checked
//! against the hash it should have before anything reads it.
//!
//! Shared with `fetch-art --doom`, which does the same thing by hand.

/// Freedoom Phase 2, for Doom in a room.
///
/// Not committed like the art: it is 28 MB, and a server nobody plays Doom on
/// has no use for it. It is BSD-licensed, so a copy may sit beside the server
/// and be served from it.
pub const ZIP: &str =
    "https://github.com/freedoom/freedoom/releases/download/v0.13.0/freedoom-0.13.0.zip";
const ENTRY: &str = "freedoom-0.13.0/freedoom2.wad";
/// What the file inside should hash to, so a changed or damaged download is
/// refused rather than handed to C to read.
const SHA256: &str = "a8772e088847032510d97ba2312406a6998f21cbab44d4ff10696faa9c0ecd4b";

/// Fetch Freedoom, check it, and put it at `out`. Returns its size.
///
/// Written beside `out` first and renamed into place, so a download that stops
/// halfway never leaves a file where Doom will look for one.
pub async fn fetch(out: &std::path::Path) -> Result<usize, String> {
    use sha2::Digest;
    let client = reqwest::Client::builder()
        .user_agent("gom/0.1 (GOM server; Freedoom)")
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;
    let zip = client
        .get(ZIP)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    let wad = unzip_one(&zip, ENTRY)?;
    let hex: String = sha2::Sha256::digest(&wad).iter().map(|b| format!("{b:02x}")).collect();
    if hex != SHA256 {
        return Err(format!("{ENTRY} hashed to {hex}, not {SHA256}; not saved"));
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let partial = out.with_extension("wad.partial");
    std::fs::write(&partial, &wad).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, out).map_err(|e| e.to_string())?;
    Ok(wad.len())
}

/// One file out of a zip, by name.
///
/// Enough of the format for a release archive and no more: the central
/// directory to find the entry, its local header to find the data, and
/// stored or deflated data. Anything else is refused.
fn unzip_one(zip: &[u8], name: &str) -> Result<Vec<u8>, String> {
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
                    flate2::read::DeflateDecoder::new(raw).read_to_end(&mut out).map_err(|e| e.to_string())?;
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
