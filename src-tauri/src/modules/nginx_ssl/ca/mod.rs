//! Local trusted CA, mkcert-style — but generated in-process with `rcgen` rather than
//! shelling out to the `mkcert` binary (see the plan: this machine's own state, certs
//! on disk with no `mkcert` binary installed, is exactly the failure mode that
//! justifies the choice). Root CA key generation needs no elevation; only installing
//! the resulting cert into the OS/browser trust stores does (see `crate::elevate`).

pub mod leaf;

use rcgen::{BasicConstraints, Certificate, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use time::{Duration, OffsetDateTime};

const CA_COMMON_NAME: &str = "DevsPro Local Development CA";
const CA_VALID_YEARS: i64 = 10;

fn root_cert_path(certs_dir: &Path) -> PathBuf {
    certs_dir.join("rootCA.pem")
}

fn root_key_path(certs_dir: &Path) -> PathBuf {
    certs_dir.join("rootCA-key.pem")
}

/// Sidecar file recording the root CA's expiry as RFC3339, written once at creation
/// time. Avoids pulling in an X.509 parsing crate just to read a date back out of a
/// PEM we already know the expiry of when we create it.
fn root_expiry_path(certs_dir: &Path) -> PathBuf {
    certs_dir.join("rootCA-expiry.txt")
}

#[derive(Debug, Serialize)]
pub struct CaStatus {
    pub exists: bool,
    pub not_after: Option<String>,
    /// Whether the OS trust store holds this CA (so browsers that read it trust
    /// the sites' certificates). None when there is no CA, or this OS can't be
    /// checked.
    pub trusted: Option<bool>,
    /// Where it was found: `LocalMachine\Root`, `CurrentUser\Root`, or the
    /// Linux bundle file.
    pub trusted_in: Option<String>,
}

pub fn status(certs_dir: &Path) -> CaStatus {
    if !root_cert_path(certs_dir).exists() {
        return CaStatus {
            exists: false,
            not_after: None,
            trusted: None,
            trusted_in: None,
        };
    }
    let not_after = fs::read_to_string(root_expiry_path(certs_dir)).ok();
    let trust = root_der(certs_dir).and_then(|der| trust_store(&der));
    CaStatus {
        exists: true,
        not_after,
        trusted: trust.as_ref().map(Option::is_some),
        trusted_in: trust.flatten(),
    }
}

/// The root certificate's DER bytes, from its PEM.
fn root_der(certs_dir: &Path) -> Option<Vec<u8>> {
    use base64::Engine;
    let pem = fs::read_to_string(root_cert_path(certs_dir)).ok()?;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// Which OS trust store holds the certificate: Some(None) when none does, None
/// when it can't be checked. Windows: the Root store of the machine or the
/// user (what `ssl_ca_install`'s `certutil -addstore Root` writes, and what
/// Chrome and Edge read).
#[cfg(windows)]
fn trust_store(der: &[u8]) -> Option<Option<String>> {
    use windows_sys::Win32::Security::Cryptography::{
        CertCloseStore, CertCreateCertificateContext, CertFindCertificateInStore, CertFreeCertificateContext,
        CertOpenStore, CERT_FIND_EXISTING, CERT_STORE_OPEN_EXISTING_FLAG, CERT_STORE_PROV_SYSTEM_W,
        CERT_STORE_READONLY_FLAG, CERT_SYSTEM_STORE_CURRENT_USER, CERT_SYSTEM_STORE_LOCAL_MACHINE, PKCS_7_ASN_ENCODING,
        X509_ASN_ENCODING,
    };
    let encoding = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    // SAFETY: `der` is valid for its length; the context is freed below.
    let cert = unsafe { CertCreateCertificateContext(encoding, der.as_ptr(), der.len() as u32) };
    if cert.is_null() {
        return None;
    }
    let root: Vec<u16> = "ROOT\0".encode_utf16().collect();
    let mut found = None;
    for (location, name) in [
        (CERT_SYSTEM_STORE_LOCAL_MACHINE, r"LocalMachine\Root"),
        (CERT_SYSTEM_STORE_CURRENT_USER, r"CurrentUser\Root"),
    ] {
        let flags = location | CERT_STORE_READONLY_FLAG | CERT_STORE_OPEN_EXISTING_FLAG;
        // SAFETY: `root` is a NUL-terminated UTF-16 name that outlives the call.
        let store = unsafe { CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, flags, root.as_ptr().cast()) };
        if store.is_null() {
            continue;
        }
        // SAFETY: `store` and `cert` are live; a hit is freed right away.
        let hit = unsafe {
            CertFindCertificateInStore(store, encoding, 0, CERT_FIND_EXISTING, cert.cast(), std::ptr::null())
        };
        let present = !hit.is_null();
        // SAFETY: each handle is ours and released exactly once.
        unsafe {
            if present {
                CertFreeCertificateContext(hit);
            }
            CertCloseStore(store, 0);
        }
        if present {
            found = Some(name.to_string());
            break;
        }
    }
    // SAFETY: created above, freed once.
    unsafe { CertFreeCertificateContext(cert) };
    Some(found)
}

/// Linux: the system bundle `update-ca-certificates` (which `ssl_ca_install`
/// runs) rebuilds, or its Fedora/Arch counterparts.
#[cfg(target_os = "linux")]
fn trust_store(der: &[u8]) -> Option<Option<String>> {
    use base64::Engine;
    const BUNDLES: [&str; 3] =
        ["/etc/ssl/certs/ca-certificates.crt", "/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/cert.pem"];
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut checked = false;
    for bundle in BUNDLES {
        let Ok(text) = fs::read_to_string(bundle) else { continue };
        checked = true;
        let flat: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        if flat.contains(&body) {
            return Some(Some(bundle.to_string()));
        }
    }
    checked.then_some(None)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn trust_store(_der: &[u8]) -> Option<Option<String>> {
    None
}

/// Creates the root CA if it doesn't already exist. Idempotent — safe to call on
/// every app launch.
pub fn ensure_root_ca(certs_dir: &Path) -> Result<(), String> {
    let cert_path = root_cert_path(certs_dir);
    let key_path = root_key_path(certs_dir);
    if cert_path.exists() && key_path.exists() {
        return Ok(());
    }

    fs::create_dir_all(certs_dir).map_err(|e| format!("failed to create certs dir: {e}"))?;

    let key_pair = KeyPair::generate().map_err(|e| format!("failed to generate CA key: {e}"))?;

    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, CA_COMMON_NAME);
    dn.push(DnType::OrganizationName, "DevsPro (local, do not trust off this machine)");
    params.distinguished_name = dn;
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(365 * CA_VALID_YEARS);
    let not_after = params.not_after;

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("failed to self-sign root CA: {e}"))?;

    write_private(&key_path, &key_pair.serialize_pem())?;
    fs::write(&cert_path, cert.pem()).map_err(|e| format!("failed to write root CA cert: {e}"))?;
    fs::write(root_expiry_path(certs_dir), not_after.to_string())
        .map_err(|e| format!("failed to write root CA expiry sidecar: {e}"))?;

    Ok(())
}

/// rcgen 0.13's `signed_by` wants an in-memory `Certificate` + `KeyPair` for the
/// issuer, not just a PEM on disk (it has no "load an existing cert as issuer"
/// path). So the root CA's own PEM is parsed back into `CertificateParams` and
/// re-signed in memory purely to get a handle `signed_by` accepts — the file on
/// disk is never touched.
///
/// Parsing the real file matters, and is the bug this replaced: the issuer used to
/// be rebuilt from the `CA_COMMON_NAME` constant, so renaming the product
/// (DevsPro → DevsPro) changed the issuer DN stamped into every new leaf while
/// the trusted root on disk kept its original subject. The signature still
/// verified, but no chain could be built — every site issued after the rename
/// failed in the browser while older ones kept working.
pub(super) fn load_issuer(certs_dir: &Path) -> Result<(Certificate, KeyPair), String> {
    let key_pem =
        fs::read_to_string(root_key_path(certs_dir)).map_err(|e| format!("root CA key missing: {e}"))?;
    let key_pair = KeyPair::from_pem(&key_pem).map_err(|e| format!("invalid root CA key: {e}"))?;

    let cert_pem = fs::read_to_string(root_cert_path(certs_dir))
        .map_err(|e| format!("root CA cert missing: {e}"))?;
    let params = CertificateParams::from_ca_cert_pem(&cert_pem)
        .map_err(|e| format!("could not read the root CA cert: {e}"))?;

    let issuer_cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("failed to reconstruct CA issuer: {e}"))?;
    Ok((issuer_cert, key_pair))
}

pub(super) fn root_cert_file(certs_dir: &Path) -> PathBuf {
    root_cert_path(certs_dir)
}

/// The files that make up the root CA on disk. Exposed for the backup module,
/// which moves the CA between machines and must not know the filenames itself —
/// if they ever change here, the backup follows without a second edit.
pub struct RootCaFiles {
    pub cert: PathBuf,
    pub key: PathBuf,
    pub expiry: PathBuf,
}

pub fn root_ca_files(certs_dir: &Path) -> RootCaFiles {
    RootCaFiles {
        cert: root_cert_path(certs_dir),
        key: root_key_path(certs_dir),
        expiry: root_expiry_path(certs_dir),
    }
}

#[cfg(unix)]
pub(crate) fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("failed to create {path:?}: {e}"))?;
    use std::io::Write;
    file.write_all(contents.as_bytes())
        .map_err(|e| format!("failed to write {path:?}: {e}"))
}

#[cfg(not(unix))]
pub(crate) fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    fs::write(path, contents).map_err(|e| format!("failed to write {path:?}: {e}"))
}

#[tauri::command(async)]
pub fn nginx_ssl_ca_status(app: tauri::AppHandle) -> Result<CaStatus, String> {
    let certs_dir = super::certs_dir(&app)?;
    Ok(status(&certs_dir))
}

#[tauri::command(async)]
pub fn nginx_ssl_ca_ensure(app: tauri::AppHandle) -> Result<CaStatus, String> {
    let certs_dir = super::certs_dir(&app)?;
    ensure_root_ca(&certs_dir)?;
    Ok(status(&certs_dir))
}

/// Every NSS database that might need this CA imported, computed here
/// (unprivileged, so `$HOME` is trustworthy) rather than inside the elevated
/// helper — pkexec does not reliably preserve the calling user's `$HOME` into the
/// elevated process. `~/.pki/nssdb` is the shared database Chrome/Chromium reads;
/// Firefox instead keeps a separate `cert9.db` per profile, so it needs its own
/// entry even after Chrome's import succeeds.
fn nss_db_paths_for_current_user() -> Vec<String> {
    // Windows has none of this. Chrome and Edge read the OS trust store there, which the
    // helper writes with `certutil -addstore`, and the only `certutil` on PATH is
    // Microsoft's unrelated tool of that name — so there is nothing here to import into.
    // Returned empty explicitly rather than left to `$HOME` being unset, which would
    // otherwise produce a `~/.pki/nssdb` path on any machine that happens to define it.
    if cfg!(windows) {
        return Vec::new();
    }
    let Ok(home) = std::env::var("HOME") else {
        return Vec::new();
    };
    // macOS: Safari and Chrome read the System keychain, which the helper writes; only
    // Firefox keeps its own NSS store, one `cert9.db` per profile.
    if cfg!(target_os = "macos") {
        return firefox_profiles(&std::path::Path::new(&home).join("Library/Application Support/Firefox/Profiles"));
    }
    let mut paths = vec![format!("sql:{home}/.pki/nssdb")];

    let firefox_dir = std::path::Path::new(&home).join(".mozilla/firefox");
    if let Ok(entries) = std::fs::read_dir(&firefox_dir) {
        for entry in entries.flatten() {
            let profile_dir = entry.path();
            if profile_dir.join("cert9.db").is_file() {
                paths.push(format!("sql:{}", profile_dir.to_string_lossy()));
            }
        }
    }

    // Flatpak browsers (Chrome, Chromium, Brave, Edge, ...) are sandboxed with
    // their own isolated data dir and don't see ~/.pki/nssdb at all — each keeps
    // its own NSS database at this same conventional path inside its own sandbox
    // data directory. Scanned generically rather than hardcoding app IDs.
    let flatpak_apps_dir = std::path::Path::new(&home).join(".var/app");
    if let Ok(entries) = std::fs::read_dir(&flatpak_apps_dir) {
        for entry in entries.flatten() {
            let db_dir = entry.path().join("data/pki/nssdb");
            if db_dir.join("cert9.db").is_file() {
                paths.push(format!("sql:{}", db_dir.to_string_lossy()));
            }
        }
    }

    paths
}

/// `sql:<dir>` for each Firefox profile in `profiles_dir` that has an NSS database.
fn firefox_profiles(profiles_dir: &std::path::Path) -> Vec<String> {
    let mut paths: Vec<String> = std::fs::read_dir(profiles_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|dir| dir.join("cert9.db").is_file())
                .map(|dir| format!("sql:{}", dir.to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    paths
}

/// NSS's `certutil`, which writes the trust store Firefox and Chrome-on-Linux read. Only
/// ever consulted when there are NSS databases to import into, which is never the case on
/// Windows — where the `certutil` on PATH is Microsoft's unrelated tool of the same name.
fn certutil_available() -> bool {
    crate::modules::tools::is_available("certutil")
}

/// Debian/Ubuntu, Fedora, and Arch each name the NSS command-line tools package
/// differently.
fn nss_tools_package(manager: &str) -> &'static str {
    match manager {
        "dnf" => "nss-tools",
        "pacman" => "nss",
        _ => "libnss3-tools",
    }
}

#[tauri::command(async)]
pub fn nginx_ssl_ca_install(app: tauri::AppHandle) -> Result<String, String> {
    let certs_dir = super::certs_dir(&app)?;
    ensure_root_ca(&certs_dir)?;
    let cert_path = root_cert_file(&certs_dir).to_string_lossy().to_string();
    let allowed_write_prefix = super::app_root_dir(&app)?.to_string_lossy().to_string();
    let nss_db_paths = nss_db_paths_for_current_user();

    let mut operations = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // Firefox and Chrome-on-Linux read the NSS database, not the OS trust store —
    // `certutil` (from libnss3-tools/nss-tools/nss) is what writes to it, and it's
    // often not installed by default, silently skipping that half of "install the
    // CA" otherwise.
    if !nss_db_paths.is_empty() && !certutil_available() {
        let manager = crate::modules::nginx_ssl::nginx::package_manager();
        if manager.as_deref() == Some("brew") {
            // macOS: Homebrew's `nss` provides certutil, installed as the user before the
            // prompt — the helper refuses brew. A failure only costs Firefox's half,
            // which the helper reports as skipped.
            if let Err(e) = super::brew::install(&["nss".to_string()], &[]) {
                notes.push(format!("could not install certutil for Firefox ({e})"));
            }
        } else if let Some(manager) = manager {
            let package = nss_tools_package(&manager).to_string();
            operations.push(crate::elevate::Operation::InstallPackage {
                manager,
                packages: vec![package],
                pinned: Default::default(),
            });
        }
    }
    operations.push(crate::elevate::Operation::InstallRootCa { cert_path, nss_db_paths });

    let manifest = crate::elevate::OperationManifest {
        allowed_write_prefix,
        operations,
    };

    let results = crate::elevate::run(&app, manifest)?;
    // `notes` is only ever filled on macOS, so elsewhere these are the helper's messages
    // exactly as before.
    let messages = || {
        results
            .iter()
            .map(|r| r.message.as_str())
            .chain(notes.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("; ")
    };
    if results.iter().any(|r| !r.success) {
        return Err(messages());
    }
    Ok(messages())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The repo has no `tempfile` dev-dependency; `workers` uses this same
    /// temp_dir + uuid pattern, so follow it rather than add one.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("devspro-ca-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dn_common_name(dn: &DistinguishedName) -> String {
        match dn.get(&DnType::CommonName) {
            Some(rcgen::DnValue::PrintableString(s)) => s.as_str().to_string(),
            Some(rcgen::DnValue::Utf8String(s)) => s.clone(),
            other => panic!("unexpected CN value: {other:?}"),
        }
    }

    /// Regression test for the per-site TLS failure: the issuer used to be rebuilt
    /// from the `CA_COMMON_NAME` constant instead of the root CA actually on disk,
    /// so renaming the product stamped a *different* issuer DN into every new leaf
    /// while the trusted root kept its original subject. Chain building fails, and
    /// only sites issued after the rename break — which is what made it look like a
    /// per-site problem.
    #[test]
    fn issuer_comes_from_the_root_ca_on_disk_not_the_current_constant() {
        let dir = TempDir::new();
        let certs_dir = dir.path();

        // Stand in for a root CA created under an older product name.
        let key_pair = KeyPair::generate().unwrap();
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "DevSuite Local Development CA");
        params.distinguished_name = dn;
        let cert = params.self_signed(&key_pair).unwrap();
        fs::write(root_cert_path(certs_dir), cert.pem()).unwrap();
        fs::write(root_key_path(certs_dir), key_pair.serialize_pem()).unwrap();

        // The pre-existing CA must be left alone...
        ensure_root_ca(certs_dir).unwrap();
        let (issuer, _) = load_issuer(certs_dir).unwrap();
        // ...and leaves must be signed under *its* name, not CA_COMMON_NAME.
        assert_eq!(
            dn_common_name(&issuer.params().distinguished_name),
            "DevSuite Local Development CA"
        );
        assert_ne!(
            dn_common_name(&issuer.params().distinguished_name),
            CA_COMMON_NAME
        );
    }

    #[test]
    fn ensure_root_ca_is_idempotent() {
        let dir = TempDir::new();
        ensure_root_ca(dir.path()).unwrap();
        let first = fs::read_to_string(root_cert_path(dir.path())).unwrap();
        ensure_root_ca(dir.path()).unwrap();
        assert_eq!(first, fs::read_to_string(root_cert_path(dir.path())).unwrap());
        assert!(status(dir.path()).exists);
        assert!(status(dir.path()).not_after.is_some());
    }

    #[test]
    fn a_new_ca_is_reported_as_not_trusted_yet() {
        let dir = TempDir::new();
        assert_eq!(status(dir.path()).trusted, None);
        ensure_root_ca(dir.path()).unwrap();
        assert!(root_der(dir.path()).is_some_and(|der| der.len() > 100));
        // Freshly made in a temp folder: no store can hold it.
        let status = status(dir.path());
        if cfg!(windows) {
            assert_eq!(status.trusted, Some(false));
        }
        assert_ne!(status.trusted, Some(true));
        assert_eq!(status.trusted_in, None);
    }
}
