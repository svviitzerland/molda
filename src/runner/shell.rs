//! Getting a line of shell onto a server, and nothing more than that.
//!
//! Molda holds one connection per host and asks everything down it at once.
//! Ansible pays a round trip for every task, which is most of why it is slow.
//! Nobody is ever asked for anything halfway. A password comes from the
//! inventory or from the start of the run, or Molda says plainly that it could
//! not get in.

use super::vault::Secret;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// What came back from a host.
#[derive(Clone, Debug)]
pub struct Said {
    pub out: String,
    pub errors: String,
    pub code: i32,
}

impl Said {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// A way to reach one host.
#[derive(Clone, Debug)]
pub enum Reach {
    /// This machine, with no network in between. Ansible calls it `local`.
    Here,
    /// A server that is not there yet, so nothing can be asked of it.
    Nowhere,
    /// Over ssh, with the connection held open between calls.
    Ssh {
        address: String,
        user: Option<String>,
        port: Option<u16>,
        key: Option<String>,
        /// What the inventory adds to every `ssh`, like a jump host.
        more: Vec<String>,
    },
}

/// One host, and the way to it.
#[derive(Clone, Debug)]
pub struct Host {
    pub name: String,
    pub reach: Reach,
    /// Where the shared ssh connection lives while Molda runs.
    pub socket: Option<PathBuf>,
    /// The password for ssh, and the small program that hands it over.
    pub pass: Option<Secret>,
    pub helper: Option<PathBuf>,
    /// The password for `sudo`.
    pub sudo: Option<Secret>,
    /// Who `sudo` has already let in with that password.
    pub proven: Arc<Mutex<BTreeSet<String>>>,
}

/// `sudo` did not take the password.
const NOT_LET_IN: i32 = 96;
/// Where the password ends and the work begins.
const MARK: &str = "--molda-from-here--";

/// ssh asks this program for the password, which is in the environment of ssh
/// and in no file. It answers nothing but a question for a password.
pub fn helper(dir: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = dir.join("ask");
    if path.exists() {
        return Ok(path);
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .map_err(|e| format!("the ssh helper could not be written. {e}"))?;
    file.write_all(b"#!/bin/sh\ncase \"$1\" in *assphrase*|*yes/no*|*PIN*) exit 1;; esac\nprintf '%s\\n' \"$MOLDA_SSH_PASS\"\n")
        .map_err(|e| format!("the ssh helper could not be written. {e}"))?;
    Ok(path)
}

impl Host {
    pub fn new(name: &str, reach: Reach) -> Host {
        Host {
            name: name.to_string(),
            reach,
            socket: None,
            pass: None,
            helper: None,
            sudo: None,
            proven: Arc::default(),
        }
    }

    pub fn here(name: &str) -> Host {
        Host::new(name, Reach::Here)
    }

    /// The same script, done as somebody else. The password goes in through
    /// the standard input of `sudo`, so no list of processes ever shows it.
    pub fn dressed(&self, script: &str, user: Option<&str>) -> String {
        let Some(user) = user else {
            return script.to_string();
        };
        let (body, user_q) = (quoted(&packed(script.as_bytes())), quoted(user));
        let tools = "command -v base64 >/dev/null 2>&1 || { echo 'this host has no base64' >&2; exit 97; }\n";
        let Some(pass) = &self.sudo else {
            return format!("{tools}printf %s {body} | base64 -d | sudo -H -n -u {user_q} sh -s");
        };
        let mut out = format!(
            "{tools}molda_pw=$(printf %s {} | base64 -d)\n",
            quoted(&packed(pass.show().as_bytes()))
        );
        // One try with nothing behind it, or a wrong password would be tried
        // again with the work itself, and lock the account.
        if !self.proven.lock().is_ok_and(|p| p.contains(user)) {
            out.push_str(&format!(
                "printf '%s\\n' \"$molda_pw\" | sudo -S -k -p '' -H -u {user_q} true || exit {NOT_LET_IN}\n"
            ));
        }
        // `sudo` may not ask at all, and then the password is still in the
        // way. So whatever comes before the mark is thrown out.
        out.push_str(&format!(
            "{{ printf '%s\\n%s\\n' \"$molda_pw\" '{MARK}'; printf %s {body} | base64 -d; }} | sudo -S -p '' -H -u {user_q} sh -c 'while IFS= read -r l; do [ \"$l\" = \"{MARK}\" ] && exec sh -s; done; exit {NOT_LET_IN}'"
        ));
        out
    }

    /// Remember that the password of `sudo` was right.
    pub fn prove(&self, user: Option<&str>) {
        if let (Some(user), Some(_), Ok(mut proven)) = (user, &self.sudo, self.proven.lock()) {
            proven.insert(user.to_string());
        }
    }

    /// Why somebody was not let in, when that is what went wrong.
    pub fn refusal(&self, said: &Said) -> Option<String> {
        if self.sudo.is_some() && said.code == NOT_LET_IN {
            return Some("the password for sudo was not accepted".into());
        }
        if self.sudo.is_none()
            && said.code == 1
            && said.errors.trim() == "sudo: a password is required"
        {
            return Some(
                "sudo wants a password. Use `--ask-become-pass` or `ansible_become_password`"
                    .into(),
            );
        }
        None
    }

    /// Run a whole script and wait for all of it.
    pub fn say(&self, script: &str) -> Result<Said, String> {
        let mut child = match &self.reach {
            Reach::Nowhere => return Err("the server is not there yet".into()),
            Reach::Here => Command::new("sh")
                .arg("-s")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("no shell on this machine. {e}"))?,
            Reach::Ssh {
                address,
                user,
                port,
                key,
                more,
            } => {
                let mut cmd = Command::new("ssh");
                // Never ask a person for anything. A host that wants a password
                // is a host Molda cannot reach, and it says so.
                match (&self.pass, &self.helper) {
                    (Some(pass), Some(helper)) => {
                        cmd.args(["-o", "NumberOfPasswordPrompts=1"]);
                        cmd.env("SSH_ASKPASS", helper)
                            .env("SSH_ASKPASS_REQUIRE", "force")
                            .env("MOLDA_SSH_PASS", pass.show());
                        if std::env::var_os("DISPLAY").is_none() {
                            cmd.env("DISPLAY", ":0");
                        }
                    }
                    _ => {
                        cmd.args(["-o", "BatchMode=yes"]);
                    }
                }
                cmd.args([
                    "-o",
                    "StrictHostKeyChecking=accept-new",
                    "-o",
                    "ConnectTimeout=10",
                    "-o",
                    "ServerAliveInterval=15",
                    "-o",
                    "ServerAliveCountMax=8",
                ]);
                cmd.args(more);
                if let Some(socket) = &self.socket {
                    cmd.args(["-o", "ControlMaster=auto", "-o", "ControlPersist=300s"]);
                    cmd.arg("-o")
                        .arg(format!("ControlPath={}", socket.display()));
                }
                if let Some(port) = port {
                    cmd.args(["-p", &port.to_string()]);
                }
                if let Some(key) = key {
                    cmd.args(["-i", key]);
                }
                let who = match user {
                    Some(u) => format!("{u}@{address}"),
                    None => address.clone(),
                };
                cmd.arg(who).arg("sh -s");
                cmd.stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("ssh could not start. {e}"))?
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(script.as_bytes())
                .map_err(|e| format!("{} closed the line. {e}", self.name))?;
        }
        let done = child
            .wait_with_output()
            .map_err(|e| format!("{} gave nothing back. {e}", self.name))?;
        Ok(Said {
            out: String::from_utf8_lossy(&done.stdout).to_string(),
            errors: String::from_utf8_lossy(&done.stderr).to_string(),
            code: done.status.code().unwrap_or(-1),
        })
    }

    /// Close the shared connection, if one was opened.
    pub fn done(&self) {
        let (Reach::Ssh { address, user, .. }, Some(socket)) = (&self.reach, &self.socket) else {
            return;
        };
        let who = match user {
            Some(u) => format!("{u}@{address}"),
            None => address.clone(),
        };
        let _ = Command::new("ssh")
            .arg("-o")
            .arg(format!("ControlPath={}", socket.display()))
            .args(["-O", "exit", &who])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Letters and digits only, so a name can be part of a file name.
pub fn plain(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// A string a shell will hand on exactly as it is.
pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Base64, so a file of any shape can travel inside a shell script.
pub fn packed(raw: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(raw.len().div_ceil(3) * 4);
    for lump in raw.chunks(3) {
        let b = [
            lump[0],
            *lump.get(1).unwrap_or(&0),
            *lump.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= lump.len() {
                out.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_the_way_base64_does() {
        assert_eq!(packed(b""), "");
        assert_eq!(packed(b"f"), "Zg==");
        assert_eq!(packed(b"fo"), "Zm8=");
        assert_eq!(packed(b"foo"), "Zm9v");
        assert_eq!(packed(b"foobar"), "Zm9vYmFy");
        assert_eq!(packed("héllo\n".as_bytes()), "aMOpbGxvCg==");
    }

    #[test]
    fn a_quote_cannot_escape_a_quoted_string() {
        assert_eq!(quoted("it's"), "'it'\\''s'");
    }

    #[test]
    fn this_machine_answers() {
        let here = Host::here("here");
        let said = here
            .say("echo hello; echo oops >&2; exit 3")
            .expect("the shell runs");
        assert_eq!(said.out.trim(), "hello");
        assert_eq!(said.errors.trim(), "oops");
        assert_eq!(said.code, 3);
    }
}

#[cfg(test)]
mod dressed {
    use super::*;

    /// A `sudo` that wants a password, or none, and does the work as the same
    /// person. It counts how often it was asked.
    fn run(host: &Host, dir: &Path, script: &str, asks: bool) -> (i32, String) {
        use std::os::unix::fs::PermissionsExt;
        let fake = format!(
            "#!/bin/sh\necho x >> {0}/tries\nwhile [ $# -gt 0 ]; do case $1 in -u|-p) shift 2;; -*) shift;; *) break;; esac; done\nif {asks}; then IFS= read -r pw; [ \"$pw\" = \"it's right\" ] || exit 1; fi\nexec \"$@\"\n",
            dir.display()
        );
        std::fs::write(dir.join("sudo"), fake).expect("a file");
        std::fs::set_permissions(dir.join("sudo"), std::fs::Permissions::from_mode(0o755))
            .expect("a mode");
        let said = Command::new("sh")
            .arg("-c")
            .arg(host.dressed(script, Some("root")))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    dir.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .output()
            .expect("it runs");
        (
            said.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&said.stdout).to_string(),
        )
    }

    #[test]
    fn a_password_opens_sudo_and_is_never_a_command() {
        let dir = std::env::temp_dir().join(format!("molda-sudo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let mut host = Host::here("x");
        host.sudo = Some(Secret::new("it's right"));
        let script = "echo one\nread -r x || echo empty\n";
        for asks in [true, false] {
            assert_eq!(run(&host, &dir, script, asks), (0, "one\nempty\n".into()));
        }
        host.prove(Some("root"));
        assert_eq!(run(&host, &dir, script, true).0, 0);
        assert!(!host.dressed(script, Some("root")).contains("right"));
        // A wrong one is tried once, and nothing is done.
        let mut host = Host::here("x");
        host.sudo = Some(Secret::new("not right"));
        std::fs::remove_file(dir.join("tries")).expect("it was asked");
        assert_eq!(run(&host, &dir, script, true), (NOT_LET_IN, String::new()));
        assert_eq!(
            std::fs::read_to_string(dir.join("tries")).expect("it was asked"),
            "x\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
