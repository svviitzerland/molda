//! Molda's own way of configuring a server, for playbooks made for Ansible.
//!
//! A plan and a run go down the same road. The only difference is that a plan
//! can not change anything, so what a plan says is what a run does. And a run
//! never starts with a playbook that is only half understood. Everything in it
//! is known to Molda, or none of it runs.

pub mod act;
pub mod book;
pub mod edit;
pub mod facts;
pub mod files;
pub mod filters;
pub mod inventory;
pub mod jinja;
pub mod mysql;
pub mod sha;
pub mod shell;
pub mod system;
pub mod vault;
pub mod yaml;

mod one;
mod world;

use crate::ansible::{CheckResult, InventoryHost};
use crate::model;
use book::{Does, Play, Reader, Settings, Task};
use inventory::Inventory;
use jinja::Bad;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use world::{Scope, World};

pub use world::Fresh;

/// Where the lines of a run go.
pub type Log<'a> = &'a mut dyn FnMut(&str);

/// A playbook and its inventory, read and not yet run.
pub struct Book {
    pub path: PathBuf,
    pub list: PathBuf,
    pub plays: Vec<Play>,
    pub inv: Inventory,
    pub settings: Settings,
}

impl Book {
    /// Read everything. An error means Molda can not do this playbook at all.
    pub fn open(dir: &Path, path: &Path, list: &Path) -> Result<Book, Bad> {
        let settings = Settings::read(dir)?;
        let inv = inventory::read(list, Some(path))?;
        let plays = Reader {
            settings: &settings,
        }
        .playbook(path)?;
        Ok(Book {
            path: path.to_path_buf(),
            list: list.to_path_buf(),
            plays,
            inv,
            settings,
        })
    }
}

/// What a plan found.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub check: CheckResult,
    /// What Molda does not do. With one of these here, nothing runs.
    pub refused: Vec<String>,
    /// Where the playbook would stop by itself.
    pub stops: Vec<String>,
}

/// Why a run did not happen, or did not finish.
#[derive(Clone, Debug)]
pub enum Stop {
    /// Molda does not do all of this playbook. Nothing was changed.
    Refused(String),
    /// Something else is in the way. Nothing was changed.
    NotStarted(String),
    /// It went wrong on the way.
    Broke(String),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Refused(why) | Stop::NotStarted(why) | Stop::Broke(why) => f.write_str(why),
        }
    }
}

/// The hosts as the map wants them.
pub fn hosts_for_map(inv: &Inventory) -> Vec<InventoryHost> {
    inv.hosts
        .iter()
        .map(|h| InventoryHost {
            name: h.name.clone(),
            groups: h.groups.clone(),
            address: h.say("ansible_host").or_else(|| h.say("ansible_ssh_host")),
        })
        .collect()
}

/// Ask every server what the playbook would do to it. Nothing is changed.
pub fn plan(book: &Book, fresh: &Fresh, log: Log) -> Plan {
    let mut world = World::new(book, fresh, None);
    let mut run = Run {
        world: &mut world,
        out: Plan::default(),
        log,
        maybe: None,
    };
    run.everything(&book.plays);
    let mut out = run.out;
    out.check.warnings.append(&mut world.warnings);
    out.refused.dedup();
    world.close();
    out
}

/// Run the playbook. `agreed` holds the ids of the locks a person said yes to.
pub fn apply(book: &Book, fresh: &Fresh, agreed: &[String], log: Log) -> Result<(), Stop> {
    // Things move between a plan and a run, so it is planned once more, and
    // only a plan with no surprises in it is run.
    log("Checking once more that nothing moved since the plan.");
    let again = plan(book, fresh, &mut |_| {});
    if let Some(why) = again.refused.first() {
        return Err(Stop::Refused(why.clone()));
    }
    if !again.stops.is_empty() {
        return Err(Stop::NotStarted(format!(
            "The playbook would stop halfway, so it was not started. {}",
            again.stops.join(" ")
        )));
    }
    let new: Vec<String> = again
        .check
        .hosts
        .iter()
        .flat_map(|(host, tasks)| tasks.iter().map(move |t| (host, t)))
        .filter(|(host, t)| {
            t.lock.as_ref().is_some_and(|l| {
                l.gone
                    .iter()
                    .any(|g| !world::agreed(agreed, host, &l.id, g))
            })
        })
        .map(|(host, t)| format!("`{}` on {host}", t.name))
        .collect();
    if !new.is_empty() {
        return Err(Stop::NotStarted(format!(
            "This takes something away that nobody agreed to, so nothing was started. {}. Make a new plan and look again.",
            new.join(", ")
        )));
    }

    let mut world = World::new(book, fresh, Some(agreed));
    let mut run = Run {
        world: &mut world,
        out: Plan::default(),
        log,
        maybe: None,
    };
    run.everything(&book.plays);
    let out = run.out;
    let mut lost: Vec<String> = Vec::new();
    for state in world.states.values() {
        if state.lost {
            lost.push(format!(
                "{} could not be reached. {}",
                state.name, state.trouble
            ));
        }
    }
    world.close();
    if !out.refused.is_empty() {
        return Err(Stop::Broke(out.refused.join(" ")));
    }
    let bad: Vec<String> = out.stops.into_iter().chain(lost).collect();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(Stop::Broke(bad.join(" ")))
    }
}

/// Wait until servers that were just made let us in, and have finished
/// setting themselves up.
pub fn wait(book: &Book, hosts: &[String], log: Log) -> Result<(), Bad> {
    let fresh = Fresh::default();
    let mut world = World::new(book, &fresh, Some(&[]));
    let mut lines = Vec::new();
    for name in hosts.iter().filter(|h| book.inv.host(h).is_some()) {
        lines.push(shell::Host {
            socket: None,
            ..world.line(name)?
        });
        log(&format!("Waiting for {name} to answer."));
    }
    let limit = std::time::Duration::from_secs(300);
    let from = std::time::Instant::now();
    let results: Vec<Result<(), String>> = std::thread::scope(|s| {
        let all: Vec<_> = lines
            .iter()
            .map(|line| {
                s.spawn(move || {
                    let mut denied = 0;
                    loop {
                        let said = line.say("exit 0");
                        if said.as_ref().is_ok_and(shell::Said::ok) {
                            break;
                        }
                        // A password that is wrong is not tried forever, or the
                        // server may shut this machine out.
                        if line.pass.is_some() && said.as_ref().is_ok_and(|s| s.errors.contains("Permission denied")) {
                            denied += 1;
                        }
                        if from.elapsed() > limit || denied > 4 {
                            let why = said.map_or_else(|e| e, |s| s.errors);
                            return Err(format!("{} did not let Molda in. {}", line.name, why.lines().last().unwrap_or("")));
                        }
                        std::thread::sleep(std::time::Duration::from_secs(3));
                    }
                    // A cloud machine is still putting itself together when ssh
                    // is already up. It may end badly, and that is not for us.
                    let _ = line.say("command -v cloud-init >/dev/null 2>&1 && timeout 300 cloud-init status --wait >/dev/null 2>&1; exit 0");
                    Ok(())
                })
            })
            .collect();
        all.into_iter()
            .map(|t| {
                t.join()
                    .unwrap_or_else(|_| Err("Molda itself fell over".into()))
            })
            .collect()
    });
    match results.into_iter().find_map(Result::err) {
        Some(why) => jinja::wrong(why),
        None => Ok(()),
    }
}

struct Run<'a, 'b> {
    world: &'a mut World<'b>,
    out: Plan,
    log: Log<'a>,
    /// Set while planning steps that may never happen.
    maybe: Option<String>,
}

impl Run<'_, '_> {
    fn planning(&self) -> bool {
        self.world.agreed.is_none()
    }

    fn refuse(&mut self, why: String) {
        if !self.out.refused.contains(&why) {
            self.out.refused.push(why);
        }
    }

    /// A mistake that belongs to no single host.
    fn bad(&mut self, e: Bad) {
        match e {
            Bad::Unsupported(why) => self.refuse(why),
            other => self.out.stops.push(other.to_string()),
        }
    }

    fn everything(&mut self, plays: &[Play]) {
        for play in plays {
            if self.stopped() {
                return;
            }
            if let Err(e) = self.play(play) {
                self.bad(e);
            }
        }
    }

    /// A plan reads on to find every gap. A run ends at the first.
    fn stopped(&self) -> bool {
        !self.planning() && !self.out.refused.is_empty()
    }

    fn play(&mut self, play: &Play) -> Result<(), Bad> {
        self.world.enter(play);
        let pattern = {
            let scope = Scope::of(self.world, "");
            let filled = jinja::Eval::new(&scope).fill(&play.hosts)?;
            match filled {
                Value::Array(list) => list.iter().map(jinja::text).collect::<Vec<_>>().join(","),
                other => jinja::text(&other),
            }
        };
        let hosts = self.world.book.inv.pick(&pattern)?;
        if hosts.is_empty() {
            self.world
                .warnings
                .push(format!("No host in the inventory fits `{pattern}`."));
            return Ok(());
        }
        let hosts: Vec<String> = hosts.into_iter().filter(|h| self.world.alive(h)).collect();
        self.world.hosts = hosts.clone();
        for batch in batches(&hosts, &play.serial)? {
            self.batch(play, batch)?;
            // When a whole batch is lost, Ansible leaves the rest alone too.
            if batch.iter().all(|h| !self.world.alive(h)) && !self.planning() {
                break;
            }
        }
        for state in self.world.states.values_mut() {
            state.ended = false;
        }
        Ok(())
    }

    fn batch(&mut self, play: &Play, hosts: &[String]) -> Result<(), Bad> {
        self.world.batch = hosts.to_vec();
        self.world.connect(hosts, play.gather)?;
        if self.planning() {
            for host in hosts {
                let state = &self.world.states[host];
                if state.lost && !state.said_lost {
                    self.out
                        .check
                        .warnings
                        .push(format!("{host} could not be reached. {}", state.trouble));
                    self.show(
                        host,
                        "reach the server",
                        model::Change::Unknown,
                        Some("the server does not answer".into()),
                        None,
                    );
                    if let Some(state) = self.world.states.get_mut(host) {
                        state.said_lost = true;
                    }
                }
            }
        }
        self.world.vars_files(play, hosts)?;
        for part in &play.parts {
            self.list(part, hosts);
            self.flush(hosts);
        }
        Ok(())
    }

    fn live(&self, hosts: &[String]) -> Vec<String> {
        hosts
            .iter()
            .filter(|h| self.world.alive(h))
            .cloned()
            .collect()
    }

    fn list(&mut self, tasks: &[Task], hosts: &[String]) {
        for task in tasks {
            let live = self.live(hosts);
            if live.is_empty() || self.stopped() {
                return;
            }
            self.task(task, &live);
        }
    }

    fn task(&mut self, task: &Task, hosts: &[String]) {
        // Nobody asked for tags, so `never` means never.
        if task.ways.tags.iter().any(|t| t == "never") {
            return;
        }
        if let Some(tag) = task.ways.tags.iter().find(|t| jinja::has_template(t)) {
            self.refuse(format!(
                "a tag made out of a value, `{tag}`, is not done (yet)"
            ));
            return;
        }
        if let Some(trouble) = &task.ways.trouble {
            // It only matters if the task would have run.
            let (mut runs, mut later) = (false, false);
            for host in hosts {
                match self.world.wanted(task, host) {
                    Ok(false) => {}
                    // Asked again once the server is there, and before
                    // anything on it is changed.
                    Err(Bad::Unknown(_)) if self.world.states[host].unborn => later = true,
                    Ok(true) if self.maybe.is_some() && self.world.states[host].unborn => {
                        later = true
                    }
                    _ => runs = true,
                }
            }
            if later && !runs {
                self.world.warnings.push(format!("`{}` is not something Molda does, because {trouble}. Whether it is needed is only known once the server is there.", task.label()));
            }
            if runs {
                self.refuse(format!(
                    "`{}` can not be done by Molda, because {trouble}.",
                    task.label()
                ));
            }
            return;
        }
        match &task.does {
            Does::Block {
                tasks,
                rescue,
                always,
            } => self.block(tasks, rescue, always, hosts),
            Does::Tasks { .. } | Does::Role { .. } => self.include(task, hosts),
            Does::Module { name, args, free } if name == "meta" => {
                let what = free
                    .clone()
                    .filter(|f| !f.is_empty())
                    .or_else(|| args.get("free_form").map(jinja::text))
                    .unwrap_or_default();
                self.meta(task, what.trim(), hosts);
            }
            Does::Module { .. } => self.module(task, hosts),
        }
        if task.ways.any_errors_fatal && hosts.iter().any(|h| self.world.states[h].failed) {
            for host in hosts {
                if let Some(state) = self.world.states.get_mut(host) {
                    state.failed = true;
                }
            }
        }
    }

    fn meta(&mut self, task: &Task, what: &str, hosts: &[String]) {
        let mut on = Vec::new();
        for host in hosts {
            match self.world.wanted(task, host) {
                Ok(true) => on.push(host.clone()),
                Ok(false) => {}
                Err(e @ (Bad::Unsupported(_) | Bad::Undefined(_) | Bad::Wrong(_))) => {
                    return self.bad(e);
                }
                // Whether the play ends here is only known in the run, so the
                // plan shows the rest as if it goes on.
                Err(Bad::Unknown(_)) => {}
            }
        }
        match what {
            "flush_handlers" => self.flush(hosts),
            "noop" => {}
            "end_play" | "end_batch" | "end_host" => {
                let ends = if what == "end_host" || on.is_empty() {
                    on
                } else {
                    hosts.to_vec()
                };
                for host in ends {
                    if let Some(state) = self.world.states.get_mut(&host) {
                        state.ended = true;
                    }
                }
            }
            "clear_host_errors" => {}
            "reset_connection" => {
                for host in on {
                    if let Some(line) = self.world.states.get(&host).and_then(|s| s.line.as_ref()) {
                        line.done();
                    }
                }
            }
            other => self.refuse(format!("`meta: {other}` is not done (yet)")),
        }
    }

    fn block(&mut self, tasks: &[Task], rescue: &[Task], always: &[Task], hosts: &[String]) {
        let stops = self.out.stops.len();
        self.list(tasks, hosts);
        let fell = |world: &World<'_>| -> Vec<String> {
            hosts
                .iter()
                .filter(|h| world.states[*h].failed)
                .cloned()
                .collect()
        };
        let mut down = fell(self.world);
        if !rescue.is_empty() {
            if !down.is_empty() {
                // It is caught here, so it is not where the playbook stops.
                self.out.stops.truncate(stops);
                self.world.lift(&down);
                self.list(rescue, &down);
                down = fell(self.world);
            } else if self.planning() {
                for host in hosts {
                    if let Some(state) = self.world.states.get_mut(host) {
                        for name in ["ansible_failed_result", "ansible_failed_task"] {
                            state
                                .set
                                .insert(name.into(), jinja::later("nothing has failed yet"));
                        }
                    }
                }
                self.perhaps(rescue, hosts, "only if something in the block fails");
            }
        }
        if !always.is_empty() {
            self.world.lift(&down);
            self.list(always, hosts);
            for host in down {
                if let Some(state) = self.world.states.get_mut(&host) {
                    state.failed = true;
                }
            }
        }
    }

    /// Plan steps that may never happen, and forget what they did.
    fn perhaps(&mut self, tasks: &[Task], hosts: &[String], why: &str) {
        let kept = self.world.remember();
        let before = self.maybe.replace(why.to_string());
        let stops = self.out.stops.len();
        self.list(tasks, hosts);
        self.out.stops.truncate(stops);
        self.maybe = before;
        self.world.recall(kept);
    }

    /// `include_tasks` and `include_role`, whose file can differ per host.
    fn include(&mut self, task: &Task, hosts: &[String]) {
        struct Batch {
            key: String,
            name: String,
            from: String,
            item: Option<Value>,
            index: usize,
            maybe: Option<String>,
            hosts: Vec<String>,
        }
        let mut batches: Vec<Batch> = Vec::new();
        for host in hosts {
            let got = self.world.includes(task, host);
            let list = match got {
                Ok(list) => list,
                Err(Bad::Unsupported(why)) => return self.refuse(why),
                Err(Bad::Unknown(why)) => {
                    // On a server that is there, a file nobody can name yet may
                    // hold something Molda does not do. That is too late to
                    // find out halfway.
                    if !self.world.states[host].unborn {
                        return self.refuse(format!("`{}` can not be done by Molda, because which tasks it pulls in is only known once it runs.", task.label()));
                    }
                    if let Some(state) = self.world.states.get_mut(host) {
                        state.murky = true;
                    }
                    if self.planning() {
                        let why = format!(
                            "which tasks come here is only known when it runs, because {why}"
                        );
                        self.show(host, &task.label(), model::Change::Unknown, Some(why), None);
                        self.out.check.warnings.push(format!(
                            "`{}` pulls in tasks that are only known when it runs.",
                            task.label()
                        ));
                    }
                    continue;
                }
                Err(e) => {
                    self.fail(host, &task.label(), &e.to_string());
                    continue;
                }
            };
            for one in list {
                let key = format!(
                    "{}|{}|{:?}|{}",
                    one.name,
                    one.from,
                    one.item,
                    one.maybe.is_some()
                );
                match batches
                    .iter_mut()
                    .find(|b| b.key == key && b.index == one.index)
                {
                    Some(b) => b.hosts.push(host.clone()),
                    None => batches.push(Batch {
                        key,
                        name: one.name,
                        from: one.from,
                        item: one.item,
                        index: one.index,
                        maybe: one.maybe,
                        hosts: vec![host.clone()],
                    }),
                }
            }
        }
        batches.sort_by_key(|b| b.index);
        for batch in batches {
            let mut ways = task.from.clone();
            // Its own `vars` reach the tasks inside. Its own `when` does not.
            ways.vars = task.ways.vars.clone();
            if let (Some(item), Some(repeat)) = (&batch.item, &task.repeat) {
                let mut fixed = serde_json::Map::new();
                fixed.insert(repeat.item.clone(), item.clone());
                if let Some(index) = &repeat.index {
                    fixed.insert(index.clone(), json!(batch.index));
                }
                ways.fixed.push(Arc::new(fixed));
            }
            let reader = Reader {
                settings: &self.world.book.settings,
            };
            let id = format!("{}/{}/{}", task.id, batch.index, batch.name);
            let deep = id.matches('/').count() / 3;
            let read = if let Does::Tasks { .. } = task.does {
                reader
                    .tasks_file(&task.place, &batch.name)
                    .and_then(|path| {
                        let place = book::Place {
                            dir: path.parent().unwrap_or(&task.place.dir).to_path_buf(),
                            ..task.place.clone()
                        };
                        reader.file(&path, &place, &ways, &id, deep)
                    })
            } else {
                reader
                    .role(&batch.name, &task.place, deep)
                    .and_then(|role| {
                        if !role.parents.is_empty() {
                            return jinja::unsupported(
                                "a role with dependencies inside `include_role` is not done (yet)",
                            );
                        }
                        let handlers = reader.role_handlers(&role, &task.place, &ways, &id)?;
                        self.world.add_handlers(handlers);
                        if let Does::Role { args } = &task.does {
                            if args.contains_key("public") {
                                self.world.expose(Arc::clone(&role));
                            }
                        }
                        reader.role_tasks(&role, &batch.from, &task.place, &ways, &id, deep)
                    })
            };
            match (read, batch.maybe) {
                (Ok(tasks), None) => self.list(&tasks, &batch.hosts),
                (Ok(tasks), Some(why)) => self.perhaps(&tasks, &batch.hosts, &why),
                (Err(Bad::Unsupported(why)), _) => self.refuse(why),
                (Err(_), Some(_)) => {}
                (Err(e), None) => {
                    for host in &batch.hosts {
                        self.fail(host, &task.label(), &e.to_string());
                    }
                }
            }
        }
    }

    fn fail(&mut self, host: &str, name: &str, why: &str) {
        if self.maybe.is_none() {
            let why = why.trim_end_matches('.');
            self.out
                .stops
                .push(format!("`{name}` on {host} stops, because {why}."));
            if let Some(state) = self.world.states.get_mut(host) {
                state.failed = true;
            }
        }
    }

    fn show(
        &mut self,
        host: &str,
        name: &str,
        change: model::Change,
        why: Option<String>,
        lock: Option<model::TaskLock>,
    ) {
        let task = model::Task {
            name: name.to_string(),
            change,
            why,
            lock,
        };
        match self.out.check.hosts.iter_mut().find(|(h, _)| h == host) {
            Some((_, list)) => list.push(task),
            None => self.out.check.hosts.push((host.to_string(), vec![task])),
        }
    }

    fn module(&mut self, task: &Task, hosts: &[String]) {
        let once = match self.world.once(task, &hosts[0]) {
            Ok(once) => once,
            Err(e) => return self.bad(e),
        };
        let on: Vec<String> = if once {
            vec![hosts[0].clone()]
        } else {
            hosts.to_vec()
        };
        if let Err(e) = self.world.reach_delegates(task, &on) {
            return self.bad(e);
        }
        let mut results = Vec::new();
        for some in on.chunks(20) {
            let (world, maybe) = (&*self.world, &self.maybe);
            let part: Vec<_> = std::thread::scope(|s| {
                let all: Vec<_> = some
                    .iter()
                    .map(|host| s.spawn(move || world.perform(task, host, maybe.clone())))
                    .collect();
                all.into_iter()
                    .map(|t| t.join().unwrap_or_else(|_| one::Outcome::broken()))
                    .collect()
            });
            results.extend(part);
        }
        for (host, got) in on.iter().zip(results) {
            self.settle(
                task,
                host,
                got,
                if once {
                    hosts
                } else {
                    std::slice::from_ref(host)
                },
            );
        }
    }

    /// Put what one host gave back where it belongs.
    fn settle(&mut self, task: &Task, host: &str, got: one::Outcome, keep_for: &[String]) {
        if let Some(why) = got.refused {
            return self.refuse(format!(
                "`{}` can not be done by Molda, because {why}.",
                got.name
            ));
        }
        for line in &got.notes {
            (self.log)(&format!("{host}: {}", crate::redact::line(line)));
        }
        for name in keep_for {
            if let Some(state) = self.world.states.get_mut(name) {
                if let Some(register) = &task.register {
                    state.set.insert(register.clone(), got.register.clone());
                }
                state.set.extend(got.set.clone());
                state.known.extend(got.facts.clone());
                state.included.extend(got.included.clone());
                state.murky |= got.murky;
            }
        }
        if self.planning() {
            if let Some(state) = self.world.states.get_mut(&got.on) {
                state.touched.extend(got.touched);
            }
        }
        if got.skipped {
            return;
        }
        let lock = (!got.gone.is_empty()).then(|| model::TaskLock {
            id: task.id.clone(),
            gone: got
                .gone
                .iter()
                .map(|g| {
                    if got.quiet || vault::hide(g) != *g {
                        sha::of(g.as_bytes())
                    } else {
                        g.clone()
                    }
                })
                .collect(),
        });
        let changed = got.change != model::Change::None;
        if self.planning() {
            self.show(host, &got.name, got.change, got.why.clone(), lock);
        } else {
            let word = match (&got.failed, changed) {
                (Some(_), _) if got.lenient => "went wrong, which the playbook allows",
                (Some(_), _) => "went wrong",
                (None, true) => "changed",
                (None, false) => "ok",
            };
            (self.log)(&format!("{host}: {} · {word}", got.name));
        }
        if let Some(why) = &got.failed {
            if got.gone_dead {
                if let Some(state) = self.world.states.get_mut(host) {
                    state.lost = true;
                    state.trouble = why.clone();
                }
                return;
            }
            if !got.lenient {
                for name in keep_for.iter().filter(|n| *n != host) {
                    if let Some(state) = self.world.states.get_mut(name) {
                        state.failed = true;
                    }
                }
                if let Some(state) = self.world.states.get_mut(host) {
                    state
                        .set
                        .insert("ansible_failed_result".into(), got.register.clone());
                    state.set.insert(
                        "ansible_failed_task".into(),
                        json!({"name": got.name, jinja::PARTIAL: true}),
                    );
                }
                self.fail(host, &got.name, why);
            }
            return;
        }
        if changed && !task.notify.is_empty() {
            let unsure = got.change == model::Change::Unknown || self.maybe.is_some();
            if let Err(e) = self.world.notify(task, host, unsure) {
                self.bad(e);
            }
        }
    }

    /// Run the handlers that were asked for, in the order they were written.
    fn flush(&mut self, hosts: &[String]) {
        for _ in 0..50 {
            let handlers = self.world.handlers.clone();
            let mut any = false;
            for handler in &handlers {
                let (mut sure, mut unsure) = (Vec::new(), Vec::new());
                for host in self.live(hosts) {
                    let Some(state) = self.world.states.get_mut(&host) else {
                        continue;
                    };
                    if let Some(at) = state.notified.iter().position(|(id, _)| *id == handler.id) {
                        if state.notified.remove(at).1 {
                            unsure.push(host)
                        } else {
                            sure.push(host)
                        }
                    }
                }
                any |= !sure.is_empty() || !unsure.is_empty();
                if !sure.is_empty() {
                    self.task(handler, &sure);
                }
                if !unsure.is_empty() {
                    self.perhaps(
                        std::slice::from_ref(handler),
                        &unsure,
                        "only if the step before it changes something",
                    );
                }
                if self.stopped() {
                    return;
                }
            }
            if !any {
                return;
            }
        }
    }
}

/// `serial: 2`, `serial: 30%`, or a list of those.
fn batches<'a>(hosts: &'a [String], serial: &[Value]) -> Result<Vec<&'a [String]>, Bad> {
    if serial.is_empty() || hosts.is_empty() {
        return Ok(vec![hosts]);
    }
    let mut out = Vec::new();
    let (mut rest, mut i) = (hosts, 0);
    while !rest.is_empty() {
        let size = &serial[i.min(serial.len() - 1)];
        let written = jinja::text(size);
        let n = match written.strip_suffix('%') {
            Some(p) => p
                .trim()
                .parse::<usize>()
                .ok()
                .map(|p| (hosts.len() * p / 100).max(1)),
            None => written
                .parse::<usize>()
                .ok()
                .map(|n| if n == 0 { hosts.len() } else { n }),
        };
        let Some(n) = n else {
            return jinja::unsupported("`serial` made out of a value is not done (yet)");
        };
        let (now, later) = rest.split_at(n.min(rest.len()));
        out.push(now);
        rest = later;
        i += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_hosts_into_batches() {
        let hosts: Vec<String> = (0..5).map(|n| n.to_string()).collect();
        let sizes = |s: &[Value]| {
            batches(&hosts, s)
                .expect("it cuts")
                .iter()
                .map(|b| b.len())
                .collect::<Vec<_>>()
        };
        assert_eq!(sizes(&[]), [5]);
        assert_eq!(sizes(&[json!(2)]), [2, 2, 1]);
        assert_eq!(sizes(&[json!("40%")]), [2, 2, 1]);
        assert_eq!(sizes(&[json!(1), json!(3)]), [1, 3, 1]);
        assert!(batches(&hosts, &[json!("{{ n }}")]).is_err());
    }
}
