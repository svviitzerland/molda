//! Ansible Vault, and the passwords a person hands to Molda.
//!
//! A password lives in the memory of this process and nowhere else. Whatever
//! comes out of a vault is remembered here too, so that `hide` can take it out
//! of every line a person or a log gets to see.

use super::jinja::{Bad, unsupported, wrong};
use aes::Aes256;
use ctr::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Text that never shows itself, not even in a debug print.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Secret {
        let text = text.into();
        remember(&text);
        Secret(text)
    }

    pub fn show(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(hidden)")
    }
}

#[derive(Default)]
struct Store {
    keys: Vec<Secret>,
    files: Vec<PathBuf>,
    ssh: Option<Secret>,
    sudo: Option<Secret>,
    /// The one that was typed, which Ansible has to be told about too.
    typed: Option<Secret>,
    hidden: Vec<String>,
}

static STORE: Mutex<Store> = Mutex::new(Store {
    keys: Vec::new(),
    files: Vec::new(),
    ssh: None,
    sudo: None,
    typed: None,
    hidden: Vec::new(),
});

fn store() -> std::sync::MutexGuard<'static, Store> {
    STORE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Words that say nothing about anybody, and would make every line unreadable.
const PLAIN: [&str; 8] = [
    "root",
    "true",
    "false",
    "none",
    "null",
    "localhost",
    "admin",
    "present",
];

fn remember(text: &str) {
    let mut store = store();
    for line in text.lines().map(str::trim) {
        if line.len() < 4
            || PLAIN.contains(&line.to_ascii_lowercase().as_str())
            || store.hidden.iter().any(|h| h == line)
        {
            continue;
        }
        store.hidden.push(line.to_string());
    }
    // The longest first, or a short one would cut a long one in half.
    store.hidden.sort_by_key(|h| std::cmp::Reverse(h.len()));
}

/// The same text with every known secret taken out.
pub fn hide(text: &str) -> String {
    let store = store();
    let mut out = text.to_string();
    for secret in &store.hidden {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "(hidden)");
        }
    }
    out
}

pub fn add_key(key: &str) {
    let key = Secret::new(key);
    let mut store = store();
    if !store.keys.contains(&key) {
        store.keys.push(key);
    }
}

/// The password of the vault, typed by a person.
pub fn add_typed_key(key: &str) {
    add_key(key);
    let key = Secret::new(key);
    store().typed = Some(key);
}

/// What Ansible has to be told when it does the work instead. An option of
/// `ansible-playbook`, and what has to be in the file it points at.
pub fn for_ansible() -> Vec<(&'static str, Secret)> {
    let store = store();
    [
        ("--vault-password-file", &store.typed),
        ("--connection-password-file", &store.ssh),
        ("--become-password-file", &store.sudo),
    ]
    .into_iter()
    .filter_map(|(option, secret)| Some((option, secret.clone()?)))
    .collect()
}

/// The files with vault passwords the person named, for the same reason.
pub fn files() -> Vec<PathBuf> {
    store().files.clone()
}

pub fn set_ssh(password: &str) {
    let password = Secret::new(password);
    store().ssh = Some(password);
}

pub fn set_sudo(password: &str) {
    let password = Secret::new(password);
    store().sudo = Some(password);
}

pub fn ssh() -> Option<Secret> {
    store().ssh.clone()
}

pub fn sudo() -> Option<Secret> {
    store().sudo.clone()
}

/// Take the password out of a file, or out of what a program says, the way
/// `--vault-password-file` does.
pub fn key_file(path: &Path) -> Result<(), Bad> {
    use std::os::unix::fs::PermissionsExt;
    let full = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let path = full.as_path();
    if store().files.iter().any(|f| f == path) {
        return Ok(());
    }
    let about = |e: &dyn std::fmt::Display| {
        Bad::Wrong(format!(
            "the vault password in {} could not be read. {e}",
            path.display()
        ))
    };
    let info = std::fs::metadata(path).map_err(|e| about(&e))?;
    let text = if info.permissions().mode() & 0o111 != 0 {
        let said = std::process::Command::new(path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|e| about(&e))?;
        if !said.status.success() {
            return Err(about(&"The program stopped with an error."));
        }
        String::from_utf8_lossy(&said.stdout).to_string()
    } else {
        std::fs::read_to_string(path).map_err(|e| about(&e))?
    };
    let key = text.trim();
    if key.is_empty() {
        return Err(about(&"It is empty."));
    }
    add_key(key);
    store().files.push(path.to_path_buf());
    Ok(())
}

/// `dev@file, prod@other`, where the part in front is only a name.
pub fn key_list(list: &str, find: impl Fn(&str) -> PathBuf) -> Result<(), Bad> {
    for one in list.split(',').map(str::trim).filter(|o| !o.is_empty()) {
        let from = one.rsplit_once('@').map_or(one, |(_, from)| from);
        if from.starts_with("prompt") {
            return wrong("a vault password that has to be typed needs `--ask-vault-pass`");
        }
        key_file(&find(from))?;
    }
    Ok(())
}

pub fn is_locked(text: &str) -> bool {
    text.trim_start().starts_with("$ANSIBLE_VAULT;")
}

fn unhex(text: &[u8]) -> Option<Vec<u8>> {
    let digit = |b: u8| (b as char).to_digit(16);
    if text.len() % 2 != 0 {
        return None;
    }
    text.chunks(2)
        .map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8))
        .collect()
}

/// Open a vault with whichever password fits.
pub fn open(text: &str) -> Result<Vec<u8>, Bad> {
    let broken = || Bad::Wrong("this Ansible Vault is damaged".into());
    let mut lines = text.trim().lines();
    let head: Vec<&str> = lines.next().unwrap_or("").trim().split(';').collect();
    if !matches!(head.get(1), Some(&"1.1" | &"1.2")) || head.get(2) != Some(&"AES256") {
        return unsupported("this kind of Ansible Vault is not read (yet)");
    }
    let body: String = lines.map(str::trim).collect();
    let body = unhex(body.as_bytes()).ok_or_else(broken)?;
    let mut parts = body.split(|b| *b == b'\n').map(unhex);
    let mut next = || parts.next().flatten().ok_or_else(broken);
    let (salt, seal, locked) = (next()?, next()?, next()?);

    let keys = store().keys.clone();
    if keys.is_empty() {
        return wrong(
            "something is locked with Ansible Vault and there is no password for it. Use `--ask-vault-pass`, `--vault-password-file` or `vault_password_file` in ansible.cfg",
        );
    }
    for key in keys {
        let mut made = [0u8; 80];
        pbkdf2::pbkdf2_hmac::<Sha256>(key.show().as_bytes(), &salt, 10_000, &mut made);
        let mut check = Hmac::<Sha256>::new_from_slice(&made[32..64]).map_err(|_| broken())?;
        check.update(&locked);
        if check.verify_slice(&seal).is_err() {
            continue;
        }
        let mut plain = locked.clone();
        ctr::Ctr128BE::<Aes256>::new_from_slices(&made[..32], &made[64..])
            .map_err(|_| broken())?
            .apply_keystream(&mut plain);
        let pad = usize::from(*plain.last().ok_or_else(broken)?);
        if pad == 0 || pad > 16 || pad > plain.len() {
            return Err(broken());
        }
        plain.truncate(plain.len() - pad);
        return Ok(plain);
    }
    wrong("none of the vault passwords opens this Ansible Vault")
}

/// A single value that was locked with `!vault`.
pub fn value(text: &str) -> Result<String, Bad> {
    let plain = String::from_utf8(open(text)?)
        .map_err(|_| Bad::Unsupported("a vault that holds no text is not read (yet)".into()))?;
    // Ansible takes it as it is, and here it would be filled in.
    if ["{{", "{%", "{#"].iter().any(|t| plain.contains(t)) {
        return unsupported("a vault value with a template in it is not done (yet)");
    }
    remember(&plain);
    Ok(plain)
}

/// Everything in a file that was locked as a whole is a secret.
pub fn remember_all(value: &Value) {
    match value {
        Value::String(text) => remember(text),
        Value::Number(n) if n.to_string().len() > 3 => remember(&n.to_string()),
        Value::Array(list) => list.iter().for_each(remember_all),
        Value::Object(map) => map.values().for_each(remember_all),
        _ => {}
    }
}

/// A file on this machine, opened when it is locked.
pub fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    let body = std::fs::read(path)?;
    if !body.starts_with(b"$ANSIBLE_VAULT;") {
        return Ok(body);
    }
    let text = String::from_utf8_lossy(&body).to_string();
    open(&text).map_err(|e| std::io::Error::other(e.to_string()))
}

pub fn read_text(path: &Path) -> std::io::Result<String> {
    String::from_utf8(read(path)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Read values with names out of a file, and keep quiet about them if it was
/// locked.
pub fn read_yaml(path: &Path) -> Result<Value, Bad> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| Bad::Wrong(format!("{} could not be read. {e}", path.display())))?;
    let locked = is_locked(&raw);
    let body = if locked {
        String::from_utf8(open(&raw).map_err(|e| super::book::named(path, e))?)
            .map_err(|_| Bad::Wrong(format!("{} holds no text", path.display())))?
    } else {
        raw
    };
    let value = super::yaml::one(&body).map_err(|e| super::book::named(path, e))?;
    if locked {
        remember_all(&value);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Both were made by `ansible-vault` itself.
    const LOCKED: &str = include_str!("../../tests/data/vault.txt");

    #[test]
    fn opens_what_ansible_locked() {
        add_key("a wrong one");
        assert!(matches!(open(LOCKED), Err(Bad::Wrong(_))));
        add_key("molda-test-password");
        assert_eq!(value(LOCKED).expect("it opens"), "correct horse battery");
        assert_eq!(
            hide("the correct horse battery is here"),
            "the (hidden) is here"
        );
        assert!(matches!(
            open(&LOCKED.replace('3', "4")),
            Err(Bad::Wrong(_))
        ));
    }

    #[test]
    fn a_secret_does_not_print_itself() {
        let secret = Secret::new("hunter2hunter2");
        assert_eq!(format!("{secret:?}"), "(hidden)");
    }
}
