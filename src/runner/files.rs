//! The modules that are about files.

use super::act::{Act, Done, Extra, Given, Looks, Stat, Touched};
use super::edit::{self, Line, Spot};
use super::jinja::{Bad, text, unsupported, wrong};
use super::shell::{self, quoted};
use super::{filters, sha};
use crate::model::Change;
use serde_json::{Value, json};
use std::path::Path;

fn safe_to_remove(path: &str) -> Result<(), Bad> {
    let bare = path.trim_end_matches('/');
    if !path.starts_with('/') || bare.is_empty() || bare.split('/').any(|p| p == "..") {
        return wrong(format!("Molda will not remove `{path}`"));
    }
    Ok(())
}

pub fn file(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["path", "dest", "name"], act)?;
    let state = g.text(&["state"]);
    let src = g.text(&["src"]);
    let recurse = g.flag(&["recurse"]).unwrap_or(false);
    let force = g.flag(&["force"]).unwrap_or(false);
    let looks = g.looks()?;
    g.only("follow", &json!(true))?;
    let keep_times = ["access_time", "modification_time"]
        .map(|k| g.text(&[k]))
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if keep_times.iter().any(|t| t != "preserve") {
        return unsupported("a set time in `file` is not done (yet)");
    }
    g.done()?;

    let now = act.stat(&path, false)?;
    let state = state.unwrap_or_else(|| match &now {
        Some(s) if s.folder() => "directory".into(),
        Some(s) if s.link() => "link".into(),
        _ => "file".into(),
    });
    let touch = |done: Done| {
        done.touching(Touched::Path(path.clone()))
            .with("path", path.clone())
            .with("state", state.clone())
    };
    let same = || {
        Done::same()
            .with("path", path.clone())
            .with("state", state.clone())
    };
    match state.as_str() {
        "absent" => {
            if now.is_none() {
                return Ok(same());
            }
            safe_to_remove(&path)?;
            let mut done = touch(Done::did(Change::Delete, format!("would remove {path}")));
            done.gone = vec![path.clone()];
            act.consent(&done.gone)?;
            if !act.plan {
                act.work(&format!("rm -rf -- {}", quoted(&path)))?
                    .must(&format!("removing {path}"))?;
            }
            Ok(done)
        }
        "directory" => {
            let real = match &now {
                Some(s) if s.link() => act.stat(&path, true)?,
                _ => now.clone(),
            };
            if let Some(s) = &real {
                if !s.folder() {
                    return wrong(format!("{path} is there and it is not a folder"));
                }
                let (mut words, mut dress) = act.looks(&path, &looks, Some(s), true)?;
                if recurse {
                    let (more, script) = deep(act, &path, &looks)?;
                    if more > 0 {
                        words.push(format!("and {more} things inside it"));
                        dress.push('\n');
                        dress.push_str(&script);
                    }
                }
                if words.is_empty() {
                    return Ok(same());
                }
                if !act.plan {
                    act.work(&dress)?.must(&format!("changing {path}"))?;
                }
                // What lies inside is still what it was, so it is not touched.
                return Ok(Done::did(Change::Update, words.join(", "))
                    .with("path", path.clone())
                    .with("state", state.clone()));
            }
            if now.is_some() {
                return wrong(format!("{path} is a link to nothing"));
            }
            if !act.plan {
                // Every folder that had to be made gets the same looks.
                let (_, dress) = act.looks("\u{1}one", &looks, None, true)?;
                let dress = dress.replace(&quoted("\u{1}one"), "\"$at\"");
                let mut script = format!("at={}\n", if path.starts_with('/') { "''" } else { "." });
                for part in path.split('/').filter(|p| !p.is_empty()) {
                    script.push_str(&format!(
                        "at=\"$at\"/{}\nif [ ! -d \"$at\" ]; then mkdir \"$at\" || return 1\n{dress}\nfi\n",
                        quoted(part)
                    ));
                }
                act.work(&script)?.must(&format!("making {path}"))?;
            }
            Ok(touch(Done::did(Change::Create, "would make the folder")))
        }
        "touch" => {
            let (words, dress) = act.looks(&path, &looks, now.as_ref(), false)?;
            if now.is_some() && keep_times.len() == 2 && words.is_empty() {
                return Ok(same());
            }
            if !act.plan {
                let first = if now.is_some() && keep_times.len() == 2 {
                    String::new()
                } else {
                    format!("touch {} || return 1\n", quoted(&path))
                };
                act.work(&format!("{first}{dress}"))?
                    .must(&format!("touching {path}"))?;
            }
            Ok(touch(match now {
                None => Done::did(Change::Create, "would make the file"),
                Some(_) => Done::did(Change::Update, "it is touched on every run"),
            }))
        }
        "file" => {
            let Some(s) = &now else {
                if act.is_touched(&path) {
                    return Ok(touch(Done::did(Change::Update, "once the file is there")));
                }
                return wrong(format!(
                    "{path} is not there, and `state: file` does not make it"
                ));
            };
            let real = if s.link() {
                act.stat(&path, true)?
            } else {
                now.clone()
            };
            if real.as_ref().is_some_and(Stat::folder) {
                return wrong(format!("{path} is a folder"));
            }
            let (words, dress) = act.looks(&path, &looks, real.as_ref(), false)?;
            if words.is_empty() {
                return Ok(same());
            }
            if !act.plan {
                act.work(&dress)?.must(&format!("changing {path}"))?;
            }
            Ok(touch(Done::did(Change::Update, words.join(", "))))
        }
        "link" => {
            let p = quoted(&path);
            let Some(src) = src else {
                // Without a source it is only about who owns the link.
                return if now.is_some_and(|n| n.link()) {
                    Ok(same())
                } else {
                    wrong("a link needs a `src`")
                };
            };
            let heard = act.ask(&format!("echo \"to=$(readlink {p})\"\ncd \"$(dirname {p})\" 2>/dev/null; [ -e {s} ] && echo src=yes\necho \"full=$(readlink -f {s} 2>/dev/null)\"", s = quoted(&src)))?;
            // The owner and the mode are about what the link leads to.
            let (words, dress) = match heard.get("full").filter(|f| !f.is_empty()) {
                Some(full)
                    if looks.mode.is_some() || looks.owner.is_some() || looks.group.is_some() =>
                {
                    match act.stat(full, true)? {
                        Some(s) => act.looks(full, &looks, Some(&s), s.folder())?,
                        None => (Vec::new(), String::new()),
                    }
                }
                _ => (Vec::new(), String::new()),
            };
            if now.as_ref().is_some_and(Stat::link) && heard.get("to") == Some(src.as_str()) {
                let done = if words.is_empty() {
                    same()
                } else {
                    if !act.plan {
                        act.work(&dress)?.must(&format!("changing {src}"))?;
                    }
                    touch(Done::did(
                        Change::Update,
                        format!("would {} at {src}", words.join(", ")),
                    ))
                };
                return Ok(done.with("dest", path.clone()).with("src", src));
            }
            if heard.get("src").is_none() && !force && !act.is_touched(&src) {
                return wrong(format!(
                    "{src} is not there to link to. `force: true` links to it anyway"
                ));
            }
            let mut done = touch(Done::did(
                if now.is_none() {
                    Change::Create
                } else {
                    Change::Update
                },
                format!("would link it to {src}"),
            ));
            if let Some(s) = &now {
                if s.folder() {
                    return wrong(format!(
                        "{path} is a folder, and a link will not take its place"
                    ));
                }
                if !s.link() {
                    if !force {
                        return wrong(format!(
                            "{path} is a file, and a link only takes its place with `force: true`"
                        ));
                    }
                    done.change = Change::Replace;
                    done.gone = vec![path.clone()];
                    act.consent(&done.gone)?;
                }
            }
            if !act.plan {
                act.work(&format!(
                    "ln -s -f -n {} {p} || return 1\n{dress}",
                    quoted(&src)
                ))?
                .must(&format!("linking {path}"))?;
            }
            Ok(done.with("dest", path.clone()).with("src", src))
        }
        other => unsupported(format!("`state: {other}` in `file` is not done (yet)")),
    }
}

/// How many things under a folder look different, and shell to set them right.
fn deep(act: &Act<'_>, path: &str, looks: &Looks) -> Result<(usize, String), Bad> {
    let p = quoted(path);
    let mut tests = Vec::new();
    let mut script = String::new();
    for (want, by, tool) in [
        (&looks.owner, "-user", "chown -h"),
        (&looks.group, "-group", "chgrp -h"),
    ] {
        if let Some(want) = want {
            tests.push(format!("! {by} {}", quoted(want)));
            script.push_str(&format!(
                "find {p} ! {by} {w} -exec {tool} {w} {{}} + || return 1\n",
                w = quoted(want)
            ));
        }
    }
    if let Some(mode) = &looks.mode {
        // The same letters mean one thing on a folder and another on a file.
        for (kind, folder) in [("d", true), ("f", false)] {
            let plain = mode.bytes().all(|b| b.is_ascii_digit());
            let whole = mode
                .split(',')
                .all(|m| m.contains('=') && !m.contains(['+', '-', 'X']));
            if !plain && !whole {
                return unsupported("a mode like that on everything in a folder is not done (yet)");
            }
            let n = edit::mode(mode, 0, folder)?;
            tests.push(format!("-type {kind} ! -perm {n:04o}"));
            script.push_str(&format!(
                "find {p} -type {kind} ! -perm {n:04o} -exec chmod {n:04o} {{}} + || return 1\n"
            ));
        }
    }
    if tests.is_empty() {
        return Ok((0, String::new()));
    }
    let any = tests
        .iter()
        .map(|t| format!("\\( {t} \\)"))
        .collect::<Vec<_>>()
        .join(" -o ");
    let heard = act.ask(&format!(
        "find {p} -mindepth 1 \\( {any} \\) 2>/dev/null | wc -l"
    ))?;
    Ok((heard.out.trim().parse().unwrap_or(0), script))
}

/// Where a file ends up when the task names a folder.
fn landing(act: &Act<'_>, dest: &str, src: &str) -> Result<(String, Option<Stat>), Bad> {
    let now = act.stat(dest, true)?;
    if dest.ends_with('/') || now.as_ref().is_some_and(Stat::folder) {
        let name = src.trim_end_matches('/').rsplit('/').next().unwrap_or(src);
        let path = format!("{}/{name}", dest.trim_end_matches('/'));
        let now = act.stat(&path, true)?;
        return Ok((path, now));
    }
    Ok((dest.to_string(), now))
}

fn hash_script(path: &str) -> String {
    let p = quoted(path);
    format!(
        "if command -v sha256sum >/dev/null 2>&1; then echo \"sha=$(sha256sum < {p} 2>/dev/null | cut -d' ' -f1)\"; else echo \"sha=$(shasum -a 256 < {p} 2>/dev/null | cut -d' ' -f1)\"; fi"
    )
}

/// Keep one file at certain bytes.
fn put(
    act: &Act<'_>,
    dest: &str,
    now: Option<&Stat>,
    body: &[u8],
    looks: &Looks,
    extra: &Extra,
    force: bool,
) -> Result<Done, Bad> {
    let mut same = false;
    if let Some(stat) = now {
        if stat.folder() {
            return wrong(format!("{dest} is a folder"));
        }
        if !force {
            return Ok(Done::same().because("it is there, and `force: false` leaves it"));
        }
        if stat.size == body.len() as u64 {
            let heard = act.ask(&hash_script(dest))?;
            let hash = heard.get("sha").unwrap_or("");
            if hash.len() != 64 {
                return wrong(format!(
                    "the server could not read {dest}. {}",
                    heard.complaint()
                ));
            }
            same = hash == sha::of(body);
        }
    }
    let (words, dress) = act.looks(dest, looks, now, false)?;
    let result = |done: Done| done.with("dest", dest).with("path", dest);
    if same && words.is_empty() {
        return Ok(result(Done::same()));
    }
    let mut done = if same {
        if !act.plan {
            act.work(&dress)?.must(&format!("changing {dest}"))?;
        }
        Done::did(Change::Update, words.join(", "))
    } else {
        let mut done = match now {
            None => Done::did(Change::Create, "would write the file"),
            Some(_) => Done::did(Change::Update, "the file on the server is different"),
        };
        if !act.plan {
            if let Some(old) = act.write(dest, body, now, looks, extra, false)? {
                done = done.with("backup_file", old);
            }
        }
        done
    };
    done = done.touching(Touched::Path(dest.to_string()));
    done = result(done);
    Ok(done)
}

/// The folder of a file has to be there, or be on its way.
fn parent_there(act: &Act<'_>, dest: &str, now: Option<&Stat>) -> Result<(), Bad> {
    if now.is_some() {
        return Ok(());
    }
    let parent = dest.rsplit_once('/').map_or("", |(p, _)| p);
    if parent.is_empty()
        || act.is_touched(parent)
        || !act.touched.is_empty() && act.any_package_touched()
    {
        return Ok(());
    }
    match act.stat(parent, true)? {
        Some(s) if s.folder() => Ok(()),
        _ => wrong(format!("the folder {parent} is not there")),
    }
}

pub fn copy(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let dest = g.need_path(&["dest"], act)?;
    let content = g.value(&["content"]);
    let src = g.text(&["src"]);
    let remote = g.flag(&["remote_src"]).unwrap_or(false);
    let force = g.flag(&["force"]).unwrap_or(true);
    let folder_mode = g.value(&["directory_mode"]);
    let mut looks = g.looks()?;
    let extra = g.extra();
    g.only("follow", &json!(false))?;
    g.only("decrypt", &json!(true))?;
    g.done()?;

    if let Some(content) = content {
        if src.is_some() {
            return wrong("`copy` was given both `src` and `content`");
        }
        let body = match &content {
            Value::Array(_) | Value::Object(_) => {
                super::jinja::whole(&content)?;
                filters::json_text(&content, None, false)
            }
            other => text(other),
        };
        let now = act.stat(&dest, true)?;
        if dest.ends_with('/') || now.as_ref().is_some_and(Stat::folder) {
            return wrong(format!("{dest} is a folder, and `content` needs a file"));
        }
        parent_there(act, &dest, now.as_ref())?;
        return put(
            act,
            &dest,
            now.as_ref(),
            body.as_bytes(),
            &looks,
            &extra,
            force,
        );
    }
    let Some(src) = src else {
        return wrong("`copy` was given nothing to write");
    };

    if remote {
        let from = act.stat(&src, true)?;
        let Some(from) = from else {
            if act.is_touched(&src) {
                return Ok(Done::did(Change::Update, format!("once {src} is there"))
                    .touching(Touched::Path(dest)));
            }
            return wrong(format!("{src} is not on the server"));
        };
        if from.folder() {
            return unsupported("copying a folder that is already on the server is not done (yet)");
        }
        let (dest, now) = landing(act, &dest, &src)?;
        parent_there(act, &dest, now.as_ref())?;
        if now.is_some() && !force {
            return Ok(Done::same());
        }
        if looks.mode.as_deref() == Some("preserve") {
            looks.mode = Some(format!("{:04o}", from.mode()));
        }
        let same = now.is_some()
            && act
                .ask(&format!("cmp -s {} {}", quoted(&src), quoted(&dest)))?
                .ok();
        let (words, dress) = act.looks(&dest, &looks, now.as_ref(), false)?;
        if same && words.is_empty() {
            return Ok(Done::same().with("dest", dest).with("src", src));
        }
        if extra.validate.is_some() || extra.backup {
            return unsupported("`backup` and `validate` with `remote_src` are not done (yet)");
        }
        if !act.plan {
            let copy = if same {
                String::new()
            } else {
                format!("cp -f {} {} || return 1\n", quoted(&src), quoted(&dest))
            };
            act.work(&format!("{copy}{dress}"))?
                .must(&format!("copying to {dest}"))?;
        }
        let change = if now.is_none() {
            Change::Create
        } else {
            Change::Update
        };
        return Ok(Done::did(change, format!("would copy {src}"))
            .touching(Touched::Path(dest.clone()))
            .with("dest", dest)
            .with("src", src));
    }

    let Some(local) = act.place.file("files", &src) else {
        return wrong(format!("{src} is not in this folder"));
    };
    if local.is_dir() {
        return tree(
            act,
            &local,
            src.ends_with('/'),
            &dest,
            &looks,
            folder_mode,
            &extra,
            force,
        );
    }
    let body = super::vault::read(&local)
        .map_err(|e| Bad::Wrong(format!("{src} could not be read. {e}")))?;
    if looks.mode.as_deref() == Some("preserve") {
        looks.mode = Some(format!("{:04o}", local_mode(&local)));
    }
    let (dest, now) = landing(act, &dest, &src)?;
    parent_there(act, &dest, now.as_ref())?;
    put(act, &dest, now.as_ref(), &body, &looks, &extra, force)
}

fn local_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map_or(0o644, |m| m.permissions().mode() & 0o7777)
}

/// A whole folder from this machine.
#[allow(clippy::too_many_arguments)]
fn tree(
    act: &Act<'_>,
    local: &Path,
    inside: bool,
    dest: &str,
    looks: &Looks,
    folder_mode: Option<Value>,
    extra: &Extra,
    force: bool,
) -> Result<Done, Bad> {
    if looks.mode.as_deref() == Some("preserve") || folder_mode.is_some() {
        return unsupported("that way of setting modes on a whole folder is not done (yet)");
    }
    let base = if inside {
        dest.trim_end_matches('/').to_string()
    } else {
        format!(
            "{}/{}",
            dest.trim_end_matches('/'),
            local.file_name().and_then(|n| n.to_str()).unwrap_or("")
        )
    };
    let (mut folders, mut files) = (vec![base.clone()], Vec::new());
    let mut todo = vec![local.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| Bad::Wrong(format!("{} could not be read. {e}", dir.display())))?;
        for path in entries.flatten().map(|e| e.path()) {
            let rest = path
                .strip_prefix(local)
                .unwrap_or(&path)
                .display()
                .to_string();
            if path.is_dir() {
                folders.push(format!("{base}/{rest}"));
                todo.push(path);
            } else {
                files.push((path, format!("{base}/{rest}")));
            }
        }
    }
    folders.sort();
    files.sort();
    let mut done = Done::same().with("dest", dest);
    let who = Looks {
        mode: None,
        ..looks.clone()
    };
    let mut count = 0;
    for folder in &folders {
        let now = act.stat(folder, true)?;
        if now.is_none() {
            count += 1;
            if !act.plan {
                let (_, dress) = act.looks(folder, &who, None, true)?;
                act.work(&format!("mkdir -p {} || return 1\n{dress}", quoted(folder)))?
                    .must(&format!("making {folder}"))?;
            }
            done.touched.push(Touched::Path(folder.clone()));
        }
    }
    for (path, to) in &files {
        let body = super::vault::read(path)
            .map_err(|e| Bad::Wrong(format!("{} could not be read. {e}", path.display())))?;
        let one = put(
            act,
            to,
            act.stat(to, true)?.as_ref(),
            &body,
            looks,
            extra,
            force,
        )?;
        if one.change != Change::None {
            count += 1;
            done.touched.extend(one.touched);
        }
    }
    if count > 0 {
        done.change = Change::Update;
        done.why = Some(format!(
            "{count} of {} files and folders are different",
            files.len() + folders.len()
        ));
    }
    Ok(done)
}

pub fn template(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let src = g.need(&["src"])?;
    let dest = g.need_path(&["dest"], act)?;
    let force = g.flag(&["force"]).unwrap_or(true);
    let looks = g.looks()?;
    let extra = g.extra();
    g.only("follow", &json!(false))?;
    g.only("trim_blocks", &json!(true))?;
    g.only("lstrip_blocks", &json!(false))?;
    g.only("newline_sequence", &json!("\n"))?;
    g.done()?;
    let Some(local) = act.place.file("templates", &src) else {
        return wrong(format!("the template {src} is not in this folder"));
    };
    let body = super::vault::read_text(&local)
        .map_err(|e| Bad::Wrong(format!("{src} could not be read. {e}")))?;
    if body.starts_with("#jinja2:") {
        return unsupported("a template with a `#jinja2:` line is not done (yet)");
    }
    let body = (act.fill)(&body).map_err(|e| super::book::named(&local, e))?;
    if looks.mode.as_deref() == Some("preserve") {
        return unsupported("`mode: preserve` on a template is not done (yet)");
    }
    // In a folder it keeps its whole name, `.j2` and all, as it does in Ansible.
    let (dest, now) = landing(act, &dest, &src)?;
    parent_there(act, &dest, now.as_ref())?;
    put(
        act,
        &dest,
        now.as_ref(),
        body.as_bytes(),
        &looks,
        &extra,
        force,
    )
}

fn not_there(act: &Act<'_>, path: &str) -> Result<Done, Bad> {
    if act.is_touched(path) || act.any_package_touched() {
        return Ok(Done::did(Change::Update, format!("once {path} is there"))
            .touching(Touched::Path(path.into())));
    }
    wrong(format!("{path} is not there, and nothing says to make it"))
}

/// A file that some step before this one would have changed can not be judged.
fn blurred(act: &Act<'_>, path: &str) -> Option<Done> {
    (act.plan && act.is_touched(path)).then(|| {
        Done::did(
            Change::Unknown,
            format!("a step before this one changes {path} first"),
        )
    })
}

pub fn lineinfile(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["path", "dest", "destfile", "name"], act)?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let create = g.flag(&["create"]).unwrap_or(false);
    let line = g.text(&["line", "value"]);
    let regexp = g.text(&["regexp", "regex"]);
    let search = g.text(&["search_string"]);
    let spot = Spot {
        after: g.text(&["insertafter"]),
        before: g.text(&["insertbefore"]),
    };
    let (backrefs, first) = (
        g.flag(&["backrefs"]).unwrap_or(false),
        g.flag(&["firstmatch"]).unwrap_or(false),
    );
    let (looks, extra) = (g.looks()?, g.extra());
    g.done()?;
    if regexp.is_some() && search.is_some() {
        return wrong("`regexp` and `search_string` do not go together");
    }
    let present = state != "absent";
    if present && line.is_none()
        || !present && line.is_none() && regexp.is_none() && search.is_none()
    {
        return wrong("`lineinfile` was given no line");
    }
    if let Some(done) = blurred(act, &path) {
        return Ok(done);
    }
    let edit = Line {
        line: line.unwrap_or_default(),
        regexp,
        search,
        spot,
        backrefs,
        first,
    };
    let old = act.read(&path)?;
    let body = old.as_ref().map_or("", |(b, _)| b.as_str());
    if !present {
        if old.is_none() {
            return Ok(Done::same().with("found", 0));
        }
        let (new, found) = edit.absent(body)?;
        let mut done = act
            .settle(&path, &new, old.as_ref(), &looks, &extra)?
            .with("found", found);
        if found > 0 {
            done.why = Some(format!(
                "would take out {found} line{}",
                if found == 1 { "" } else { "s" }
            ));
        }
        return Ok(done);
    }
    if old.is_none() && !create {
        return not_there(act, &path);
    }
    let new = edit.present(body)?;
    if old.is_none() && !act.plan {
        make_parent(act, &path)?;
    }
    act.settle(&path, &new, old.as_ref(), &looks, &extra)
}

fn make_parent(act: &Act<'_>, path: &str) -> Result<(), Bad> {
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    if !parent.is_empty() {
        act.work(&format!("mkdir -p {}", quoted(parent)))?
            .must(&format!("making {parent}"))?;
    }
    Ok(())
}

pub fn blockinfile(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["path", "dest", "destfile", "name"], act)?;
    let state = g.text(&["state"]).unwrap_or_else(|| "present".into());
    let block = g.text(&["block", "content"]).unwrap_or_default();
    let marker = g
        .text(&["marker"])
        .unwrap_or_else(|| "# {mark} ANSIBLE MANAGED BLOCK".into());
    let start = g.text(&["marker_begin"]).unwrap_or_else(|| "BEGIN".into());
    let end = g.text(&["marker_end"]).unwrap_or_else(|| "END".into());
    let spot = Spot {
        after: g.text(&["insertafter"]),
        before: g.text(&["insertbefore"]),
    };
    let create = g.flag(&["create"]).unwrap_or(false);
    let (looks, extra) = (g.looks()?, g.extra());
    g.only("append_newline", &json!(false))?;
    g.only("prepend_newline", &json!(false))?;
    g.done()?;
    if let Some(done) = blurred(act, &path) {
        return Ok(done);
    }
    let old = act.read(&path)?;
    let present = state != "absent";
    if old.is_none() {
        if !present {
            return Ok(Done::same());
        }
        if !create {
            return not_there(act, &path);
        }
        if !act.plan {
            make_parent(act, &path)?;
        }
    }
    let body = old.as_ref().map_or("", |(b, _)| b.as_str());
    let new = edit::block(
        body,
        if present { &block } else { "" },
        &marker.replace("{mark}", &start),
        &marker.replace("{mark}", &end),
        &spot,
    )?;
    act.settle(&path, &new, old.as_ref(), &looks, &extra)
}

pub fn replace(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["path", "dest", "destfile", "name"], act)?;
    let pattern = g.need(&["regexp"])?;
    let with = g.text(&["replace"]).unwrap_or_default();
    let (after, before) = (g.text(&["after"]), g.text(&["before"]));
    let (looks, extra) = (g.looks()?, g.extra());
    g.done()?;
    if let Some(done) = blurred(act, &path) {
        return Ok(done);
    }
    let Some(old) = act.read(&path)? else {
        return not_there(act, &path);
    };
    let new = edit::replace(&old.0, &pattern, &with, after.as_deref(), before.as_deref())?;
    act.settle(&path, &new, Some(&old), &looks, &extra)
}

pub fn ini_file(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["path", "dest"], act)?;
    let section = g.text(&["section"]).unwrap_or_default();
    let option = g.text(&["option"]);
    let value = g.text(&["value"]);
    let absent = g.text(&["state"]).as_deref() == Some("absent");
    let create = g.flag(&["create"]).unwrap_or(true);
    let tight = g.flag(&["no_extra_spaces"]).unwrap_or(false);
    let (looks, extra) = (g.looks()?, g.extra());
    for (name, usual) in [
        ("allow_no_value", false),
        ("ignore_spaces", false),
        ("exclusive", true),
        ("modify_inactive_option", true),
        ("follow", false),
    ] {
        g.only(name, &json!(usual))?;
    }
    g.done()?;
    if option.is_some() && value.is_none() && !absent {
        return wrong("`ini_file` was given an `option` and no `value`");
    }
    if let Some(done) = blurred(act, &path) {
        return Ok(done);
    }
    let old = act.read(&path)?;
    if old.is_none() {
        if absent {
            return Ok(Done::same());
        }
        if !create {
            return not_there(act, &path);
        }
    }
    let body = old.as_ref().map_or("", |(b, _)| b.as_str());
    let new = edit::ini(
        body,
        &section,
        option.as_deref(),
        value.as_deref(),
        absent,
        tight,
    )?;
    act.settle(&path, &new, old.as_ref(), &looks, &extra)
}

/// Everything `stat` and `find` say about a path.
fn about(path: &str, s: &Stat) -> Value {
    let bit = |n: u32| s.mode() & n != 0;
    let kind = |n: u32| s.raw & 0o170_000 == n;
    json!({
        "path": path, "mode": format!("{:04o}", s.mode()), "isdir": s.folder(), "isreg": s.regular(),
        "islnk": s.link(), "uid": s.uid, "gid": s.gid, "pw_name": s.owner, "gr_name": s.group, "size": s.size,
        "mtime": s.mtime as f64, "atime": s.atime as f64, "ctime": s.ctime as f64, "inode": s.inode, "nlink": s.links, "dev": s.dev,
        "isblk": kind(0o060_000), "ischr": kind(0o020_000), "isfifo": kind(0o010_000), "issock": kind(0o140_000),
        "isuid": bit(0o4000), "isgid": bit(0o2000),
        "rusr": bit(0o400), "wusr": bit(0o200), "xusr": bit(0o100), "rgrp": bit(0o040), "wgrp": bit(0o020),
        "xgrp": bit(0o010), "roth": bit(0o004), "woth": bit(0o002), "xoth": bit(0o001),
    })
}

/// `7d` or `-10m`, as a number of the smallest unit.
fn amount(what: &str, text: &str, units: &[(char, i64)]) -> Result<i64, Bad> {
    let low = text.trim().to_lowercase();
    let (n, unit) = match low
        .chars()
        .last()
        .and_then(|c| units.iter().find(|u| u.0 == c))
    {
        Some((_, by)) => (&low[..low.len() - 1], *by),
        None => (low.as_str(), 1),
    };
    n.parse::<i64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .map_or_else(
            || wrong(format!("`{text}` is not {what} that `find` knows")),
            Ok,
        )
}

/// A pattern with stars, the way Python reads it, as a regular expression.
fn wild(pattern: &str) -> String {
    let (mut out, chars) = (String::new(), pattern.chars().collect::<Vec<_>>());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => out.push_str("(?s:.*)"),
            '?' => out.push_str("(?s:.)"),
            '[' => {
                // The first sign may be a `]` that stands for itself.
                let from = i + usize::from(chars.get(i) == Some(&'!'));
                let end = (from + 1..chars.len()).find(|n| chars[*n] == ']');
                let Some(end) = end else {
                    out.push_str("\\[");
                    continue;
                };
                let inner: String = chars[from..end]
                    .iter()
                    .collect::<String>()
                    .replace('\\', "\\\\");
                let not = if from > i {
                    "^"
                } else if inner.starts_with('^') {
                    "\\"
                } else {
                    ""
                };
                out.push_str(&format!("[{not}{inner}]"));
                i = end + 1;
            }
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    format!("{out}\\z")
}

/// Look for files. It changes nothing, so a plan does it as well.
pub fn find(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let paths = g.list(&["paths", "path", "name"]).unwrap_or_default();
    let by_regex = g.flag(&["use_regex"]).unwrap_or(false);
    let recurse = g.flag(&["recurse"]).unwrap_or(false);
    let follow = g.flag(&["follow"]).unwrap_or(false);
    let hidden = g.flag(&["hidden"]).unwrap_or(false);
    let exact = g.flag(&["exact_mode"]).unwrap_or(true);
    let whole = g.flag(&["read_whole_file"]).unwrap_or(false);
    let depth = g.number(&["depth"])?.filter(|d| *d > 0);
    let limit = g.number(&["limit"])?;
    let kind = g.text(&["file_type"]).unwrap_or_else(|| "file".into());
    let stamp = g.text(&["age_stamp"]).unwrap_or_else(|| "mtime".into());
    let age = g
        .text(&["age"])
        .map(|a| {
            amount(
                "an age",
                &a,
                &[
                    ('s', 1),
                    ('m', 60),
                    ('h', 3600),
                    ('d', 86_400),
                    ('w', 604_800),
                ],
            )
        })
        .transpose()?;
    let size = g
        .text(&["size"])
        .map(|a| {
            amount(
                "a size",
                &a,
                &[
                    ('b', 1),
                    ('k', 1 << 10),
                    ('m', 1 << 20),
                    ('g', 1 << 30),
                    ('t', 1 << 40),
                ],
            )
        })
        .transpose()?;
    let mode = g
        .looks()?
        .mode
        .map(|m| edit::mode(&m, 0, false))
        .transpose()?;
    let holds = g
        .text(&["contains"])
        .map(|p| filters::regex(&p, false, false))
        .transpose()?;
    let sum = g.flag(&["get_checksum"]).unwrap_or(false);
    let algorithm = g
        .text(&["checksum_algorithm", "checksum", "checksum_algo"])
        .unwrap_or_else(|| "sha1".into());
    let mut read = |names: &[&str]| -> Result<Vec<_>, Bad> {
        let list = g.list(names).unwrap_or_default();
        list.iter()
            // Python looks from the start of the name.
            .map(|p| {
                filters::regex(
                    &format!("\\A(?:{})", if by_regex { p.clone() } else { wild(p) }),
                    false,
                    false,
                )
            })
            .collect()
    };
    let (yes, no) = (
        read(&["patterns", "pattern"])?,
        read(&["excludes", "exclude"])?,
    );
    g.done()?;
    if paths.is_empty() {
        return wrong("`find` was given no `paths`");
    }
    if !matches!(kind.as_str(), "any" | "directory" | "file" | "link") {
        return wrong(format!("`find` knows no `file_type` {kind}"));
    }
    if limit == Some(0) {
        return wrong("`limit` in `find` has to be more than nothing");
    }
    if !matches!(
        algorithm.as_str(),
        "md5" | "sha1" | "sha224" | "sha256" | "sha384" | "sha512"
    ) {
        return wrong(format!("`find` knows no checksum {algorithm}"));
    }
    let fits = |list: &[fancy_regex::Regex], name: &str| {
        list.iter().any(|p| p.is_match(name).unwrap_or(false))
    };

    let (mut files, mut looked, mut skipped) = (Vec::new(), 0usize, serde_json::Map::new());
    let full = |n: usize| limit.is_some_and(|l| n as u64 >= l);
    for path in &paths {
        let path = if path.len() > 1 {
            path.trim_end_matches('/')
        } else {
            path
        };
        let path = if path.is_empty() { "/" } else { path };
        if act.plan && act.is_touched_below(path) {
            return Err(Bad::Unknown(format!(
                "a step before this one may change what is in {path}"
            )));
        }
        // One level more than asked for, because Ansible counts those too.
        let deep = match (recurse, depth) {
            (false, _) => "-maxdepth 1".to_string(),
            (true, Some(d)) => format!("-maxdepth {}", d + 1),
            (true, None) => String::new(),
        };
        let (flag, shape) = if act.facts.gnu {
            ("-c", "%f|%u|%g|%U|%G|%s|%Y|%X|%Z|%i|%h|%d|%n")
        } else {
            ("-f", "%Xp|%u|%g|%Su|%Sg|%z|%m|%a|%c|%i|%l|%d|%N")
        };
        let p = quoted(path);
        let heard = act.ask(&format!(
            "[ -d {p} ] || {{ echo missing=1; return 0; }}\necho \"now=$(date +%s)\"\nfind {} {p} -mindepth 1 {deep} -exec stat {flag} '{shape}' {{}} + 2>/dev/null\nreturn 0",
            if follow { "-L" } else { "-H" }
        ))?;
        if heard.get("missing").is_some() {
            skipped.insert(
                path.to_string(),
                json!(format!("'{path}' is not a directory")),
            );
            continue;
        }
        let Some(now) = heard.get("now").and_then(|n| n.parse::<i64>().ok()) else {
            return wrong(format!(
                "the server could not look in {path}. {}",
                heard.complaint()
            ));
        };
        let top = path.trim_end_matches('/').matches('/').count();
        let mut found = Vec::new();
        for line in heard.out.lines().skip(1) {
            let parts: Vec<&str> = line.splitn(13, '|').collect();
            let stat = (parts.len() == 13)
                .then(|| Act::read_stat(&parts[..12].join("|")))
                .flatten();
            let Some(stat) = stat else {
                return unsupported(format!(
                    "a name in {path} has a line end in it, which `find` does not do (yet)"
                ));
            };
            looked += 1;
            let level = parts[12].matches('/').count() - top;
            found.push((level, parts[12].to_string(), stat));
        }
        // What is closest to the top comes first.
        found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        for (level, at, s) in found {
            if full(files.len()) {
                break;
            }
            let name = at.rsplit('/').next().unwrap_or("");
            let right_kind = match kind.as_str() {
                "file" => s.regular(),
                "directory" => s.folder(),
                "link" => s.link(),
                _ => true,
            };
            let when = match stamp.as_str() {
                "atime" => s.atime,
                "ctime" => s.ctime,
                _ => s.mtime,
            } as i64;
            let old = now - when;
            let sized = matches!(kind.as_str(), "file" | "any") && s.regular();
            if !right_kind
                || depth.is_some_and(|d| level as u64 > d)
                || (name.starts_with('.') && !hidden)
                || !(yes.is_empty() || fits(&yes, name))
                || fits(&no, name)
                || age.is_some_and(|a| if a >= 0 { old < a } else { old > -a })
                || (sized
                    && size.is_some_and(|w| {
                        if w >= 0 {
                            (s.size as i64) < w
                        } else {
                            s.size as i64 > -w
                        }
                    }))
                || mode.is_some_and(|m| {
                    if exact {
                        s.mode() != m
                    } else {
                        s.mode() & m == 0
                    }
                })
            {
                continue;
            }
            if let Some(holds) = holds.as_ref().filter(|_| kind == "file") {
                if s.size > 8 << 20 {
                    return unsupported(format!("{at} is too large to look into here (yet)"));
                }
                let body = act.ask(&format!("cat {}", quoted(&at)))?;
                let yes = if whole {
                    holds.is_match(&body.out).unwrap_or(false)
                } else {
                    body.out
                        .split_inclusive('\n')
                        .any(|l| matches!(holds.find(l), Ok(Some(m)) if m.start() == 0))
                };
                if !yes {
                    continue;
                }
            }
            files.push((about(&at, &s), s.regular()));
        }
    }
    if sum {
        for (file, _) in files.iter_mut().filter(|f| f.1) {
            let p = quoted(&text(&file["path"]));
            let heard = act.ask(&format!("if command -v {algorithm}sum >/dev/null 2>&1; then {algorithm}sum < {p}; else shasum -a {} < {p}; fi", algorithm.trim_start_matches("sha")))?;
            file["checksum"] = json!(heard.out.split_whitespace().next().unwrap_or(""));
        }
    }
    let msg = if !skipped.is_empty() {
        "Not all paths examined, check warnings for details"
    } else if full(files.len()) {
        "Limit of matches reached"
    } else {
        "All paths examined"
    };
    let files: Vec<Value> = files.into_iter().map(|f| f.0).collect();
    Ok(Done::same()
        .with("matched", files.len())
        .with("files", files)
        .with("examined", looked)
        .with("skipped_paths", Value::Object(skipped))
        .with("msg", msg))
}

pub fn stat(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["path", "dest", "name"], act)?;
    let follow = g.flag(&["follow"]).unwrap_or(false);
    let sum = g.flag(&["get_checksum"]).unwrap_or(true);
    let algorithm = g
        .text(&["checksum_algorithm", "checksum", "checksum_algo"])
        .unwrap_or_else(|| "sha1".into());
    g.skip(&[
        "get_mime",
        "get_attributes",
        "get_selinux_context",
        "mime",
        "attributes",
    ]);
    g.done()?;
    if act.plan && act.is_touched(&path) {
        return Err(Bad::Unknown(format!(
            "a step before this one changes {path}"
        )));
    }
    let bits = match algorithm.as_str() {
        "sha1" => "1",
        "sha256" => "256",
        _ => return unsupported("that checksum is not done (yet)"),
    };
    let p = quoted(&path);
    let heard = act.ask(&format!(
        "{}\nfor c in r w x; do [ -$c {p} ] && echo \"may_$c=1\"; done\n[ -L {p} ] && {{ echo \"target=$(readlink {p})\"; echo \"source=$(readlink -f {p})\"; }}\nif [ -f {p} ] && {}; then if command -v sha{bits}sum >/dev/null 2>&1; then echo \"sum=$(sha{bits}sum < {p} | cut -d' ' -f1)\"; else echo \"sum=$(shasum -a {bits} < {p} | cut -d' ' -f1)\"; fi; fi\nreturn 0",
        act.stat_line(&path, follow),
        if sum { "true" } else { "false" }
    ))?;
    let found = match heard.get("stat") {
        Some("missing") => json!({"exists": false}),
        Some(line) => {
            let Some(s) = Act::read_stat(line) else {
                return wrong(format!("the server gave no answer about {path}"));
            };
            let mut out = about(&path, &s);
            let more = json!({
                "exists": true,
                "readable": heard.get("may_r").is_some(),
                "writeable": heard.get("may_w").is_some(),
                "executable": heard.get("may_x").is_some(),
            });
            if let (Value::Object(out), Value::Object(more)) = (&mut out, more) {
                out.extend(more);
            }
            for (key, from) in [
                ("lnk_target", "target"),
                ("lnk_source", "source"),
                ("checksum", "sum"),
            ] {
                if let Some(v) = heard.get(from) {
                    out[key] = json!(v);
                }
            }
            out
        }
        None => {
            return wrong(format!(
                "the server could not look at {path}. {}",
                heard.complaint()
            ));
        }
    };
    Ok(Done::same().with("stat", found))
}

pub fn slurp(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let path = g.need_path(&["src", "path"], act)?;
    g.done()?;
    if act.plan && act.is_touched(&path) {
        return Err(Bad::Unknown(format!(
            "a step before this one changes {path}"
        )));
    }
    let heard = act
        .ask(&format!("base64 < {}", quoted(&path)))?
        .must(&format!("reading {path}"))?;
    let packed: String = heard.out.split_whitespace().collect();
    Ok(Done::same()
        .with("content", packed)
        .with("encoding", "base64")
        .with("source", path))
}

pub fn tempfile(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let state = g.text(&["state"]).unwrap_or_else(|| "file".into());
    let dir = g.path(&["path"], act)?.unwrap_or_else(|| "/tmp".into());
    let (head, tail) = (
        g.text(&["prefix"]).unwrap_or_else(|| "ansible.".into()),
        g.text(&["suffix"]).unwrap_or_default(),
    );
    g.done()?;
    if act.plan {
        return Err(Bad::Unknown("the name is only made up when it runs".into()));
    }
    let flag = if state == "directory" { "-d " } else { "" };
    let heard = act
        .work(&format!(
            "t=$(mktemp {flag}{}) || return 1\nn=\"$t\"{}\n[ \"$t\" = \"$n\" ] || mv \"$t\" \"$n\" || return 1\necho \"path=$n\"",
            quoted(&format!("{dir}/{head}XXXXXXXX")),
            quoted(&tail)
        ))?
        .must("making a temporary file")?;
    let path = heard.get("path").unwrap_or("").to_string();
    Ok(Done::did(Change::Create, "would make a temporary file").with("path", path))
}

/// Shell that fetches an address into `$new`.
fn fetch(url: &str, timeout: u64) -> String {
    format!(
        "if command -v curl >/dev/null 2>&1; then curl -fsSL --max-time {t} -o \"$new\" {u} || return 1\nelif command -v wget >/dev/null 2>&1; then wget -q -T {t} -O \"$new\" {u} || return 1\nelse echo 'this host has neither curl nor wget' >&2; return 1; fi\n",
        u = quoted(url),
        t = timeout.max(10) * 30
    )
}

pub fn get_url(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let url = g.need(&["url"])?;
    let dest = g.need_path(&["dest"], act)?;
    let force = g.flag(&["force"]).unwrap_or(false);
    let checksum = g.text(&["checksum"]).filter(|c| !c.is_empty());
    let timeout = g.number(&["timeout"])?.unwrap_or(10);
    let looks = g.looks()?;
    g.only("validate_certs", &json!(true))?;
    g.only("backup", &json!(false))?;
    g.skip(&["use_proxy", "http_agent", "decompress"]);
    g.done()?;
    let want = match &checksum {
        None => None,
        Some(c) => match c.split_once(':') {
            Some((kind @ ("sha256" | "sha1" | "sha512"), sum)) if !sum.contains("://") => Some((
                kind.trim_start_matches("sha").to_string(),
                sum.trim().to_lowercase(),
            )),
            _ => return unsupported("a checksum that is an address is not done (yet)"),
        },
    };
    let name = url.split(['?', '#']).next().unwrap_or("").to_string();
    let (dest, now) = landing(act, &dest, &name)?;
    parent_there(act, &dest, now.as_ref())?;
    let p = quoted(&dest);
    let mut fresh = now.is_none() || force;
    if let (Some((bits, sum)), Some(_)) = (&want, &now) {
        let heard = act.ask(&format!("if command -v sha{bits}sum >/dev/null 2>&1; then sha{bits}sum < {p}; else shasum -a {bits} < {p}; fi"))?;
        fresh = heard.out.split_whitespace().next() != Some(sum.as_str());
    }
    let (words, dress) = act.looks(&dest, &looks, now.as_ref(), false)?;
    if !fresh {
        if words.is_empty() {
            return Ok(Done::same().with("dest", dest).with("url", url));
        }
        if !act.plan {
            act.work(&dress)?.must(&format!("changing {dest}"))?;
        }
        return Ok(Done::did(Change::Update, words.join(", "))
            .with("dest", dest)
            .with("url", url));
    }
    let mut done = if now.is_none() {
        Done::did(Change::Create, "would download it")
    } else if want.is_none() {
        Done::did(
            Change::Unknown,
            "it is downloaded again to see if it changed",
        )
    } else {
        Done::did(Change::Update, "the file on the server is different")
    };
    if !act.plan {
        let check = want.as_ref().map_or(String::new(), |(bits, sum)| {
            format!("if command -v sha{bits}sum >/dev/null 2>&1; then got=$(sha{bits}sum < \"$new\" | cut -d' ' -f1); else got=$(shasum -a {bits} < \"$new\" | cut -d' ' -f1); fi\n[ \"$got\" = {} ] || {{ echo 'what was downloaded has another checksum' >&2; return 1; }}\n", quoted(sum))
        });
        let wear = now.as_ref().map_or_else(
            || "chmod \"$(printf '%o' $((0666 & ~$(umask))))\" \"$new\"".to_string(),
            |s| {
                format!(
                    "chown {}:{} \"$new\" 2>/dev/null; chmod {:04o} \"$new\"",
                    s.uid,
                    s.gid,
                    s.mode()
                )
            },
        );
        let heard = act
            .work(&format!(
                "new=$(mktemp \"$(dirname {p})/.molda.XXXXXX\") || return 1\ntrap 'rm -f \"$new\"' EXIT\n{}{check}{wear}\nif cmp -s \"$new\" {p}; then echo same=1; else mv -f \"$new\" {p} || return 1; fi\n{dress}\nreturn 0",
                fetch(&url, timeout)
            ))?
            .must(&format!("downloading {url}"))?;
        if done.change == Change::Unknown {
            done.change = if heard.get("same").is_some() {
                Change::None
            } else {
                Change::Update
            };
        }
    }
    Ok(done
        .touching(Touched::Path(dest.clone()))
        .with("dest", dest)
        .with("url", url))
}

pub fn unarchive(act: &Act<'_>, mut g: Given) -> Result<Done, Bad> {
    let src = g.need(&["src"])?;
    let dest = g.need_path(&["dest"], act)?;
    let creates = g.path(&["creates"], act)?;
    let more: Vec<String> = g.list(&["extra_opts"]).unwrap_or_default();
    let remote = g.flag(&["remote_src", "copy"]).unwrap_or(false);
    let looks = g.looks()?;
    g.only("validate_certs", &json!(true))?;
    g.only("list_files", &json!(false))?;
    g.done()?;
    if looks.mode.is_some() {
        return unsupported("`mode` in `unarchive` is not done (yet)");
    }
    if src.ends_with(".zip") {
        return unsupported("a zip in `unarchive` is not done (yet)");
    }
    if let Some(path) = &creates {
        if act.stat(path, true)?.is_some() {
            return Ok(Done::same().because(format!("{path} is already there")));
        }
    }
    match act.stat(&dest, true)? {
        Some(s) if s.folder() => {}
        None if act.is_touched(&dest) => {}
        _ => return wrong(format!("the folder {dest} is not there")),
    }
    let far = src.contains("://");
    let opts = more
        .iter()
        .map(|o| quoted(o))
        .chain(
            looks
                .owner
                .iter()
                .map(|o| format!("--owner={}", quoted(o)))
                .chain(looks.group.iter().map(|o| format!("--group={}", quoted(o)))),
        )
        .collect::<Vec<_>>()
        .join(" ");
    let d = quoted(&dest);
    let owner = match (&looks.owner, &looks.group) {
        (None, None) => String::new(),
        (o, g) => format!(
            "tar -tf \"$new\" {} | while IFS= read -r f; do chown -h {}{} {d}/\"$f\" 2>/dev/null; done\n",
            more.iter().map(|o| quoted(o)).collect::<Vec<_>>().join(" "),
            quoted(o.as_deref().unwrap_or("")),
            g.as_ref()
                .map_or(String::new(), |g| format!(":{}", quoted(g)))
        ),
    };
    let bring = if far {
        format!(
            "new=$(mktemp) || return 1\ntrap 'rm -f \"$new\"' EXIT\n{}",
            fetch(&src, 20)
        )
    } else if remote {
        if act.plan && act.is_touched(&src) {
            return Ok(Done::did(Change::Update, format!("once {src} is there"))
                .touching(Touched::Path(dest)));
        }
        format!("new={}\n", quoted(&src))
    } else {
        let Some(local) = act.place.file("files", &src) else {
            return wrong(format!("{src} is not in this folder"));
        };
        if act.plan {
            String::new()
        } else {
            let body = std::fs::read(&local)
                .map_err(|e| Bad::Wrong(format!("{src} could not be read. {e}")))?;
            format!(
                "new=$(mktemp) || return 1\ntrap 'rm -f \"$new\"' EXIT\nprintf %s {} | base64 -d > \"$new\" || return 1\n",
                quoted(&shell::packed(&body))
            )
        }
    };
    // `tar -d` says whether what is unpacked is still what is in the archive.
    let same = format!(
        "tar -df \"$new\" -C {d} {} >/dev/null 2>&1",
        more.iter().map(|o| quoted(o)).collect::<Vec<_>>().join(" ")
    );
    if act.plan {
        if remote && !far {
            let heard = act.ask(&format!("{bring}[ -r \"$new\" ] || {{ echo missing=1; return 0; }}\n{same} && echo same=1\nreturn 0"))?;
            if heard.get("missing").is_some() {
                return wrong(format!("{src} is not on the server"));
            }
            if heard.get("same").is_some() {
                return Ok(Done::same());
            }
            return Ok(Done::did(Change::Update, "would unpack it").touching(Touched::Path(dest)));
        }
        let change = if creates.is_some() {
            Change::Update
        } else {
            Change::Unknown
        };
        return Ok(Done::did(change, "would unpack it").touching(Touched::Path(dest)));
    }
    let heard = act
        .work(&format!("{bring}if {same}; then echo same=1; return 0; fi\ntar -xf \"$new\" -C {d} {opts} || return 1\n{owner}return 0"))?
        .must(&format!("unpacking {src}"))?;
    if heard.get("same").is_some() {
        return Ok(Done::same());
    }
    Ok(Done::did(Change::Update, "unpacked it")
        .with("dest", dest)
        .with("src", src))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_stars_like_python() {
        let fits = |p: &str, n: &str| {
            filters::regex(&format!("\\A(?:{})", wild(p)), false, false)
                .expect("it reads")
                .is_match(n)
                .expect("it runs")
        };
        assert!(fits("*.log", "a.log") && !fits("*.log", "a.log.1") && !fits("a?c", "ac"));
        assert!(fits("[!a]b", "cb") && !fits("[!a]b", "ab"));
        assert!(fits("[ab", "[ab") && fits("a+b", "a+b"));
        assert_eq!(amount("a size", "-2k", &[('k', 1024)]).ok(), Some(-2048));
    }
}
