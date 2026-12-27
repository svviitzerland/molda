//! What is known while a playbook goes by. Every host, its values, and the
//! line to it.

use super::Book;
use super::act::{Touched, Vars};
use super::book::{Does, Play, Role, Task};
use super::facts::{self, Facts};
use super::jinja::{self, Bad, Eval, Names, OPEN, PARTIAL, later, text, unsupported, wrong};
use super::shell::{self, Reach};
use super::vault::{self, Secret};
use super::{sha, system};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Servers that Terraform makes in the same go.
#[derive(Clone, Debug, Default)]
pub struct Fresh {
    /// Not there yet, so nothing can be asked of them.
    pub unborn: Vec<String>,
    /// Made just now, so nothing on them is anybody's to lose.
    pub born: Vec<String>,
}

const NOT_THERE: &str = "the server is not there yet";

/// One host, as far as it is known.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub name: String,
    pub line: Option<shell::Host>,
    /// What Molda itself needs to know about the system.
    pub facts: Facts,
    /// What the playbook may know, once it has asked.
    pub known: Vars,
    /// From `set_fact` and `register`.
    pub set: Vars,
    pub included: Vars,
    pub files: Vars,
    /// Handlers by id, and whether it is only a maybe.
    pub notified: Vec<(String, bool)>,
    pub touched: Vec<Touched>,
    pub failed: bool,
    pub lost: bool,
    pub ended: bool,
    pub said_lost: bool,
    pub unborn: bool,
    /// Some steps could not be read, so a missing name may still be set.
    pub murky: bool,
    pub trouble: String,
}

pub struct World<'b> {
    pub book: &'b Book,
    pub fresh: &'b Fresh,
    /// The locks a person opened. None while planning.
    pub agreed: Option<&'b [String]>,
    pub states: BTreeMap<String, State>,
    /// The hosts of the play, and of the batch that is on now.
    pub hosts: Vec<String>,
    pub batch: Vec<String>,
    pub handlers: Vec<Task>,
    pub warnings: Vec<String>,
    pub play: Option<Arc<Play>>,
    roles: Vec<Arc<Role>>,
    sockets: Option<PathBuf>,
}

/// One file an include asks for.
pub struct Include {
    pub name: String,
    pub from: String,
    pub item: Option<Value>,
    pub index: usize,
    pub maybe: Option<String>,
}

/// Did a person say yes to this one thing on this one host.
pub fn agreed(list: &[String], host: &str, id: &str, gone: &str) -> bool {
    list.iter()
        .filter_map(|l| {
            serde_json::from_str::<(String, String, Vec<String>)>(l.strip_prefix("task:")?).ok()
        })
        .any(|(h, i, what)| h == host && i == id && what.iter().any(|w| w == gone || w == "*"))
}

/// A folder nobody else can look into. Short, because a socket has to be.
fn sockets() -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!("/tmp/molda-{}-{n}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    Some(dir)
}

/// Settings of a connection that Molda does not do. Going on without them would
/// mean reaching a server in another way than the playbook says.
const REFUSED: [&str; 5] = [
    "ansible_become_flags",
    "ansible_become_exe",
    "ansible_shell_type",
    "ansible_shell_executable",
    "ansible_ssh_executable",
];

/// Names Ansible sets that Molda has no answer for.
const NO_ANSWER: [&str; 9] = [
    "vars",
    "ansible_loop",
    "ansible_search_path",
    "ansible_parent_role_names",
    "ansible_parent_role_paths",
    "ansible_dependent_role_names",
    "ansible_play_role_names",
    "ansible_role_names",
    "ansible_collection_name",
];

/// Names that may be missing without it being a gap in the facts.
const MAY_LACK: [&str; 22] = [
    "ansible_password",
    "ansible_ssh_pass",
    "ansible_ssh_password",
    "ansible_become_pass",
    "ansible_become_password",
    "ansible_sudo_pass",
    "ansible_host",
    "ansible_ssh_host",
    "ansible_user",
    "ansible_ssh_user",
    "ansible_port",
    "ansible_ssh_port",
    "ansible_connection",
    "ansible_become",
    "ansible_become_user",
    "ansible_become_method",
    "ansible_python_interpreter",
    "ansible_private_key_file",
    "ansible_ssh_private_key_file",
    "ansible_ssh_common_args",
    "ansible_ssh_extra_args",
    "ansible_failed_result",
];

impl<'b> World<'b> {
    pub fn new(book: &'b Book, fresh: &'b Fresh, agreed: Option<&'b [String]>) -> World<'b> {
        let mut world = World {
            book,
            fresh,
            agreed,
            states: BTreeMap::new(),
            hosts: Vec::new(),
            batch: Vec::new(),
            handlers: Vec::new(),
            warnings: Vec::new(),
            play: None,
            roles: Vec::new(),
            sockets: None,
        };
        for host in &book.inv.hosts {
            world.state(&host.name);
        }
        world
    }

    pub fn planning(&self) -> bool {
        self.agreed.is_none()
    }

    fn state(&mut self, name: &str) -> &mut State {
        let unborn = self.planning() && self.fresh.unborn.iter().any(|h| h == name);
        self.states
            .entry(name.to_string())
            .or_insert_with(|| State {
                name: name.to_string(),
                unborn,
                ..State::default()
            })
    }

    pub fn alive(&self, host: &str) -> bool {
        self.states
            .get(host)
            .is_none_or(|s| !s.failed && !s.lost && !s.ended)
    }

    pub fn enter(&mut self, play: &Play) {
        self.handlers = play.handlers.clone();
        self.roles = play.roles.clone();
        self.play = Some(Arc::new(play.clone()));
        for state in self.states.values_mut() {
            state.files.clear();
            state.notified.clear();
        }
    }

    pub fn expose(&mut self, role: Arc<Role>) {
        if !self.roles.iter().any(|r| r.home == role.home) {
            self.roles.push(role);
        }
    }

    pub fn close(&mut self) {
        std::thread::scope(|s| {
            for line in self.states.values().filter_map(|s| s.line.as_ref()) {
                s.spawn(|| line.done());
            }
        });
        if let Some(dir) = self.sockets.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    pub fn lift(&mut self, hosts: &[String]) {
        for host in hosts {
            if let Some(state) = self.states.get_mut(host) {
                state.failed = false;
            }
        }
    }

    pub fn remember(&self) -> BTreeMap<String, State> {
        self.states.clone()
    }

    /// Go back to before some steps that may not happen. What they set is not
    /// forgotten, only unsure from here on.
    pub fn recall(&mut self, before: BTreeMap<String, State>) {
        for (name, old) in before {
            let Some(state) = self.states.get_mut(&name) else {
                continue;
            };
            state.failed = old.failed;
            state.ended = old.ended;
            for (now, then) in [
                (&mut state.set, &old.set),
                (&mut state.known, &old.known),
                (&mut state.included, &old.included),
            ] {
                for (key, value) in now.iter_mut() {
                    if then.get(key) != Some(&*value) {
                        *value = later("it is set by a step that may not happen");
                    }
                }
            }
        }
    }

    // ---- the line to a host ------------------------------------------------

    pub fn way(&self, name: &str) -> Result<Reach, Bad> {
        let scope = Scope::of(self, name);
        for refused in REFUSED {
            if scope.raw(refused)?.is_some_and(|(v, _)| !v.is_null()) {
                return unsupported(format!("`{refused}` on {name} is not done (yet)"));
            }
        }
        let play = self.play.as_ref();
        let say = |names: &[&str], or: Option<&Value>| -> Result<Option<String>, Bad> {
            for one in names {
                if let Some((value, _)) = scope.raw(one)? {
                    return Eval::new(&scope).fill(&value).map(|v| Some(text(&v)));
                }
            }
            or.map(|v| Eval::new(&scope).fill(v).map(|v| text(&v)))
                .transpose()
        };
        let known = self.book.inv.host(name).is_some();
        let kind = say(
            &["ansible_connection"],
            play.and_then(|p| p.connection.as_ref()),
        )?;
        match kind.as_deref().map(|k| k.rsplit('.').next().unwrap_or(k)) {
            Some("local") => return Ok(Reach::Here),
            None if !known && matches!(name, "localhost" | "127.0.0.1" | "::1") => {
                return Ok(Reach::Here);
            }
            None | Some("ssh" | "smart") => {}
            Some(other) => {
                return unsupported(format!(
                    "the connection `{other}` of {name} is not done (yet)"
                ));
            }
        }
        let settings = &self.book.settings;
        let port = say(&["ansible_port", "ansible_ssh_port"], None)?;
        let mut more = Vec::new();
        for args in ["ansible_ssh_common_args", "ansible_ssh_extra_args"] {
            if let Some(line) = say(&[args], None)? {
                more.extend(system::shlex(&line)?);
            }
        }
        let address =
            say(&["ansible_host", "ansible_ssh_host"], None)?.unwrap_or_else(|| name.to_string());
        let user = say(
            &["ansible_user", "ansible_ssh_user"],
            play.and_then(|p| p.user.as_ref()),
        )?
        .or_else(|| settings.user.clone());
        // ssh would take a name like this for one of its options.
        if address.starts_with('-') || user.as_ref().is_some_and(|u| u.starts_with('-')) {
            return wrong(format!("the address of {name} is not an address"));
        }
        Ok(Reach::Ssh {
            address,
            user,
            port: port
                .map(|p| {
                    p.parse()
                        .map_err(|_| Bad::Wrong(format!("the port of {name} is not a number")))
                })
                .transpose()?,
            key: say(
                &["ansible_ssh_private_key_file", "ansible_private_key_file"],
                None,
            )?
            .or_else(|| settings.key.clone())
            .map(|k| match k.strip_prefix("~/") {
                Some(rest) => format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()),
                None => k,
            }),
            more,
        })
    }

    /// The way to a host, with what it takes to get in and to become root.
    pub fn line(&mut self, name: &str) -> Result<shell::Host, Bad> {
        let reach = self.way(name)?;
        let secret = |names: &[&str]| -> Result<Option<Secret>, Bad> {
            let scope = Scope::of(self, name);
            for one in names {
                if let Some((value, _)) = scope.raw(one)? {
                    let value = Eval::new(&scope).fill(&value)?;
                    return Ok((!value.is_null()).then(|| Secret::new(text(&value))));
                }
            }
            Ok(None)
        };
        let far = matches!(reach, Reach::Ssh { .. });
        let pass = if far {
            secret(&[
                "ansible_password",
                "ansible_ssh_pass",
                "ansible_ssh_password",
            ])?
            .or_else(vault::ssh)
        } else {
            None
        };
        let sudo = secret(&[
            "ansible_become_password",
            "ansible_become_pass",
            "ansible_sudo_pass",
        ])?
        .or_else(vault::sudo);
        if self.sockets.is_none() && far {
            self.sockets = sockets();
        }
        let helper = match (&pass, &self.sockets) {
            (None, _) => None,
            (Some(_), Some(dir)) => Some(shell::helper(dir).map_err(Bad::Wrong)?),
            (Some(_), None) => return wrong("there is no safe place for the ssh helper in /tmp"),
        };
        Ok(shell::Host {
            name: name.to_string(),
            socket: self
                .sockets
                .as_ref()
                .map(|d| d.join(&sha::of(name.as_bytes())[..10])),
            reach,
            pass,
            helper,
            sudo,
            proven: Arc::default(),
        })
    }

    /// Open the line to every host, and ask each what it is.
    pub fn connect(&mut self, hosts: &[String], gather: bool) -> Result<(), Bad> {
        let mut todo = Vec::new();
        for name in hosts {
            let state = self.state(name);
            if state.unborn {
                state.line = Some(shell::Host::new(name, Reach::Nowhere));
                continue;
            }
            if state.lost || (state.line.is_some() && !gather) {
                continue;
            }
            let line = match self.states.get(name).and_then(|s| s.line.clone()) {
                Some(line) => line,
                None => self.line(name)?,
            };
            let user = match &self.play {
                Some(play) if gather => root(&Scope::of(self, name), &play.ways)?,
                _ => None,
            };
            todo.push((line, user));
        }
        for some in todo.chunks(20) {
            let heard: Vec<_> = std::thread::scope(|s| {
                let all: Vec<_> = some
                    .iter()
                    .map(|(line, user)| s.spawn(move || ask(line, user.as_deref())))
                    .collect();
                all.into_iter()
                    .map(|t| {
                        t.join()
                            .unwrap_or_else(|_| Err("Molda itself fell over".into()))
                    })
                    .collect()
            });
            for ((line, _), heard) in some.iter().zip(heard) {
                let state = self.state(&line.name);
                match heard {
                    Ok(facts) => {
                        if gather {
                            state.known.extend(facts.known.clone());
                        }
                        state.facts = facts;
                        state.line = Some(line.clone());
                    }
                    Err(why) => {
                        state.lost = true;
                        state.trouble = why;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn reach_delegates(&mut self, task: &Task, hosts: &[String]) -> Result<(), Bad> {
        let Some(to) = &task.ways.delegate else {
            return Ok(());
        };
        let mut need = Vec::new();
        for host in hosts {
            // A task that is skipped needs no line to anywhere.
            if matches!(self.wanted(task, host), Ok(false)) {
                continue;
            }
            match Eval::new(&Scope::task(self, host, task)).fill(to) {
                Ok(name) => {
                    let name = text(&name);
                    if !need.contains(&name)
                        && self.states.get(&name).is_none_or(|s| s.line.is_none())
                    {
                        need.push(name);
                    }
                }
                Err(Bad::Undefined(name))
                    if task.repeat.as_ref().is_some_and(|r| r.item == name) =>
                {
                    return unsupported("`delegate_to` with the item of a loop is not done (yet)");
                }
                Err(Bad::Unknown(why)) if !self.states.get(host).is_some_and(|s| s.unborn) => {
                    return unsupported(format!(
                        "where a task goes has to be known before the run, and {why}"
                    ));
                }
                Err(Bad::Unknown(_)) => {}
                Err(e) => return Err(e),
            }
        }
        self.connect(&need, false)
    }

    // ---- values ------------------------------------------------------------

    /// Is this task for this host, as far as its conditions say.
    pub fn wanted(&self, task: &Task, host: &str) -> Result<bool, Bad> {
        conditions(&Scope::task(self, host, task), &task.ways.when)
    }

    pub fn once(&self, task: &Task, host: &str) -> Result<bool, Bad> {
        match &task.ways.once {
            None => Ok(false),
            Some(v) => flag(&Scope::task(self, host, task), v),
        }
    }

    pub fn vars_files(&mut self, play: &Play, hosts: &[String]) -> Result<(), Bad> {
        for host in hosts {
            for entry in &play.vars_files {
                let names = match entry {
                    Value::Array(list) => list.clone(),
                    one => vec![one.clone()],
                };
                let mut found = None;
                for name in &names {
                    let filled = Eval::new(&Scope::of(self, host)).fill(name);
                    let name = match filled {
                        Ok(name) => text(&name),
                        Err(Bad::Unknown(_)) if self.states.get(host).is_some_and(|s| s.unborn) => {
                            self.state(host).murky = true;
                            found = Some(Vars::new());
                            break;
                        }
                        // The next name in the list may do.
                        Err(Bad::Undefined(_)) if names.len() > 1 => continue,
                        Err(e) => return Err(e),
                    };
                    let file = play.place.file("vars", &name).filter(|p| p.is_file());
                    if let Some(file) = file {
                        found = Some(read_vars(&file)?);
                        break;
                    }
                }
                match found {
                    Some(vars) => self.state(host).files.extend(vars),
                    None => {
                        return wrong(format!(
                            "the file {} in `vars_files` is not there",
                            names.iter().map(text).collect::<Vec<_>>().join(" or ")
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Which files an include wants on one host.
    pub fn includes(&self, task: &Task, host: &str) -> Result<Vec<Include>, Bad> {
        let items = match &task.repeat {
            None => vec![None],
            Some(repeat) => {
                match super::one::items(&Scope::task(self, host, task), repeat, &task.place) {
                    Ok(list) => list.into_iter().map(Some).collect(),
                    Err(e) => {
                        return if matches!(self.wanted(task, host), Ok(false)) {
                            Ok(Vec::new())
                        } else {
                            Err(e)
                        };
                    }
                }
            }
        };
        let mut out = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let mut scope = Scope::task(self, host, task);
            if let (Some(item), Some(repeat)) = (&item, &task.repeat) {
                scope.item(repeat, index, item);
            }
            let maybe = match conditions(&scope, &task.ways.when) {
                Ok(true) => None,
                Ok(false) => continue,
                Err(Bad::Unknown(why)) => Some(why),
                Err(e) => return Err(e),
            };
            let mut eval = Eval::new(&scope);
            let (name, from) = match &task.does {
                Does::Tasks { file } => (text(&eval.fill(file)?), String::new()),
                Does::Role { args } => {
                    let Value::Object(args) = eval.fill(&Value::Object(args.clone()))? else {
                        return wrong("a role was named in an odd way");
                    };
                    super::book::role_args(&args)?
                }
                _ => return wrong("that is not an include"),
            };
            out.push(Include {
                name,
                from,
                item,
                index,
                maybe,
            });
        }
        Ok(out)
    }

    // ---- handlers ----------------------------------------------------------

    pub fn add_handlers(&mut self, handlers: Vec<Task>) {
        for one in handlers {
            // The same role brought in twice brings the same handlers.
            let same = |h: &Task| {
                h.id == one.id
                    || (h.name.is_some() && h.name == one.name && h.place.dir == one.place.dir)
            };
            if !self.handlers.iter().any(same) {
                self.handlers.push(one);
            }
        }
    }

    pub fn notify(&mut self, task: &Task, host: &str, unsure: bool) -> Result<(), Bad> {
        let mut ids = Vec::new();
        {
            let scope = Scope::task(self, host, task);
            for entry in &task.notify {
                let names = match Eval::new(&scope).fill(entry)? {
                    Value::Array(list) => list.iter().map(text).collect(),
                    one => vec![text(&one)],
                };
                for name in names {
                    let named = |h: &&Task| {
                        let Some(raw) = &h.name else { return false };
                        let mine = Eval::new(&Scope::task(self, host, h))
                            .fill(&json!(raw))
                            .map_or_else(|_| raw.clone(), |v| text(&v));
                        mine == name
                            || h.place
                                .role
                                .as_ref()
                                .is_some_and(|r| format!("{} : {mine}", r.name) == name)
                    };
                    let before = ids.len();
                    // A name said twice means the last one.
                    ids.extend(self.handlers.iter().rev().find(named).map(|h| h.id.clone()));
                    ids.extend(
                        self.handlers
                            .iter()
                            .filter(|h| h.listen.contains(&name))
                            .map(|h| h.id.clone()),
                    );
                    if ids.len() == before {
                        return wrong(format!(
                            "nothing handles `{name}`, which `{}` calls for",
                            task.label()
                        ));
                    }
                }
            }
        }
        let state = self.state(host);
        for id in ids {
            match state.notified.iter_mut().find(|(i, _)| *i == id) {
                Some((_, maybe)) => *maybe = *maybe && unsure,
                None => state.notified.push((id, unsure)),
            }
        }
        Ok(())
    }
}

/// The first thing said to a host.
fn ask(line: &shell::Host, user: Option<&str>) -> Result<Facts, String> {
    let script = line.dressed(facts::ASK, user);
    let said = line.say(&script)?;
    if !said.ok() {
        if let Some(why) = line.refusal(&said) {
            return Err(why);
        }
        let why = said
            .errors
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("It said nothing.");
        return Err(why.trim().to_string());
    }
    line.prove(user);
    Ok(Facts::read(&said.out))
}

pub fn read_vars(file: &std::path::Path) -> Result<Vars, Bad> {
    match super::vault::read_yaml(file)? {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Vars::new()),
        _ => wrong(format!("{} holds no values with names", file.display())),
    }
}

pub fn flag(scope: &Scope<'_>, value: &Value) -> Result<bool, Bad> {
    Ok(super::filters::to_bool(&Eval::new(scope).fill(value)?))
}

/// Who the work is done as, or none for whoever logged in.
pub fn root(scope: &Scope<'_>, ways: &super::book::Ways) -> Result<Option<String>, Bad> {
    // The inventory has the last word here, as it does in Ansible.
    let own = |name: &str, or: &Option<Value>| -> Result<Option<Value>, Bad> {
        Ok(match scope.raw(name)? {
            Some((v, _)) => Some(v),
            None => or.clone(),
        })
    };
    if let Some(how) = own("ansible_become_method", &None)? {
        if text(&how) != "sudo" {
            return unsupported("becoming somebody else without `sudo` is not done (yet)");
        }
    }
    match own("ansible_become", &ways.root)? {
        Some(v) if flag(scope, &v)? => {}
        _ => return Ok(None),
    }
    let user = match own("ansible_become_user", &ways.user)? {
        Some(v) => text(&Eval::new(scope).fill(&v)?),
        None => "root".into(),
    };
    Ok(Some(if user.is_empty() { "root".into() } else { user }))
}

/// All of a list of conditions. One clear no settles it, even beside a maybe.
pub fn conditions(scope: &Scope<'_>, list: &[Value]) -> Result<bool, Bad> {
    let mut maybe = None;
    for one in list {
        match Eval::new(scope).truth(one) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(e @ Bad::Unknown(_)) => maybe = maybe.or(Some(e)),
            // A maybe before it may have kept this one from being asked.
            Err(Bad::Undefined(_) | Bad::Wrong(_)) if maybe.is_some() => {}
            Err(e) => return Err(e),
        }
    }
    maybe.map_or(Ok(true), Err)
}

/// Every name a task on one host can use.
pub struct Scope<'a> {
    world: &'a World<'a>,
    host: &'a str,
    task: Option<&'a Task>,
    /// The item of a loop, and what the step itself gave back.
    pub own: Vars,
}

impl<'a> Scope<'a> {
    pub fn of(world: &'a World<'_>, host: &'a str) -> Scope<'a> {
        Scope {
            world,
            host,
            task: None,
            own: Vars::new(),
        }
    }

    pub fn task(world: &'a World<'_>, host: &'a str, task: &'a Task) -> Scope<'a> {
        Scope {
            task: Some(task),
            ..Scope::of(world, host)
        }
    }

    pub fn item(&mut self, repeat: &super::book::Loop, index: usize, item: &Value) {
        self.own.insert(repeat.item.clone(), item.clone());
        self.own
            .insert("ansible_loop_var".into(), json!(repeat.item));
        if let Some(name) = &repeat.index {
            self.own.insert(name.clone(), json!(index));
        }
    }

    fn magic(&self, name: &str) -> Option<Value> {
        let world = self.world;
        let inv = &world.book.inv;
        let role = self.task.and_then(|t| t.place.role.as_ref());
        let full = |p: &std::path::Path| {
            let p = if p.as_os_str().is_empty() {
                std::path::Path::new(".")
            } else {
                p
            };
            json!(
                p.canonicalize()
                    .unwrap_or_else(|_| p.to_path_buf())
                    .display()
                    .to_string()
            )
        };
        Some(match name {
            "inventory_hostname" if !self.host.is_empty() => json!(self.host),
            "inventory_hostname_short" if !self.host.is_empty() => {
                json!(self.host.split('.').next())
            }
            "group_names" => {
                let mut names = inv
                    .host(self.host)
                    .map(|h| h.groups.clone())
                    .unwrap_or_default();
                names.retain(|g| g != "all");
                if names.is_empty() {
                    names.push("ungrouped".into());
                }
                names.sort();
                names.dedup();
                json!(names)
            }
            "groups" => json!(inv.groups),
            "playbook_dir" => full(world.book.path.parent()?),
            "inventory_dir" => full(world.book.list.parent()?),
            "inventory_file" => full(&world.book.list),
            "role_path" => full(&role?.home),
            "role_name" | "ansible_role_name" => json!(role?.name),
            "play_hosts" | "ansible_play_batch" => {
                json!(
                    world
                        .batch
                        .iter()
                        .filter(|h| world.alive(h))
                        .collect::<Vec<_>>()
                )
            }
            "ansible_play_hosts" => json!(
                world
                    .hosts
                    .iter()
                    .filter(|h| world.alive(h))
                    .collect::<Vec<_>>()
            ),
            "ansible_play_hosts_all" => json!(world.hosts),
            "ansible_play_name" => json!(world.play.as_ref()?.name),
            // A plan says what a run does, so it does not call itself a check.
            "ansible_check_mode" | "ansible_diff_mode" => json!(false),
            "ansible_verbosity" => json!(0),
            "ansible_forks" => json!(20),
            "ansible_run_tags" => json!(["all"]),
            "ansible_skip_tags" => json!([]),
            "ansible_version" => {
                json!({"full": "2.22.1", "major": 2, "minor": 22, "revision": 1, "string": "2.22.1"})
            }
            _ => return None,
        })
    }

    fn state(&self) -> Option<&State> {
        self.world.states.get(self.host)
    }
}

/// The values of a role, and under them those of the roles it leans on.
fn from_role<'r>(role: &'r Role, name: &str, vars: bool) -> Option<&'r Value> {
    let own = if vars { &role.vars } else { &role.defaults };
    own.get(name).or_else(|| {
        role.parents
            .iter()
            .rev()
            .find_map(|p| from_role(p, name, vars))
    })
}

impl Names for Scope<'_> {
    fn planning(&self) -> bool {
        self.world.planning()
    }

    fn beside(&self, name: &str) -> Option<PathBuf> {
        let name = match name.strip_prefix("~/") {
            Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
            None => PathBuf::from(name),
        };
        Some(self.world.book.path.parent()?.join(name))
    }

    fn raw(&self, name: &str) -> Result<Option<(Value, bool)>, Bad> {
        if let Some(v) = self.magic(name) {
            return Ok(Some((v, false)));
        }
        if NO_ANSWER.contains(&name) {
            return unsupported(format!("`{name}` is not known to Molda (yet)"));
        }
        if let Some(v) = self.own.get(name) {
            return Ok(Some((v.clone(), false)));
        }
        let said = |v: &Value| Ok(Some((v.clone(), true)));
        let ways = self.task.map(|t| &t.ways);
        if let Some(ways) = ways {
            if let Some(v) = ways.fixed.iter().rev().find_map(|m| m.get(name)) {
                return Ok(Some((v.clone(), false)));
            }
            if let Some(v) = ways.params.iter().rev().find_map(|m| m.get(name)) {
                return said(v);
            }
        }
        let state = self.state();
        if let Some(state) = state {
            if let Some(v) = state.set.get(name) {
                return Ok(Some((v.clone(), false)));
            }
            if let Some(v) = state.included.get(name) {
                return said(v);
            }
        }
        if let Some(v) = ways.and_then(|w| w.vars.iter().rev().find_map(|m| m.get(name))) {
            return said(v);
        }
        let role = self.task.and_then(|t| t.place.role.as_ref());
        let from_roles = |vars: bool| {
            role.and_then(|r| from_role(r, name, vars)).or_else(|| {
                self.world
                    .roles
                    .iter()
                    .rev()
                    .find_map(|r| from_role(r, name, vars))
            })
        };
        if let Some(v) = from_roles(true) {
            return said(v);
        }
        if let Some(v) = state.and_then(|s| s.files.get(name)) {
            return said(v);
        }
        if let Some(v) = self.world.play.as_ref().and_then(|p| p.vars.get(name)) {
            return said(v);
        }
        if let Some(state) = state {
            let gathered = state.known.contains_key("system");
            if name == "ansible_facts" {
                let mut all = state.known.clone();
                if state.unborn {
                    all.insert(OPEN.into(), json!(NOT_THERE));
                } else if gathered {
                    all.insert(PARTIAL.into(), json!(true));
                }
                return Ok(Some((Value::Object(all), false)));
            }
            // Only what `setup` finds gets `ansible_` in front.
            let loose = name == "packages" || name.starts_with("getent_");
            let bare = if loose {
                Some(name)
            } else {
                name.strip_prefix("ansible_")
            };
            if let Some(v) = bare.and_then(|b| state.known.get(b)) {
                return Ok(Some((v.clone(), false)));
            }
            if loose && state.unborn {
                return Ok(Some((later(NOT_THERE), false)));
            }
        }
        if let Some(v) = self
            .world
            .book
            .inv
            .host(self.host)
            .and_then(|h| h.vars.get(name))
        {
            return said(v);
        }
        if let Some(v) = from_roles(false) {
            return said(v);
        }
        if name == "ansible_managed" {
            return Ok(Some((json!("Ansible managed"), false)));
        }
        if let Some(state) = state {
            let gap = name.starts_with("ansible_") && !MAY_LACK.contains(&name);
            if state.unborn && gap {
                return Ok(Some((later(NOT_THERE), false)));
            }
            if state.murky && !MAY_LACK.contains(&name) {
                return Ok(Some((
                    later("it may be set by a step that is not known yet"),
                    false,
                )));
            }
            if gap && state.known.contains_key("system") {
                return unsupported(format!("Molda does not gather `{name}` (yet)"));
            }
        }
        Ok(None)
    }

    fn all(&self) -> Result<Vec<String>, Bad> {
        let mut out: Vec<String> = self.own.keys().cloned().collect();
        if let Some(task) = self.task {
            let ways = &task.ways;
            for part in ways.fixed.iter().chain(&ways.params).chain(&ways.vars) {
                out.extend(part.keys().cloned());
            }
        }
        if let Some(state) = self.state() {
            if state.murky || state.unborn {
                return Err(Bad::Unknown(NOT_THERE.into()));
            }
            for part in [&state.set, &state.included, &state.files] {
                out.extend(part.keys().cloned());
            }
            out.extend(state.known.keys().map(|k| format!("ansible_{k}")));
        }
        fn role_names(role: &Role, out: &mut Vec<String>) {
            out.extend(role.vars.keys().chain(role.defaults.keys()).cloned());
            role.parents.iter().for_each(|p| role_names(p, out));
        }
        for role in self
            .task
            .and_then(|t| t.place.role.as_ref())
            .into_iter()
            .chain(&self.world.roles)
        {
            role_names(role, &mut out);
        }
        if let Some(play) = &self.world.play {
            out.extend(play.vars.keys().cloned());
        }
        if let Some(host) = self.world.book.inv.host(self.host) {
            out.extend(host.vars.keys().cloned());
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn of_host(&self, host: &str, name: &str) -> Option<Result<Value, Bad>> {
        let scope = Scope::of(self.world, host);
        match scope.raw(name) {
            Ok(None) => None,
            Ok(Some((value, true))) => Some(Eval::new(&scope).fill(&value)),
            Ok(Some((value, false))) => Some(match jinja::is_later(&value) {
                Some(why) => Err(Bad::Unknown(why)),
                None => Ok(value),
            }),
            Err(e) => Some(Err(e)),
        }
    }

    fn is_host(&self, host: &str) -> bool {
        self.world.states.contains_key(host)
    }

    fn file(&self, folder: &str, name: &str) -> Option<PathBuf> {
        match (self.task, &self.world.play) {
            (Some(task), _) => task.place.file(folder, name),
            (None, Some(play)) => play.place.file(folder, name),
            _ => None,
        }
    }
}
