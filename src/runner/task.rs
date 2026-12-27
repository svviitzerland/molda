//! What a task wants, how to ask a server whether it is already so, and what
//! to run when it is not.
//!
//! Every module here answers three questions, and the middle one is the whole
//! point. Ansible's check mode asks a module to pretend; Molda asks the server
//! what is actually there and works the answer out here. When it cannot know,
//! it says so instead of saying "no change".

use super::sha;
use super::shell::{packed, quoted};
use crate::model::Change;

/// What a host turned out to be, asked once before anything else.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// `apt-get`, `dnf`, `yum`, `apk`, `pacman`, `zypper`, or nothing known.
    pub packager: String,
    pub systemd: bool,
    /// GNU `stat` takes `-c`, the BSD one takes `-f`.
    pub stat_gnu: bool,
    /// What hashes a file here, already written as a command.
    pub sha: String,
    pub root: bool,
    /// `sudo` works with no password.
    pub sudo: bool,
    pub base64: bool,
}

/// The one script that asks a host what it is.
pub const FACTS: &str = r#"
echo "os=$(uname -s)"
for p in apt-get dnf yum apk pacman zypper; do
  if command -v $p >/dev/null 2>&1; then echo "packager=$p"; break; fi
done
command -v systemctl >/dev/null 2>&1 && echo "systemd=1"
stat -c '%a' / >/dev/null 2>&1 && echo "stat=gnu" || echo "stat=bsd"
if command -v sha256sum >/dev/null 2>&1; then echo "sha=sha256sum"
elif command -v shasum >/dev/null 2>&1; then echo "sha=shasum -a 256"; fi
command -v base64 >/dev/null 2>&1 && echo "base64=1"
[ "$(id -u)" = 0 ] && echo "root=1"
sudo -n true >/dev/null 2>&1 && echo "sudo=1"
exit 0
"#;

impl Facts {
    pub fn read(said: &str) -> Facts {
        let mut facts = Facts::default();
        for (key, value) in said.lines().filter_map(|l| l.split_once('=')) {
            match key {
                "packager" => facts.packager = value.to_string(),
                "systemd" => facts.systemd = true,
                "stat" => facts.stat_gnu = value == "gnu",
                "sha" => facts.sha = value.to_string(),
                "base64" => facts.base64 = true,
                "root" => facts.root = true,
                "sudo" => facts.sudo = true,
                _ => {}
            }
        }
        facts
    }

    /// Can Molda do anything at all here that needs root.
    pub fn can_become(&self) -> bool {
        self.root || self.sudo
    }

    fn stat(&self, path: &str) -> String {
        let shape = if self.stat_gnu {
            "-c 'stat=%F|%a|%U|%G'"
        } else {
            "-f 'stat=%HT|%Lp|%Su|%Sg'"
        };
        format!(
            "stat {shape} {} 2>/dev/null || echo 'stat=missing'",
            quoted(path)
        )
    }
}

/// What a file is meant to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    There,
    Folder,
    Gone,
}

/// What one task wants to be true. Anything Molda does not understand is kept
/// as `Unknown`, with the reason, and never quietly dropped.
#[derive(Clone, Debug)]
pub enum Want {
    Package {
        names: Vec<String>,
        present: bool,
    },
    Service {
        name: String,
        running: Option<bool>,
        enabled: Option<bool>,
    },
    File {
        path: String,
        shape: Shape,
        mode: Option<String>,
        owner: Option<String>,
        group: Option<String>,
    },
    Copy {
        dest: String,
        content: String,
        mode: Option<String>,
    },
    Line {
        path: String,
        line: String,
        regexp: Option<String>,
        present: bool,
    },
    Command {
        run: String,
        creates: Option<String>,
    },
    Unknown {
        module: String,
        why: String,
    },
}

/// One task of a playbook, once it has been read.
#[derive(Clone, Debug)]
pub struct Step {
    pub name: String,
    pub want: Want,
    /// `become: true`, so it needs root.
    pub root: bool,
    /// A `when:` Molda did not work out. It makes the answer a maybe.
    pub maybe: Option<String>,
    /// `no_log: true`. Nothing about what this task holds is shown.
    pub quiet: bool,
}

/// What a probe said about one step, as plain pairs.
pub type Said = Vec<(String, String)>;

fn find<'a>(said: &'a Said, key: &str) -> Option<&'a str> {
    said.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Is a package there. The question each packager answers differently.
fn package_question(packager: &str, name: &str) -> String {
    let n = quoted(name);
    let test = match packager {
        "apt-get" => {
            format!("dpkg-query -W -f='${{db:Status-Status}}' {n} 2>/dev/null | grep -qx installed")
        }
        "dnf" | "yum" | "zypper" => format!("rpm -q {n} >/dev/null 2>&1"),
        "apk" => format!("apk info -e {n} >/dev/null 2>&1"),
        "pacman" => format!("pacman -Q {n} >/dev/null 2>&1"),
        _ => return format!("echo 'package {name}=unknown'"),
    };
    format!("{test} && echo 'package {name}=yes' || echo 'package {name}=no'")
}

impl Want {
    /// Shell that prints what is true on the host right now.
    pub fn probe(&self, facts: &Facts) -> String {
        match self {
            Want::Package { names, .. } => names
                .iter()
                .map(|n| package_question(&facts.packager, n))
                .collect::<Vec<_>>()
                .join("\n"),
            Want::Service { name, .. } => {
                if !facts.systemd {
                    return "echo 'service=unknown'".to_string();
                }
                let n = quoted(name);
                format!(
                    "echo \"running=$(systemctl is-active {n} 2>/dev/null || true)\"\necho \"enabled=$(systemctl is-enabled {n} 2>/dev/null || true)\""
                )
            }
            Want::File { path, .. } => facts.stat(path),
            Want::Copy { dest, .. } => {
                let mut out = facts.stat(dest);
                if facts.sha.is_empty() {
                    out.push_str("\necho 'sha=unknown'");
                } else {
                    out.push_str(&format!(
                        "\necho \"sha=$({} {} 2>/dev/null | cut -d' ' -f1)\"",
                        facts.sha,
                        quoted(dest)
                    ));
                }
                out
            }
            Want::Line {
                path, line, regexp, ..
            } => {
                let p = quoted(path);
                let mut out = format!(
                    "test -e {p} && echo 'file=yes' || echo 'file=no'\necho \"exact=$(grep -c -x -F -- {} {p} 2>/dev/null || true)\"",
                    quoted(line)
                );
                if let Some(re) = regexp {
                    out.push_str(&format!(
                        "\necho \"match=$(grep -c -E -- {} {p} 2>/dev/null || true)\"",
                        quoted(re)
                    ));
                }
                out
            }
            Want::Command { creates, .. } => match creates {
                Some(path) => format!(
                    "test -e {} && echo 'creates=yes' || echo 'creates=no'",
                    quoted(path)
                ),
                None => String::new(),
            },
            Want::Unknown { .. } => String::new(),
        }
    }

    /// What the answers mean. The second half is why, when there is a why.
    pub fn decide(&self, said: &Said, facts: &Facts) -> (Change, Option<String>) {
        match self {
            Want::Unknown { module, why } => (Change::Unknown, Some(format!("`{module}` {why}"))),
            Want::Command { run, creates } => match creates {
                Some(path) if find(said, "creates") == Some("yes") => {
                    (Change::None, Some(format!("{path} is already there")))
                }
                Some(_) => (Change::Update, None),
                None => {
                    let short: String = run.chars().take(40).collect();
                    (
                        Change::Unknown,
                        Some(format!(
                            "a command cannot be asked what it would do, `{short}`"
                        )),
                    )
                }
            },
            Want::Package { names, present } => {
                let mut todo = Vec::new();
                for name in names {
                    match find(said, &format!("package {name}")) {
                        Some("unknown") | None => {
                            return (
                                Change::Unknown,
                                Some("this host has no package manager Molda knows".into()),
                            );
                        }
                        Some("yes") if !present => todo.push(name.clone()),
                        Some("no") if *present => todo.push(name.clone()),
                        _ => {}
                    }
                }
                if todo.is_empty() {
                    (Change::None, None)
                } else if *present {
                    (
                        Change::Update,
                        Some(format!("would install {}", todo.join(", "))),
                    )
                } else {
                    // Taking software off a server is not a small thing.
                    (
                        Change::Delete,
                        Some(format!("would remove {}", todo.join(", "))),
                    )
                }
            }
            Want::Service {
                name,
                running,
                enabled,
            } => {
                if !facts.systemd {
                    return (
                        Change::Unknown,
                        Some("this host does not run systemd".into()),
                    );
                }
                let is_running = find(said, "running").unwrap_or("");
                let is_enabled = find(said, "enabled").unwrap_or("");
                if is_running.is_empty() && is_enabled.is_empty() {
                    return (
                        Change::Unknown,
                        Some(format!("systemd says nothing about {name}")),
                    );
                }
                let mut todo = Vec::new();
                if let Some(want) = running {
                    let now = is_running == "active";
                    if now != *want {
                        todo.push(if *want { "start it" } else { "stop it" });
                    }
                }
                if let Some(want) = enabled {
                    let now = is_enabled == "enabled";
                    if now != *want {
                        todo.push(if *want {
                            "switch it on at boot"
                        } else {
                            "switch it off at boot"
                        });
                    }
                }
                if todo.is_empty() {
                    (Change::None, None)
                } else {
                    (Change::Update, Some(todo.join(" and ")))
                }
            }
            Want::File {
                path,
                shape,
                mode,
                owner,
                group,
            } => {
                let now = find(said, "stat").unwrap_or("missing");
                let there = now != "missing";
                let bits: Vec<&str> = now.split('|').collect();
                let kind = bits.first().copied().unwrap_or("").to_ascii_lowercase();
                match shape {
                    Shape::Gone => {
                        if there {
                            (Change::Delete, Some(format!("would remove {path}")))
                        } else {
                            (Change::None, None)
                        }
                    }
                    Shape::Folder if !there => {
                        (Change::Create, Some("would make the folder".into()))
                    }
                    Shape::There if !there => (Change::Create, Some("would make the file".into())),
                    Shape::Folder if !kind.contains("directory") => (
                        Change::Replace,
                        Some(format!("{path} is there but it is not a folder")),
                    ),
                    _ => {
                        let mut todo = Vec::new();
                        if let (Some(want), Some(now)) = (mode, bits.get(1)) {
                            if want.trim_start_matches('0') != now.trim_start_matches('0') {
                                todo.push(format!("set it to {want}"));
                            }
                        }
                        if let (Some(want), Some(now)) = (owner, bits.get(2)) {
                            if want != now {
                                todo.push(format!("give it to {want}"));
                            }
                        }
                        if let (Some(want), Some(now)) = (group, bits.get(3)) {
                            if want != now {
                                todo.push(format!("put it in {want}"));
                            }
                        }
                        if todo.is_empty() {
                            (Change::None, None)
                        } else {
                            (Change::Update, Some(todo.join(", ")))
                        }
                    }
                }
            }
            Want::Copy { content, mode, .. } => {
                let want = sha::of(content.as_bytes());
                let now = find(said, "sha").unwrap_or("");
                if now == "unknown" {
                    return (
                        Change::Unknown,
                        Some("this host cannot hash a file, so Molda cannot compare".into()),
                    );
                }
                if now.is_empty() {
                    return (Change::Create, Some("would write the file".into()));
                }
                if now != want {
                    return (
                        Change::Update,
                        Some("the file on the server is different".into()),
                    );
                }
                let bits: Vec<&str> = find(said, "stat").unwrap_or("").split('|').collect();
                match (mode, bits.get(1)) {
                    (Some(want), Some(now))
                        if want.trim_start_matches('0') != now.trim_start_matches('0') =>
                    {
                        (Change::Update, Some(format!("set it to {want}")))
                    }
                    _ => (Change::None, None),
                }
            }
            Want::Line {
                path,
                present,
                regexp,
                ..
            } => {
                if find(said, "file") == Some("no") {
                    return if *present {
                        (
                            Change::Create,
                            Some(format!("would make {path} and put the line in it")),
                        )
                    } else {
                        (Change::None, None)
                    };
                }
                let exact: u32 = find(said, "exact")
                    .unwrap_or("0")
                    .trim()
                    .parse()
                    .unwrap_or(0);
                let matched: u32 = find(said, "match")
                    .unwrap_or("0")
                    .trim()
                    .parse()
                    .unwrap_or(0);
                if *present {
                    if exact > 0 {
                        (Change::None, None)
                    } else if regexp.is_some() && matched > 0 {
                        (
                            Change::Update,
                            Some("would write over the line that is there".into()),
                        )
                    } else {
                        (Change::Update, Some("would add the line".into()))
                    }
                } else if exact > 0 || matched > 0 {
                    (Change::Update, Some("would take the line out".into()))
                } else {
                    (Change::None, None)
                }
            }
        }
    }

    /// Shell that makes it so. Only ever run after somebody agreed.
    pub fn work(&self, facts: &Facts) -> String {
        match self {
            Want::Unknown { .. } => String::new(),
            Want::Command { run, .. } => run.clone(),
            Want::Package { names, present } => {
                let list = names
                    .iter()
                    .map(|n| quoted(n))
                    .collect::<Vec<_>>()
                    .join(" ");
                match (facts.packager.as_str(), present) {
                    ("apt-get", true) => {
                        format!("DEBIAN_FRONTEND=noninteractive apt-get install -y -q {list}")
                    }
                    ("apt-get", false) => {
                        format!("DEBIAN_FRONTEND=noninteractive apt-get remove -y -q {list}")
                    }
                    ("dnf" | "yum" | "zypper", true) => {
                        format!("{} install -y {list}", facts.packager)
                    }
                    ("dnf" | "yum" | "zypper", false) => {
                        format!("{} remove -y {list}", facts.packager)
                    }
                    ("apk", true) => format!("apk add --no-cache {list}"),
                    ("apk", false) => format!("apk del {list}"),
                    ("pacman", true) => format!("pacman -S --noconfirm {list}"),
                    ("pacman", false) => format!("pacman -R --noconfirm {list}"),
                    // No package manager Molda knows, so it says so and does
                    // nothing rather than running a command that would fail.
                    _ => String::new(),
                }
            }
            Want::Service {
                name,
                running,
                enabled,
            } => {
                let n = quoted(name);
                let mut lines = Vec::new();
                match running {
                    Some(true) => lines.push(format!("systemctl start {n}")),
                    Some(false) => lines.push(format!("systemctl stop {n}")),
                    None => {}
                }
                match enabled {
                    Some(true) => lines.push(format!("systemctl enable {n}")),
                    Some(false) => lines.push(format!("systemctl disable {n}")),
                    None => {}
                }
                lines.join("\n")
            }
            Want::File {
                path,
                shape,
                mode,
                owner,
                group,
            } => {
                let p = quoted(path);
                let mut lines = match shape {
                    Shape::Gone => vec![format!("rm -rf {p}")],
                    Shape::Folder => vec![format!("mkdir -p {p}")],
                    Shape::There => vec![format!("touch {p}")],
                };
                if *shape != Shape::Gone {
                    if let Some(mode) = mode {
                        lines.push(format!("chmod {} {p}", quoted(mode)));
                    }
                    if let Some(owner) = owner {
                        lines.push(format!("chown {} {p}", quoted(owner)));
                    }
                    if let Some(group) = group {
                        lines.push(format!("chgrp {} {p}", quoted(group)));
                    }
                }
                lines.join("\n")
            }
            Want::Copy {
                dest,
                content,
                mode,
            } => {
                let p = quoted(dest);
                let temp = quoted(&format!("{dest}.molda-new"));
                // Written beside the file and moved over it, so a reader never
                // sees half a file.
                let mut lines = vec![
                    format!(
                        "printf %s {} | base64 -d > {temp}",
                        quoted(&packed(content.as_bytes()))
                    ),
                    format!("mv {temp} {p}"),
                ];
                if let Some(mode) = mode {
                    lines.push(format!("chmod {} {p}", quoted(mode)));
                }
                lines.join("\n")
            }
            Want::Line {
                path,
                line,
                regexp,
                present,
            } => {
                let p = quoted(path);
                let l = quoted(line);
                match (present, regexp) {
                    (true, None) => {
                        format!("grep -qxF -- {l} {p} 2>/dev/null || printf '%s\\n' {l} >> {p}")
                    }
                    (true, Some(re)) => format!(
                        "if grep -qE -- {re} {p} 2>/dev/null; then awk -v re={re} -v line={l} '{{ if ($0 ~ re && !done) {{ print line; done=1 }} else print }}' {p} > {p}.molda-new && mv {p}.molda-new {p}; else printf '%s\\n' {l} >> {p}; fi",
                        re = quoted(re)
                    ),
                    (false, None) => format!(
                        "grep -vxF -- {l} {p} > {p}.molda-new 2>/dev/null && mv {p}.molda-new {p}"
                    ),
                    (false, Some(re)) => format!(
                        "grep -vE -- {re} {p} > {p}.molda-new 2>/dev/null && mv {p}.molda-new {p}",
                        re = quoted(re)
                    ),
                }
            }
        }
    }
}

/// Wrap a script so it runs as root, when the step asked for root.
pub fn as_root(script: &str, facts: &Facts) -> String {
    if facts.root {
        return script.to_string();
    }
    // The script travels packed, so no amount of quoting inside it can break
    // the line it travels on.
    format!(
        "printf %s {} | base64 -d | sudo -n sh -s",
        quoted(&packed(script.as_bytes()))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(pairs: &[(&str, &str)]) -> Said {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn debian() -> Facts {
        Facts {
            packager: "apt-get".into(),
            systemd: true,
            stat_gnu: true,
            sha: "sha256sum".into(),
            base64: true,
            ..Facts::default()
        }
    }

    #[test]
    fn a_package_that_is_there_is_no_change() {
        let want = Want::Package {
            names: vec!["nginr".into()],
            present: true,
        };
        let (change, _) = want.decide(&said(&[("package nginr", "yes")]), &debian());
        assert_eq!(change, Change::None);
        let (change, why) = want.decide(&said(&[("package nginr", "no")]), &debian());
        assert_eq!(change, Change::Update);
        assert_eq!(why.as_deref(), Some("would install nginr"));
    }

    #[test]
    fn taking_a_package_off_needs_a_yes() {
        let want = Want::Package {
            names: vec!["nginx".into()],
            present: false,
        };
        let (change, _) = want.decide(&said(&[("package nginx", "yes")]), &debian());
        assert_eq!(
            change,
            Change::Delete,
            "removing software has to be agreed, like destroying a server"
        );
        assert!(change.needs_consent());
    }

    #[test]
    fn a_host_without_a_package_manager_says_so() {
        let want = Want::Package {
            names: vec!["nginr".into()],
            present: true,
        };
        let (change, why) = want.decide(&said(&[("package nginr", "unknown")]), &Facts::default());
        assert_eq!(change, Change::Unknown);
        assert!(why.expect("a reason").contains("package manager"));
    }

    #[test]
    fn a_command_is_a_maybe_unless_it_says_what_it_makes() {
        let blind = Want::Command {
            run: "systemctl daemon-reload".into(),
            creates: None,
        };
        assert_eq!(blind.decide(&said(&[]), &debian()).0, Change::Unknown);

        let careful = Want::Command {
            run: "make build".into(),
            creates: Some("/srv/app".into()),
        };
        assert_eq!(
            careful.decide(&said(&[("creates", "yes")]), &debian()).0,
            Change::None
        );
        assert_eq!(
            careful.decide(&said(&[("creates", "no")]), &debian()).0,
            Change::Update
        );
    }

    #[test]
    fn a_file_that_matches_is_left_alone() {
        let want = Want::Copy {
            dest: "/etc/nginr.conf".into(),
            content: "listen 80\n".into(),
            mode: Some("0644".into()),
        };
        let hash = sha::of(b"listen 80\n");
        let same = said(&[("sha", &hash), ("stat", "regular file|644|root|root")]);
        assert_eq!(want.decide(&same, &debian()).0, Change::None);

        let other = said(&[("sha", "0000"), ("stat", "regular file|644|root|root")]);
        assert_eq!(want.decide(&other, &debian()).0, Change::Update);

        let missing = said(&[("sha", ""), ("stat", "missing")]);
        assert_eq!(want.decide(&missing, &debian()).0, Change::Create);
    }

    #[test]
    fn a_mode_that_differs_is_a_change() {
        let want = Want::File {
            path: "/etc/nginr.conf".into(),
            shape: Shape::There,
            mode: Some("0600".into()),
            owner: None,
            group: None,
        };
        let (change, why) =
            want.decide(&said(&[("stat", "regular file|644|root|root")]), &debian());
        assert_eq!(change, Change::Update);
        assert_eq!(why.as_deref(), Some("set it to 0600"));
    }

    #[test]
    fn a_service_says_what_it_would_do() {
        let want = Want::Service {
            name: "nginr".into(),
            running: Some(true),
            enabled: Some(true),
        };
        let (change, why) = want.decide(
            &said(&[("running", "inactive"), ("enabled", "enabled")]),
            &debian(),
        );
        assert_eq!(change, Change::Update);
        assert_eq!(why.as_deref(), Some("start it"));
        let (change, _) = want.decide(
            &said(&[("running", "active"), ("enabled", "enabled")]),
            &debian(),
        );
        assert_eq!(change, Change::None);
    }

    #[test]
    fn without_systemd_a_service_is_a_maybe() {
        let want = Want::Service {
            name: "nginr".into(),
            running: Some(true),
            enabled: None,
        };
        let (change, why) = want.decide(&said(&[("service", "unknown")]), &Facts::default());
        assert_eq!(change, Change::Unknown);
        assert!(why.expect("a reason").contains("systemd"));
    }

    #[test]
    fn a_line_already_in_the_file_is_no_change() {
        let want = Want::Line {
            path: "/etc/hosts".into(),
            line: "10.0.1.11 web-1".into(),
            regexp: Some("web-1$".into()),
            present: true,
        };
        assert_eq!(
            want.decide(
                &said(&[("file", "yes"), ("exact", "1"), ("match", "1")]),
                &debian()
            )
            .0,
            Change::None
        );
        let (change, why) = want.decide(
            &said(&[("file", "yes"), ("exact", "0"), ("match", "1")]),
            &debian(),
        );
        assert_eq!(change, Change::Update);
        assert_eq!(
            why.as_deref(),
            Some("would write over the line that is there")
        );
    }

    #[test]
    fn root_work_travels_packed() {
        let script = as_root("echo 'it\\'s fine'", &Facts::default());
        assert!(script.starts_with("printf %s '"));
        assert!(script.ends_with("| base64 -d | sudo -n sh -s"));
        assert!(
            !script.contains("echo"),
            "the script itself is packed, so no quote of its own can get out"
        );
    }
}
