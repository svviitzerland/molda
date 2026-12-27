//! What every module works with. One host, one set of arguments, and one rule.
//! Ask first, decide here, and change something only when a person agreed.

use super::book::Place;
use super::facts::Facts;
use super::filters::{omitted, to_bool};
use super::jinja::{Bad, text, unsupported, wrong};
use super::shell::{self, quoted};
use crate::model::Change;
use serde_json::{Map, Value, json};
use std::cell::RefCell;

pub type Vars = Map<String, Value>;

/// Something a plan would have changed. What comes after it can not be asked
/// about, because the server still looks the way it did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Touched {
    Path(String),
    Package(String),
    /// Something else, like a user or a list of packages.
    Other(&'static str),
}

/// One module on one host.
pub struct Act<'a> {
    pub host: &'a shell::Host,
    pub facts: &'a Facts,
    /// Who the work is done as. None is whoever logged in.
    pub user: Option<String>,
    pub env: Vec<(String, String)>,
    pub place: &'a Place,
    /// Only look. Nothing may be changed.
    pub plan: bool,
    pub touched: &'a [Touched],
    /// Was this thing agreed to go.
    pub agreed: &'a (dyn Fn(&str) -> bool + Sync),
    /// Fill in a template file with this host's values.
    pub fill: &'a dyn Fn(&str) -> Result<String, Bad>,
    pub notes: RefCell<Vec<String>>,
}

/// What came of it.
#[derive(Clone, Debug, Default)]
pub struct Done {
    pub change: Change,
    pub why: Option<String>,
    /// What it takes away, each by name.
    pub gone: Vec<String>,
    /// What `register` keeps.
    pub result: Vars,
    pub touched: Vec<Touched>,
    /// Facts it found, which stay with the host.
    pub facts: Vars,
}

impl Done {
    pub fn same() -> Done {
        Done::default()
    }

    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Done {
        self.result.insert(key.into(), value.into());
        self
    }

    pub fn because(mut self, why: impl Into<String>) -> Done {
        self.why = Some(why.into());
        self
    }

    pub fn touching(mut self, what: Touched) -> Done {
        self.touched.push(what);
        self
    }

    pub fn did(change: Change, why: impl Into<String>) -> Done {
        Done {
            change,
            why: Some(why.into()),
            ..Done::default()
        }
    }
}

/// A name that can stand in a command or in SQL without quotes.
pub fn word(name: &str) -> Option<&str> {
    let fine = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    fine.then_some(name)
}

/// What a script said.
#[derive(Clone, Debug, Default)]
pub struct Heard {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Heard {
    pub fn ok(&self) -> bool {
        self.code == 0
    }

    /// The last thing it complained about.
    pub fn complaint(&self) -> String {
        let last = |t: &str| {
            t.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let err = last(&self.err);
        if err.is_empty() { last(&self.out) } else { err }
    }

    pub fn must(self, what: &str) -> Result<Heard, Bad> {
        if self.ok() {
            Ok(self)
        } else {
            wrong(format!("{what} did not work. {}", self.complaint()))
        }
    }

    /// `key=value` lines.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.out
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
    }
}

/// What is at a path right now.
#[derive(Clone, Debug, Default)]
pub struct Stat {
    pub raw: u32,
    pub uid: u64,
    pub gid: u64,
    pub owner: String,
    pub group: String,
    pub size: u64,
    pub mtime: u64,
    pub atime: u64,
    pub ctime: u64,
    pub inode: u64,
    pub links: u64,
    pub dev: u64,
}

impl Stat {
    pub fn mode(&self) -> u32 {
        self.raw & 0o7777
    }
    pub fn folder(&self) -> bool {
        self.raw & 0o170_000 == 0o040_000
    }
    pub fn regular(&self) -> bool {
        self.raw & 0o170_000 == 0o100_000
    }
    pub fn link(&self) -> bool {
        self.raw & 0o170_000 == 0o120_000
    }
}

/// The mode, owner and group a task asked for.
#[derive(Clone, Debug, Default)]
pub struct Looks {
    pub mode: Option<String>,
    pub owner: Option<String>,
    pub group: Option<String>,
}

impl Act<'_> {
    fn send(&self, script: &str) -> Result<Heard, Bad> {
        if matches!(self.host.reach, shell::Reach::Nowhere) {
            return Err(Bad::Unknown("the server is not there yet".into()));
        }
        let mut inner = String::new();
        for (key, value) in &self.env {
            inner.push_str(&format!("export {key}={}\n", quoted(value)));
        }
        // It runs as a function with no input of its own, so nothing in it can
        // swallow the rest of the script.
        inner.push_str(&format!(
            "molda_step() {{\n:\n{script}\n}}\nmolda_step </dev/null\n"
        ));
        let whole = self.host.dressed(&inner, self.user.as_deref());
        let said = self.host.say(&whole).map_err(Bad::Wrong)?;
        // 255 is ssh itself, which means nobody was listening.
        if said.code == 255 && matches!(self.host.reach, shell::Reach::Ssh { .. }) {
            return wrong(format!(
                "the line to {} went dead. {}",
                self.host.name,
                said.errors.trim()
            ));
        }
        if let Some(why) = self.host.refusal(&said) {
            return wrong(format!("{} on {}", why, self.host.name));
        }
        self.host.prove(self.user.as_deref());
        Ok(Heard {
            code: said.code,
            out: said.out,
            err: said.errors,
        })
    }

    /// Ask the server something. The script must not change anything.
    pub fn ask(&self, script: &str) -> Result<Heard, Bad> {
        self.send(script)
    }

    /// Change something. A plan can not get past here.
    pub fn work(&self, script: &str) -> Result<Heard, Bad> {
        if self.plan {
            return wrong("a plan tried to change something, which is a bug in Molda");
        }
        self.send(script)
    }

    /// Stop unless everything that would go was agreed to by name.
    pub fn consent(&self, gone: &[String]) -> Result<(), Bad> {
        match gone.iter().find(|g| !(self.agreed)(g)) {
            Some(g) if !self.plan => wrong(format!(
                "this would take away {g}, and nobody agreed to that"
            )),
            _ => Ok(()),
        }
    }

    pub fn is_touched(&self, path: &str) -> bool {
        self.touched.iter().any(|t| {
            matches!(t, Touched::Path(p) if p == path
                || path.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('/'))
                || p.strip_prefix(path).is_some_and(|r| r.starts_with('/')))
        })
    }

    /// Whether something in this folder, or the folder itself, was changed.
    pub fn is_touched_below(&self, folder: &str) -> bool {
        // Nobody knows which files a package brings.
        self.is_touched(folder.trim_end_matches('/')) || self.any_package_touched()
    }

    pub fn is_touched_kind(&self, kind: &'static str) -> bool {
        self.touched.contains(&Touched::Other(kind))
    }

    pub fn any_package_touched(&self) -> bool {
        self.touched
            .iter()
            .any(|t| matches!(t, Touched::Package(_)))
    }

    /// Shell that prints a line about a path, or `missing`.
    pub fn stat_line(&self, path: &str, follow: bool) -> String {
        let p = quoted(path);
        let (flag, shape) = if self.facts.gnu {
            ("-c", "'%f|%u|%g|%U|%G|%s|%Y|%X|%Z|%i|%h|%d'")
        } else {
            ("-f", "'%Xp|%u|%g|%Su|%Sg|%z|%m|%a|%c|%i|%l|%d'")
        };
        let there = if follow {
            format!("[ -e {p} ]")
        } else {
            format!("[ -e {p} ] || [ -L {p} ]")
        };
        let follow = if follow { "-L " } else { "" };
        format!(
            "if {there}; then echo \"stat=$(stat {follow}{flag} {shape} {p})\"; else echo stat=missing; fi"
        )
    }

    pub fn read_stat(heard: &str) -> Option<Stat> {
        let p: Vec<&str> = heard.split('|').collect();
        let n = |i: usize| p.get(i).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        Some(Stat {
            raw: u32::from_str_radix(p.first().filter(|_| p.len() == 12)?, 16).ok()?,
            uid: n(1),
            gid: n(2),
            owner: p[3].to_string(),
            group: p[4].to_string(),
            size: n(5),
            mtime: n(6),
            atime: n(7),
            ctime: n(8),
            inode: n(9),
            links: n(10),
            dev: n(11),
        })
    }

    pub fn stat(&self, path: &str, follow: bool) -> Result<Option<Stat>, Bad> {
        let heard = self.ask(&self.stat_line(path, follow))?;
        match heard.get("stat") {
            Some("missing") => Ok(None),
            Some(line) => Act::read_stat(line).map_or_else(
                || wrong(format!("the server gave no answer about {path}")),
                |s| Ok(Some(s)),
            ),
            None => wrong(format!(
                "the server could not look at {path}. {}",
                heard.complaint()
            )),
        }
    }

    /// The text of a file on the server, or none when it is not there.
    pub fn read(&self, path: &str) -> Result<Option<(String, Stat)>, Bad> {
        let Some(stat) = self.stat(path, true)? else {
            return Ok(None);
        };
        if stat.folder() {
            return wrong(format!("{path} is a folder"));
        }
        if stat.size > 8 << 20 {
            return unsupported(format!("{path} is too large to edit here (yet)"));
        }
        let heard = self
            .ask(&format!("cat {}", quoted(path)))?
            .must(&format!("reading {path}"))?;
        if heard.out.contains('\u{fffd}') || heard.out.contains('\r') {
            return unsupported(format!(
                "{path} is not plain text with plain line ends, so it is not edited (yet)"
            ));
        }
        Ok(Some((heard.out, stat)))
    }

    /// What of the looks is not so yet, in words and in shell.
    pub fn looks(
        &self,
        path: &str,
        looks: &Looks,
        now: Option<&Stat>,
        folder: bool,
    ) -> Result<(Vec<String>, String), Bad> {
        let mut words = Vec::new();
        let mut lines = Vec::new();
        let p = quoted(path);
        for (want, is, tool, say) in [
            (
                &looks.owner,
                now.map(|n| (&n.owner, n.uid)),
                "chown -h",
                "give it to",
            ),
            (
                &looks.group,
                now.map(|n| (&n.group, n.gid)),
                "chgrp -h",
                "put it in",
            ),
        ] {
            let Some(want) = want else { continue };
            if is.is_some_and(|(name, id)| name == want || id.to_string() == *want) {
                continue;
            }
            words.push(format!("{say} {want}"));
            lines.push(format!("{tool} {} {p} || return 1", quoted(want)));
        }
        if let Some(want) = &looks.mode {
            let have = now.map_or(if folder { 0o755 } else { 0o644 }, Stat::mode);
            let mode = super::edit::mode(want, have, folder)?;
            if now.is_none_or(|n| n.mode() != mode) {
                words.push(format!("set it to {mode:04o}"));
                lines.push(format!("chmod {mode:04o} {p} || return 1"));
            } else if !lines.is_empty() {
                // A new owner can take the special bits away again.
                lines.push(format!("chmod {mode:04o} {p} || return 1"));
            }
        }
        Ok((words, lines.join("\n")))
    }

    /// Put a whole file in place, so that a reader never sees half of it.
    #[allow(clippy::too_many_arguments)]
    pub fn write(
        &self,
        path: &str,
        body: &[u8],
        now: Option<&Stat>,
        looks: &Looks,
        extra: &Extra,
        through_link: bool,
    ) -> Result<Option<String>, Bad> {
        let p = quoted(path);
        // A file that was there keeps its looks unless the task says otherwise.
        let mut wear = String::new();
        if let Some(now) = now {
            wear.push_str(&format!(
                "chown {}:{} \"$new\" 2>/dev/null\nchmod {:04o} \"$new\" || return 1\n",
                now.uid,
                now.gid,
                now.mode()
            ));
        } else {
            wear.push_str("chmod \"$(printf '%o' $((0666 & ~$(umask))))\" \"$new\" || return 1\n");
        }
        let (_, dress) = self.looks("\u{1}new", looks, now, false)?;
        wear.push_str(&dress.replace(&quoted("\u{1}new"), "\"$new\""));
        let check = match &extra.validate {
            None => String::new(),
            Some(check) => {
                if !check.contains("%s") {
                    return wrong("`validate` has no %s in it");
                }
                format!(
                    "{} || {{ echo 'the check in `validate` said no, so the file was left alone' >&2; return 1; }}",
                    check.replace("%s", "\"$new\"")
                )
            }
        };
        let backup = if extra.backup && now.is_some() {
            "old=\"$to.$$.$(date '+%Y-%m-%d@%H:%M:%S')~\"\ncp -p \"$to\" \"$old\" || return 1\necho \"backup=$old\""
        } else {
            ""
        };
        let follow = if through_link {
            "[ -L \"$to\" ] && to=$(readlink -f \"$to\")"
        } else {
            ""
        };
        let script = format!(
            "to={p}\n{follow}\nnew=$(mktemp \"$(dirname \"$to\")/.molda.XXXXXX\") || return 1\ntrap 'rm -f \"$new\"' EXIT\nprintf %s {} | base64 -d > \"$new\" || return 1\n{wear}\n{check}\n{backup}\nmv -f \"$new\" \"$to\" || return 1\nif command -v restorecon >/dev/null 2>&1; then restorecon \"$to\" 2>/dev/null; fi\nreturn 0",
            quoted(&shell::packed(body))
        );
        let heard = self.work(&script)?.must(&format!("writing {path}"))?;
        Ok(heard.get("backup").map(str::to_string))
    }

    /// The end of every module that keeps a file at a certain content.
    pub fn settle(
        &self,
        path: &str,
        new: &str,
        old: Option<&(String, Stat)>,
        looks: &Looks,
        extra: &Extra,
    ) -> Result<Done, Bad> {
        let now = old.map(|(_, s)| s);
        let (words, dress) = self.looks(path, looks, now, false)?;
        let differs = old.is_none_or(|(body, _)| body != new);
        if !differs && words.is_empty() {
            return Ok(Done::same());
        }
        let done = if !differs {
            if !self.plan {
                self.work(&dress)?.must(&format!("changing {path}"))?;
            }
            Done::did(Change::Update, words.join(", "))
        } else {
            let mut done = match old {
                None => Done::did(Change::Create, "would write the file"),
                Some(_) => Done::did(Change::Update, "the file on the server is different"),
            };
            if !self.plan {
                if let Some(backup) = self.write(path, new.as_bytes(), now, looks, extra, true)? {
                    done = done
                        .with("backup_file", backup.clone())
                        .with("backup", backup);
                }
            }
            done
        };
        Ok(done.touching(Touched::Path(path.to_string())))
    }
}

/// `backup` and `validate`, which every module that writes a file has.
#[derive(Clone, Debug, Default)]
pub struct Extra {
    pub backup: bool,
    pub validate: Option<String>,
}

/// The arguments of a module. They are taken out one by one, and what is left
/// over at the end is something Molda does not do.
pub struct Given {
    module: String,
    args: Vars,
}

impl Given {
    pub fn new(module: &str, args: Vars) -> Given {
        let args = args.into_iter().filter(|(_, v)| !omitted(v)).collect();
        Given {
            module: module.to_string(),
            args,
        }
    }

    /// By any of its names.
    pub fn value(&mut self, names: &[&str]) -> Option<Value> {
        let mut got = None;
        for name in names {
            if let Some(v) = self.args.shift_remove(*name) {
                got = got.or(Some(v));
            }
        }
        got.filter(|v| !v.is_null())
    }

    pub fn text(&mut self, names: &[&str]) -> Option<String> {
        self.value(names).map(|v| text(&v))
    }

    pub fn need(&mut self, names: &[&str]) -> Result<String, Bad> {
        self.text(names).filter(|t| !t.is_empty()).map_or_else(
            || wrong(format!("`{}` was given no `{}`", self.module, names[0])),
            Ok,
        )
    }

    /// A path, which may start at the home of whoever does the work.
    pub fn path(&mut self, names: &[&str], act: &Act<'_>) -> Result<Option<String>, Bad> {
        let Some(path) = self.text(names) else {
            return Ok(None);
        };
        if path.contains('$') {
            return unsupported(format!(
                "the path `{path}` holds a `$`, which is not read (yet)"
            ));
        }
        let Some(rest) = path.strip_prefix('~') else {
            return Ok(Some(path));
        };
        let (who, rest) = rest.split_once('/').map_or((rest, ""), |(w, r)| (w, r));
        let home = if who.is_empty() {
            act.ask("echo \"home=$HOME\"")?
                .get("home")
                .unwrap_or("")
                .to_string()
        } else {
            let heard = act.ask(&format!("getent passwd {}", quoted(who)))?;
            heard.out.split(':').nth(5).unwrap_or("").trim().to_string()
        };
        if home.is_empty() {
            return wrong(format!("nobody knows where `{path}` is"));
        }
        Ok(Some(if rest.is_empty() {
            home
        } else {
            format!("{home}/{rest}")
        }))
    }

    pub fn need_path(&mut self, names: &[&str], act: &Act<'_>) -> Result<String, Bad> {
        self.path(names, act)?
            .filter(|t| !t.is_empty())
            .map_or_else(
                || wrong(format!("`{}` was given no `{}`", self.module, names[0])),
                Ok,
            )
    }

    pub fn flag(&mut self, names: &[&str]) -> Option<bool> {
        self.value(names).map(|v| to_bool(&v))
    }

    pub fn number(&mut self, names: &[&str]) -> Result<Option<u64>, Bad> {
        match self.text(names) {
            None => Ok(None),
            Some(t) => t
                .trim()
                .parse()
                .map(Some)
                .map_err(|_| Bad::Wrong(format!("`{}` is not a number, `{t}`", names[0]))),
        }
    }

    /// A list, or text with commas in it.
    pub fn list(&mut self, names: &[&str]) -> Option<Vec<String>> {
        Some(match self.value(names)? {
            Value::Array(list) => list.iter().map(text).collect(),
            one => text(&one)
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect(),
        })
    }

    pub fn looks(&mut self) -> Result<Looks, Bad> {
        let mode = match self.value(&["mode"]) {
            // An unquoted `0644` was read as a number in base eight.
            Some(Value::Number(n)) => Some(format!("{:o}", n.as_u64().unwrap_or(0))),
            Some(v) => Some(text(&v)),
            None => None,
        };
        Ok(Looks {
            mode,
            owner: self.text(&["owner"]),
            group: self.text(&["group"]),
        })
    }

    pub fn extra(&mut self) -> Extra {
        Extra {
            backup: self.flag(&["backup"]).unwrap_or(false),
            validate: self.text(&["validate"]),
        }
    }

    /// Words that change nothing Molda does, or only say what is already so.
    pub fn skip(&mut self, names: &[&str]) {
        for name in names {
            self.args.shift_remove(*name);
        }
    }

    /// A setting Molda only does at its usual value.
    pub fn only(&mut self, name: &str, usual: &Value) -> Result<(), Bad> {
        match self.args.shift_remove(name) {
            Some(v) if v != *usual && !(usual.is_boolean() && json!(to_bool(&v)) == *usual) => {
                unsupported(format!(
                    "`{name}` set to that in `{}` is not done (yet)",
                    self.module
                ))
            }
            _ => Ok(()),
        }
    }

    pub fn done(self) -> Result<(), Bad> {
        match self.args.keys().next() {
            Some(name) => unsupported(format!("`{name}` in `{}` is not done (yet)", self.module)),
            None => Ok(()),
        }
    }

    pub fn left(self) -> Vars {
        self.args
    }
}
