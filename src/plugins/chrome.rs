//! Read and decrypt LeetCode cookies straight from Chrome's cookie store.
//!
//! Replaces the archived `rookie` crate. leetcode-cli only needs two cookies
//! (`LEETCODE_SESSION`, `csrftoken`) from one browser, so this reuses the SQLite
//! stack already pulled in by `diesel` to read the cookie DB and implements just
//! Chrome's value decryption — no second SQLite client and no dbus linkage.
#![allow(clippy::redundant_field_names)] // diesel derive trips this in generated code
use crate::{Error, Result};
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use diesel::{prelude::*, sql_query, sql_types, sqlite::SqliteConnection};
use std::{
    collections::HashMap,
    fmt::Display,
    path::{Path, PathBuf},
};

/// Path of the cookie DB inside a profile
#[cfg(not(target_os = "windows"))]
const COOKIE_DB: &str = "Cookies";
#[cfg(target_os = "windows")]
const COOKIE_DB: &str = "Network/Cookies";

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

/// Resolved LeetCode identity.
#[derive(Debug)]
pub struct Ident {
    pub csrf: String,
    session: String,
}

impl Display for Ident {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "LEETCODE_SESSION={};csrftoken={};",
            self.session, self.csrf
        )
    }
}

/// Get cookies, preferring the configured ones and falling back to Chrome.
pub fn cookies() -> Result<Ident> {
    let ccfg = crate::config::Config::locate()?.cookies;
    if !ccfg.csrf.is_empty() && !ccfg.session.is_empty() {
        return Ok(Ident {
            csrf: ccfg.csrf,
            session: ccfg.session,
        });
    }

    let jar = chrome_cookies(&ccfg.site.to_string())?;
    Ok(Ident {
        csrf: jar
            .get("csrftoken")
            .ok_or(Error::CookieNotFound)?
            .to_string(),
        session: jar
            .get("LEETCODE_SESSION")
            .ok_or(Error::CookieNotFound)?
            .to_string(),
    })
}

#[derive(QueryableByName)]
struct CookieRow {
    #[diesel(sql_type = sql_types::Text)]
    name: String,
    #[diesel(sql_type = sql_types::Binary)]
    encrypted_value: Vec<u8>,
}

/// Read the LeetCode cookies for `domain` from the first Chrome profile that
/// holds both of them.
fn chrome_cookies(domain: &str) -> Result<HashMap<String, String>> {
    let dbs = cookie_dbs();
    if dbs.is_empty() {
        return Err(Error::CookieNotFound);
    }

    let key = encryption_key()?;
    for db in dbs {
        let jar = read_cookies(&db, domain, &key)?;
        if jar.contains_key("csrftoken") && jar.contains_key("LEETCODE_SESSION") {
            return Ok(jar);
        }
    }
    Err(Error::CookieNotFound)
}

/// Cookie DBs of every profile, `Default` first, then `Profile *` by name.
fn cookie_dbs() -> Vec<PathBuf> {
    let mut dbs = vec![];
    for dir in user_data_dirs() {
        let mut profiles: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("Profile "))
            .map(|e| e.path())
            .collect();
        profiles.sort();
        profiles.insert(0, dir.join("Default"));
        dbs.extend(
            profiles
                .into_iter()
                .map(|p| p.join(COOKIE_DB))
                .filter(|p| p.exists()),
        );
    }
    dbs
}

/// Read one cookie DB for `domain` and decrypt the matching values.
fn read_cookies(db: &Path, domain: &str, key: &[u8]) -> Result<HashMap<String, String>> {
    // Chrome keeps the DB locked while running; read from a snapshot copy.
    let tmp = std::env::temp_dir().join(format!("leetcode-cli-{}.sqlite", std::process::id()));
    std::fs::copy(db, &tmp)?;
    let mut conn = SqliteConnection::establish(&tmp.to_string_lossy())
        .map_err(|e| anyhow::anyhow!("open chrome cookies: {e}"))?;
    let rows: Vec<CookieRow> =
        sql_query("SELECT name, encrypted_value FROM cookies WHERE host_key LIKE ?")
            .bind::<sql_types::Text, _>(format!("%{domain}%"))
            .load(&mut conn)
            .map_err(|e| anyhow::anyhow!("read chrome cookies: {e}"))?;
    drop(conn);
    let _ = std::fs::remove_file(&tmp);

    let mut jar = HashMap::new();
    for row in rows {
        if (row.name == "csrftoken" || row.name == "LEETCODE_SESSION")
            && let Ok(value) = decrypt(&row.encrypted_value, key)
        {
            jar.insert(row.name, value);
        }
    }
    Ok(jar)
}

/// Decrypt a Chrome `encrypted_value` (AES-128-CBC, `v10`/`v11`).
fn decrypt(blob: &[u8], key: &[u8]) -> Result<String> {
    if blob.len() <= 3 || (&blob[..3] != b"v10" && &blob[..3] != b"v11") {
        return Err(anyhow::anyhow!("unsupported cookie encryption").into());
    }
    let iv = [0x20u8; 16]; // Chrome uses 16 spaces as the IV.
    let plain = Aes128CbcDec::new_from_slices(key, &iv)
        .map_err(|e| anyhow::anyhow!("cipher init: {e}"))?
        .decrypt_padded_vec::<Pkcs7>(&blob[3..])
        .map_err(|e| anyhow::anyhow!("decrypt cookie: {e}"))?;
    Ok(finalize(plain))
}

/// Chrome (v104+) prepends a 32-byte SHA-256 of the domain to the plaintext;
/// strip it when the leading bytes aren't printable.
fn finalize(plain: Vec<u8>) -> String {
    if let Ok(s) = std::str::from_utf8(&plain)
        && !s.chars().any(|c| c.is_control())
    {
        return s.to_string();
    }
    if plain.len() > 32 {
        return String::from_utf8_lossy(&plain[32..]).into_owned();
    }
    String::from_utf8_lossy(&plain).into_owned()
}

/// PBKDF2-HMAC-SHA1 over the OS storage password (Chrome's KDF).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn derive(password: &[u8], iterations: u32) -> Vec<u8> {
    pbkdf2::pbkdf2_hmac_array::<sha1::Sha1, 16>(password, b"saltysalt", iterations).to_vec()
}

#[cfg(target_os = "macos")]
fn user_data_dirs() -> Vec<PathBuf> {
    dirs::home_dir()
        .map(|d| d.join("Library/Application Support/Google/Chrome"))
        .into_iter()
        .collect()
}

#[cfg(target_os = "macos")]
fn encryption_key() -> Result<Vec<u8>> {
    let out = std::process::Command::new("security")
        .args([
            "find-generic-password",
            "-w",
            "-a",
            "Chrome",
            "-s",
            "Chrome Safe Storage",
        ])
        .output()?;
    let pw = String::from_utf8_lossy(&out.stdout);
    let pw = pw.trim();
    if pw.is_empty() {
        return Err(Error::CookieNotFound);
    }
    Ok(derive(pw.as_bytes(), 1003))
}

#[cfg(target_os = "linux")]
fn user_data_dirs() -> Vec<PathBuf> {
    dirs::config_dir()
        .map(|d| vec![d.join("google-chrome"), d.join("chromium")])
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn encryption_key() -> Result<Vec<u8>> {
    // Prefer the Secret Service password; fall back to Chrome's default.
    let pw = std::process::Command::new("secret-tool")
        .args(["lookup", "application", "chrome"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "peanuts".to_string());
    Ok(derive(pw.as_bytes(), 1))
}

#[cfg(target_os = "windows")]
fn user_data_dirs() -> Vec<PathBuf> {
    dirs::data_local_dir()
        .map(|d| d.join("Google/Chrome/User Data"))
        .into_iter()
        .collect()
}

#[cfg(target_os = "windows")]
fn encryption_key() -> Result<Vec<u8>> {
    // Windows uses DPAPI + AES-256-GCM (and app-bound encryption on Chrome
    // 127+), a separate code path that isn't implemented yet. Until then,
    // Windows users should set `csrf`/`session` in the config manually.
    Err(Error::CookieNotFound)
}

// for headless installations stub functions are defined
// can add to stubs with cfg(any(...))
#[cfg(target_os = "android")]
fn user_data_dirs() -> Vec<PathBuf> {
    vec![]
}

#[cfg(target_os = "android")]
fn encryption_key() -> Result<Vec<u8>> {
    Err(Error::CookieNotFound)
}
