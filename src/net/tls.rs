//! TLS on the shared port.
//!
//! A TLS connection is not a protocol in its own right here — it is a wrapper
//! around one. Once the handshake finishes, what is inside is classified all
//! over again, so the single port carries plain telnet, telnet over TLS, HTTP
//! and HTTPS alike.
//!
//! For development the server will make its own certificate rather than
//! refusing to start. That certificate is self-signed, so browsers will warn
//! about it; point `[tls] cert` and `key` at a real one in production.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;

use crate::config::Config;

/// Names a generated development certificate is valid for.
const DEV_SUBJECT_NAMES: &[&str] = &["localhost", "127.0.0.1", "::1"];

/// Where a certificate is looked for, in order.
///
/// A named pair in the configuration is the only candidate: an operator who has
/// said where the certificate is should not have the server quietly use a
/// different one because a file turned up in the working directory.
///
/// Otherwise, beside the server and then in the data directory. The first is
/// so that dropping a real certificate next to the binary is the whole of the
/// work; the second is where a generated one lives, and searching it is what
/// stops every restart from making a new self-signed certificate and asking
/// everybody to trust it again.
/// Where a certificate is looked for, in order, with "beside the server"
/// spelled out rather than assumed.
///
/// Only the tests pass anything but the working directory, and they have to:
/// the point of the first candidate is that it is wherever the server was
/// started, which for a test is the checkout — and a real certificate sitting
/// there is exactly what these tests found. A test that depends on what is
/// lying in the working directory is not a test.
fn candidates_in(config: &Config, here: &Path) -> Vec<(PathBuf, PathBuf)> {
    if let (Some(cert), Some(key)) = (&config.tls.cert, &config.tls.key) {
        return vec![(cert.clone(), key.clone())];
    }
    vec![
        (here.join("cert.pem"), here.join("key.pem")),
        (
            config.db.dir.join("cert.pem"),
            config.db.dir.join("key.pem"),
        ),
    ]
}

/// Where a generated certificate is written: the last place it would be looked
/// for, so the next start finds it rather than making another.
fn generation_target(config: &Config, here: &Path) -> (PathBuf, PathBuf) {
    candidates_in(config, here)
        .pop()
        .expect("there is always at least one candidate")
}

/// Read the certificate and key, making them if none is to be found.
///
/// Returns PEM text rather than parsed material so the generating and loading
/// paths converge immediately and cannot drift apart.
fn load_or_generate(config: &Config) -> Result<(String, String)> {
    load_or_generate_in(config, Path::new("."))
}

fn load_or_generate_in(config: &Config, here: &Path) -> Result<(String, String)> {
    for (cert_path, key_path) in candidates_in(config, here) {
        match (fs::read_to_string(&cert_path), fs::read_to_string(&key_path)) {
            (Ok(cert), Ok(key)) => {
                tracing::info!(cert = %cert_path.display(), "loaded TLS certificate");
                return Ok((cert, key));
            }
            // Neither is here. Try the next place.
            (Err(a), Err(b))
                if a.kind() == io::ErrorKind::NotFound && b.kind() == io::ErrorKind::NotFound =>
            {
                continue;
            }
            // One of the pair is here and the other is not. Almost always a
            // half-finished install or a renewal that wrote one file — and
            // falling back to a self-signed certificate here would hide that
            // for as long as it took somebody to notice the browser warning.
            (cert, key) => {
                let (missing, found) = if cert.is_err() {
                    (&cert_path, &key_path)
                } else {
                    (&key_path, &cert_path)
                };
                let why = cert.err().or(key.err()).map(|e| e.to_string()).unwrap_or_default();
                anyhow::bail!(
                    "found {} but not {}: {why}. A certificate and its key go \
                     together, so this is left alone rather than quietly \
                     replaced with a self-signed one.",
                    found.display(),
                    missing.display()
                );
            }
        }
    }

    let (cert_path, key_path) = generation_target(config, here);
    anyhow::ensure!(
        config.tls.self_signed,
        "no certificate found (looked for {}) and tls.self_signed is off",
        candidates_in(config, here)
            .iter()
            .map(|(c, _)| c.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let (cert, key) = generate_self_signed()?;
    // Written next to each other, so a restart reuses the same certificate and
    // a browser that was told to trust it stays happy.
    write_private(&cert_path, &cert)?;
    write_private(&key_path, &key)?;
    tracing::warn!(
        cert = %cert_path.display(),
        "generated a self-signed certificate; browsers will warn about it"
    );
    Ok((cert, key))
}

/// The certificate the server is currently serving, and the ability to change
/// it without stopping.
///
/// The acceptor used to be built once at startup, which meant a renewed
/// certificate did not take effect until somebody restarted the whole server —
/// and restarting is precisely what this half of GOM exists not to do. Now it
/// is held behind a lock and swapped.
///
/// **The swap only ever happens after a successful parse.** A renewal writes
/// two files, and a reload that landed between them would otherwise take TLS
/// down until somebody noticed. A reload that fails leaves the certificate
/// that is working exactly where it is and says what went wrong.
pub struct Certificates {
    /// The settings the files are found by. Replaced when God changes them.
    config: RwLock<Arc<Config>>,
    current: RwLock<Option<Arc<ServerConfig>>>,
}

impl Certificates {
    /// Prepare the certificate at startup.
    ///
    /// A certificate problem is reported and TLS is left off, rather than the
    /// server refusing to start: the same port also carries plain telnet and
    /// HTTP, and taking those down over a certificate would be a worse failure
    /// than serving them without TLS and saying so loudly.
    pub fn load(config: Arc<Config>) -> Arc<Certificates> {
        let enabled = config.tls.enabled;
        let certificates = Arc::new(Certificates {
            config: RwLock::new(config),
            current: RwLock::new(None),
        });
        if !enabled {
            return certificates;
        }
        if let Err(e) = certificates.reload() {
            tracing::error!(error = %e, "TLS disabled: could not prepare a certificate");
        }
        certificates
    }

    /// Read the files again and start using what they say.
    ///
    /// This is what a renewal needs, and what `@reload` triggers: the world
    /// is replaced often, certificates change rarely, and neither should have
    /// to wait for the other.
    pub fn reload(&self) -> Result<()> {
        let config = self
            .config
            .read()
            .map(|c| Arc::clone(&c))
            .map_err(|_| anyhow::anyhow!("the settings lock is poisoned"))?;
        anyhow::ensure!(config.tls.enabled, "TLS is turned off in the server settings");
        let (cert_pem, key_pem) = load_or_generate(&config)?;
        // Parsed before anything is swapped, so a half-written file during a
        // renewal cannot leave the server without a certificate.
        let prepared = Arc::new(server_config(&cert_pem, &key_pem)?);
        match self.current.write() {
            Ok(mut held) => {
                let replacing = held.is_some();
                *held = Some(prepared);
                if replacing {
                    tracing::info!("TLS certificate reloaded");
                }
                Ok(())
            }
            Err(_) => anyhow::bail!("the certificate lock is poisoned"),
        }
    }

    /// New TLS settings: turned off, or the certificate read again by them.
    ///
    /// Turning TLS off stops it at once. Anything else is a reload, and as with
    /// every reload, one that fails leaves what was serving where it is.
    pub fn adopt(&self, config: Arc<Config>) -> Result<()> {
        let enabled = config.tls.enabled;
        if let Ok(mut held) = self.config.write() {
            *held = config;
        }
        if !enabled {
            if let Ok(mut current) = self.current.write() {
                *current = None;
            }
            return Ok(());
        }
        self.reload()
    }

    /// An acceptor for one connection, or `None` when there is no certificate.
    pub fn acceptor(&self) -> Option<TlsAcceptor> {
        let held = self.current.read().ok()?;
        held.as_ref().map(|c| TlsAcceptor::from(Arc::clone(c)))
    }

    /// Whether TLS is actually being served, as against merely asked for.
    pub fn ready(&self) -> bool {
        self.current.read().is_ok_and(|held| held.is_some())
    }

    /// Build a holder around a certificate already in hand. For tests.
    #[cfg(test)]
    pub fn from_config(config: Arc<Config>, prepared: ServerConfig) -> Arc<Certificates> {
        Arc::new(Certificates {
            config: RwLock::new(config),
            current: RwLock::new(Some(Arc::new(prepared))),
        })
    }
}

/// Make a self-signed certificate valid for the usual local names.
pub fn generate_self_signed() -> Result<(String, String)> {
    let names: Vec<String> = DEV_SUBJECT_NAMES.iter().map(|s| s.to_string()).collect();
    let issued = rcgen::generate_simple_self_signed(names)
        .context("generating a self-signed certificate")?;
    Ok((issued.cert.pem(), issued.signing_key.serialize_pem()))
}

/// Write a file only the owner can read. A private key must not be world
/// readable, and creating it correctly is safer than fixing it afterwards.
fn write_private(path: &Path, contents: &str) -> Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        file.write_all(contents.as_bytes())
            .with_context(|| format!("writing {}", path.display()))?;
    }
    #[cfg(not(unix))]
    fs::write(path, contents).with_context(|| format!("writing {}", path.display()))?;

    Ok(())
}

/// Parse PEM material into a rustls server configuration.
pub fn server_config(cert_pem: &str, key_pem: &str) -> Result<ServerConfig> {
    let certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut cert_pem.as_bytes())
            .collect::<Result<_, _>>()
            .context("parsing the certificate chain")?;
    anyhow::ensure!(!certs.is_empty(), "the certificate file holds no certificates");

    let key: PrivateKeyDer<'static> =
        rustls_pemfile::private_key(&mut key_pem.as_bytes())
            .context("parsing the private key")?
            .ok_or_else(|| anyhow::anyhow!("the key file holds no private key"))?;

    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("building the TLS configuration")?;
    // Offered so that a browser names itself during the handshake. Every HTTP
    // client asks for an application protocol and no MUD client does, which is
    // how a silent connection inside TLS can be told apart: see `serve`. Only
    // HTTP/1.1, because that is all hyper is set up to speak here.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A scratch directory that removes itself.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gom-tls-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A config naming an explicit pair, which is also what the test harness
    /// and any real deployment do.
    fn config_in(dir: &TempDir) -> Config {
        let mut c = Config::default();
        c.tls.cert = Some(dir.0.join("cert.pem"));
        c.tls.key = Some(dir.0.join("key.pem"));
        c
    }

    fn cert_of(config: &Config) -> PathBuf {
        config.tls.cert.clone().expect("a named certificate")
    }

    fn key_of(config: &Config) -> PathBuf {
        config.tls.key.clone().expect("a named key")
    }

    #[test]
    fn a_generated_certificate_is_usable() {
        let (cert, key) = generate_self_signed().unwrap();
        assert!(cert.contains("BEGIN CERTIFICATE"), "{cert}");
        assert!(key.contains("PRIVATE KEY"), "{key}");
        // The real proof: rustls accepts it.
        server_config(&cert, &key).unwrap();
    }

    #[test]
    fn missing_material_is_generated_and_written() {
        let dir = TempDir::new("gen");
        let config = config_in(&dir);
        assert!(!cert_of(&config).exists());

        let (cert, _) = load_or_generate(&config).unwrap();
        assert!(cert_of(&config).exists());
        assert!(key_of(&config).exists());
        assert!(cert.contains("BEGIN CERTIFICATE"));
    }

    #[test]
    fn a_generated_certificate_is_reused_on_the_next_start() {
        // Otherwise every restart would hand browsers a different certificate
        // and undo whatever trust the operator had granted.
        let dir = TempDir::new("reuse");
        let config = config_in(&dir);
        let (first, _) = load_or_generate(&config).unwrap();
        let (second, _) = load_or_generate(&config).unwrap();
        assert_eq!(first, second);
    }

    #[cfg(unix)]
    #[test]
    fn the_private_key_is_not_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("perms");
        let config = config_in(&dir);
        load_or_generate(&config).unwrap();
        let mode = fs::metadata(key_of(&config)).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "key is readable by others: {mode:o}");
    }

    #[test]
    fn generation_can_be_refused() {
        let dir = TempDir::new("norefuse");
        let mut config = config_in(&dir);
        config.tls.self_signed = false;
        let err = load_or_generate(&config).unwrap_err().to_string();
        assert!(err.contains("self_signed is off"), "{err}");
        assert!(!cert_of(&config).exists());
    }

    #[test]
    fn damaged_material_is_reported_rather_than_silently_regenerated() {
        let dir = TempDir::new("damaged");
        let config = config_in(&dir);
        fs::write(cert_of(&config), "this is not a certificate").unwrap();
        fs::write(key_of(&config), "nor is this a key").unwrap();
        // It loads as text; the failure surfaces when rustls tries to use it.
        let (cert, key) = load_or_generate(&config).unwrap();
        let err = server_config(&cert, &key).unwrap_err().to_string();
        assert!(err.contains("no certificates"), "{err}");
    }

    #[test]
    fn an_acceptor_can_be_built_from_nothing() {
        let dir = TempDir::new("acceptor");
        let config = Arc::new(config_in(&dir));
        let certificates = Certificates::load(config);
        assert!(certificates.ready(), "no certificate was prepared");
        assert!(certificates.acceptor().is_some());
    }

    /// A config that names nothing, so the search runs. `db.dir` is the second
    /// place looked in, which is what these exercise — the first is the
    /// working directory, and a test must not depend on what is lying in it.
    /// A config that names nothing, so the search runs — and a "here" of its
    /// own, because the real first candidate is the working directory and
    /// these tests run in a checkout that may well have a certificate in it.
    /// One did, and these three found it.
    fn searching_config(dir: &TempDir) -> Config {
        let mut c = Config::default();
        c.db.dir = dir.0.join("data");
        std::fs::create_dir_all(&c.db.dir).unwrap();
        c
    }

    #[test]
    fn a_certificate_that_is_simply_there_is_used_without_being_configured() {
        // The whole point: drop a real certificate beside the server and it is
        // used, with nothing to configure.
        let dir = TempDir::new("found");
        let config = searching_config(&dir);
        let (mine, my_key) = generate_self_signed().unwrap();
        fs::write(dir.0.join("cert.pem"), &mine).unwrap();
        fs::write(dir.0.join("key.pem"), &my_key).unwrap();

        let (cert, key) = load_or_generate_in(&config, &dir.0).unwrap();
        assert_eq!(cert, mine, "it made a new one instead of using mine");
        assert_eq!(key, my_key);
    }

    #[test]
    fn with_nothing_to_find_it_falls_back_to_making_one() {
        let dir = TempDir::new("fallback");
        let config = searching_config(&dir);
        let (cert, _) = load_or_generate_in(&config, &dir.0).unwrap();
        assert!(cert.contains("BEGIN CERTIFICATE"));
        // Written where it will be found next time, not somewhere it will be
        // made again from scratch on every start.
        assert!(config.db.dir.join("cert.pem").exists());
        let (again, _) = load_or_generate_in(&config, &dir.0).unwrap();
        assert_eq!(cert, again);
    }

    #[test]
    fn a_named_certificate_turns_the_search_off() {
        // An operator who has said where the certificate is should not have
        // the server quietly use a different one because a file turned up in
        // the working directory.
        let dir = TempDir::new("named");
        let mut config = searching_config(&dir);
        let named = dir.0.join("elsewhere");
        fs::create_dir_all(&named).unwrap();
        config.tls.cert = Some(named.join("cert.pem"));
        config.tls.key = Some(named.join("key.pem"));

        // A pair sitting in the place the search *would* have looked.
        let (decoy, decoy_key) = generate_self_signed().unwrap();
        fs::write(dir.0.join("cert.pem"), &decoy).unwrap();
        fs::write(dir.0.join("key.pem"), &decoy_key).unwrap();

        let (cert, _) = load_or_generate_in(&config, &dir.0).unwrap();
        assert_ne!(cert, decoy, "the search ran even though a path was named");
        assert!(named.join("cert.pem").exists());
    }

    #[test]
    fn half_a_pair_is_reported_rather_than_quietly_replaced() {
        // A renewal that wrote one file, or a half-finished install. Falling
        // back to a self-signed certificate here would hide it for as long as
        // it took somebody to notice the browser warning.
        let dir = TempDir::new("half");
        let config = searching_config(&dir);
        let (cert, _) = generate_self_signed().unwrap();
        fs::write(dir.0.join("cert.pem"), &cert).unwrap();

        let refused = load_or_generate_in(&config, &dir.0).unwrap_err().to_string();
        assert!(refused.contains("cert.pem"), "{refused}");
        assert!(refused.contains("key.pem"), "{refused}");
        assert!(
            !dir.0.join("key.pem").exists(),
            "it made a key to go with somebody else's certificate"
        );
    }

    #[test]
    fn a_reload_picks_up_a_renewed_certificate() {
        let dir = TempDir::new("renew");
        let config = Arc::new(config_in(&dir));
        let certificates = Certificates::load(Arc::clone(&config));
        assert!(certificates.ready());

        let (renewed, renewed_key) = generate_self_signed().unwrap();
        fs::write(cert_of(&config), &renewed).unwrap();
        fs::write(key_of(&config), &renewed_key).unwrap();
        certificates.reload().expect("the renewed pair should load");
        assert!(certificates.acceptor().is_some());
    }

    #[test]
    fn a_reload_that_fails_leaves_the_working_certificate_serving() {
        // The case this design exists for. A renewal writes two files, and a
        // reload landing between them must not take TLS down until somebody
        // notices — so the swap happens only after a successful parse.
        let dir = TempDir::new("midwrite");
        let config = Arc::new(config_in(&dir));
        let certificates = Certificates::load(Arc::clone(&config));
        assert!(certificates.ready(), "nothing was serving to begin with");

        fs::write(cert_of(&config), "half a file, mid-renewal").unwrap();
        let refused = certificates.reload().unwrap_err();
        assert!(
            certificates.ready(),
            "a bad reload took TLS down: {refused}"
        );
        assert!(certificates.acceptor().is_some());
    }

    #[test]
    fn turning_tls_off_leaves_nothing_serving() {
        let dir = TempDir::new("off");
        let mut config = config_in(&dir);
        config.tls.enabled = false;
        let certificates = Certificates::load(Arc::new(config));
        assert!(!certificates.ready());
        assert!(certificates.acceptor().is_none());
        // And says so plainly rather than pretending to reload.
        assert!(certificates.reload().is_err());
    }

    #[test]
    fn a_key_that_does_not_match_the_certificate_is_refused() {
        let (cert, _) = generate_self_signed().unwrap();
        let (_, other_key) = generate_self_signed().unwrap();
        assert!(server_config(&cert, &other_key).is_err());
    }
}
