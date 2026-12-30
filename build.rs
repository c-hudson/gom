//! Build the page into the server.
//!
//! Everything under `web/` is written into a table the server is compiled
//! with, so a host needs the one binary and nothing beside it. A server that
//! read its page from a folder next to it could be given a new binary and an
//! old folder, and would then serve a page from before the features the
//! binary has — which is exactly what happened the first time GOM was put on
//! another machine.
//!
//! Each file's tag — a hash of its bytes, the ETag and what `/version`
//! reports — is worked out by the server from the bytes it was built with
//! (`web_assets`), not here: a tag written down beside the bytes could only
//! ever be as current as the last time this script ran, and a tag that stayed
//! behind its file would be a browser told "you already have it" about a file
//! it has never seen.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("web");
    println!("cargo:rerun-if-changed={}", root.display());

    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    files.sort();

    let mut table = String::from("pub static ASSETS: &[(&str, &[u8])] = &[\n");
    for (relative, path) in &files {
        println!("cargo:rerun-if-changed={}", path.display());
        let _ = writeln!(
            table,
            "    ({relative:?}, include_bytes!({:?})),",
            path.display().to_string()
        );
    }
    table.push_str("];\n");

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("web_assets.rs");
    std::fs::write(out, table).unwrap();
}

/// Every file under `dir`, with its path relative to `root` written the way a
/// URL writes it.
fn walk(root: &Path, dir: &Path, into: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // Directories are watched too, so a file added to one is noticed.
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // Editors' leftovers and hidden files are not part of the page.
        if name.starts_with('.') || name.ends_with('~') {
            continue;
        }
        if path.is_dir() {
            walk(root, &path, into);
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            into.push((relative, path));
        }
    }
}
