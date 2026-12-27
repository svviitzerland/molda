//! Reading a playbook that was written for Ansible.
//!
//! Every word is either understood or refused. A word Molda does not know is
//! never skipped, because a playbook that is half read does the wrong thing to
//! a real server. What is refused is kept on the task as its trouble, so a task
//! that never runs on these hosts does not stand in the way.

use super::jinja::{Bad, text, unsupported, wrong};
use super::{vault, yaml};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Vars = Map<String, Value>;

/// A role, once it has been found.
#[derive(Debug, Default)]
pub struct Role {
    pub name: String,
    pub home: PathBuf,
    pub defaults: Vars,
    pub vars: Vars,
    /// The roles this one depends on, whose values it can see.
    pub parents: Vec<Arc<Role>>,
}

/// Where a task was written, which is where its files are looked for.
#[derive(Clone, Debug, Default)]
pub struct Place {
    /// The folder of the playbook.
    pub book: PathBuf,
    /// The folder of the file the task stands in.
    pub dir: PathBuf,
    pub role: Option<Arc<Role>>,
}

impl Place {
    /// Find a file the way Ansible does. The role first, then beside the tasks,
    /// then beside the playbook.
    pub fn file(&self, folder: &str, name: &str) -> Option<PathBuf> {
        let asked = Path::new(name);
        if asked.is_absolute() {
            return asked.exists().then(|| asked.to_path_buf());
        }
        let mut spots = Vec::new();
        if let Some(role) = &self.role {
            spots.push(role.home.join(folder).join(name));
            spots.push(role.home.join(name));
        }
        for dir in [&self.dir, &self.book] {
            spots.push(dir.join(folder).join(name));
            spots.push(dir.join(name));
        }
        spots.into_iter().find(|p| p.exists())
    }
}

/// How a task repeats.
#[derive(Clone, Debug)]
pub struct Loop {
    /// `loop`, or the part after `with_`.
    pub kind: String,
    pub over: Value,
    pub item: String,
    pub index: Option<String>,
    pub label: Option<Value>,
    pub pause: Option<Value>,
}

/// Everything a task may take over from its play, role or block.
#[derive(Clone, Debug, Default)]
pub struct Ways {
    pub when: Vec<Value>,
    pub vars: Vec<Arc<Vars>>,
    /// What was said beside a role in `roles:`, which beats nearly everything.
    pub params: Vec<Arc<Vars>>,
    /// Values that are final, like the item an include was repeated for.
    pub fixed: Vec<Arc<Vars>>,
    pub tags: Vec<String>,
    pub root: Option<Value>,
    pub user: Option<Value>,
    pub quiet: Option<Value>,
    pub ignore_errors: Option<Value>,
    pub ignore_unreachable: Option<Value>,
    pub check_mode: Option<Value>,
    pub delegate: Option<Value>,
    pub once: Option<Value>,
    pub environment: Vec<Value>,
    pub any_errors_fatal: bool,
    /// Something in here Molda does not do.
    pub trouble: Option<String>,
}

/// What a task is.
#[derive(Clone, Debug)]
pub enum Does {
    Module {
        name: String,
        args: Vars,
        /// The bare text of `command: ls -l`.
        free: Option<String>,
    },
    Block {
        tasks: Vec<Task>,
        rescue: Vec<Task>,
        always: Vec<Task>,
    },
    /// `include_tasks`, whose file is only known once the values are.
    Tasks { file: Value },
    /// `include_role`.
    Role { args: Vars },
}

#[derive(Clone, Debug)]
pub struct Task {
    /// The same on every read of the same files, so an agreement can name it.
    pub id: String,
    pub name: Option<String>,
    pub does: Does,
    pub ways: Ways,
    /// What it took over, which is all an include hands on.
    pub from: Ways,
    pub repeat: Option<Loop>,
    pub register: Option<String>,
    pub notify: Vec<Value>,
    pub listen: Vec<String>,
    pub changed_when: Option<Value>,
    pub failed_when: Option<Value>,
    pub until: Option<Value>,
    pub retries: Option<Value>,
    pub delay: Option<Value>,
    pub place: Place,
}

impl Task {
    /// What a person reads when the task has no name.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| match &self.does {
            Does::Module { name, .. } => name.clone(),
            Does::Block { .. } => "a block".into(),
            Does::Tasks { .. } => "include_tasks".into(),
            Does::Role { .. } => "include_role".into(),
        })
    }
}

/// One play.
#[derive(Clone, Debug)]
pub struct Play {
    pub name: String,
    pub hosts: Value,
    pub gather: bool,
    pub vars: Vars,
    pub vars_files: Vec<Value>,
    pub serial: Vec<Value>,
    pub roles: Vec<Arc<Role>>,
    /// `pre_tasks`, then the roles and `tasks`, then `post_tasks`. Handlers run
    /// at the end of each.
    pub parts: [Vec<Task>; 3],
    pub handlers: Vec<Task>,
    pub place: Place,
    /// What every task of the play takes over.
    pub ways: Ways,
    /// The connection settings of the play, which hosts may override.
    pub user: Option<Value>,
    pub connection: Option<Value>,
}

/// The settings of `ansible.cfg` that change what a playbook does.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub inventory: Vec<PathBuf>,
    pub roles: Vec<PathBuf>,
    pub user: Option<String>,
    pub key: Option<String>,
    pub root: bool,
    pub root_user: Option<String>,
}

impl Settings {
    /// Read `ansible.cfg`, if the folder has one.
    pub fn read(dir: &Path) -> Result<Settings, Bad> {
        let mut out = Settings::default();
        if let Some(file) = std::env::var_os("ANSIBLE_VAULT_PASSWORD_FILE") {
            vault::key_file(&dir.join(file))?;
        }
        if let Ok(list) = std::env::var("ANSIBLE_VAULT_IDENTITY_LIST") {
            vault::key_list(&list, |p| home(dir, p))?;
        }
        let Ok(body) = std::fs::read_to_string(dir.join("ansible.cfg")) else {
            return Ok(out);
        };
        let paths = |value: &str, by: char| -> Vec<PathBuf> {
            value
                .split(by)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| home(dir, p))
                .collect()
        };
        let mut section = String::new();
        for line in body.lines() {
            let line = line.split(" ;").next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_string();
                continue;
            }
            let Some((key, value)) = line.split_once(['=', ':']) else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let yes = matches!(
                value.to_ascii_lowercase().as_str(),
                "true" | "yes" | "1" | "on"
            );
            match (section.as_str(), key) {
                ("defaults", "inventory" | "hostfile") => out.inventory = paths(value, ','),
                ("defaults", "roles_path") => out.roles = paths(value, ':'),
                ("defaults", "remote_user") => out.user = Some(value.into()),
                ("defaults", "private_key_file") => {
                    out.key = Some(home(dir, value).display().to_string());
                }
                ("privilege_escalation", "become") => out.root = yes,
                ("privilege_escalation", "become_user") => out.root_user = Some(value.into()),
                ("privilege_escalation", "become_method") if value == "sudo" => {}
                ("privilege_escalation", "become_ask_pass") if !yes || vault::sudo().is_some() => {}
                ("defaults", "ask_pass") if !yes || vault::ssh().is_some() => {}
                ("defaults", "ask_vault_pass") if !yes => {}
                ("privilege_escalation", "become_ask_pass") => {
                    return wrong(
                        "ansible.cfg wants the password for sudo to be typed. Use `--ask-become-pass`",
                    );
                }
                ("defaults", "ask_pass") => {
                    return wrong(
                        "ansible.cfg wants the password for ssh to be typed. Use `--ask-pass`",
                    );
                }
                ("defaults", "vault_password_file") => vault::key_file(&home(dir, value))?,
                ("defaults", "vault_identity_list") => vault::key_list(value, |p| home(dir, p))?,
                // How it looks and how fast it goes, not what it does.
                (
                    "defaults",
                    "host_key_checking"
                    | "retry_files_enabled"
                    | "stdout_callback"
                    | "nocows"
                    | "forks"
                    | "interpreter_python"
                    | "timeout"
                    | "gathering"
                    | "fact_caching"
                    | "fact_caching_connection"
                    | "fact_caching_timeout"
                    | "callbacks_enabled"
                    | "callback_whitelist"
                    | "deprecation_warnings"
                    | "command_warnings"
                    | "collections_path"
                    | "collections_paths"
                    | "result_format"
                    | "display_skipped_hosts"
                    | "log_path"
                    | "bin_ansible_callbacks"
                    | "localhost_warning"
                    | "remote_tmp"
                    | "local_tmp"
                    | "pipelining"
                    | "force_color"
                    | "ansible_managed_mode"
                    | "callback_result_format",
                ) => {}
                (
                    "ssh_connection",
                    "pipelining" | "control_path" | "retries" | "control_path_dir",
                ) => {}
                ("inventory" | "diff" | "colors" | "galaxy" | "persistent_connection", _) => {}
                (section, key) => {
                    return unsupported(format!(
                        "`{key}` under `{section}` in ansible.cfg is not read (yet)"
                    ));
                }
            }
        }
        Ok(out)
    }
}

fn home(dir: &Path, path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map_or_else(PathBuf::new, PathBuf::from)
            .join(rest),
        None => dir.join(path),
    }
}

/// Every `with_` Molda does.
const LOOPS: [&str; 11] = [
    "items",
    "flattened",
    "list",
    "dict",
    "indexed_items",
    "fileglob",
    "first_found",
    "subelements",
    "nested",
    "cartesian",
    "together",
];

/// Every module Molda has, under the names people write.
const MODULES: [&str; 57] = [
    "add_host",
    "apk",
    "apt",
    "apt_repository",
    "assert",
    "authorized_key",
    "blockinfile",
    "command",
    "copy",
    "cron",
    "debug",
    "deb822_repository",
    "dnf",
    "fail",
    "file",
    "find",
    "get_url",
    "getent",
    "git",
    "group",
    "group_by",
    "hostname",
    "include_vars",
    "ini_file",
    "lineinfile",
    "meta",
    "mount",
    "mysql_db",
    "mysql_replication",
    "mysql_user",
    "mysql_variables",
    "package",
    "package_facts",
    "pacman",
    "pam_limits",
    "pause",
    "ping",
    "raw",
    "reboot",
    "replace",
    "rpm_key",
    "selinux",
    "service",
    "set_fact",
    "setup",
    "shell",
    "slurp",
    "stat",
    "sysctl",
    "systemd",
    "tempfile",
    "template",
    "timezone",
    "unarchive",
    "user",
    "wait_for",
    "wait_for_connection",
];

/// Names that are listed so the message can be exact, and are not done.
const NOT_YET: [&str; 2] = ["add_host", "group_by"];

/// Which module a name means, or none when it is not one of Molda's.
pub fn module(name: &str) -> Option<&'static str> {
    let (from, bare) = name.rsplit_once('.').unwrap_or(("", name));
    let bare = match bare {
        "systemd_service" => "systemd",
        "yum" | "dnf5" => "dnf",
        other => other,
    };
    let ours = MODULES
        .iter()
        .find(|m| **m == bare && !NOT_YET.contains(m))?;
    let right = match from {
        "" | "ansible.builtin" | "ansible.legacy" => true,
        "ansible.posix" => matches!(bare, "sysctl" | "authorized_key" | "mount" | "selinux"),
        "community.mysql" | "ansible.mysql" => bare.starts_with("mysql_"),
        "community.general" => matches!(
            bare,
            "apk" | "ini_file" | "pacman" | "pam_limits" | "timezone"
        ),
        _ => false,
    };
    right.then_some(*ours)
}

fn list(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(list) => list.clone(),
        Value::Null => Vec::new(),
        one => vec![one.clone()],
    }
}

fn words(value: &Value) -> Vec<String> {
    list(value)
        .iter()
        .flat_map(|v| {
            text(v)
                .split(',')
                .map(|w| w.trim().to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn vars_of(value: &Value) -> Result<Vars, Bad> {
    match value {
        Value::Object(map) => Ok(map.clone()),
        Value::Null => Ok(Vars::new()),
        Value::Array(all) => {
            let mut out = Vars::new();
            for one in all {
                out.extend(vars_of(one)?);
            }
            Ok(out)
        }
        _ => wrong("`vars` is not a map"),
    }
}

/// `name=nginr state=present` becomes a map, and what is left stays text.
pub fn short_form(line: &str) -> Result<(Vars, String), Bad> {
    let mut args = Vars::new();
    let mut rest = Vec::new();
    for word in split_words(line)? {
        match word.split_once('=') {
            Some((key, value))
                if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                let value = value.trim();
                let bare = ['"', '\'']
                    .iter()
                    .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q))
                    .unwrap_or(value);
                args.insert(key.to_string(), Value::String(bare.to_string()));
            }
            _ => rest.push(word),
        }
    }
    Ok((args, rest.join(" ")))
}

/// Words split on spaces, but never inside quotes or braces.
fn split_words(line: &str) -> Result<Vec<String>, Bad> {
    let mut out = Vec::new();
    let mut word = String::new();
    let (mut quote, mut deep) = (None, 0usize);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if matches!(chars.peek(), Some('{' | '%')) => deep += 1,
            '}' if deep > 0 && chars.peek() == Some(&'}') => deep -= 1,
            '%' if deep > 0 && chars.peek() == Some(&'}') => deep -= 1,
            '"' | '\'' if deep == 0 && quote.is_none() => quote = Some(c),
            c if quote == Some(c) => quote = None,
            _ => {}
        }
        if c.is_whitespace() && quote.is_none() && deep == 0 {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
        } else {
            word.push(c);
        }
    }
    if quote.is_some() || deep > 0 {
        return wrong(format!("a quote or a brace is never closed in `{line}`"));
    }
    if !word.is_empty() {
        out.push(word);
    }
    Ok(out)
}

/// Reads the files of one playbook.
pub struct Reader<'a> {
    pub settings: &'a Settings,
}

impl Reader<'_> {
    fn load(path: &Path) -> Result<Value, Bad> {
        let body = super::vault::read_text(path)
            .map_err(|e| Bad::Wrong(format!("{} could not be read. {e}", path.display())))?;
        yaml::one(&body).map_err(|e| named(path, e))
    }

    pub fn playbook(&self, path: &Path) -> Result<Vec<Play>, Bad> {
        let book = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        for folder in [
            "library",
            "filter_plugins",
            "lookup_plugins",
            "action_plugins",
            "module_utils",
            "test_plugins",
            "vars_plugins",
            "strategy_plugins",
        ] {
            if book.join(folder).is_dir() {
                return unsupported(format!(
                    "the folder `{folder}` holds Python made for Ansible, which Molda does not run"
                ));
            }
        }
        let Value::Array(entries) = Self::load(path)? else {
            return wrong(format!("{} holds no plays", path.display()));
        };
        let mut plays = Vec::new();
        for (n, entry) in entries.iter().enumerate() {
            let Value::Object(entry) = entry else {
                return wrong(format!(
                    "{} holds something that is not a play",
                    path.display()
                ));
            };
            if let Some(file) = entry
                .get("import_playbook")
                .or_else(|| entry.get("ansible.builtin.import_playbook"))
            {
                if entry
                    .keys()
                    .any(|k| k != "name" && !k.ends_with("import_playbook"))
                {
                    return unsupported(
                        "`import_playbook` with anything beside it is not done (yet)",
                    );
                }
                plays.extend(self.playbook(&book.join(text(file)))?);
                continue;
            }
            plays.push(self.play(
                entry,
                &book,
                &format!(
                    "{}:{n}",
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
                ),
            )?);
        }
        if plays.is_empty() {
            return wrong(format!("{} holds no plays", path.display()));
        }
        Ok(plays)
    }

    fn play(&self, map: &Vars, book: &Path, id: &str) -> Result<Play, Bad> {
        let place = Place {
            book: book.to_path_buf(),
            dir: book.to_path_buf(),
            role: None,
        };
        let mut play = Play {
            name: map.get("name").map(text).unwrap_or_default(),
            hosts: map
                .get("hosts")
                .cloned()
                .map_or_else(|| wrong("a play names no `hosts`"), Ok)?,
            gather: true,
            vars: Vars::new(),
            vars_files: Vec::new(),
            serial: Vec::new(),
            roles: Vec::new(),
            parts: Default::default(),
            handlers: Vec::new(),
            place: place.clone(),
            ways: Ways::default(),
            user: None,
            connection: None,
        };
        let mut ways = Ways {
            root: self.settings.root.then_some(Value::Bool(true)),
            user: self.settings.root_user.clone().map(Value::String),
            ..Ways::default()
        };
        for (key, value) in map {
            match key.as_str() {
                "name" | "hosts" | "roles" | "tasks" | "pre_tasks" | "post_tasks" | "handlers" => {}
                "vars" => play.vars = vars_of(value)?,
                "vars_files" => play.vars_files = list(value),
                "gather_facts" => match value {
                    Value::Bool(b) => play.gather = *b,
                    Value::String(s) if s.eq_ignore_ascii_case("smart") => {}
                    _ => {
                        return unsupported("`gather_facts` made out of a value is not done (yet)");
                    }
                },
                // A smaller set of facts is still a set Molda knows.
                "gather_subset" | "gather_timeout" | "collections" => {}
                "serial" => play.serial = list(value),
                "remote_user" | "user" => play.user = Some(value.clone()),
                "connection" => play.connection = Some(value.clone()),
                "strategy" if matches!(value.as_str(), Some("linear" | "free")) => {}
                "any_errors_fatal" => ways.any_errors_fatal = truth(value)?,
                "max_fail_percentage"
                | "port"
                | "force_handlers"
                | "module_defaults"
                | "vars_prompt"
                | "strategy"
                | "order"
                | "fact_path"
                | "throttle"
                | "timeout"
                | "debugger" => {
                    return unsupported(format!("`{key}` on a play is not done (yet)"));
                }
                _ => {
                    if !take_way(&mut ways, key, value)? {
                        return unsupported(format!("`{key}` on a play is not known to Molda"));
                    }
                }
            }
        }

        let tasks = |key: &str, ways: &Ways| match map.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(list)) => self.tasks(list, &place, ways, &format!("{id}/{key}"), 0),
            Some(_) => wrong(format!("`{key}` is not a list")),
        };
        play.parts[0] = tasks("pre_tasks", &ways)?;
        for (n, entry) in map
            .get("roles")
            .map(list)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            self.play_role(&mut play, entry, &place, &ways, &format!("{id}/roles:{n}"))?;
        }
        play.parts[1].extend(tasks("tasks", &ways)?);
        play.parts[2] = tasks("post_tasks", &ways)?;
        // The handlers of the roles come after those of the play itself, so a
        // name said twice means the last one, as it does in Ansible.
        let mut handlers = std::mem::take(&mut play.handlers);
        handlers.extend(tasks("handlers", &ways)?);
        play.handlers = handlers;
        // The values of a role count for the whole play, also when the role
        // came in through `import_role`.
        let mut found = Vec::new();
        play.parts.iter().for_each(|p| roles_in(p, &mut found));
        for role in found {
            if !play.roles.iter().any(|r| r.home == role.home) {
                play.roles.push(role);
            }
        }
        play.ways = ways;
        Ok(play)
    }

    /// A role of the `roles:` list, with everything that was said beside it.
    fn play_role(
        &self,
        play: &mut Play,
        entry: &Value,
        place: &Place,
        ways: &Ways,
        id: &str,
    ) -> Result<(), Bad> {
        let (name, mut ways, mut params) = (role_name(entry)?, ways.clone(), Vars::new());
        if let Value::Object(map) = entry {
            for (key, value) in map {
                match key.as_str() {
                    "role" | "name" => {}
                    // `delegate_to` and the like are read as such, and any other
                    // word is a value for the role.
                    _ => {
                        if !take_way(&mut ways, key, value)? {
                            params.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
        }
        if !params.is_empty() {
            ways.params.push(Arc::new(params));
        }
        let role = self.role(&name, place, 0)?;
        self.with_parents(play, &role, place, &ways, id, &mut Vec::new())
    }

    fn with_parents(
        &self,
        play: &mut Play,
        role: &Arc<Role>,
        place: &Place,
        ways: &Ways,
        id: &str,
        seen: &mut Vec<PathBuf>,
    ) -> Result<(), Bad> {
        if seen.contains(&role.home) {
            return Ok(());
        }
        seen.push(role.home.clone());
        for (n, parent) in role.parents.iter().enumerate() {
            self.with_parents(play, parent, place, ways, &format!("{id}/needs:{n}"), seen)?;
        }
        // Ansible runs a role once in a play unless its values differ.
        let bare = ways.vars.is_empty() && ways.params.is_empty();
        if bare && play.roles.iter().any(|r| r.home == role.home) {
            return Ok(());
        }
        play.parts[1].extend(self.role_tasks(role, "main", place, ways, id, 0)?);
        play.handlers
            .extend(self.role_handlers(role, place, ways, id)?);
        play.roles.push(Arc::clone(role));
        Ok(())
    }

    /// Find a role and read what it brings with it.
    pub fn role(&self, name: &str, place: &Place, deep: usize) -> Result<Arc<Role>, Bad> {
        if deep > 20 {
            return wrong(format!("the role {name} depends on itself"));
        }
        let mut spots = vec![place.book.join("roles").join(name)];
        spots.extend(self.settings.roles.iter().map(|p| p.join(name)));
        if self.settings.roles.is_empty() {
            for global in [
                "~/.ansible/roles",
                "/usr/share/ansible/roles",
                "/etc/ansible/roles",
            ] {
                spots.push(home(Path::new("/"), global).join(name));
            }
        }
        if let Some(role) = &place.role {
            spots.push(role.home.join("..").join(name));
        }
        spots.push(place.book.join(name));
        let Some(path) = spots.into_iter().find(|p| p.is_dir()) else {
            return wrong(format!("the role {name} is not in this folder"));
        };
        let path = path.canonicalize().unwrap_or(path);
        for folder in [
            "library",
            "filter_plugins",
            "lookup_plugins",
            "action_plugins",
            "module_utils",
            "test_plugins",
        ] {
            if path.join(folder).is_dir() {
                return unsupported(format!(
                    "the role {name} brings Python made for Ansible in `{folder}`, which Molda does not run"
                ));
            }
        }
        let mut role = Role {
            name: name.rsplit('/').next().unwrap_or(name).to_string(),
            home: path.clone(),
            ..Role::default()
        };
        role.defaults = self.role_vars(&path, "defaults", "main")?;
        role.vars = self.role_vars(&path, "vars", "main")?;
        if let Some(meta) = main_file(&path.join("meta"), "main") {
            if let Some(needs) = Self::load(&meta)?.get("dependencies") {
                for need in list(needs) {
                    if need.as_object().is_some_and(|m| {
                        m.keys()
                            .any(|k| !matches!(k.as_str(), "role" | "name" | "src" | "version"))
                    }) {
                        return unsupported(format!(
                            "a dependency of the role {name} with values of its own is not done (yet)"
                        ));
                    }
                    role.parents
                        .push(self.role(&role_name(&need)?, place, deep + 1)?);
                }
            }
        }
        Ok(Arc::new(role))
    }

    /// `defaults/main.yml`, or every file of a folder `defaults/main/`.
    pub fn role_vars(&self, path: &Path, folder: &str, name: &str) -> Result<Vars, Bad> {
        let dir = path.join(folder);
        if let Some(file) = main_file(&dir, name) {
            return vars_of(&Self::load(&file)?).map_err(|e| named(&file, e));
        }
        let mut out = Vars::new();
        for file in yaml_files(&dir.join(name)) {
            out.extend(vars_of(&Self::load(&file)?).map_err(|e| named(&file, e))?);
        }
        Ok(out)
    }

    pub fn role_tasks(
        &self,
        role: &Arc<Role>,
        from: &str,
        place: &Place,
        ways: &Ways,
        id: &str,
        deep: usize,
    ) -> Result<Vec<Task>, Bad> {
        self.role_file(role, "tasks", from, place, ways, id, deep)
    }

    pub fn role_handlers(
        &self,
        role: &Arc<Role>,
        place: &Place,
        ways: &Ways,
        id: &str,
    ) -> Result<Vec<Task>, Bad> {
        self.role_file(role, "handlers", "main", place, ways, id, 0)
    }

    #[allow(clippy::too_many_arguments)]
    fn role_file(
        &self,
        role: &Arc<Role>,
        folder: &str,
        from: &str,
        place: &Place,
        ways: &Ways,
        id: &str,
        deep: usize,
    ) -> Result<Vec<Task>, Bad> {
        let dir = role.home.join(folder);
        let bare = from.trim_end_matches(".yml").trim_end_matches(".yaml");
        let Some(file) = main_file(&dir, bare) else {
            return if from == "main" {
                Ok(Vec::new())
            } else {
                wrong(format!("the role {} has no {folder}/{from}", role.name))
            };
        };
        let place = Place {
            book: place.book.clone(),
            dir: file.parent().unwrap_or(&dir).to_path_buf(),
            role: Some(Arc::clone(role)),
        };
        self.file(
            &file,
            &place,
            ways,
            &format!("{id}/{}/{folder}/{bare}", role.name),
            deep,
        )
    }

    /// A file of tasks.
    pub fn file(
        &self,
        path: &Path,
        place: &Place,
        ways: &Ways,
        id: &str,
        deep: usize,
    ) -> Result<Vec<Task>, Bad> {
        match Self::load(path)? {
            Value::Null => Ok(Vec::new()),
            Value::Array(list) => self
                .tasks(&list, place, ways, id, deep + 1)
                .map_err(|e| named(path, e)),
            _ => wrong(format!("{} is not a list of tasks", path.display())),
        }
    }

    fn tasks(
        &self,
        list: &[Value],
        place: &Place,
        ways: &Ways,
        id: &str,
        deep: usize,
    ) -> Result<Vec<Task>, Bad> {
        if deep > 30 {
            return wrong("the files of this playbook include each other");
        }
        let mut out = Vec::new();
        for (n, entry) in list.iter().enumerate() {
            let Value::Object(map) = entry else {
                return wrong("something in a list of tasks is not a task");
            };
            let id = format!("{id}:{n}");
            match self.task(map, place, ways, &id, deep, &mut out) {
                Ok(()) => {}
                // It is kept, with the reason, in case it never has to run.
                Err(Bad::Unsupported(why)) => {
                    let mut own = ways.clone();
                    for key in ["when", "tags"] {
                        if let Some(value) = map.get(key) {
                            take_way(&mut own, key, value)?;
                        }
                    }
                    own.trouble = Some(why);
                    let mut task = blank(&id, place, own);
                    task.name = map.get("name").map(text);
                    task.register = map.get("register").map(text);
                    task.listen = map.get("listen").map(words).unwrap_or_default();
                    out.push(task);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    fn task(
        &self,
        map: &Vars,
        place: &Place,
        ways: &Ways,
        id: &str,
        deep: usize,
        out: &mut Vec<Task>,
    ) -> Result<(), Bad> {
        let mut task = blank(id, place, ways.clone());
        let (mut what, mut args, mut control) = (None, Vars::new(), None);
        // What an include says about itself stays with it, so it is kept apart.
        let mut own_vars = None;
        for (key, value) in map {
            match key.as_str() {
                "name" => task.name = Some(text(value)),
                "register" => task.register = Some(text(value)),
                "notify" => task.notify = list(value),
                "listen" => task.listen = words(value),
                "changed_when" => task.changed_when = Some(value.clone()),
                "failed_when" => task.failed_when = Some(value.clone()),
                "until" => task.until = Some(value.clone()),
                "retries" => task.retries = Some(value.clone()),
                "delay" => task.delay = Some(value.clone()),
                "args" => args = vars_of(value)?,
                "vars" => own_vars = Some(Arc::new(vars_of(value)?)),
                "loop_control" => control = Some(vars_of(value)?),
                "loop" => task.repeat = Some(repeat("loop", value)),
                "block" | "rescue" | "always" => what = Some(("block", value)),
                // How many at once, which changes the pace and not the end.
                "throttle" => {}
                "action"
                | "local_action"
                | "async"
                | "poll"
                | "module_defaults"
                | "timeout"
                | "debugger"
                | "delegate_facts"
                | "diff"
                | "port"
                | "connection"
                | "remote_user"
                | "max_fail_percentage" => {
                    return unsupported(format!("`{key}` on a task is not done (yet)"));
                }
                key if key.starts_with("with_") => {
                    if !LOOPS.contains(&key[5..].rsplit('.').next().unwrap_or("")) {
                        return unsupported(format!("`{key}` is not done (yet)"));
                    }
                    task.repeat = Some(repeat(&key[5..], value));
                }
                key => {
                    if take_way(&mut task.ways, key, value)? {
                        continue;
                    }
                    if let Some((other, _)) = what {
                        return unsupported(format!(
                            "Molda does not know what `{key}` beside `{other}` is"
                        ));
                    }
                    what = Some((key, value));
                }
            }
        }
        if let Some(control) = control {
            let Some(repeat) = &mut task.repeat else {
                return wrong("`loop_control` without a loop");
            };
            for (key, value) in &control {
                match key.as_str() {
                    "loop_var" => repeat.item = text(value),
                    "index_var" => repeat.index = Some(text(value)),
                    "label" => repeat.label = Some(value.clone()),
                    "pause" => repeat.pause = Some(value.clone()),
                    _ => {
                        return unsupported(format!("`{key}` in `loop_control` is not done (yet)"));
                    }
                }
            }
        }
        let Some((name, value)) = what else {
            return wrong(format!("the task `{}` does nothing", task.label()));
        };
        let bare = name
            .strip_prefix("ansible.builtin.")
            .or_else(|| name.strip_prefix("ansible.legacy."))
            .unwrap_or(name);

        // Everything below may pull in other tasks, and those see its values.
        if let Some(vars) = own_vars {
            task.ways.vars.push(vars);
        }
        if name == "block" {
            if task.repeat.is_some() || task.register.is_some() {
                return wrong("a block can not repeat or be registered");
            }
            let ways = std::mem::take(&mut task.ways);
            let part = |key: &str| match map.get(key) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Array(list)) => {
                    self.tasks(list, place, &ways, &format!("{id}/{key}"), deep + 1)
                }
                Some(_) => wrong(format!("`{key}` is not a list")),
            };
            task.does = Does::Block {
                tasks: part("block")?,
                rescue: part("rescue")?,
                always: part("always")?,
            };
            if !task.notify.is_empty() {
                return unsupported("`notify` on a block is not done (yet)");
            }
            out.push(task);
            return Ok(());
        }

        let args = |free_ok: bool| -> Result<(Vars, Option<String>), Bad> {
            let mut all = args.clone();
            let mut free = None;
            match value {
                Value::Object(map) => all.extend(map.clone()),
                Value::Null => {}
                Value::String(line) if free_ok => {
                    let (known, rest) = command_line(line)?;
                    all.extend(known);
                    free = Some(rest);
                }
                Value::String(line) => {
                    let (known, rest) = short_form(line)?;
                    if !rest.is_empty() {
                        return unsupported(format!(
                            "`{name}: {line}` is not a shape Molda reads (yet)"
                        ));
                    }
                    all.extend(known);
                }
                _ => return wrong(format!("`{name}` was given something odd")),
            }
            Ok((all, free))
        };

        match bare {
            "import_tasks" | "include_tasks" | "include" => {
                let file = match value {
                    Value::String(line) => Value::String(line.clone()),
                    Value::Object(map) => {
                        if map.keys().any(|k| k != "file") {
                            return unsupported(format!(
                                "`{bare}` with more than a file is not done (yet)"
                            ));
                        }
                        map.get("file").cloned().unwrap_or(Value::Null)
                    }
                    _ => return wrong(format!("`{bare}` names no file")),
                };
                if bare == "import_tasks" {
                    if task.repeat.is_some() {
                        return wrong("`import_tasks` can not repeat");
                    }
                    let file = text(&file);
                    if super::jinja::has_template(&file) {
                        return unsupported(
                            "`import_tasks` with a value in its name is not done (yet)",
                        );
                    }
                    let path = self.tasks_file(place, &file)?;
                    let inner = Place {
                        dir: path.parent().unwrap_or(&place.dir).to_path_buf(),
                        ..place.clone()
                    };
                    out.extend(self.file(
                        &path,
                        &inner,
                        &task.ways,
                        &format!("{id}/{file}"),
                        deep,
                    )?);
                    return Ok(());
                }
                task.does = Does::Tasks { file };
            }
            "import_role" => {
                let (args, _) = args(false)?;
                let (name, from) = role_args(&args)?;
                if super::jinja::has_template(&name) || super::jinja::has_template(&from) {
                    return unsupported("`import_role` with a value in its name is not done (yet)");
                }
                let role = self.role(&name, place, deep)?;
                if !role.parents.is_empty() {
                    return unsupported(
                        "a role with dependencies inside `import_role` is not done (yet)",
                    );
                }
                task.does = Does::Block {
                    tasks: self.role_tasks(&role, &from, place, &task.ways, id, deep + 1)?,
                    rescue: Vec::new(),
                    always: Vec::new(),
                };
            }
            "include_role" => {
                task.does = Does::Role {
                    args: args(false)?.0,
                }
            }
            _ => {
                let Some(ours) = module(name) else {
                    return unsupported(format!("the module `{name}` is not one of Molda's (yet)"));
                };
                let (args, free) = match (ours, value) {
                    ("include_vars", Value::String(file)) if !file.contains('=') => (
                        Vars::from_iter([("file".to_string(), Value::String(file.clone()))]),
                        None,
                    ),
                    _ => args(matches!(ours, "command" | "shell" | "raw" | "meta"))?,
                };
                task.does = Does::Module {
                    name: ours.to_string(),
                    args,
                    free,
                };
            }
        }
        out.push(task);
        Ok(())
    }

    pub fn tasks_file(&self, place: &Place, name: &str) -> Result<PathBuf, Bad> {
        let mut spots = vec![place.dir.join(name)];
        if let Some(role) = &place.role {
            spots.push(role.home.join("tasks").join(name));
            spots.push(role.home.join(name));
        }
        spots.push(place.book.join("tasks").join(name));
        spots.push(place.book.join(name));
        spots.into_iter().find(|p| p.is_file()).map_or_else(
            || wrong(format!("the tasks in {name} are not in this folder")),
            Ok,
        )
    }
}

/// `command: ls -l creates=/x`, where only a few words are settings and the
/// rest is the command, spaces and quotes and all.
fn command_line(line: &str) -> Result<(Vars, String), Bad> {
    let mut args = Vars::new();
    if !["creates=", "removes=", "chdir=", "executable="]
        .iter()
        .any(|k| line.contains(k))
    {
        return Ok((args, line.to_string()));
    }
    let mut rest = Vec::new();
    for word in split_words(line)? {
        match word.split_once('=') {
            Some((key @ ("creates" | "removes" | "chdir" | "executable"), value)) => {
                args.insert(
                    key.into(),
                    Value::String(value.trim_matches(['"', '\'']).into()),
                );
            }
            _ => rest.push(word),
        }
    }
    Ok((args, rest.join(" ")))
}

/// The name of a role and the file it starts from.
pub fn role_args(args: &Vars) -> Result<(String, String), Bad> {
    let mut from = "main".to_string();
    for (key, value) in args {
        match key.as_str() {
            "name" | "role" => {}
            "tasks_from" => from = text(value),
            "public" | "allow_duplicates" if value == &Value::Bool(true) => {}
            _ => return unsupported(format!("a role included with `{key}` is not done (yet)")),
        }
    }
    let name = args.get("name").or_else(|| args.get("role"));
    Ok((
        name.map(text)
            .map_or_else(|| wrong("no role is named"), Ok)?,
        from,
    ))
}

fn role_name(entry: &Value) -> Result<String, Bad> {
    let name = match entry {
        Value::String(name) => Some(name.clone()),
        Value::Object(map) => map.get("role").or_else(|| map.get("name")).map(text),
        _ => None,
    };
    match name {
        Some(name) if super::jinja::has_template(&name) => {
            unsupported("a role whose name is made out of a value is not done (yet)")
        }
        Some(name) => Ok(name),
        None => wrong("a role has no name"),
    }
}

fn repeat(kind: &str, over: &Value) -> Loop {
    Loop {
        kind: kind.rsplit('.').next().unwrap_or(kind).to_string(),
        over: over.clone(),
        item: "item".into(),
        index: None,
        label: None,
        pause: None,
    }
}

fn blank(id: &str, place: &Place, ways: Ways) -> Task {
    Task {
        id: id.to_string(),
        name: None,
        does: Does::Block {
            tasks: Vec::new(),
            rescue: Vec::new(),
            always: Vec::new(),
        },
        from: ways.clone(),
        ways,
        repeat: None,
        register: None,
        notify: Vec::new(),
        listen: Vec::new(),
        changed_when: None,
        failed_when: None,
        until: None,
        retries: None,
        delay: None,
        place: place.clone(),
    }
}

fn roles_in(tasks: &[Task], out: &mut Vec<Arc<Role>>) {
    for task in tasks {
        out.extend(task.place.role.clone());
        if let Does::Block {
            tasks,
            rescue,
            always,
        } = &task.does
        {
            [tasks, rescue, always]
                .iter()
                .for_each(|t| roles_in(t, out));
        }
    }
}

fn truth(value: &Value) -> Result<bool, Bad> {
    match value {
        Value::Bool(b) => Ok(*b),
        _ => unsupported("a switch made out of a value is not done (yet)"),
    }
}

/// A word that a play, a role, a block and a task all understand. False when
/// it is not one of those.
fn take_way(ways: &mut Ways, key: &str, value: &Value) -> Result<bool, Bad> {
    match key {
        "when" => ways.when.extend(list(value)),
        "tags" => ways.tags.extend(words(value)),
        "vars" => ways.vars.push(Arc::new(vars_of(value)?)),
        "become" => ways.root = Some(value.clone()),
        "become_user" => ways.user = Some(value.clone()),
        "become_method" if value.as_str() == Some("sudo") => {}
        "become_method" | "become_flags" | "become_exe" => {
            return unsupported(format!("`{key}` is not done (yet)"));
        }
        "no_log" => ways.quiet = Some(value.clone()),
        "ignore_errors" => ways.ignore_errors = Some(value.clone()),
        "ignore_unreachable" => ways.ignore_unreachable = Some(value.clone()),
        "check_mode" => ways.check_mode = Some(value.clone()),
        "delegate_to" => ways.delegate = Some(value.clone()),
        "run_once" => ways.once = Some(value.clone()),
        "environment" => ways.environment.extend(list(value)),
        "any_errors_fatal" => ways.any_errors_fatal = truth(value)?,
        "collections" => {}
        _ => return Ok(false),
    }
    Ok(true)
}

fn main_file(dir: &Path, name: &str) -> Option<PathBuf> {
    ["yml", "yaml", "json"]
        .iter()
        .map(|end| dir.join(format!("{name}.{end}")))
        .chain([dir.join(name)])
        .find(|p| p.is_file())
}

/// Every YAML file in a folder, in the order of their names.
pub fn yaml_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.ends_with('~') {
            continue;
        }
        if path.is_dir() {
            out.extend(yaml_files(&path));
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            None | Some("yml" | "yaml" | "json")
        ) {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// The same trouble, with the file it is in.
pub fn named(path: &Path, bad: Bad) -> Bad {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
    let put = |why: String| {
        if why.contains(".yml") || why.contains(".yaml") {
            why
        } else {
            format!("In {name}, {why}")
        }
    };
    match bad {
        Bad::Unsupported(why) => Bad::Unsupported(put(why)),
        Bad::Wrong(why) => Bad::Wrong(put(why)),
        other => other,
    }
}
