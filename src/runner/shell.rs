//! Getting a line of shell onto a server, and nothing more than that.
//!
//! Molda holds one connection per host and asks everything down it at once.
//! Ansible pays a round trip for every task, which is most of why it is slow.
//! There is no password anywhere in here. A host either lets the key in or it
//! does not, and `sudo` either works without asking or Molda says so plainly.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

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
    /// Over ssh, with the connection held open between calls.
    Ssh {
        address: String,
        user: Option<String>,
        port: Option<u16>,
        key: Option<String>,
    },
}

/// One host, and the way to it.
#[derive(Clone, Debug)]
pub struct Host {
    pub name: String,
    pub reach: Reach,
    /// Where the shared ssh connection lives while Molda runs.
    pub socket: Option<PathBuf>,
}

impl Host {
    pub fn here(name: &str) -> Host {
        Host {
            name: name.to_string(),
            reach: Reach::Here,
            socket: None,
        }
    }

    /// Run a whole script and wait for all of it.
    pub fn say(&self, script: &str) -> Result<Said, String> {
        let mut child = match &self.reach {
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
            } => {
                let mut cmd = Command::new("ssh");
                // Never ask a person for anything. A host that wants a password
                // is a host Molda cannot reach, and it says so.
                cmd.args([
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "StrictHostKeyChecking=accept-new",
                    "-o",
                    "ConnectTimeout=10",
                ]);
                if let Some(socket) = &self.socket {
                    cmd.args(["-o", "ControlMaster=auto", "-o", "ControlPersist=120s"]);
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
