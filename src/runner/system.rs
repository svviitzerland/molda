//! The modules that are about packages, services, people and the rest of a
//! system.

use super::act::{Act, Done, Extra, Given, Heard, Looks, Touched};
use super::facts;
use super::jinja::{Bad, unsupported, wrong};
use super::shell::{self, quoted};
use crate::model::Change;
use serde_json::{Map, Value, json};

fn all(names: &[String]) -> String {
    names
        .iter()
        .map(|n| quoted(n))
        .collect::<Vec<_>>()
        .join(" ")
}

const APT: &str = "DEBIAN_FRONTEND=noninteractive apt-get -q -o DPkg::Lock::Timeout=300";

/// Mirrors stumble, and a new machine is often busy with its own update.
fn apt_update() -> String {
    format!("for n in 2 5 10 15 20; do {APT} update && return 0; sleep $n; done\n{APT} update")
}

/// `apt`, `dnf`, `apk`, `pacman` and `package`.
pub fn package(act: &Act<'_>, module: &str, mut g: Given) -> Result<Done, Bad> {
    let manager = act.facts.packager.as_str();
    if manager.is_empty() {
        act.ask("true")?;
    }
    let fits = match module {
        "package" => true,
        "dnf" => matches!(manager, "dnf" | "yum"),
        other => other == manager,
    };
    if !fits {
        return wrong(format!(
            "this server has {manager}, and the task is for {module}"
        ));
    }
    if !matches!(manager, "apt" | "dnf" | "yum" | "apk" | "pacman") {
        return unsupported(format!("packages with `{manager}` are not done (yet)"));
    }
    let names: Vec<String> = g.list(&["name", "pkg", "package"]).unwrap_or_default();
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let refresh = g.flag(&["update_cache", "update-cache"]).unwrap_or(false);
    let valid = g.number(&["cache_valid_time"])?;
    let refresh = refresh || valid.is_some_and(|v| v > 0);
    let valid = valid.unwrap_or(0);
    let mut opts = String::new();
    let upgrade = if module == "apt" {
        g.text(&["upgrade"]).filter(|u| u != "no" && u != "False")
    } else {
        None
    };
    let older = g
        .flag(&[
            "allow_downgrade",
            "allow-downgrade",
            "allow_downgrades",
            "allow-downgrades",
        ])
        .unwrap_or(false);
    if manager == "apt" {
        if older {
            opts.push_str(" --allow-downgrades");
        }
        if g.flag(&["install_recommends", "install-recommends"]) == Some(false) {
            opts.push_str(" --no-install-recommends");
        }
        if let Some(from) = g.text(&["default_release"]) {
            opts.push_str(&format!(" -t {}", quoted(&from)));
        }
        let dpkg = g
            .text(&["dpkg_options"])
            .unwrap_or_else(|| "force-confdef,force-confold".into());
        for o in dpkg.split(',') {
            opts.push_str(&format!(
                " -o Dpkg::Options::={}",
                quoted(&format!("--{}", o.trim()))
            ));
        }
        g.skip(&[
            "force_apt_get",
            "lock_timeout",
            "update_cache_retries",
            "update_cache_retry_max_delay",
        ]);
    }
    if matches!(manager, "dnf" | "yum") {
        for (key, flag) in [
            ("enablerepo", "--enablerepo"),
            ("disablerepo", "--disablerepo"),
        ] {
            let repos = g.list(&[key]).unwrap_or_default();
            if repos.is_empty() {
                continue;
            }
            // Ansible passes over a repo that is not there, and dnf would stop.
            let heard = act.ask(&format!("{manager} -q repolist --all"))?;
            let known: Vec<&str> = heard
                .out
                .lines()
                .skip(1)
                .filter_map(|l| l.split_whitespace().next())
                .collect();
            for repo in repos {
                if !repo.contains('*') && !known.contains(&repo.as_str()) {
                    act.notes.borrow_mut().push(format!(
                        "there is no repo {repo} here, so it is passed over"
                    ));
                    continue;
                }
                opts.push_str(&format!(" {flag}={}", quoted(&repo)));
            }
        }
        if g.flag(&["disable_gpg_check"]) == Some(true) {
            opts.push_str(" --nogpgcheck");
        }
        if g.flag(&["install_weak_deps"]) == Some(false) {
            opts.push_str(" --setopt=install_weak_deps=False");
        }
        g.skip(&["lock_timeout"]);
    }
    // Keeps what is installed from starting by itself, only for this step.
    let guard = match g.number(&["policy_rc_d"])? {
        Some(code) if manager == "apt" => format!(
            "p=/usr/sbin/policy-rc.d\n[ -e $p ] && {{ mv $p $p.molda || return 1; }}\ntrap 'rm -f $p; [ -e $p.molda ] && mv $p.molda $p' EXIT\nprintf '#!/bin/sh\\nexit %s\\n' {code} > $p && chmod 0755 $p || return 1\n"
        ),
        _ => String::new(),
    };
    let tidy = g.flag(&["autoremove"]).unwrap_or(false);
    let purge = g.flag(&["purge"]).unwrap_or(false);
    g.only("use", &json!("auto"))?;
    g.only("autoclean", &json!(false))?;
    g.done()?;
    if let Some(odd) = names.iter().find(|n| {
        n.contains(['*', '@', '/', ' ', '<', '>']) || n.ends_with(".deb") || n.ends_with(".rpm")
    }) {
        return unsupported(format!(
            "the package `{odd}` is written in a way that is not done (yet)"
        ));
    }

    // The lists come first, because everything after leans on them.
    let mut refreshed = false;
    if refresh && matches!(manager, "apt" | "apk" | "pacman" | "dnf" | "yum") {
        let old = if manager == "apt" {
            let heard = act.ask("t=0; for f in /var/lib/apt/periodic/update-success-stamp /var/lib/apt/lists; do [ -e \"$f\" ] && { t=$(stat -c %Y \"$f\"); break; }; done; echo \"age=$(( $(date +%s) - t ))\"")?;
            let age: u64 = heard
                .get("age")
                .and_then(|a| a.parse().ok())
                .unwrap_or(u64::MAX);
            age > valid
        } else {
            true
        };
        if old && !act.plan {
            let run = match manager {
                "apt" => apt_update(),
                "apk" => "apk update".into(),
                "pacman" => "pacman -Sy --noconfirm".into(),
                _ => format!("{manager} -q makecache"),
            };
            act.work(&run)?.must("refreshing the package lists")?;
        }
        refreshed = old;
    }
    let stale = act.plan && (refreshed || act.is_touched_kind("packages"));

    if let Some(how) = upgrade {
        if !names.is_empty() {
            return unsupported("`upgrade` and `name` together are not done (yet)");
        }
        let verb = match how.as_str() {
            "dist" => "dist-upgrade",
            "full" => "full-upgrade",
            "yes" | "safe" | "True" => "upgrade --with-new-pkgs",
            _ => return unsupported("that kind of `upgrade` is not done (yet)"),
        };
        let tidy = if tidy { " --auto-remove" } else { "" };
        let (new, gone) = rehearse(act, &format!("{verb}{tidy}{opts}"))?.map_err(Bad::Wrong)?;
        if new.is_empty() && gone.is_empty() {
            return Ok(if stale {
                Done::did(Change::Unknown, "it depends on what the fresh lists say")
            } else {
                Done::same()
            });
        }
        let mut done = Done::did(
            Change::Update,
            format!("would upgrade {} packages", new.len()),
        );
        done.gone = gone;
        done.touched = new.into_iter().map(Touched::Package).collect();
        act.consent(&done.gone)?;
        if !act.plan {
            act.work(&format!("{guard}{APT} -y {verb}{tidy}{opts}"))?
                .must("upgrading")?;
        }
        return Ok(done);
    }

    if names.is_empty() {
        if tidy {
            return unsupported("`autoremove` without a name is not done (yet)");
        }
        return Ok(if refreshed {
            Done::did(Change::Update, "would refresh the package lists")
                .touching(Touched::Other("packages"))
                .with("cache_updated", true)
        } else {
            Done::same().with("cache_updated", false)
        });
    }

    // What is there now. `nginx=1.2*` asks for one version.
    let mut script = String::new();
    for name in &names {
        let (bare, version) = split_version(manager, name);
        let n = quoted(bare);
        script.push_str(&match manager {
            "apt" => format!("v=$(dpkg-query -W -f='${{db:Status-Status}} ${{Version}}\\n' {n} 2>/dev/null | sed -n 's/^installed //p' | head -n 1)\n[ -n \"$v\" ] || v=$(dpkg-query -W -f='${{db:Status-Status}} ${{Provides}}\\n' 2>/dev/null | sed -n 's/^installed //p' | tr ',' '\\n' | sed 's/^ *//; s/ .*//' | grep -qxF {n} && echo provided)\necho \"is=$v\"\n"),
            "dnf" | "yum" => format!("v=$(rpm -q --qf '%{{VERSION}}-%{{RELEASE}}\\n' {n} 2>/dev/null) || v=$(rpm -q --whatprovides --qf '%{{VERSION}}-%{{RELEASE}}\\n' {n} 2>/dev/null) || v=\necho \"is=$(echo \"$v\" | head -n 1)\"\n"),
            "apk" => format!("echo \"is=$(apk info -e {n} >/dev/null 2>&1 && echo yes)\"\n"),
            _ => format!("echo \"is=$(pacman -Q {n} 2>/dev/null | cut -d' ' -f2)\"\n"),
        });
        if version.is_some() && !matches!(manager, "apt") {
            return unsupported(format!(
                "one version of a package with `{manager}` is not done (yet)"
            ));
        }
    }
    let heard = act.ask(&script)?;
    let is: Vec<&str> = heard
        .out
        .lines()
        .filter_map(|l| l.strip_prefix("is="))
        .collect();
    if is.len() != names.len() {
        return wrong(format!(
            "the server would not say what is installed. {}",
            heard.complaint()
        ));
    }
    let there = |i: usize| !is[i].is_empty();

    match state.as_str() {
        "present" | "installed" | "latest" => {
            let mut todo: Vec<String> = Vec::new();
            for (i, name) in names.iter().enumerate() {
                let right = match split_version(manager, name).1 {
                    None => there(i),
                    Some(want) => match want.strip_suffix('*') {
                        Some(head) => is[i].starts_with(head),
                        None => is[i] == want,
                    },
                };
                if !right {
                    todo.push(name.clone());
                }
            }
            let missing = !todo.is_empty();
            let mut maybe = false;
            if state == "latest" {
                let newer = act.ask(&match manager {
                    "apt" => format!("{APT} -s install{opts} {} | sed -n 's/^Inst \\([^ ]*\\).*/new=\\1/p'", all(&names)),
                    "dnf" | "yum" => format!("{manager} -q check-update{opts} {} >/dev/null 2>&1; [ $? = 100 ] && echo new=1", all(&names)),
                    "apk" => format!("apk version -l '<' {} 2>/dev/null | sed -n '2,$s/.*/new=1/p'", all(&names)),
                    _ => format!("pacman -Qu {} >/dev/null 2>&1 && echo new=1", all(&names)),
                })?;
                if newer.get("new").is_some() {
                    todo = names.clone();
                } else {
                    maybe = stale;
                }
            }
            if todo.is_empty() {
                return Ok(if maybe {
                    Done::did(Change::Unknown, "it depends on what the fresh lists say")
                } else {
                    Done::same()
                });
            }
            let mut done = Done::did(
                Change::Update,
                format!(
                    "would {} {}",
                    if missing { "install" } else { "upgrade" },
                    todo.join(", ")
                ),
            );
            if matches!(manager, "apt" | "dnf" | "yum") {
                // Putting one thing in can push another thing out.
                let tried = if manager == "apt" {
                    rehearse(act, &format!("install{opts} {}", all(&todo)))?
                } else {
                    rehearse_dnf(
                        act,
                        &format!("{manager} install --assumeno{opts} {}", all(&todo)),
                    )?
                };
                match tried {
                    Ok((_, gone)) => done.gone = gone,
                    Err(why) if !stale => {
                        return wrong(format!(
                            "installing {} would not work. {why}",
                            todo.join(", ")
                        ));
                    }
                    Err(_) => {}
                }
                if !done.gone.is_empty() {
                    done.change = Change::Delete;
                    done.why = Some(format!(
                        "{}, and that removes {}",
                        done.why.unwrap_or_default(),
                        done.gone.join(", ")
                    ));
                }
            }
            act.consent(&done.gone)?;
            if !act.plan {
                let list = all(&todo);
                act.work(&match manager {
                    "apt" => format!("{guard}{APT} -y install{opts} {list}"),
                    "dnf" | "yum" => format!(
                        "{manager} -y install{opts} {list}{}",
                        if state == "latest" {
                            format!(" && {manager} -y upgrade{opts} {list}")
                        } else {
                            String::new()
                        }
                    ),
                    "apk" => format!(
                        "apk add {}{list}",
                        if state == "latest" { "-u " } else { "" }
                    ),
                    _ => format!("pacman -S --noconfirm --needed {list}"),
                })?
                .must(&format!("installing {}", todo.join(", ")))?;
            }
            done.touched = todo.into_iter().map(Touched::Package).collect();
            Ok(done)
        }
        "absent" | "removed" => {
            let todo: Vec<String> = names
                .iter()
                .enumerate()
                .filter(|(i, _)| there(*i) && is[*i] != "provided")
                .map(|(_, n)| split_version(manager, n).0.to_string())
                .collect();
            // A step before this one puts it there, so by then it will be.
            let coming: Vec<String> = names
                .iter()
                .map(|n| split_version(manager, n).0.to_string())
                .filter(|n| act.plan && !todo.contains(n))
                .filter(|n| act.touched.contains(&Touched::Package(n.clone())))
                .collect();
            if todo.is_empty() && !coming.is_empty() {
                let mut done = Done::did(
                    Change::Delete,
                    format!(
                        "would remove {} again, which a step before this one installs",
                        coming.join(", ")
                    ),
                );
                done.gone = coming;
                return Ok(done);
            }
            if todo.is_empty() {
                return Ok(Done::same());
            }
            let verb = format!(
                "{}{}",
                if purge { "purge" } else { "remove" },
                if tidy { " --auto-remove" } else { "" }
            );
            let mut gone = todo.clone();
            gone.extend(coming);
            // Whatever leans on it goes too, and that has to be said.
            if manager == "apt" {
                for more in rehearse(act, &format!("{verb} {}", all(&todo)))?
                    .map_err(Bad::Wrong)?
                    .1
                {
                    if !gone.contains(&more) {
                        gone.push(more);
                    }
                }
            } else if matches!(manager, "dnf" | "yum") {
                for more in
                    rehearse_dnf(act, &format!("{manager} remove --assumeno {}", all(&todo)))?
                        .map_err(Bad::Wrong)?
                        .1
                {
                    if !gone.contains(&more) {
                        gone.push(more);
                    }
                }
            }
            let mut done = Done::did(Change::Delete, format!("would remove {}", gone.join(", ")));
            done.gone = gone;
            act.consent(&done.gone)?;
            if !act.plan {
                let list = all(&todo);
                act.work(&match manager {
                    "apt" => format!("{APT} -y {verb} {list}"),
                    "dnf" | "yum" => format!("{manager} -y remove {list}"),
                    "apk" => format!("apk del {list}"),
                    _ => format!("pacman -R --noconfirm {list}"),
                })?
                .must(&format!("removing {}", todo.join(", ")))?;
            }
            done.touched = todo.into_iter().map(Touched::Package).collect();
            Ok(done)
        }
        other => unsupported(format!("`state: {other}` for a package is not done (yet)")),
    }
}

fn split_version<'a>(manager: &str, name: &'a str) -> (&'a str, Option<&'a str>) {
    match name.split_once('=') {
        Some((n, v)) if manager == "apt" => (n, Some(v)),
        _ => (name, None),
    }
}

/// The new and the gone, or why it would not work.
type Tried = Result<(Vec<String>, Vec<String>), String>;

/// The same for dnf, which only tells it in a table for people.
fn rehearse_dnf(act: &Act<'_>, what: &str) -> Result<Tried, Bad> {
    let heard = act.ask(&format!("LC_ALL=C {what} 2>&1"))?;
    let out = &heard.out;
    if !out.contains("Operation aborted") && !out.contains("Nothing to do") {
        let why = out
            .lines()
            .rev()
            .find(|l| l.starts_with("Error"))
            .unwrap_or("dnf did not say why.");
        return Ok(Err(why.trim().to_string()));
    }
    let (mut new, mut gone, mut going) = (Vec::new(), Vec::new(), false);
    for line in out.lines() {
        if !line.starts_with(' ') {
            going = line.starts_with("Removing");
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            // `replacing  podman-docker.noarch 5.0`, under the one that does it.
            ["replacing", name, ..] => {
                gone.push(name.rsplit_once('.').map_or(name, |(n, _)| n).to_string())
            }
            [name, _, _, _, ..] if going => gone.push(name.to_string()),
            [name, _, _, _, ..] => new.push(name.to_string()),
            _ => {}
        }
    }
    Ok(Ok((new, gone)))
}

/// What apt would do, without doing it.
fn rehearse(act: &Act<'_>, what: &str) -> Result<Tried, Bad> {
    let heard = act.ask(&format!("{APT} -s {what}"))?;
    if !heard.ok() {
        let why = heard
            .err
            .lines()
            .chain(heard.out.lines())
            .find(|l| l.starts_with("E:"))
            .unwrap_or("apt did not say why.");
        return Ok(Err(why.to_string()));
    }
    let pick = |word: &str| {
        heard
            .out
            .lines()
            .filter_map(|l| {
                l.strip_prefix(word)?
                    .split_whitespace()
                    .next()
                    .map(str::to_string)
            })
            .collect::<Vec<_>>()
    };
    let new = pick("Inst ");
    // A package that comes back in the same breath is not gone.
    let mut gone = pick("Remv ");
    gone.extend(pick("Purg "));
    gone.sort();
    gone.dedup();
    gone.retain(|g| !new.contains(g));
    Ok(Ok((new, gone)))
}

/// The keys `rpm` trusts.
pub fn rpm_key(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let key = g.need(&["key"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    g.only("validate_certs", &json!(true))?;
    g.done()?;
    let bare = key.trim().trim_start_matches("0x").trim_start_matches("0X");
    let is_id = bare.len() >= 8 && bare.bytes().all(|b| b.is_ascii_hexdigit());
    let k = quoted(&key);
    // The key is only read here. Nothing is kept on the server.
    let ids = if is_id {
        format!("id={}", quoted(bare))
    } else if key.contains("://") {
        format!(
            "id=$( (curl -fsSL {k} || wget -qO- {k}) 2>/dev/null | gpg --batch --no-tty --with-colons --show-keys 2>/dev/null | awk -F: '/^pub/ {{print $5; exit}}')"
        )
    } else {
        format!(
            "id=$(gpg --batch --no-tty --with-colons --show-keys {k} 2>/dev/null | awk -F: '/^pub/ {{print $5; exit}}')"
        )
    };
    let heard = act.ask(&format!(
        "command -v rpm >/dev/null 2>&1 || {{ echo norpm=1; return 0; }}\ncommand -v gpg >/dev/null 2>&1 || {{ echo nogpg=1; return 0; }}\n{ids}\necho \"id=$id\"\nshort=$(printf %s \"$id\" | tail -c 8 | tr A-F a-f)\n[ -n \"$short\" ] && rpm -q gpg-pubkey 2>/dev/null | grep -q \"^gpg-pubkey-$short-\" && echo has=1\nreturn 0"
    ))?;
    if heard.get("norpm").is_some() {
        return wrong("this server does not use rpm");
    }
    if heard.get("nogpg").is_some() {
        return unsupported("`rpm_key` on a server without `gpg` is not done (yet)");
    }
    let id = heard.get("id").unwrap_or("").to_string();
    if id.is_empty() {
        return wrong(format!("no key could be read from {key}"));
    }
    let has = heard.get("has").is_some();
    let done = if state == "absent" {
        if !has {
            return Ok(Done::same());
        }
        let mut done = Done::did(Change::Delete, format!("would stop trusting the key {id}"));
        done.gone = vec![format!("the key {id}")];
        act.consent(&done.gone)?;
        if !act.plan {
            let short = id[id.len().saturating_sub(8)..].to_lowercase();
            act.work(&format!("rpm --erase --allmatches gpg-pubkey-{short}"))?
                .must("removing the key")?;
        }
        done
    } else {
        if has {
            return Ok(Done::same());
        }
        if is_id {
            return wrong("a key can not be added by its number alone");
        }
        if !act.plan {
            act.work(&format!("rpm --import {k}"))?
                .must("adding the key")?;
        }
        Done::did(Change::Create, format!("would trust the key {id}"))
    };
    Ok(done.touching(Touched::Other("packages")))
}

pub fn service(act: &Act<'_>, module: &str, mut g: Given) -> Result<Done, Bad> {
    let name = g.text(&["name", "service", "unit"]);
    let state = g.text(&["state"]);
    let enabled = g.flag(&["enabled"]);
    let reload = g.flag(&["daemon_reload", "daemon-reload"]).unwrap_or(false);
    let reexec = g.flag(&["daemon_reexec", "daemon-reexec"]).unwrap_or(false);
    let masked = g.flag(&["masked"]);
    let wait = if g.flag(&["no_block"]) == Some(true) {
        " --no-block"
    } else {
        ""
    };
    g.only("scope", &json!("system"))?;
    g.only("use", &json!("auto"))?;
    g.only("force", &json!(false))?;
    if module == "service" {
        // These only matter where there is no systemd.
        g.skip(&["sleep", "pattern", "arguments", "args", "runlevel"]);
    }
    g.done()?;

    let manager = act.facts.services.as_str();
    if manager.is_empty() {
        act.ask("true")?;
    }
    if manager == "openrc" && !reload && !reexec && masked.is_none() {
        return openrc(act, name, state, enabled);
    }
    if manager != "systemd" {
        return unsupported("services without systemd are not done (yet)");
    }
    if !act.plan && (reload || reexec) {
        let verb = if reexec {
            "daemon-reexec"
        } else {
            "daemon-reload"
        };
        act.work(&format!("systemctl {verb}"))?
            .must("reloading systemd")?;
    }
    let Some(name) = name else {
        return if state.is_some() || enabled.is_some() || masked.is_some() {
            wrong("no service is named")
        } else {
            Ok(Done::same().because("systemd reads its own files again"))
        };
    };
    if name.contains('*') {
        return unsupported("a service with a `*` in its name is not done (yet)");
    }
    let n = quoted(&name);
    let heard = act.ask(&format!(
        "systemctl show -p LoadState -p ActiveState -p SubState -p UnitFileState {n}\nsystemctl is-enabled {n} >/dev/null 2>&1 && echo on=1\n[ -e /etc/init.d/{n} ] && echo old=1\nreturn 0"
    ))?;
    let load = heard.get("LoadState").unwrap_or("not-found").to_string();
    let status = json!({
        "ActiveState": heard.get("ActiveState").unwrap_or(""), "SubState": heard.get("SubState").unwrap_or(""),
        "LoadState": load, "UnitFileState": heard.get("UnitFileState").unwrap_or(""), super::jinja::PARTIAL: true,
    });
    let running = matches!(
        heard.get("ActiveState"),
        Some("active" | "activating" | "reloading")
    );
    let on = heard.get("on").is_some();
    let mut words: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let lost = load == "not-found" && heard.get("old").is_none();
    if lost && !(act.plan && !act.touched.is_empty()) {
        return wrong(format!("systemd does not know the service {name}"));
    }
    if let Some(masked) = masked {
        if masked != (load == "masked") {
            words.push(if masked { "lock it away" } else { "unlock it" }.into());
            lines.push(format!(
                "systemctl {} {n} || return 1",
                if masked { "mask" } else { "unmask" }
            ));
        }
    }
    if let Some(want) = enabled {
        if want != on {
            words.push(
                if want {
                    "switch it on at boot"
                } else {
                    "switch it off at boot"
                }
                .into(),
            );
            lines.push(format!(
                "systemctl {} {n} || return 1",
                if want { "enable" } else { "disable" }
            ));
        }
    }
    let verb = match state.as_deref() {
        None => None,
        Some("started") => (!running).then_some("start"),
        Some("stopped") => running.then_some("stop"),
        Some("restarted") => Some("restart"),
        Some("reloaded") => Some(if running { "reload" } else { "start" }),
        Some(other) => return wrong(format!("`{other}` is not a state of a service")),
    };
    if let Some(verb) = verb {
        words.push(format!("{verb} it"));
        lines.push(format!(
            "systemctl {verb}{wait} {n} || {{ journalctl -n 5 --no-pager -u {n} >&2; return 1; }}"
        ));
    }
    let known = |d: Done| {
        let mut d = d.with("name", name.clone()).with("status", status.clone());
        if let Some(s) = &state {
            d = d.with("state", if s == "stopped" { "stopped" } else { "started" });
        }
        if let Some(e) = enabled {
            d = d.with("enabled", e);
        }
        d
    };
    if lines.is_empty() {
        return Ok(known(Done::same()));
    }
    if !act.plan {
        act.work(&lines.join("\n"))?
            .must(&format!("the service {name}"))?;
    }
    let mut why = words.join(" and ");
    if lost {
        why.push_str(", once it is there");
    }
    Ok(known(Done::did(Change::Update, why)))
}

fn openrc(
    act: &Act<'_>,
    name: Option<String>,
    state: Option<String>,
    enabled: Option<bool>,
) -> Result<Done, Bad> {
    let Some(name) = name else {
        return wrong("no service is named");
    };
    let n = quoted(&name);
    let heard = act.ask(&format!("[ -e /etc/init.d/{n} ] && echo there=1\nrc-service {n} status >/dev/null 2>&1 && echo up=1\nrc-update show default 2>/dev/null | awk '{{print $1}}' | grep -qxF {n} && echo on=1\nreturn 0"))?;
    if heard.get("there").is_none() && !(act.plan && !act.touched.is_empty()) {
        return wrong(format!("there is no service {name}"));
    }
    let up = heard.get("up").is_some();
    let mut words = Vec::new();
    let mut lines = Vec::new();
    if let Some(want) = enabled {
        if want != heard.get("on").is_some() {
            words.push(if want {
                "switch it on at boot"
            } else {
                "switch it off at boot"
            });
            lines.push(format!(
                "rc-update {} {n} default || return 1",
                if want { "add" } else { "del" }
            ));
        }
    }
    let verb = match state.as_deref() {
        None => None,
        Some("started") => (!up).then_some("start"),
        Some("stopped") => up.then_some("stop"),
        Some("restarted") => Some("restart"),
        Some("reloaded") => Some(if up { "reload" } else { "start" }),
        Some(other) => return wrong(format!("`{other}` is not a state of a service")),
    };
    if let Some(verb) = verb {
        words.push(verb);
        lines.push(format!("rc-service {n} {verb} || return 1"));
    }
    if lines.is_empty() {
        return Ok(Done::same().with("name", name));
    }
    if !act.plan {
        act.work(&lines.join("\n"))?
            .must(&format!("the service {name}"))?;
    }
    Ok(Done::did(Change::Update, words.join(" and ")).with("name", name))
}

/// Words the way Python's `shlex` cuts them.
pub fn shlex(line: &str) -> Result<Vec<String>, Bad> {
    let mut out = Vec::new();
    let (mut word, mut any) = (String::new(), false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if any {
                    out.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            '\\' => {
                word.extend(chars.next());
                any = true;
            }
            '\'' | '"' => {
                any = true;
                loop {
                    match chars.next() {
                        None => return wrong(format!("a quote is never closed in `{line}`")),
                        Some(q) if q == c => break,
                        Some('\\') if c == '"' => match chars.next() {
                            Some(e @ ('"' | '\\')) => word.push(e),
                            Some(e) => {
                                word.push('\\');
                                word.push(e);
                            }
                            None => return wrong(format!("a quote is never closed in `{line}`")),
                        },
                        Some(e) => word.push(e),
                    }
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(word);
    }
    Ok(out)
}

/// A word of `command`, where only `$NAME` and a leading `~` mean something.
fn word(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    if raw == "~" || raw.starts_with("~/") {
        out.push_str("\"$HOME\"");
        rest = &raw[1..];
    }
    let mut plain = String::new();
    while let Some(at) = rest.find('$') {
        plain.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (name, used) = match after.strip_prefix('{').and_then(|a| a.split_once('}')) {
            Some((name, _)) => (name, name.len() + 2),
            None => {
                let n = after
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after.len());
                (&after[..n], n)
            }
        };
        let ok = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if ok {
            if !plain.is_empty() {
                out.push_str(&quoted(&std::mem::take(&mut plain)));
            }
            // A name nobody set stays as it was written.
            let kept = if used == name.len() {
                format!("\\${name}")
            } else {
                format!("\\${{{name}\\}}")
            };
            out.push_str(&format!("\"${{{name}-{kept}}}\""));
            rest = &after[used..];
        } else {
            plain.push('$');
            rest = after;
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() || out.is_empty() {
        out.push_str(&quoted(&plain));
    }
    out
}

pub fn command(
    act: &Act<'_>,
    module: &str,
    free: Option<String>,
    mut g: Given,
) -> Result<Done, Bad> {
    let line = free
        .filter(|f| !f.trim().is_empty())
        .or_else(|| g.text(&["cmd", "_raw_params"]));
    let argv = g.list(&["argv"]);
    let chdir = g.path(&["chdir"], act)?;
    let creates = g.path(&["creates"], act)?;
    let removes = g.path(&["removes"], act)?;
    let executable = g.text(&["executable"]);
    let stdin = g.text(&["stdin"]);
    let line_end = g.flag(&["stdin_add_newline"]).unwrap_or(true);
    let strip = g.flag(&["strip_empty_ends"]).unwrap_or(true);
    g.only("expand_argument_vars", &json!(true))?;
    g.skip(&["warn"]);
    g.done()?;

    let shown = argv
        .as_ref()
        .map(|a| a.join(" "))
        .or_else(|| line.clone())
        .unwrap_or_default();
    let run = match (module, line, argv) {
        ("command", None, Some(argv)) => argv.iter().map(|a| word(a)).collect::<Vec<_>>().join(" "),
        ("command", Some(line), None) => {
            if executable.is_some() {
                return unsupported("`executable` in `command` is not done (yet)");
            }
            shlex(&line)?
                .iter()
                .map(|a| word(a))
                .collect::<Vec<_>>()
                .join(" ")
        }
        (_, Some(line), None) => format!(
            "{} -c {}",
            executable.as_deref().map_or("/bin/sh".into(), quoted),
            quoted(&line)
        ),
        _ => return wrong(format!("`{module}` was given nothing to run")),
    };
    let base = |d: Done| d.with("cmd", shown.clone());
    for (path, want, say) in [
        (&creates, true, "is already there"),
        (&removes, false, "is not there"),
    ] {
        let Some(path) = path else { continue };
        if path.contains(['*', '?', '[']) {
            return unsupported("a pattern in `creates` or `removes` is not done (yet)");
        }
        if act.plan && act.is_touched(path) {
            return Err(Bad::Unknown(format!(
                "a step before this one changes {path}"
            )));
        }
        if act.stat(path, true)?.is_some() == want {
            let why = format!("{path} {say}");
            return Ok(base(Done::same().because(why.clone()))
                .with("rc", 0)
                .with("stdout", format!("skipped, since {why}"))
                .with("stderr", "")
                .with("stdout_lines", json!([format!("skipped, since {why}")]))
                .with("stderr_lines", json!([])));
        }
    }
    if act.plan {
        let change = if creates.is_some() || removes.is_some() {
            Change::Update
        } else {
            Change::Unknown
        };
        return Ok(Done::did(change, "a command can not say what it would do"));
    }
    let mut script = String::new();
    if let Some(dir) = &chdir {
        script.push_str(&format!("cd {} || return 1\n", quoted(dir)));
    }
    if let Some(text) = stdin {
        let body = if line_end { format!("{text}\n") } else { text };
        script.push_str(&format!(
            "printf %s {} | base64 -d | ",
            quoted(&shell::packed(body.as_bytes()))
        ));
    }
    script.push_str(&run);
    let heard = act.work(&script)?;
    let cut = |t: &str| {
        if strip {
            t.trim_end_matches(['\r', '\n']).to_string()
        } else {
            t.to_string()
        }
    };
    let lines = |t: &str| json!(t.lines().collect::<Vec<_>>());
    let (out, err) = (cut(&heard.out), cut(&heard.err));
    let mut done = base(Done::did(Change::Update, "it ran"))
        .with("rc", heard.code)
        .with("stdout_lines", lines(&out))
        .with("stderr_lines", lines(&err))
        .with("stdout", out)
        .with("stderr", err);
    if !heard.ok() {
        done = done.with("failed", true).with(
            "msg",
            format!("it ended with {}. {}", heard.code, heard.complaint()),
        );
    }
    Ok(done)
}

pub fn group(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let gid = g.text(&["gid"]);
    let system = g.flag(&["system"]).unwrap_or(false);
    g.only("local", &json!(false))?;
    g.only("force", &json!(false))?;
    g.only("non_unique", &json!(false))?;
    g.done()?;
    let n = quoted(&name);
    let heard = act.ask(&format!("echo \"is=$(getent group {n})\"\ncommand -v groupadd >/dev/null 2>&1 && echo tool=1\nreturn 0"))?;
    if heard.get("tool").is_none() {
        return unsupported("groups without `groupadd` are not done (yet)");
    }
    let now: Vec<&str> = heard.get("is").unwrap_or("").split(':').collect();
    let there = now.len() > 2;
    let known = |d: Done| d.with("name", name.clone()).with("state", state.clone());
    let (mut done, run) = if state == "absent" {
        if !there {
            return Ok(known(Done::same()));
        }
        let mut done = Done::did(Change::Delete, format!("would remove the group {name}"));
        done.gone = vec![format!("the group {name}")];
        (done, format!("groupdel {n}"))
    } else if !there {
        let id = gid
            .as_ref()
            .map_or(String::new(), |g| format!("-g {} ", quoted(g)));
        (
            Done::did(Change::Create, "would make the group"),
            format!("groupadd {}{id}{n}", if system { "-r " } else { "" }),
        )
    } else {
        match gid.filter(|g| g != now[2]) {
            None => return Ok(known(Done::same()).with("gid", now[2].parse::<u64>().unwrap_or(0))),
            Some(gid) => (
                Done::did(Change::Update, format!("would give it the number {gid}")),
                format!("groupmod -g {} {n}", quoted(&gid)),
            ),
        }
    };
    act.consent(&done.gone)?;
    if !act.plan {
        act.work(&run)?.must(&format!("the group {name}"))?;
    }
    done = known(done).touching(Touched::Other("people"));
    Ok(done)
}

pub fn user(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name", "user"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let uid = g.text(&["uid"]);
    let group = g.text(&["group"]);
    let groups = g.list(&["groups"]);
    let append = g.flag(&["append"]).unwrap_or(false);
    let shell = g.text(&["shell"]);
    let home = g.text(&["home"]);
    let make_home = g.flag(&["create_home", "createhome"]).unwrap_or(true);
    let system = g.flag(&["system"]).unwrap_or(false);
    let comment = g.text(&["comment"]);
    let password = g.text(&["password"]);
    let when = g
        .text(&["update_password"])
        .unwrap_or_else(|| "always".into());
    let remove = g.flag(&["remove"]).unwrap_or(false);
    let force = g.flag(&["force"]).unwrap_or(false);
    let locked = g.flag(&["password_lock"]);
    let key = g.flag(&["generate_ssh_key"]).unwrap_or(false);
    let kind = g
        .text(&["ssh_key_type"])
        .unwrap_or_else(|| "default".into());
    let bits = g.text(&["ssh_key_bits"]);
    let key_file = g.text(&["ssh_key_file"]);
    let key_comment = g.text(&["ssh_key_comment"]);
    let mut ages = Vec::new();
    // Where it stands in the line of the shadow file, and what `chage` calls it.
    for (names, at, flag, say) in [
        (
            "password_expire_min",
            0,
            "-m",
            "days before the password can change",
        ),
        (
            "password_expire_max",
            1,
            "-M",
            "days until the password runs out",
        ),
        (
            "password_expire_warn",
            2,
            "-W",
            "days of warning before that",
        ),
        (
            "password_expire_account_disable",
            3,
            "-I",
            "days until the account closes after that",
        ),
    ] {
        if let Some(days) = g.text(&[names]) {
            let Ok(days) = days.trim().parse::<i64>() else {
                return wrong(format!("`{names}` is not a number, `{days}`"));
            };
            ages.push((at, flag, say, days));
        }
    }
    for off in ["move_home", "non_unique", "local"] {
        g.only(off, &json!(false))?;
    }
    g.done()?;

    let n = quoted(&name);
    let heard = act.ask(&format!(
        "echo \"is=$(getent passwd {n})\"\necho \"in=$(id -Gn {n} 2>/dev/null)\"\necho \"main=$(id -gn {n} 2>/dev/null)\"\necho \"pw=$(getent shadow {n} 2>/dev/null | cut -d: -f2)\"\necho \"age=$(getent shadow {n} 2>/dev/null | cut -d: -f4-7)\"\necho \"me=$(id -u)\"\ncommand -v useradd >/dev/null 2>&1 && echo tool=1\nreturn 0"
    ))?;
    if heard.get("tool").is_none() {
        return unsupported("users without `useradd` are not done (yet)");
    }
    let now: Vec<String> = heard
        .get("is")
        .unwrap_or("")
        .split(':')
        .map(str::to_string)
        .collect();
    let there = now.len() == 7;
    let known = |d: Done, uid: &str, gid: &str, home: &str, shell: &str| {
        let mut d = d
            .with("name", name.clone())
            .with("state", state.clone())
            .with("home", home)
            .with("shell", shell);
        for (key, value) in [("uid", uid), ("group", gid)] {
            if let Ok(n) = value.parse::<u64>() {
                d = d.with(key, n);
            }
        }
        d
    };
    if state == "absent" {
        if !there {
            return Ok(Done::same().with("name", name).with("state", "absent"));
        }
        let mut done = Done::did(
            Change::Delete,
            format!(
                "would remove the user {name}{}",
                if remove {
                    " and everything in their home"
                } else {
                    ""
                }
            ),
        );
        done.gone = vec![format!("the user {name}")];
        if remove {
            done.gone.push(now[5].clone());
        }
        act.consent(&done.gone)?;
        if !act.plan {
            act.work(&format!(
                "userdel {}{}{n}",
                if force { "-f " } else { "" },
                if remove { "-r " } else { "" }
            ))?
            .must(&format!("removing the user {name}"))?;
        }
        return Ok(done
            .touching(Touched::Other("people"))
            .with("name", name)
            .with("state", "absent"));
    }
    if password
        .as_ref()
        .is_some_and(|p| !p.starts_with(['$', '!', '*']) && !p.is_empty())
    {
        act.notes
            .borrow_mut()
            .push("a password that does not look like a hash was given to a user".into());
    }

    let mut words: Vec<String> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    let mut later: Vec<String> = Vec::new();
    let lists = |g: &[String]| quoted(&g.join(","));
    if !there {
        words.push("would make the user".into());
        if let Some(uid) = &uid {
            args.push(format!("-u {}", quoted(uid)));
        }
        match &group {
            Some(g) => args.push(format!("-g {}", quoted(g))),
            // The way useradd itself does it, unless a group of that name is there.
            None => args.push(format!(
                "$(getent group {n} >/dev/null && printf %s '-N -g ' && printf %s {n})"
            )),
        }
        if let Some(g) = groups.as_ref().filter(|g| !g.is_empty()) {
            args.push(format!("-G {}", lists(g)));
        }
        if let Some(c) = &comment {
            args.push(format!("-c {}", quoted(c)));
        }
        if let Some(h) = &home {
            args.push(format!("-d {}", quoted(h)));
        }
        if let Some(s) = &shell {
            args.push(format!("-s {}", quoted(s)));
        }
        if let Some(p) = &password {
            later.push(set_password(&name, p));
        }
        args.push(if make_home { "-m".into() } else { "-M".into() });
        if system {
            args.push("-r".into());
        }
    } else {
        for (want, is, flag, say) in [
            (&uid, &now[2], "-u", "number"),
            (&shell, &now[6], "-s", "shell"),
            (&comment, &now[4], "-c", "comment"),
            (&home, &now[5], "-d", "home"),
        ] {
            if let Some(want) = want
                .as_ref()
                .filter(|w| w.trim_end_matches('/') != is.trim_end_matches('/'))
            {
                words.push(format!("{say} {want}"));
                args.push(format!("{flag} {}", quoted(want)));
            }
        }
        let main = heard.get("main").unwrap_or("");
        if let Some(want) = group.as_ref().filter(|g| *g != main && **g != now[3]) {
            words.push(format!("main group {want}"));
            args.push(format!("-g {}", quoted(want)));
        }
        if let Some(want) = &groups {
            let own = group.as_deref().unwrap_or(main);
            let has: Vec<&str> = heard
                .get("in")
                .unwrap_or("")
                .split_whitespace()
                .filter(|g| *g != main)
                .collect();
            let add: Vec<&String> = want
                .iter()
                .filter(|g| !has.contains(&g.as_str()) && g.as_str() != own)
                .collect();
            let gone: Vec<&&str> = has
                .iter()
                .filter(|h| !want.iter().any(|w| w == **h))
                .collect();
            if !add.is_empty() || (!append && !gone.is_empty()) {
                if !add.is_empty() {
                    words.push(format!(
                        "into {}",
                        add.iter()
                            .map(|g| g.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if !append && !gone.is_empty() {
                    words.push(format!(
                        "out of {}",
                        gone.iter().map(|g| **g).collect::<Vec<_>>().join(", ")
                    ));
                }
                args.push(format!(
                    "{}-G {}",
                    if append { "-a " } else { "" },
                    lists(want)
                ));
            }
        }
        if let Some(p) = &password {
            let is = heard.get("pw").unwrap_or("");
            if is.is_empty() && heard.get("me") != Some("0") {
                return wrong("only root can compare a password, so this task needs `become`");
            }
            if when == "always" && is.trim_start_matches('!') != p.trim_start_matches('!') {
                words.push("a new password".into());
                later.push(set_password(&name, p));
            }
        }
    }
    let age: Vec<&str> = heard.get("age").unwrap_or("").split(':').collect();
    if there && !ages.is_empty() && age.len() < 4 {
        return wrong("only root can see when a password runs out, so this task needs `become`");
    }
    for (at, flag, say, days) in &ages {
        let is = age.get(*at).copied().unwrap_or("");
        if is != days.to_string() && !(is.is_empty() && *days == -1) {
            words.push(format!("{days} {say}"));
            later.push(format!("chage {flag} {days} {n} || return 1"));
        }
    }
    if let Some(lock) = locked {
        let is = heard.get("pw").unwrap_or("").starts_with('!');
        if lock != is {
            words.push(
                if lock {
                    "lock the password"
                } else {
                    "unlock the password"
                }
                .into(),
            );
            later.push(format!(
                "usermod -{} {n} || return 1",
                if lock { "L" } else { "U" }
            ));
        }
    }
    let place = home
        .clone()
        .or_else(|| there.then(|| now[5].clone()))
        .unwrap_or_else(|| format!("/home/{name}"));
    let mut key_path = None;
    if key {
        let kind = if kind == "default" {
            "rsa".to_string()
        } else {
            kind
        };
        let file = key_file.unwrap_or_else(|| format!(".ssh/id_{kind}"));
        let file = if file.starts_with('/') {
            file
        } else {
            format!("{place}/{file}")
        };
        if !there || act.stat(&file, true)?.is_none() {
            words.push("a new ssh key".into());
            let f = quoted(&file);
            later.push(format!(
                "d=$(dirname {f}); [ -d \"$d\" ] || {{ mkdir -m 0700 \"$d\" && chown {n}: \"$d\"; }} || return 1\nssh-keygen -q -t {} {}-N '' -C {} -f {f} || return 1\nchown {n}: {f} {f}.pub",
                quoted(&kind),
                bits.map_or(String::new(), |b| format!("-b {} ", quoted(&b))),
                quoted(&key_comment.unwrap_or_else(|| "ansible-generated".into()))
            ));
        }
        key_path = Some(file);
    }
    let finish = |done: Done| -> Result<Done, Bad> {
        let Some(file) = &key_path else {
            return Ok(done);
        };
        let done = done.with("ssh_key_file", file.clone());
        if act.plan {
            return Ok(done);
        }
        let heard = act.ask(&format!("cat {}.pub", quoted(file)))?;
        Ok(done.with("ssh_public_key", heard.out.trim_end()))
    };
    if words.is_empty() {
        return finish(known(Done::same(), &now[2], &now[3], &now[5], &now[6]));
    }
    let why = if there {
        format!("would give {name} {}", words.join(" and "))
    } else {
        words.join(", with ")
    };
    let done = Done::did(
        if there {
            Change::Update
        } else {
            Change::Create
        },
        why,
    )
    .touching(Touched::Other("people"))
    .touching(Touched::Path(place.clone()));
    if act.plan {
        return finish(known(
            done,
            uid.as_deref().unwrap_or(""),
            "",
            &place,
            shell.as_deref().unwrap_or(""),
        ));
    }
    let tool = if there { "usermod" } else { "useradd" };
    let mut script = if args.is_empty() {
        String::new()
    } else {
        format!("{tool} {} {n} || return 1\n", args.join(" "))
    };
    script.push_str(&later.join("\n"));
    act.work(&script)?.must(&format!("the user {name}"))?;
    let after = act.ask(&format!("getent passwd {n}"))?;
    let p: Vec<&str> = after.out.trim_end().split(':').collect();
    if p.len() != 7 {
        return wrong(format!("the user {name} is not there after all"));
    }
    finish(known(done, p[2], p[3], p[5], p[6]))
}

/// It goes in through a pipe, so it never shows up in a list of processes.
fn set_password(name: &str, hash: &str) -> String {
    format!(
        "printf %s {} | base64 -d | chpasswd -e || return 1",
        quoted(&shell::packed(format!("{name}:{hash}\n").as_bytes()))
    )
}

pub fn authorized_key(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let user = g.need(&["user"])?;
    let key = g.need(&["key"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let exclusive = g.flag(&["exclusive"]).unwrap_or(false);
    let path = g.path(&["path"], act)?;
    let manage = g.flag(&["manage_dir"]).unwrap_or(path.is_none());
    g.only("validate_certs", &json!(true))?;
    g.only("follow", &json!(false))?;
    g.done()?;
    if key.starts_with("http") {
        return unsupported("keys from an address are not done (yet)");
    }
    let heard = act.ask(&format!("getent passwd {}", quoted(&user)))?;
    let who: Vec<&str> = heard.out.trim_end().split(':').collect();
    if who.len() != 7 {
        if act.plan && act.is_touched_kind("people") {
            return Ok(Done::did(Change::Update, format!("once {user} is there")));
        }
        return wrong(format!("there is no user {user}"));
    }
    let file = path.unwrap_or_else(|| format!("{}/.ssh/authorized_keys", who[5]));
    let old = act.read(&file)?;
    let body = old.as_ref().map_or("", |(b, _)| b.as_str());
    // A key is its type and its body. What comes after is only a remark.
    let core = |line: &str| -> Option<String> {
        let parts = shlex(line).ok()?;
        let at = parts.iter().position(|p| {
            p.starts_with("ssh-") || p.starts_with("ecdsa-") || p.starts_with("sk-")
        })?;
        Some(format!("{} {}", parts[at], parts.get(at + 1)?))
    };
    let given: Vec<&str> = key
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut want = Vec::new();
    for line in &given {
        want.push(core(line).map_or_else(|| wrong("that is not a public key"), Ok)?);
    }
    let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
    let mut gone = Vec::new();
    if state == "absent" {
        lines.retain(|l| core(l).is_none_or(|c| !want.contains(&c)));
        if lines.len() != body.lines().count() {
            gone.push(format!("a key of {user}"));
        }
    } else {
        if exclusive {
            let n = lines.len();
            lines.retain(|l| core(l).is_none_or(|c| want.contains(&c)));
            if lines.len() != n {
                gone.push(format!("the other keys of {user}"));
            }
        }
        for (line, core_of) in given.iter().zip(&want) {
            match lines.iter().position(|l| core(l).as_ref() == Some(core_of)) {
                Some(i) => lines[i] = line.to_string(),
                None => lines.push(line.to_string()),
            }
        }
    }
    let mut new = lines.join("\n");
    if !new.is_empty() {
        new.push('\n');
    }
    act.consent(&gone)?;
    let (owner, group) = (who[2].to_string(), who[3].to_string());
    if old.is_none() && state != "absent" && !act.plan && manage {
        let dir = quoted(file.rsplit_once('/').map_or(".", |(d, _)| d));
        act.work(&format!("[ -d {dir} ] || {{ mkdir -p {dir} && chmod 0700 {dir} && chown {owner}:{group} {dir}; }}"))?.must("making the folder for keys")?;
    }
    if old.is_none() && state == "absent" {
        return Ok(Done::same());
    }
    let looks = if manage || old.is_none() {
        Looks {
            mode: Some("0600".into()),
            owner: Some(owner),
            group: Some(group),
        }
    } else {
        Looks::default()
    };
    let mut done = act.settle(&file, &new, old.as_ref(), &looks, &Extra::default())?;
    if !gone.is_empty() {
        done.change = Change::Delete;
        done.why = Some(format!("would remove {}", gone.join(", ")));
        done.gone = gone;
    }
    Ok(done.with("user", user).with("keyfile", file))
}

pub fn cron(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let user = g.text(&["user"]);
    let job = g.text(&["job", "value"]);
    let special = g.text(&["special_time"]);
    let off = g.flag(&["disabled"]).unwrap_or(false);
    let times: Vec<String> = [
        &["minute"][..],
        &["hour"],
        &["day", "dom"],
        &["month"],
        &["weekday", "dow"],
    ]
    .iter()
    .map(|k| g.text(k).unwrap_or_else(|| "*".into()))
    .collect();
    g.only("backup", &json!(false))?;
    g.only("env", &json!(false))?;
    g.done()?;
    let who = user
        .as_ref()
        .map_or(String::new(), |u| format!("-u {} ", quoted(u)));
    let heard = act.ask(&format!("command -v crontab >/dev/null 2>&1 || {{ echo missing=1; return 0; }}\ncrontab {who}-l 2>/dev/null\nreturn 0"))?;
    if heard.get("missing").is_some() {
        if act.plan && act.any_package_touched() {
            return Ok(Done::did(Change::Update, "once cron is there"));
        }
        return wrong("this server has no `crontab`");
    }
    let mark = format!("#Ansible: {name}");
    let mut lines: Vec<String> = heard.out.lines().map(str::to_string).collect();
    let at = lines.iter().position(|l| *l == mark);
    let mut done = if state == "absent" {
        let Some(at) = at else {
            return Ok(Done::same());
        };
        lines.drain(at..(at + 2).min(lines.len()));
        let mut done = Done::did(Change::Delete, format!("would remove the job {name}"));
        done.gone = vec![format!("the job {name}")];
        done
    } else {
        let Some(job) = job else {
            return wrong("`cron` was given no `job`");
        };
        let lead = if off { "#" } else { "" };
        let line = match special {
            Some(when) => format!("{lead}@{when} {}", job.trim_matches(['\r', '\n'])),
            None => format!(
                "{lead}{} {}",
                times.join(" "),
                job.trim_matches(['\r', '\n'])
            ),
        };
        match at {
            Some(at) if lines.get(at + 1) == Some(&line) => return Ok(Done::same()),
            Some(at) if at + 1 < lines.len() => {
                lines[at + 1] = line;
                Done::did(Change::Update, "the job is different")
            }
            _ => {
                lines.push(mark);
                lines.push(line);
                Done::did(Change::Create, "would add the job")
            }
        }
    };
    act.consent(&done.gone)?;
    if !act.plan {
        let body = lines.join("\n") + "\n";
        act.work(&format!(
            "printf %s {} | base64 -d | crontab {who}-",
            quoted(&shell::packed(body.as_bytes()))
        ))?
        .must("setting the crontab")?;
    }
    done.touched.push(Touched::Other("cron"));
    Ok(done)
}

pub fn sysctl(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name", "key"])?;
    let value = g
        .text(&["value", "val"])
        .map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "));
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let file = g
        .path(&["sysctl_file"], act)?
        .unwrap_or_else(|| "/etc/sysctl.conf".into());
    let set = g.flag(&["sysctl_set"]).unwrap_or(false);
    let reload = g.flag(&["reload"]).unwrap_or(true);
    let lenient = g.flag(&["ignoreerrors"]).unwrap_or(false);
    g.done()?;
    let old = act.read(&file)?;
    let body = old.as_ref().map_or("", |(b, _)| b.as_str());
    let (mut out, mut seen) = (Vec::new(), false);
    for line in body.lines() {
        let mine = !line.trim_start().starts_with(['#', ';'])
            && line.split_once('=').is_some_and(|(k, _)| k.trim() == name);
        if !mine {
            out.push(line.to_string());
        } else if state != "absent" && !seen {
            let is = line
                .split_once('=')
                .map_or("", |(_, v)| v)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            out.push(if Some(&is) == value.as_ref() {
                line.to_string()
            } else {
                format!("{name}={}", value.clone().unwrap_or_default())
            });
            seen = true;
        }
    }
    if state != "absent" && !seen {
        let Some(value) = &value else {
            return wrong("`sysctl` was given no `value`");
        };
        out.push(format!("{name}={value}"));
    }
    let new = if out.is_empty() {
        String::new()
    } else {
        out.join("\n") + "\n"
    };
    let mut done = if old.is_none() && state == "absent" {
        Done::same()
    } else {
        act.settle(
            &file,
            &new,
            old.as_ref(),
            &Looks::default(),
            &Extra::default(),
        )?
    };
    let skip = if lenient { "-e " } else { "" };
    if done.change != Change::None && reload && !act.plan {
        act.work(&format!("sysctl {skip}-p {}", quoted(&file)))?
            .must("loading the settings")?;
    }
    if set && state != "absent" {
        let heard = act.ask(&format!("sysctl {skip}-n {}", quoted(&name)))?;
        let is = heard.out.split_whitespace().collect::<Vec<_>>().join(" ");
        let want = value.unwrap_or_default();
        if is != want {
            if !act.plan {
                act.work(&format!(
                    "sysctl {skip}-w {}",
                    quoted(&format!("{name}={want}"))
                ))?
                .must("setting it now")?;
            }
            if done.change == Change::None {
                done.change = Change::Update;
                done.why = Some(format!("it is {is} now"));
            }
        }
    }
    Ok(done)
}

/// Keep a file system mounted, or not, now and after a restart.
pub fn mount(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    if act.facts.known.get("system") != Some(&json!("Linux")) {
        act.ask("true")?;
        return unsupported("`mount` on anything but Linux is not done (yet)");
    }
    let path = g.need_path(&["path", "name"], act)?;
    let state = g.need(&["state"])?;
    let mut line = super::edit::Mount {
        src: g.path(&["src"], act)?.unwrap_or_default(),
        path: path.clone(),
        kind: g.text(&["fstype"]).unwrap_or_default(),
        opts: g.text(&["opts"]).unwrap_or_else(|| "defaults".into()),
        dump: g.text(&["dump"]).unwrap_or_else(|| "0".into()),
        pass: g.text(&["passno"]).unwrap_or_else(|| "0".into()),
    };
    let boot = g.flag(&["boot"]).unwrap_or(true);
    let extra = Extra {
        backup: g.flag(&["backup"]).unwrap_or(false),
        validate: None,
    };
    let own = g.path(&["fstab"], act)?;
    g.skip(&["opts_no_log"]);
    g.done()?;
    if !boot && !line.opts.split(',').any(|o| o == "noauto") {
        line.opts.push_str(",noauto");
    }
    let (makes, fstab) = (
        matches!(state.as_str(), "mounted" | "present" | "ephemeral"),
        own.clone().unwrap_or_else(|| "/etc/fstab".into()),
    );
    if makes && (line.src.is_empty() || line.kind.is_empty()) {
        return wrong(format!(
            "`mount` with the state {state} needs `src` and `fstype`"
        ));
    }
    if act.plan && act.is_touched(&fstab) && !act.is_touched_kind("mounts") {
        return Err(Bad::Unknown(format!(
            "a step before this one changes {fstab}"
        )));
    }
    let heard = act
        .ask("cat /proc/self/mountinfo")?
        .must("asking what is mounted")?;
    let bind = line.opts.split(',').any(|o| matches!(o, "bind" | "rbind"));
    let on = super::edit::mounted(&heard.out, &path);
    let is_on = match &on {
        Some(from) if bind => *from == line.src,
        other => other.is_some(),
    };
    let p = quoted(&path);
    let table = own
        .filter(|f| f != "/etc/fstab")
        .map_or(String::new(), |f| format!("-T {} ", quoted(&f)));
    let given = if line.opts == "defaults" {
        String::new()
    } else {
        format!("-o {} ", quoted(&line.opts))
    };
    let finish = |done: Done| {
        done.touching(Touched::Other("mounts"))
            .with("name", path.clone())
            .with("fstab", fstab.clone())
    };
    let off = |done: &mut Done| {
        done.change = Change::Delete;
        done.gone = vec![format!("the mount on {path}")];
    };
    let edited = |remove: bool| -> Result<(Option<(String, super::act::Stat)>, String), Bad> {
        let old = act.read(&fstab)?;
        let body = old.as_ref().map_or("", |(b, _)| b.as_str());
        let new = super::edit::fstab(body, &line, remove);
        Ok((old, new))
    };
    let write = |old: &Option<(String, super::act::Stat)>, new: &str| {
        act.settle(&fstab, new, old.as_ref(), &Looks::default(), &extra)
    };

    match state.as_str() {
        "present" => {
            let (old, new) = edited(false)?;
            Ok(finish(write(&old, &new)?))
        }
        "absent_from_fstab" | "absent" | "absent_keep_mountpoint" => {
            let (old, new) = edited(true)?;
            if old.as_ref().is_none_or(|(b, _)| *b == new) {
                return Ok(finish(Done::same()));
            }
            let mut done = Done::did(Change::Update, format!("would take it out of {fstab}"));
            let unmount = on.is_some() && state != "absent_from_fstab";
            if unmount {
                off(&mut done);
            }
            act.consent(&done.gone)?;
            if !act.plan {
                if unmount {
                    act.work(&format!("umount {p}"))?
                        .must(&format!("unmounting {path}"))?;
                }
                write(&old, &new)?;
                if state == "absent" {
                    // Only an empty folder goes.
                    act.work(&format!("[ ! -d {p} ] || rmdir {p}"))?
                        .must(&format!("removing the folder {path}"))?;
                }
            }
            done.touched.push(Touched::Path(fstab.clone()));
            Ok(finish(done))
        }
        "unmounted" => {
            if on.is_none() {
                return Ok(finish(Done::same()));
            }
            let mut done = Done::did(Change::Delete, "would unmount it");
            off(&mut done);
            act.consent(&done.gone)?;
            if !act.plan {
                act.work(&format!("umount {p}"))?
                    .must(&format!("unmounting {path}"))?;
            }
            Ok(finish(done))
        }
        "remounted" => {
            if !act.plan {
                let opts = if line.opts == "defaults" {
                    "remount".into()
                } else {
                    format!("remount,{}", line.opts)
                };
                act.work(&format!("mount -o {} {table}{p}", quoted(&opts)))?
                    .must(&format!("mounting {path} again"))?;
            }
            Ok(finish(Done::did(Change::Update, "would mount it again")))
        }
        "ephemeral" => {
            if on.is_some() && on.as_ref() != Some(&line.src) {
                return wrong(format!("something else is mounted on {path}"));
            }
            let again = if is_on { "-o remount " } else { "" };
            if !act.plan {
                act.work(&format!(
                    "mkdir -p {p} && mount {again}-t {} {given}{} {p}",
                    quoted(&line.kind),
                    quoted(&line.src)
                ))?
                .must(&format!("mounting {path}"))?;
            }
            Ok(finish(Done::did(
                Change::Update,
                if is_on {
                    "would mount it again"
                } else {
                    "would mount it"
                },
            )))
        }
        "mounted" => {
            let (old, new) = edited(false)?;
            let mut done = write(&old, &new)?;
            let edit = done.change != Change::None;
            if is_on && !edit {
                return Ok(finish(done));
            }
            let work = if is_on {
                format!("mount -o remount {table}{p} || {{ umount {p} && mount {table}{p}; }}")
            } else {
                format!("mkdir -p {p} && mount {table}{p}")
            };
            if !act.plan {
                let heard = act.work(&work)?;
                if !heard.ok() {
                    // A bad line in here can keep the server from starting.
                    if let Some((body, _)) = old.as_ref().filter(|_| edit) {
                        let now = act.read(&fstab)?;
                        act.settle(
                            &fstab,
                            body,
                            now.as_ref(),
                            &Looks::default(),
                            &Extra::default(),
                        )?;
                    }
                    return wrong(format!(
                        "mounting {path} did not work, so {fstab} is as it was. {}",
                        heard.complaint()
                    ));
                }
            }
            if !is_on {
                done.change = Change::Create;
                done.why = Some("would mount it".into());
            }
            Ok(finish(done))
        }
        other => wrong(format!("`mount` knows no state `{other}`")),
    }
}

/// How strict SELinux is, now and after a restart.
pub fn selinux(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let state = g.need(&["state"])?;
    let policy = g.text(&["policy"]);
    let file = g
        .path(&["configfile", "conf", "file"], act)?
        .unwrap_or_else(|| "/etc/selinux/config".into());
    g.only("update_kernel_param", &json!(false))?;
    g.done()?;
    if !matches!(state.as_str(), "enforcing" | "permissive" | "disabled") {
        return wrong(format!("`selinux` knows no state `{state}`"));
    }
    if policy.is_none() && state != "disabled" {
        return wrong("`selinux` needs a `policy` unless it is disabled");
    }
    let heard =
        act.ask("command -v getenforce >/dev/null 2>&1 && echo \"now=$(getenforce)\"\nreturn 0")?;
    let Some(now) = heard.get("now").map(str::to_lowercase) else {
        return wrong("this server has no SELinux");
    };
    let Some(old) = act.read(&file)? else {
        return wrong(format!("{file} is not there"));
    };
    let mut new = String::new();
    for line in old.0.split_inclusive('\n') {
        let end = if line.ends_with('\n') { "\n" } else { "" };
        match (line.split_once('=').map(|(k, _)| k.trim()), &policy) {
            (Some("SELINUX"), _) => new.push_str(&format!("SELINUX={state}{end}")),
            (Some("SELINUXTYPE"), Some(policy)) => {
                new.push_str(&format!("SELINUXTYPE={policy}{end}"))
            }
            _ => new.push_str(line),
        }
    }
    let mut done = act.settle(
        &file,
        &new,
        Some(&old),
        &Looks::default(),
        &Extra::default(),
    )?;
    // Between off and on lies a restart, and only that.
    let restart = (state == "disabled") != (now == "disabled");
    let live = if state == "disabled" {
        "permissive"
    } else {
        state.as_str()
    };
    if now != "disabled" && now != live {
        if !act.plan {
            act.work(&format!("setenforce {}", u8::from(live == "enforcing")))?
                .must("changing SELinux")?;
        }
        done.change = Change::Update;
        done.why = Some(format!("would go from {now} to {state}"));
    }
    Ok(done
        .with("reboot_required", restart)
        .with("state", state)
        .with("policy", policy.unwrap_or_default())
        .with("configfile", file))
}

/// One limit for somebody who logs in.
pub fn pam_limits(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let (domain, kind, item) = (
        g.need(&["domain"])?,
        g.need(&["limit_type"])?,
        g.need(&["limit_item"])?,
    );
    let value = g.need(&["value"])?;
    let (most, least) = (
        g.flag(&["use_max"]).unwrap_or(false),
        g.flag(&["use_min"]).unwrap_or(false),
    );
    let file = g
        .path(&["dest"], act)?
        .unwrap_or_else(|| "/etc/security/limits.conf".into());
    let comment = g.text(&["comment"]).unwrap_or_default();
    let extra = Extra {
        backup: g.flag(&["backup"]).unwrap_or(false),
        validate: None,
    };
    g.done()?;
    if most && least {
        return wrong("`use_max` and `use_min` do not go together");
    }
    if !matches!(kind.as_str(), "soft" | "hard" | "-") {
        return wrong(format!("`{kind}` is not a kind of limit"));
    }
    if !matches!(value.as_str(), "unlimited" | "infinity") && value.parse::<i64>().is_err() {
        return wrong(format!("`{value}` is not a limit"));
    }
    if act.plan && act.is_touched(&file) && !act.is_touched_kind("limits") {
        return Err(Bad::Unknown(format!(
            "a step before this one changes {file}"
        )));
    }
    let old = act.read(&file)?;
    let body = old.as_ref().map_or("", |(b, _)| b.as_str());
    let new = super::edit::limit(
        body,
        [&domain, &kind, &item],
        &value,
        &comment,
        (most, least),
    );
    Ok(act
        .settle(&file, &new, old.as_ref(), &Looks::default(), &extra)?
        .touching(Touched::Other("limits")))
}

pub fn hostname(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name"])?;
    g.done()?;
    let heard = act.ask("echo \"is=$(hostname)\"\necho \"kept=$(cat /etc/hostname 2>/dev/null)\"\ncommand -v hostnamectl >/dev/null 2>&1 && echo tool=1\nreturn 0")?;
    if heard.get("tool").is_none() {
        return unsupported("setting the name of a server without `hostnamectl` is not done (yet)");
    }
    if heard.get("is") == Some(&name) && heard.get("kept") == Some(&name) {
        return Ok(Done::same().with("name", name));
    }
    if !act.plan {
        act.work(&format!("hostnamectl set-hostname {}", quoted(&name)))?
            .must("setting the name")?;
    }
    Ok(Done::did(Change::Update, format!("would name it {name}")).with("name", name))
}

pub fn timezone(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name"])?;
    g.done()?;
    // Debian keeps the name in a file as well, and timedatectl leaves that one
    // as it was.
    let heard = act.ask(&format!(
        "command -v timedatectl >/dev/null 2>&1 || return 0\necho \"is=$(timedatectl show -p Timezone --value)\"\n[ -f /etc/timezone ] && echo \"file=$(head -n 1 /etc/timezone)\"\n[ -e /usr/share/zoneinfo/{} ] && echo real=1\nreturn 0",
        quoted(&name)
    ))?;
    let Some(is) = heard.get("is") else {
        return unsupported("a time zone without `timedatectl` is not done (yet)");
    };
    if heard.get("real").is_none() {
        return wrong(format!("the server knows no time zone {name}"));
    }
    if is == name && heard.get("file").is_none_or(|f| f == name) {
        return Ok(Done::same());
    }
    if !act.plan {
        let n = quoted(&name);
        act.work(&format!("timedatectl set-timezone {n} || return 1\nif [ -f /etc/timezone ]; then printf '%s\\n' {n} > /etc/timezone; fi"))?.must("setting the time zone")?;
    }
    Ok(Done::did(Change::Update, format!("it is {is} now")))
}

pub fn getent(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let database = g.need(&["database"])?;
    let key = g.text(&["key"]);
    let split = g.text(&["split"]).unwrap_or_else(|| ":".into());
    let must = g.flag(&["fail_key"]).unwrap_or(true);
    g.only("service", &Value::Null)?;
    g.done()?;
    if act.plan && act.is_touched_kind("people") {
        return Err(Bad::Unknown(
            "a step before this one changes who is there".into(),
        ));
    }
    let heard = act.ask(&format!(
        "getent {} {}",
        quoted(&database),
        key.as_ref().map_or(String::new(), |k| quoted(k))
    ))?;
    let mut found = Map::new();
    if heard.code == 2 && key.is_some() {
        if must {
            return wrong(format!("{} is not in {database}", key.unwrap_or_default()));
        }
        found.insert(key.unwrap_or_default(), Value::Null);
    } else {
        for line in heard.must("asking who is there")?.out.lines() {
            let mut parts = line.split(split.as_str()).map(str::to_string);
            found.insert(
                parts.next().unwrap_or_default(),
                json!(parts.collect::<Vec<_>>()),
            );
        }
    }
    let mut done = Done::same();
    done.facts
        .insert(format!("getent_{database}"), Value::Object(found));
    Ok(done)
}

pub fn package_facts(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    g.skip(&["manager", "strategy"]);
    g.done()?;
    if act.facts.packager.is_empty() {
        act.ask("true")?;
    }
    let (script, source) = match act.facts.packager.as_str() {
        "apt" => (
            "dpkg-query -W -f='${db:Status-Status}|${Package}|${Version}|${Architecture}|\\n' | sed -n 's/^installed|//p'",
            "apt",
        ),
        "dnf" | "yum" => (
            "rpm -qa --qf '%{NAME}|%{VERSION}|%{ARCH}|%{RELEASE}\\n'",
            "rpm",
        ),
        _ => return unsupported("the list of packages is not read here (yet)"),
    };
    let heard = act.ask(script)?.must("asking what is installed")?;
    let mut out = Map::new();
    for line in heard.out.lines() {
        let p: Vec<&str> = line.split('|').collect();
        if let [name, version, arch, release] = p[..] {
            let mut one = json!({"name": name, "version": version, "arch": arch, "source": source});
            if source == "rpm" {
                one["release"] = json!(release);
            }
            if let Some(list) = out.entry(name).or_insert_with(|| json!([])).as_array_mut() {
                list.push(one);
            }
        }
    }
    if act.plan && act.any_package_touched() {
        out.insert(
            super::jinja::OPEN.into(),
            json!("a step before this one changes what is installed"),
        );
    }
    let mut done = Done::same();
    done.facts.insert("packages".into(), Value::Object(out));
    Ok(done)
}

pub fn setup(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    g.skip(&["gather_subset", "gather_timeout", "filter", "fact_path"]);
    g.done()?;
    let heard = act.ask(facts::ASK)?;
    let mut done = Done::same();
    done.facts = facts::Facts::read(&heard.out).known;
    Ok(done)
}

pub fn apt_repository(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let repo = g.need(&["repo"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let name = g.text(&["filename"]);
    let refresh = g.flag(&["update_cache", "update-cache"]).unwrap_or(true);
    let mut looks = g.looks()?;
    g.only("validate_certs", &json!(true))?;
    g.skip(&[
        "update_cache_retries",
        "update_cache_retry_max_delay",
        "install_python_apt",
    ]);
    g.done()?;
    if act.facts.packager != "apt" {
        return wrong("this server does not use apt");
    }
    if repo.starts_with("ppa:") {
        return unsupported("a `ppa:` is not done (yet)");
    }
    let repo = repo.split_whitespace().collect::<Vec<_>>().join(" ");
    let heard = act.ask("for f in /etc/apt/sources.list /etc/apt/sources.list.d/*.list; do [ -f \"$f\" ] && sed \"s|^|$f\t|\" \"$f\"; done\nreturn 0")?;
    let flat = |l: &str| {
        l.split(" #")
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let hits: Vec<&str> = heard
        .out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(_, l)| flat(l) == repo)
        .map(|(f, _)| f)
        .collect();
    let mut done = if state == "absent" {
        if hits.is_empty() {
            return Ok(Done::same().with("repo", repo));
        }
        let mut done = Done::did(Change::Delete, "would take the source out");
        done.gone = vec![format!("the source {repo}")];
        act.consent(&done.gone)?;
        for file in hits {
            let old = act.read(file)?;
            let body = old.as_ref().map_or("", |(b, _)| b.as_str());
            let new: String = body
                .split_inclusive('\n')
                .filter(|l| flat(l) != repo)
                .collect();
            if !act.plan {
                if new.trim().is_empty() {
                    act.work(&format!("rm -f {}", quoted(file)))?
                        .must("taking the source out")?;
                } else {
                    act.settle(
                        file,
                        &new,
                        old.as_ref(),
                        &Looks::default(),
                        &Extra::default(),
                    )?;
                }
            }
        }
        done
    } else {
        if !hits.is_empty() {
            return Ok(Done::same().with("repo", repo));
        }
        let file = name.unwrap_or_else(|| {
            let bare = super::filters::regex(r"\[[^\]]+\]|\w+://", false, false)
                .ok()
                .map_or(repo.clone(), |re| {
                    re.replace_all(repo.as_str(), "").to_string()
                });
            let first = bare
                .split_whitespace()
                .find(|p| *p != "deb" && *p != "deb-src")
                .unwrap_or("molda")
                .to_string();
            let first = first.rsplit('@').next().unwrap_or("").to_string();
            first
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join("_")
        });
        let path = if file.starts_with('/') {
            file
        } else {
            format!("/etc/apt/sources.list.d/{file}.list")
        };
        let old = act.read(&path)?;
        let mut new = old.as_ref().map_or(String::new(), |(b, _)| b.clone());
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str(&repo);
        new.push('\n');
        looks.mode = looks.mode.or(Some("0644".into()));
        act.settle(&path, &new, old.as_ref(), &looks, &Extra::default())?
            .because("would add the source")
    };
    if refresh && !act.plan {
        act.work(&apt_update())?
            .must("refreshing the package lists")?;
    }
    done.touched.push(Touched::Other("packages"));
    Ok(done.with("repo", repo))
}

pub fn deb822_repository(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let name = g.need(&["name"])?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let mode = g.looks()?.mode.unwrap_or_else(|| "0644".into());
    g.skip(&["install_python_debian"]);
    let slug: String = {
        let lower = name.to_lowercase();
        let dashed = lower
            .split(|c: char| c == '_' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        dashed
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect()
    };
    let old_path = format!("/etc/apt/sources.list.d/{slug}.sources");
    let slug = if act.stat(&old_path, true)?.is_some() {
        slug
    } else {
        name.replace(' ', "-")
    };
    let path = format!("/etc/apt/sources.list.d/{slug}.sources");
    let ring = |end: &str| format!("/etc/apt/keyrings/{slug}.{end}");
    if state == "absent" {
        g.left();
        let mut done = Done::did(Change::Delete, "would take the source out");
        for file in [path.clone(), ring("asc"), ring("gpg")] {
            if act.stat(&file, true)?.is_some() {
                done.gone.push(file);
            }
        }
        if done.gone.is_empty() {
            return Ok(Done::same());
        }
        act.consent(&done.gone)?;
        if !act.plan {
            act.work(&format!("rm -f {}", all(&done.gone)))?
                .must("taking the source out")?;
        }
        return Ok(done.touching(Touched::Other("packages")));
    }
    let mut args = g.left();
    args.entry("types").or_insert(json!(["deb"]));
    args.insert("name".into(), json!(name));
    let mut keys: Vec<String> = args.keys().cloned().collect();
    keys.sort();
    let mut fields = String::new();
    let mut key_url = None;
    for key in keys {
        if !matches!(
            key.as_str(),
            "allow_downgrade_to_insecure"
                | "allow_insecure"
                | "allow_weak"
                | "architectures"
                | "by_hash"
                | "check_date"
                | "check_valid_until"
                | "components"
                | "date_max_future"
                | "enabled"
                | "exclude"
                | "include"
                | "inrelease_path"
                | "languages"
                | "name"
                | "pdiffs"
                | "signed_by"
                | "suites"
                | "targets"
                | "trusted"
                | "types"
                | "uris"
        ) {
            return unsupported(format!("`{key}` in `deb822_repository` is not done (yet)"));
        }
        let mut value = match &args[&key] {
            Value::Null => continue,
            Value::Bool(b) => if *b { "yes" } else { "no" }.to_string(),
            Value::Array(list) => list
                .iter()
                .map(super::jinja::text)
                .collect::<Vec<_>>()
                .join(" "),
            other if matches!(key.as_str(), "enabled" | "trusted" | "by_hash" | "pdiffs") => {
                if super::filters::to_bool(other) {
                    "yes"
                } else {
                    "no"
                }
                .to_string()
            }
            other
                if matches!(
                    key.as_str(),
                    "architectures"
                        | "components"
                        | "languages"
                        | "suites"
                        | "targets"
                        | "types"
                        | "uris"
                ) =>
            {
                super::jinja::text(other)
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            other => super::jinja::text(other),
        };
        if key == "signed_by" && value.contains("://") {
            key_url = Some(value.clone());
            value = "\u{1}key".into();
        }
        if value.contains('\n') {
            let inner: Vec<String> = value
                .trim()
                .lines()
                .map(|l| {
                    if l.trim().is_empty() {
                        "    .".into()
                    } else {
                        format!("    {}", l.trim())
                    }
                })
                .collect();
            value = format!("\n{}", inner.join("\n"));
        }
        let title = match key.as_str() {
            "name" => "X-Repolib-Name".to_string(),
            "uris" => "URIs".to_string(),
            other => other
                .split('_')
                .map(|p| p[..1].to_uppercase() + &p[1..])
                .collect::<Vec<_>>()
                .join("-"),
        };
        fields.push_str(&format!(
            "{title}:{}{value}\n",
            if value.starts_with('\n') { "" } else { " " }
        ));
    }

    let mut fresh_key = false;
    if let Some(url) = &key_url {
        let heard = act.ask(&format!("for e in asc gpg; do at=/etc/apt/keyrings/{0}.$e; [ -s \"$at\" ] && echo \"key=$at\"; done\nreturn 0", quoted(&slug)))?;
        let mut at = heard.get("key").map(str::to_string);
        if at.is_none() || !act.plan {
            fresh_key = at.is_none();
            if act.plan {
                at = Some(ring("asc"));
            } else {
                let heard = act
                    .work(&format!(
                        "mkdir -p -m 0755 /etc/apt/keyrings || return 1\nnew=$(mktemp) || return 1\ntrap 'rm -f \"$new\"' EXIT\nif command -v curl >/dev/null 2>&1; then curl -fsSL -o \"$new\" {u} || return 1; elif command -v wget >/dev/null 2>&1; then wget -q -O \"$new\" {u} || return 1; else echo 'this host has neither curl nor wget' >&2; return 1; fi\nif grep -q 'BEGIN PGP PUBLIC KEY BLOCK' \"$new\"; then e=asc; else e=gpg; fi\nto=/etc/apt/keyrings/{s}.$e\nif ! cmp -s \"$new\" \"$to\"; then cat \"$new\" > \"$to\" || return 1; echo fresh=1; fi\nchmod 0644 \"$to\"\necho \"key=$to\"",
                        u = quoted(url),
                        s = quoted(&slug)
                    ))?
                    .must("fetching the key")?;
                fresh_key = heard.get("fresh").is_some();
                at = heard.get("key").map(str::to_string);
            }
        }
        fields = fields.replace("\u{1}key", &at.unwrap_or_default());
    }
    let old = act.read(&path)?;
    let looks = Looks {
        mode: Some(mode),
        ..Looks::default()
    };
    let mut done = act.settle(&path, &fields, old.as_ref(), &looks, &Extra::default())?;
    if fresh_key && done.change == Change::None {
        done = Done::did(Change::Update, "a new key");
    }
    if done.change != Change::None {
        done.touched.push(Touched::Other("packages"));
    }
    Ok(done.with("dest", path).with("repo", fields))
}

pub fn git(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let repo = g.need(&["repo", "name"])?;
    let dest = g.need_path(&["dest"], act)?;
    let version = g.text(&["version"]).unwrap_or_else(|| "HEAD".into());
    let depth = g.number(&["depth"])?;
    let force = g.flag(&["force"]).unwrap_or(false);
    let update = g.flag(&["update"]).unwrap_or(true);
    let accept = g
        .flag(&["accept_hostkey", "accept_newhostkey"])
        .unwrap_or(false);
    let single = g.flag(&["single_branch"]).unwrap_or(false);
    g.only("clone", &json!(true))?;
    g.only("recursive", &json!(true))?;
    g.only("bare", &json!(false))?;
    g.only("remote", &json!("origin"))?;
    g.done()?;
    let (r, d, v) = (quoted(&repo), quoted(&dest), quoted(&version));
    let ssh = if accept {
        "export GIT_SSH_COMMAND='ssh -o StrictHostKeyChecking=accept-new -o BatchMode=yes'\n"
    } else {
        "export GIT_SSH_COMMAND='ssh -o BatchMode=yes'\n"
    };
    let safe = format!("git -c safe.directory={d} -C {d}");
    let heard = act.ask(&format!(
        "export GIT_TERMINAL_PROMPT=0\n{ssh}command -v git >/dev/null 2>&1 || {{ echo nogit=1; return 0; }}\nif [ -d {d}/.git ]; then echo \"is=$({safe} rev-parse HEAD 2>/dev/null)\"; [ -n \"$({safe} status --porcelain --untracked-files=no 2>/dev/null)\" ] && echo dirty=1\nelif [ -n \"$(ls -A {d} 2>/dev/null)\" ]; then echo full=1; fi\ngit ls-remote {r} > /dev/null 2>&1 || {{ echo closed=1; return 0; }}\ngit ls-remote {r} {v} refs/heads/{v} refs/tags/{v} \"refs/tags/\"{v}\"^{{}}\" 2>/dev/null | sed 's/^/ref=/'\nreturn 0"
    ))?;
    if heard.get("nogit").is_some() {
        if act.plan && act.any_package_touched() {
            return Ok(Done::did(Change::Update, "once git is there").touching(Touched::Path(dest)));
        }
        return wrong("this server has no git");
    }
    if heard.get("full").is_some() {
        return wrong(format!("{dest} is not empty and not a git folder"));
    }
    let before = heard
        .get("is")
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if before.is_some() && !update {
        return Ok(Done::same()
            .with("before", before.clone())
            .with("after", before));
    }
    if heard.get("closed").is_some() {
        return wrong(format!("{repo} could not be reached from the server"));
    }
    let refs: Vec<(&str, &str)> = heard
        .out
        .lines()
        .filter_map(|l| l.strip_prefix("ref=")?.split_once('\t'))
        .collect();
    let find = |name: String| {
        refs.iter()
            .find(|(_, r)| *r == name)
            .map(|(s, _)| s.to_string())
    };
    let is_hash = version.len() >= 7 && version.bytes().all(|b| b.is_ascii_hexdigit());
    // A tag that is an object of its own points on to the real commit.
    let want = find(format!("refs/tags/{version}^{{}}"))
        .or_else(|| find(format!("refs/tags/{version}")))
        .or_else(|| find(format!("refs/heads/{version}")))
        .or_else(|| find(version.clone()))
        .or_else(|| is_hash.then(|| version.clone()));
    let Some(want) = want else {
        return wrong(format!("{repo} has no {version}"));
    };
    if let Some(is) = &before {
        let right = *is == want || (is_hash && is.starts_with(&want));
        if right && heard.get("dirty").is_none() {
            return Ok(Done::same()
                .with("before", is.clone())
                .with("after", is.clone()));
        }
    }
    let mut done = match &before {
        None => Done::did(Change::Create, "would clone it"),
        Some(_) => Done::did(
            Change::Update,
            format!("would move to {}", want.get(..8).unwrap_or(&want)),
        ),
    };
    if heard.get("dirty").is_some() {
        if !force {
            return wrong(format!(
                "{dest} has changes of its own, and `force: true` would throw them away"
            ));
        }
        done.change = Change::Delete;
        done.gone = vec![format!("the changes made in {dest}")];
        act.consent(&done.gone)?;
    }
    done = done.touching(Touched::Path(dest.clone()));
    if act.plan {
        return Ok(done.with("before", before).with("after", want));
    }
    let shallow = depth.map_or(String::new(), |n| format!("--depth {n} "));
    let one = if single { "--single-branch " } else { "" };
    let script = if before.is_none() {
        let branch = if version == "HEAD" || is_hash {
            String::new()
        } else {
            format!("-b {v} ")
        };
        let hash = if is_hash {
            format!("\n{safe} checkout -q --force {v} || return 1")
        } else {
            String::new()
        };
        let shallow = if is_hash { String::new() } else { shallow };
        format!(
            "mkdir -p \"$(dirname {d})\" || return 1\ngit clone -q {shallow}{one}{branch}{r} {d} || return 1{hash}\n{safe} submodule -q update --init --recursive"
        )
    } else {
        let on_branch = find(format!("refs/heads/{version}")).is_some();
        let go = if on_branch {
            format!("{safe} checkout -q --force -B {v} FETCH_HEAD || return 1")
        } else {
            format!(
                "{safe} checkout -q --force {} || return 1",
                if version == "HEAD" {
                    "FETCH_HEAD".into()
                } else {
                    quoted(&want)
                }
            )
        };
        let from = if is_hash {
            String::new()
        } else {
            format!(" {v}")
        };
        let reset = if force {
            format!("{safe} reset -q --hard || return 1\n")
        } else {
            String::new()
        };
        let tags = if is_hash { " --tags" } else { "" };
        format!(
            "{safe} remote set-url origin {r} || return 1\n{reset}{safe} fetch -q {shallow}--force{tags} origin{from} || return 1\n{go}\n{safe} submodule -q update --init --recursive"
        )
    };
    act.work(&format!("export GIT_TERMINAL_PROMPT=0\n{ssh}{script}"))?
        .must(&format!("fetching {repo}"))?;
    let after = act.ask(&format!("{safe} rev-parse HEAD"))?;
    Ok(done.with("before", before).with("after", after.out.trim()))
}

/// Ask again and again until it is so.
fn wait(act: &Act<'_>, test: &str, seconds: u64, pause: u64) -> Result<bool, Bad> {
    let from = std::time::Instant::now();
    loop {
        if act.ask(test).as_ref().is_ok_and(Heard::ok) {
            return Ok(true);
        }
        if from.elapsed().as_secs() >= seconds {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_secs(pause.max(1)));
    }
}

pub fn wait_for(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let host = g.text(&["host"]).unwrap_or_else(|| "127.0.0.1".into());
    let port = g.number(&["port"])?;
    let path = g.path(&["path"], act)?;
    let state = g.text(&["state"]).unwrap_or_else(|| "started".into());
    let timeout = g.number(&["timeout"])?.unwrap_or(300);
    let delay = g.number(&["delay"])?.unwrap_or(0);
    let pause = g.number(&["sleep"])?.unwrap_or(1);
    let connect = g.number(&["connect_timeout"])?.unwrap_or(5);
    let msg = g.text(&["msg"]);
    g.done()?;
    let there = match (&port, &path) {
        (Some(port), None) => format!(
            "if command -v bash >/dev/null 2>&1; then timeout {connect} bash -c {} 2>/dev/null; else nc -z -w {connect} {} {port}; fi",
            quoted(&format!("exec 3<>/dev/tcp/{host}/{port}")),
            quoted(&host)
        ),
        (None, Some(path)) => format!("[ -e {} ]", quoted(path)),
        (None, None) => "false".into(),
        _ => return wrong("`wait_for` takes a port or a path, not both"),
    };
    let want = match state.as_str() {
        "started" | "present" => true,
        "stopped" | "absent" => false,
        other => return unsupported(format!("waiting for `{other}` is not done (yet)")),
    };
    if act.plan {
        return Ok(Done::same().because("it waits, and changes nothing"));
    }
    std::thread::sleep(std::time::Duration::from_secs(delay));
    let test = if want {
        there
    } else {
        format!("if {there}; then return 1; else return 0; fi")
    };
    if port.is_none() && path.is_none() {
        std::thread::sleep(std::time::Duration::from_secs(timeout));
        return Ok(Done::same());
    }
    if wait(act, &test, timeout, pause)? {
        return Ok(Done::same()
            .with("state", state)
            .with("port", port)
            .with("path", path));
    }
    wrong(msg.unwrap_or_else(|| {
        format!(
            "waited {timeout} seconds for {} and it did not happen",
            port.map_or_else(|| path.unwrap_or_default(), |p| format!("{host}:{p}"))
        )
    }))
}

pub fn wait_for_connection(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let timeout = g.number(&["timeout"])?.unwrap_or(600);
    let delay = g.number(&["delay"])?.unwrap_or(0);
    let pause = g.number(&["sleep"])?.unwrap_or(1);
    g.skip(&["connect_timeout"]);
    g.done()?;
    if act.plan {
        return Ok(Done::same().because("it waits, and changes nothing"));
    }
    std::thread::sleep(std::time::Duration::from_secs(delay));
    if wait(act, "true", timeout, pause)? {
        Ok(Done::same())
    } else {
        wrong(format!("the server did not answer for {timeout} seconds"))
    }
}

pub fn reboot(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let timeout = g
        .number(&["reboot_timeout", "reboot_timeout_sec"])?
        .unwrap_or(600);
    let before = g
        .number(&["pre_reboot_delay", "pre_reboot_delay_sec"])?
        .unwrap_or(0);
    let after = g
        .number(&["post_reboot_delay", "post_reboot_delay_sec"])?
        .unwrap_or(0);
    let test = g.text(&["test_command"]).unwrap_or_else(|| "true".into());
    g.skip(&["msg", "connect_timeout", "connect_timeout_sec"]);
    g.done()?;
    if matches!(act.host.reach, shell::Reach::Here) {
        return wrong("Molda will not restart the machine it runs on");
    }
    let done = Done::did(Change::Update, "would restart the server");
    if act.plan {
        return Ok(done);
    }
    let boot = "cat /proc/sys/kernel/random/boot_id";
    let old = act.ask(boot)?.must("asking when it started")?.out;
    std::thread::sleep(std::time::Duration::from_secs(before));
    // The line may go dead under it, and that is the idea.
    let _ = act.work(
        "(sleep 1; systemctl reboot || shutdown -r now || reboot) >/dev/null 2>&1 &\nreturn 0",
    );
    act.host.done();
    let from = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3));
        if act.ask(boot).is_ok_and(|h| h.ok() && h.out != old) {
            break;
        }
        act.host.done();
        if from.elapsed().as_secs() > timeout {
            return wrong(format!("the server did not come back in {timeout} seconds"));
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(after));
    if !wait(
        act,
        &test,
        timeout.saturating_sub(from.elapsed().as_secs()),
        3,
    )? {
        return wrong("the server is back, and `test_command` still says no");
    }
    Ok(done
        .with("rebooted", true)
        .with("elapsed", from.elapsed().as_secs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_words_the_way_python_does() {
        assert_eq!(
            shlex("a 'b c' \"d \\\" e\" f\\ g ''").expect("it cuts"),
            ["a", "b c", "d \" e", "f g", ""]
        );
        assert!(shlex("a 'b").is_err());
    }

    #[test]
    fn a_command_is_not_a_shell() {
        assert_eq!(word("a;b|c"), "'a;b|c'");
        assert_eq!(word("$HOME/x"), "\"${HOME-\\$HOME}\"'/x'");
        assert_eq!(word("cost$"), "'cost$'");
        assert_eq!(word("~/x"), "\"$HOME\"'/x'");
        assert_eq!(word(""), "''");
    }
}
