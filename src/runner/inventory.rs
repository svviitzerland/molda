//! Reading an inventory without Ansible, both the INI kind and the YAML kind,
//! with `group_vars` and `host_vars` beside it.

use super::book::{named, yaml_files};
use super::jinja::{Bad, text, unsupported, wrong};
use super::yaml;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

type Vars = Map<String, Value>;

/// A host of the inventory, with everything known about it.
#[derive(Clone, Debug, Default)]
pub struct Host {
    pub name: String,
    /// Its groups, the widest first. `all` is left out.
    pub groups: Vec<String>,
    pub vars: Vars,
}

impl Host {
    pub fn say(&self, key: &str) -> Option<String> {
        self.vars.get(key).filter(|v| !v.is_null()).map(text)
    }

    /// Where to knock. `ansible_host` first, then the name itself.
    pub fn address(&self) -> String {
        self.say("ansible_host")
            .or_else(|| self.say("ansible_ssh_host"))
            .unwrap_or_else(|| self.name.clone())
    }
}

#[derive(Clone, Debug, Default)]
struct Group {
    hosts: Vec<String>,
    children: Vec<String>,
    vars: Vars,
}

/// Everything an inventory holds.
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub hosts: Vec<Host>,
    /// Which hosts each group has, `all` and `ungrouped` among them.
    pub groups: BTreeMap<String, Vec<String>>,
    pub warnings: Vec<String>,
}

impl Inventory {
    /// Go on as if these hosts had never been written down.
    pub fn without(&mut self, names: &[String]) {
        self.hosts.retain(|h| !names.contains(&h.name));
        for list in self.groups.values_mut() {
            list.retain(|h| !names.contains(h));
        }
    }
}

/// An inventory while it is still being put together.
#[derive(Default)]
struct Draft {
    groups: BTreeMap<String, Group>,
    /// In the order they were written, which is the order Ansible keeps.
    hosts: Vec<(String, Vars)>,
}

impl Draft {
    fn group(&mut self, name: &str) -> &mut Group {
        self.groups.entry(name.to_string()).or_default()
    }

    fn host(&mut self, name: &str) -> &mut Vars {
        let at = match self.hosts.iter().position(|(n, _)| n == name) {
            Some(at) => at,
            None => {
                self.hosts.push((name.to_string(), Vars::new()));
                self.hosts.len() - 1
            }
        };
        &mut self.hosts[at].1
    }

    fn join(&mut self, host: &str, group: &str) {
        self.host(host);
        let list = &mut self.group(group).hosts;
        if !list.iter().any(|h| h == host) {
            list.push(host.to_string());
        }
    }

    /// Every host under a group, its children's too.
    fn under(&self, group: &str, seen: &mut Vec<String>) -> Vec<String> {
        if seen.iter().any(|g| g == group) {
            return Vec::new();
        }
        seen.push(group.to_string());
        let Some(body) = self.groups.get(group) else {
            return Vec::new();
        };
        let mut out = body.hosts.clone();
        for child in &body.children {
            for host in self.under(child, seen) {
                if !out.contains(&host) {
                    out.push(host);
                }
            }
        }
        out
    }

    /// How far a group is from the top. The deepest says the last word.
    fn depth(&self, group: &str, left: usize) -> usize {
        if left == 0 {
            return 0;
        }
        self.groups
            .iter()
            .filter(|(name, body)| {
                name.as_str() != "all" && body.children.iter().any(|c| c == group)
            })
            .map(|(name, _)| self.depth(name, left - 1) + 1)
            .max()
            .unwrap_or(1)
    }

    fn done(mut self, folders: &[&Path]) -> Result<Inventory, Bad> {
        for name in ["all", "ungrouped"] {
            self.group(name);
        }
        let names: Vec<String> = self.groups.keys().cloned().collect();
        let mut members = BTreeMap::new();
        for name in &names {
            members.insert(name.clone(), self.under(name, &mut Vec::new()));
        }
        let everyone: Vec<String> = self.hosts.iter().map(|(n, _)| n.clone()).collect();
        let loose: Vec<String> = everyone
            .iter()
            .filter(|h| {
                !members
                    .iter()
                    .any(|(g, list)| g != "all" && g != "ungrouped" && list.contains(h))
            })
            .cloned()
            .collect();
        members.insert("all".into(), everyone);
        members.insert("ungrouped".into(), loose);

        // What a file in `group_vars` says beats what the inventory says about
        // the same group.
        let mut order: Vec<(usize, i64, String)> = names
            .iter()
            .filter(|n| n.as_str() != "all")
            .map(|n| {
                let first = self.groups[n]
                    .vars
                    .get("ansible_group_priority")
                    .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
                    .unwrap_or(1);
                (self.depth(n, 50), first, n.clone())
            })
            .collect();
        order.sort();
        order.insert(0, (0, 0, "all".into()));
        let mut said: BTreeMap<String, Vars> = BTreeMap::new();
        for (_, _, name) in &order {
            let mut vars = self.groups[name].vars.clone();
            for folder in folders {
                vars.extend(load_vars(folder, "group_vars", name)?);
            }
            said.insert(name.clone(), vars);
        }

        let mut out = Inventory {
            groups: members,
            ..Inventory::default()
        };
        for (name, own) in &self.hosts {
            let mut host = Host {
                name: name.clone(),
                ..Host::default()
            };
            for (_, _, group) in &order {
                if group != "all" && !out.groups[group].contains(name) {
                    continue;
                }
                host.vars.extend(said[group].clone());
                if group != "all" && group != "ungrouped" {
                    host.groups.push(group.clone());
                }
            }
            host.vars.extend(own.clone());
            for folder in folders {
                host.vars.extend(load_vars(folder, "host_vars", name)?);
            }
            out.hosts.push(host);
        }
        Ok(out)
    }
}

/// `web[01:03]` stands for three hosts.
fn spread(name: &str) -> Result<Vec<String>, Bad> {
    let (Some(open), Some(close)) = (name.find('['), name.find(']')) else {
        return Ok(vec![name.to_string()]);
    };
    let (head, inner, tail) = (&name[..open], &name[open + 1..close], &name[close + 1..]);
    let parts: Vec<&str> = inner.split(':').collect();
    let step: usize = parts.get(2).map_or(Ok(1), |s| s.parse()).unwrap_or(0);
    let bad = || wrong(format!("`{name}` is not a range Molda can read"));
    let (Some(from), Some(to), true) = (parts.first(), parts.get(1), step > 0) else {
        return bad();
    };
    let mut middle = Vec::new();
    if let (Ok(a), Ok(b)) = (from.parse::<u32>(), to.parse::<u32>()) {
        let wide = if from.starts_with('0') { from.len() } else { 0 };
        if b < a || b - a > 10_000 {
            return bad();
        }
        middle.extend((a..=b).step_by(step).map(|n| format!("{n:0wide$}")));
    } else if let ([a], [b]) = (from.as_bytes(), to.as_bytes()) {
        middle.extend((*a..=*b).step_by(step).map(|c| (c as char).to_string()));
    } else {
        return bad();
    }
    let mut out = Vec::new();
    for tail in spread(tail)? {
        out.extend(middle.iter().map(|m| format!("{head}{m}{tail}")));
    }
    Ok(out)
}

/// What a value in an INI inventory is, which Ansible reads as Python would.
fn literal(raw: &str) -> Value {
    let raw = raw.trim();
    for q in ['"', '\''] {
        if raw.len() >= 2 {
            if let Some(inner) = raw.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
                return Value::String(inner.to_string());
            }
        }
    }
    match raw {
        "True" => return Value::Bool(true),
        "False" => return Value::Bool(false),
        "None" => return Value::Null,
        _ => {}
    }
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    if !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
    {
        if let Ok(n) = raw.parse::<i64>() {
            return Value::Number(n.into());
        }
    }
    if digits.contains('.') && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        if let Some(n) = raw.parse().ok().and_then(serde_json::Number::from_f64) {
            return Value::Number(n);
        }
    }
    if raw.starts_with(['[', '{']) {
        // Lists and maps are written the same in Python and in YAML here.
        if let Ok(v @ (Value::Array(_) | Value::Object(_))) = yaml::one(raw) {
            return v;
        }
    }
    Value::String(raw.to_string())
}

/// Words of a line, with quotes kept together and a comment cut off.
fn words(line: &str) -> Result<Vec<String>, Bad> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for c in line.chars() {
        match c {
            '#' if quote.is_none() && word.is_empty() => break,
            '"' | '\'' if quote.is_none() => quote = Some(c),
            c if quote == Some(c) => quote = None,
            c if c.is_whitespace() && quote.is_none() => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if quote.is_some() {
        return wrong(format!("a quote is never closed in `{line}`"));
    }
    if !word.is_empty() {
        out.push(word);
    }
    Ok(out)
}

/// The INI kind, which is still the one most people have.
fn read_ini(body: &str, draft: &mut Draft) -> Result<(), Bad> {
    let mut group = String::from("ungrouped");
    let mut kind = String::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some((head, after)) = rest.split_once(']') else {
                return wrong(format!("`{line}` is not a line of an inventory"));
            };
            let after = after.trim();
            if after.is_empty() || after.starts_with('#') {
                let (name, what) = head.split_once(':').unwrap_or((head, ""));
                if !matches!(what, "" | "vars" | "children") {
                    return wrong(format!("`[{head}]` is not a part of an inventory"));
                }
                group = name.trim().to_string();
                kind = what.to_string();
                draft.group(&group);
                continue;
            }
        }
        match kind.as_str() {
            "vars" => {
                let Some((key, value)) = line.split_once('=') else {
                    return wrong(format!("`{line}` sets nothing"));
                };
                let value = literal(value.split(" #").next().unwrap_or(""));
                draft
                    .group(&group)
                    .vars
                    .insert(key.trim().to_string(), value);
            }
            "children" => {
                let child = words(line)?.into_iter().next().unwrap_or_default();
                draft.group(&child);
                draft.group(&group).children.push(child);
            }
            _ => {
                let mut words = words(line)?.into_iter();
                let first = words.next().unwrap_or_default();
                let mut vars = Vars::new();
                for word in words {
                    let Some((key, value)) = word.split_once('=') else {
                        return wrong(format!("`{word}` in `{line}` sets nothing"));
                    };
                    vars.insert(key.to_string(), literal(value));
                }
                for name in spread(&first)? {
                    let mut own = vars.clone();
                    let name = match name.rsplit_once(':') {
                        Some((host, port))
                            if !host.contains(':') && port.parse::<u16>().is_ok() =>
                        {
                            own.entry("ansible_port").or_insert(literal(port));
                            host.to_string()
                        }
                        _ => name,
                    };
                    draft.join(&name, &group);
                    draft.host(&name).extend(own);
                }
            }
        }
    }
    Ok(())
}

fn read_group(name: &str, body: &Value, draft: &mut Draft) -> Result<(), Bad> {
    draft.group(name);
    let body = match body {
        Value::Null => return Ok(()),
        Value::Object(map) => map,
        _ => return wrong(format!("the group {name} is not a map")),
    };
    for (key, value) in body {
        let inner = match value {
            Value::Object(map) => map.clone(),
            Value::Null => Map::new(),
            _ => return wrong(format!("`{key}` of the group {name} is not a map")),
        };
        match key.as_str() {
            "vars" => draft.group(name).vars.extend(inner),
            "hosts" => {
                for (host, vars) in inner {
                    for host in spread(&host)? {
                        draft.join(&host, name);
                        if let Value::Object(vars) = &vars {
                            draft.host(&host).extend(vars.clone());
                        }
                    }
                }
            }
            "children" => {
                for (child, body) in inner {
                    read_group(&child, &body, draft)?;
                    draft.group(name).children.push(child);
                }
            }
            other => return wrong(format!("`{other}` is not a part of the group {name}")),
        }
    }
    Ok(())
}

fn read_yaml(body: &str, draft: &mut Draft) -> Result<(), Bad> {
    match yaml::one(body)? {
        Value::Null => Ok(()),
        Value::Object(top) => top.iter().try_for_each(|(name, body)| {
            if top.contains_key("plugin") {
                return unsupported("an inventory that comes out of a plugin is not read (yet)");
            }
            read_group(name, body, draft)
        }),
        _ => wrong("this inventory is not a map"),
    }
}

fn read_file(path: &Path, draft: &mut Draft) -> Result<(), Bad> {
    let body = super::vault::read_text(path)
        .map_err(|e| Bad::Wrong(format!("{} could not be read. {e}", path.display())))?;
    if body.starts_with("#!") {
        return unsupported(format!(
            "{} is a program, and an inventory that is run is not read (yet)",
            path.display()
        ));
    }
    let end = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_yaml = matches!(end, "yml" | "yaml" | "json")
        // A file with no ending can be either kind.
        || (end.is_empty() && body.lines().any(|l| l.trim_end() == "all:" || l.trim() == "---"));
    if is_yaml {
        read_yaml(&body, draft)
    } else {
        read_ini(&body, draft)
    }
    .map_err(|e| named(path, e))
}

/// Read whatever is at this path, and the `group_vars` and `host_vars` beside
/// it and beside the playbook, the way Ansible would.
pub fn read(path: &Path, book: Option<&Path>) -> Result<Inventory, Bad> {
    let mut draft = Draft::default();
    let mut folders = Vec::new();
    if path.is_dir() {
        let mut files: Vec<_> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                !name.starts_with('.')
                    && ![".cfg", ".orig", ".bak", ".retry", ".pyc", "~"]
                        .iter()
                        .any(|e| name.ends_with(e))
            })
            .collect();
        files.sort();
        for file in &files {
            read_file(file, &mut draft)?;
        }
        folders.push(path);
    } else {
        read_file(path, &mut draft)?;
        folders.push(path.parent().unwrap_or(Path::new(".")));
    }
    if let Some(dir) = book.and_then(Path::parent) {
        if folders[0].canonicalize().ok() != dir.canonicalize().ok() {
            folders.push(dir);
        }
    }
    draft.done(&folders)
}

fn load_vars(beside: &Path, folder: &str, name: &str) -> Result<Vars, Bad> {
    let base = beside.join(folder);
    let mut files = Vec::new();
    let dir = base.join(name);
    if dir.is_dir() {
        files.extend(yaml_files(&dir));
    } else if dir.is_file() {
        files.push(dir);
    }
    for end in ["yml", "yaml", "json"] {
        let path = base.join(format!("{name}.{end}"));
        if path.is_file() {
            files.push(path);
        }
    }
    let mut out = Vars::new();
    for file in files {
        match super::vault::read_yaml(&file)? {
            Value::Null => {}
            Value::Object(map) => out.extend(map),
            _ => return wrong(format!("{} is not a map", file.display())),
        }
    }
    Ok(out)
}

fn fits(shape: &str, name: &str) -> bool {
    match shape.split_once('*') {
        None => shape == name,
        Some((head, rest)) => name.strip_prefix(head).is_some_and(|name| {
            (0..=name.len())
                .filter(|i| name.is_char_boundary(*i))
                .any(|i| fits(rest, &name[i..]))
        }),
    }
}

impl Inventory {
    pub fn host(&self, name: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.name == name)
    }

    /// The hosts a play asked for, in the order of the inventory.
    pub fn pick(&self, pattern: &str) -> Result<Vec<String>, Bad> {
        let mut out: Vec<String> = Vec::new();
        let parts: Vec<&str> = pattern
            .split(|c| c == ',' || (c == ':' && !pattern.contains("::")))
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        let one = |part: &str| -> Result<Vec<String>, Bad> {
            if part.starts_with('~') || part.contains(['[', '?']) {
                return unsupported(format!("the pattern `{part}` for hosts is not read (yet)"));
            }
            let mut out = Vec::new();
            for host in &self.hosts {
                let in_group = self
                    .groups
                    .iter()
                    .any(|(g, list)| fits(part, g) && list.contains(&host.name));
                if in_group || fits(part, &host.name) {
                    out.push(host.name.clone());
                }
            }
            if out.is_empty() && matches!(part, "localhost" | "127.0.0.1") {
                out.push("localhost".into());
            }
            Ok(out)
        };
        // Ansible adds first, then keeps what is in both, then takes away.
        for part in parts.iter().filter(|p| !p.starts_with(['!', '&'])) {
            for name in one(part)? {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        for part in parts.iter().filter_map(|p| p.strip_prefix('&')) {
            let keep = one(part)?;
            out.retain(|h| keep.contains(h));
        }
        for part in parts.iter().filter_map(|p| p.strip_prefix('!')) {
            let gone = one(part)?;
            out.retain(|h| !gone.contains(h));
        }
        let place = |n: &String| self.hosts.iter().position(|h| h.name == *n);
        out.sort_by_key(place);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ini(body: &str) -> Inventory {
        let mut draft = Draft::default();
        read_ini(body, &mut draft).expect("it reads");
        draft.done(&[]).expect("it adds up")
    }

    #[test]
    fn reads_the_ini_kind() {
        let inv = ini(
            "web-1 ansible_host=10.0.1.11 ansible_user=admin\n\n[web]\nweb-1\nweb-2 ansible_host=10.0.1.12 note=\"a b\" # second\n\n[app:children]\nweb\n\n[web:vars]\nport=8080\non=True\nsay=yes\n\n[app:vars]\nport=1\nname=app\n",
        );
        assert_eq!(inv.hosts.len(), 2);
        let one = inv.host("web-1").expect("web-1");
        assert_eq!(one.address(), "10.0.1.11");
        assert_eq!(one.groups, ["app", "web"]);
        assert_eq!(one.vars["port"], json!(8080), "the nearer group wins");
        assert_eq!(one.vars["name"], json!("app"));
        assert_eq!(one.vars["on"], json!(true));
        assert_eq!(
            one.vars["say"],
            json!("yes"),
            "Python does not call this true"
        );
        assert_eq!(inv.host("web-2").expect("web-2").vars["note"], json!("a b"));
    }

    #[test]
    fn a_range_is_many_hosts() {
        let inv = ini("[web]\nweb[08:10].x\n[db]\ndb-[a:b]:2222\n");
        let names: Vec<_> = inv.hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["web08.x", "web09.x", "web10.x", "db-a", "db-b"]);
        assert_eq!(inv.hosts[3].vars["ansible_port"], json!(2222));
    }

    #[test]
    fn reads_the_yaml_kind() {
        let mut draft = Draft::default();
        read_yaml(
            "all:\n  vars: {a: 1}\n  children:\n    web:\n      vars: {a: 2}\n      hosts:\n        web-1: {ansible_host: 10.0.1.11}\n        web-2:\n",
            &mut draft,
        )
        .expect("it reads");
        let inv = draft.done(&[]).expect("it adds up");
        assert_eq!(inv.host("web-1").expect("web-1").address(), "10.0.1.11");
        assert_eq!(inv.host("web-2").expect("web-2").address(), "web-2");
        assert_eq!(inv.host("web-2").expect("web-2").vars["a"], json!(2));
    }

    #[test]
    fn knows_which_hosts_a_play_asked_for() {
        let inv = ini("[web]\nweb-1\nweb-2\n[db]\ndb-1\nweb-2\n");
        let pick = |p: &str| inv.pick(p).expect(p);
        assert_eq!(pick("all"), ["web-1", "web-2", "db-1"]);
        assert_eq!(pick("web,db"), ["web-1", "web-2", "db-1"]);
        assert_eq!(pick("web:&db"), ["web-2"]);
        assert_eq!(pick("web:!db"), ["web-1"]);
        assert_eq!(pick("*-1"), ["web-1", "db-1"]);
        assert!(pick("nope").is_empty());
        assert!(inv.pick("~web.*").is_err());
    }
}
