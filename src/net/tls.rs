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
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;

use crate::config::Config;

/// Names a generated development certificate is valid for.
const DEV_SUBJECT_NAMES: &[&str] = &["localhost", "127.0.0.1", "::1"];

/// Build the acceptor, generating a development certificate if needed.
pub fn acceptor(config: &Config) -> Result<TlsAcceptor> {
    let (cert_pem, key_pem) = load_or_generate(config)?;
    let server_config = server_config(&cert_pem, &key_pem)?;
    Ok(TlsAcceptor::from(Arc::new(server_config)))
}

/// Read the configured certificate and key, making them if they are missing.
///
/// Returns PEM text rather than parsed material so the generating and loading
/// paths converge immediately and cannot drift apart.
fn load_or_generate(config: &Config) -> Result<(String, String)> {
    let cert_path = &config.tls.cert;
    let key_path = &config.tls.key;

    match (fs::read_to_string(cert_path), fs::read_to_string(key_path)) {
        (Ok(cert), Ok(key)) => {
            tracing::info!(cert = %cert_path.display(), "loaded TLS certificate");
            return Ok((cert, key));
        }
        (Err(e), _) | (_, Err(e)) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).with_context(|| {
                format!("reading TLS material from {}", cert_path.display())
            });
        }
        _ => {}
    }

    anyhow::ensure!(
        config.tls.self_signed,
        "no certificate at {} and tls.self_signed is off",
        cert_path.display()
    );

    let (cert, key) = generate_self_signed()?;
    // Written next to each other, so a restart reuses the same certificate and
    // a browser that was told to trust it stays happy.
    write_private(cert_path, &cert)?;
    write_private(key_path, &key)?;
    tracing::warn!(
        cert = %cert_path.display(),
        "generated a self-signed certificate; browsers will warn about it"
    );
    Ok((cert, key))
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

    ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("building the TLS configuration")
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

    fn config_in(dir: &TempDir) -> Config {
        let mut c = Config::default();
        c.tls.cert = dir.0.join("cert.pem");
        c.tls.key = dir.0.join("key.pem");
        c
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
        assert!(!config.tls.cert.exists());

        let (cert, _) = load_or_generate(&config).unwrap();
        assert!(config.tls.cert.exists());
        assert!(config.tls.key.exists());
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
        let mode = fs::metadata(&config.tls.key).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "key is readable by others: {mode:o}");
    }

    #[test]
    fn generation_can_be_refused() {
        let dir = TempDir::new("norefuse");
        let mut config = config_in(&dir);
        config.tls.self_signed = false;
        let err = load_or_generate(&config).unwrap_err().to_string();
        assert!(err.contains("self_signed is off"), "{err}");
        assert!(!config.tls.cert.exists());
    }

    #[test]
    fn damaged_material_is_reported_rather_than_silently_regenerated() {
        let dir = TempDir::new("damaged");
        let config = config_in(&dir);
        fs::write(&config.tls.cert, "this is not a certificate").unwrap();
        fs::write(&config.tls.key, "nor is this a key").unwrap();
        // It loads as text; the failure surfaces when rustls tries to use it.
        let (cert, key) = load_or_generate(&config).unwrap();
        let err = server_config(&cert, &key).unwrap_err().to_string();
        assert!(err.contains("no certificates"), "{err}");
    }

    #[test]
    fn an_acceptor_can_be_built_from_nothing() {
        let dir = TempDir::new("acceptor");
        let config = config_in(&dir);
        acceptor(&config).unwrap();
    }

    #[test]
    fn a_key_that_does_not_match_the_certificate_is_refused() {
        let (cert, _) = generate_self_signed().unwrap();
        let (_, other_key) = generate_self_signed().unwrap();
        assert!(server_config(&cert, &other_key).is_err());
    }
}
