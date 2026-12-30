//! The page, built into the server. See `build.rs`.
//!
//! Every file that used to be read out of a `web` folder beside the server is
//! here instead, so the binary is the whole of what a host needs. A folder can
//! still be served in its place while working on the page — `[web] dev_root` —
//! but nothing looks for one unless it has been asked to.

use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

/// Every file's tag, in the order of [`ASSETS`], worked out once from the
/// bytes this program was built with.
///
/// From the bytes and nothing else. A tag computed beside them at build time
/// is only as current as the last run of the build script, and one that fell
/// behind its file would answer a browser's "I have this one" with a 304 for
/// a file it has never seen — the old page kept until a hard reload. The page
/// is a couple of megabytes; hashing it once costs a few milliseconds.
fn tags() -> &'static [String] {
    static TAGS: OnceLock<Vec<String>> = OnceLock::new();
    TAGS.get_or_init(|| ASSETS.iter().map(|(_, bytes)| format!("{:016x}", fnv1a(bytes))).collect())
}

/// FNV-1a, 64 bits: small, needs nothing, and a tag only has to change when
/// the bytes do.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// One file of the page.
#[derive(Debug, Clone, Copy)]
pub struct Asset {
    pub bytes: &'static [u8],
    /// A hash of the bytes: the ETag, and what `/version` compares.
    pub tag: &'static str,
    pub content_type: &'static str,
}

/// A file of the page by its path, as a URL writes it without the leading
/// slash: `app.js`, `assets/backgrounds/hall.jpg`.
pub fn get(path: &str) -> Option<Asset> {
    let path = path.strip_prefix('/').unwrap_or(path);
    ASSETS
        .binary_search_by(|(name, _)| (*name).cmp(path))
        .ok()
        .map(|at| {
            let (name, bytes) = ASSETS[at];
            Asset {
                bytes,
                tag: tags()[at].as_str(),
                content_type: crate::net::http::content_type(name),
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_of_the_page_is_built_in() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
        for name in [
            "index.html",
            "login.html",
            "app.js",
            "shell.js",
            "desktop.css",
            "emoji.json",
            "assets/backgrounds/library.jpg",
            "assets/icons/bell.svg",
        ] {
            let asset = get(name).unwrap_or_else(|| panic!("{name} is not built in"));
            assert_eq!(asset.bytes, std::fs::read(root.join(name)).unwrap().as_slice(), "{name}");
        }
        assert!(get("/app.js").is_some(), "a leading slash is a path too");
        assert_eq!(get("app.js").unwrap().content_type, "application/javascript; charset=utf-8");
        assert!(get("nothing-here.js").is_none());
    }

    #[test]
    fn a_tag_changes_with_the_bytes_and_only_with_them() {
        let tags: std::collections::HashSet<&str> = tags().iter().map(String::as_str).collect();
        assert_eq!(tags.len(), ASSETS.len(), "two different files share a tag");
    }

    #[test]
    fn a_tag_is_the_hash_of_the_bytes_that_are_served() {
        // Not of whatever the file held when something last wrote a tag down.
        for (name, bytes) in ASSETS {
            let served = get(name).unwrap();
            assert_eq!(served.tag, format!("{:016x}", fnv1a(bytes)), "{name}");
            assert_eq!(served.bytes, *bytes, "{name}");
        }
    }
}
