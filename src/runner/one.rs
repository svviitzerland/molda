//! One task on one host, from its conditions to what it leaves behind.

use super::act::{Act, Done, Given, Touched, Vars};
use super::book::{Does, Loop, Place, Task};
use super::jinja::{Bad, Eval, Names, OPEN, PARTIAL, later, text, unmarked, unsupported, wrong};
use super::shell::Reach;
use super::world::{Scope, World, conditions, flag, read_vars, root};
use super::{files, filters, mysql, sha, system, vault, world};
use crate::model::Change;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::time::Duration;

/// What one task did, or would do, on one host.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub name: String,
    /// The host the work was done on, which `delegate_to` can change.
    pub on: String,
    pub change: Change,
    pub why: Option<String>,
    pub gone: Vec<String>,
    /// Molda can not do this, so nothing may run.
    pub refused: Option<String>,
    pub failed: Option<String>,
    /// The playbook said a failure is fine.
    pub lenient: bool,
    /// The host stopped answering.
    pub gone_dead: bool,
    pub skipped: bool,
    /// It may have set names nobody can list yet.
    pub murky: bool,
    pub quiet: bool,
    pub register: Value,
    pub set: Vars,
    pub facts: Vars,
    pub included: Vars,
    pub touched: Vec<Touched>,
    pub notes: Vec<String>,
}

impl Outcome {
    pub fn broken() -> Outcome {
        Outcome {
            name: "a task".into(),
            refused: Some("Molda itself fell over, which is a bug".into()),
            ..Outcome::default()
        }
    }

    fn refuse(mut self, why: String) -> Outcome {
        self.refused = Some(why);
        self
    }
}

/// A step the plan could not run may have changed anything at all.
const ANYTHING: Touched = Touched::Other("anything");

fn skipped(why: &str) -> Value {
    json!({"changed": false, "skipped": true, "skip_reason": why})
}

/// Could this take something away, judged from what was written.
fn may_take(module: &str, args: &Vars) -> bool {
    let on = |key: &str| {
        args.get(key)
            .is_some_and(|v| super::jinja::is_later(v).is_some() || filters::to_bool(v))
    };
    let state = args.get("state").is_some_and(|v| {
        super::jinja::is_later(v).is_some()
            || matches!(
                text(v).as_str(),
                "absent" | "removed" | "unmounted" | "absent_keep_mountpoint"
            )
    });
    state
        || on("exclusive")
        || on("autoremove")
        || on("delete")
        || (module == "git" && on("force"))
        || (module == "mysql_replication"
            && args
                .get("mode")
                .is_some_and(|m| text(m).starts_with("reset")))
        || args
            .get("upgrade")
            .is_some_and(|v| !matches!(text(v).as_str(), "no" | "False" | "false"))
}

/// Something in a template that Molda does not do, looked for in the text
/// itself and in every value it leans on.
fn gap(scope: &Scope<'_>, value: &Value, bare: bool, seen: &mut Vec<String>) -> Option<String> {
    let text = match value {
        Value::Array(list) => return list.iter().find_map(|v| gap(scope, v, bare, seen)),
        Value::Object(map) => return map.values().find_map(|v| gap(scope, v, bare, seen)),
        // Without braces it is only a template where a condition stands.
        Value::String(text) if bare || text.contains("{{") || text.contains("{%") => text,
        _ => return None,
    };
    filters::missing(scope, text).or_else(|| {
        filters::names_in(text).into_iter().find_map(|name| {
            if seen.contains(&name) {
                return None;
            }
            seen.push(name.clone());
            match scope.raw(&name) {
                // Only what a playbook wrote is a template.
                Ok(Some((value, true))) => gap(scope, &value, false, seen),
                _ => None,
            }
        })
    })
}

impl World<'_> {
    pub fn perform(&self, task: &Task, host: &str, maybe: Option<String>) -> Outcome {
        let out = self.attempt(task, host, maybe);
        // What could not be worked out yet could still hold something Molda
        // does not do, and halfway through a run is too late to find out.
        if self.planning() && out.change == Change::Unknown && out.refused.is_none() {
            let mut said = task.ways.when.clone();
            let ways = &task.ways;
            let mut seen = Vec::new();
            said.extend(
                [&task.changed_when, &task.failed_when, &task.until]
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            let scope = Scope::task(self, host, task);
            if let Some(why) = said.iter().find_map(|v| gap(&scope, v, true, &mut seen)) {
                return out.refuse(why);
            }
            said.clear();
            said.extend(
                [&ways.delegate, &ways.user, &ways.root]
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            said.extend(ways.environment.iter().cloned());
            said.extend(task.repeat.as_ref().map(|r| r.over.clone()));
            if let Does::Module { name, args, free } = &task.does {
                said.extend(args.values().cloned());
                said.extend(free.iter().map(|f| json!(f)));
                let src = args
                    .get("src")
                    .and_then(Value::as_str)
                    .filter(|_| name == "template");
                let path = src.and_then(|s| scope.file("templates", s));
                said.extend(
                    path.and_then(|p| vault::read_text(&p).ok())
                        .map(Value::String),
                );
            }
            if let Some(why) = said.iter().find_map(|v| gap(&scope, v, false, &mut seen)) {
                return out.refuse(why);
            }
        }
        out
    }

    fn attempt(&self, task: &Task, host: &str, maybe: Option<String>) -> Outcome {
        let mut out = Outcome {
            name: task.label(),
            on: host.to_string(),
            ..Outcome::default()
        };
        let scope = Scope::task(self, host, task);
        if let Ok(name) = Eval::new(&scope).fill(&json!(out.name)) {
            out.name = text(&name);
        }
        // When it is not sure whether to keep quiet, it keeps quiet.
        out.quiet = task
            .ways
            .quiet
            .as_ref()
            .is_some_and(|q| flag(&scope, q).unwrap_or(true));
        match task.ways.ignore_errors.as_ref().map(|v| flag(&scope, v)) {
            None => {}
            Some(Ok(yes)) => out.lenient = yes,
            Some(Err(Bad::Unknown(_))) => out.lenient = self.planning(),
            Some(Err(e)) => return out.refuse(e.to_string()),
        }

        let Some(repeat) = &task.repeat else {
            let one = self.single(task, host, scope, maybe, out);
            return one;
        };
        let list = match items(&scope, repeat, &task.place) {
            Ok(list) => list,
            Err(e) => {
                // A task that is not wanted may well loop over nothing.
                if matches!(conditions(&scope, &task.ways.when), Ok(false)) {
                    out.skipped = true;
                    out.register = skipped("Conditional result was False");
                    return out;
                }
                let args = match &task.does {
                    Does::Module { name, args, .. } => may_take(name, args),
                    _ => false,
                };
                if let (Bad::Unknown(why), Does::Module { name, .. }) = (&e, &task.does) {
                    if name == "include_vars" {
                        if !self.states.get(host).is_some_and(|s| s.unborn) {
                            return out.refuse(format!(
                                "which values it brings has to be known before the run, and {why}"
                            ));
                        }
                        out.murky = true;
                    }
                }
                return match e {
                    Bad::Unsupported(why) => out.refuse(why),
                    Bad::Unknown(why) if self.planning() => self.unsure(out, why, args),
                    e => failed(out, e.to_string(), maybe),
                };
            }
        };
        if list.is_empty() {
            out.skipped = true;
            out.register = json!({"changed": false, "skipped": true, "skipped_reason": "No items in the list", "results": []});
            return out;
        }

        let mut results = Vec::new();
        let (mut whys, mut bad, mut all_skipped, mut open) = (Vec::new(), Vec::new(), true, false);
        let count = list.len();
        for (index, item) in list.iter().enumerate() {
            let mut scope = Scope::task(self, host, task);
            // What one round sets, the next one can build on.
            for (name, value) in &out.set {
                scope.own.insert(name.clone(), value.clone());
            }
            scope.item(repeat, index, item);
            if index > 0 && !self.planning() {
                if let Some(pause) = &repeat.pause {
                    let secs = Eval::new(&scope)
                        .fill(pause)
                        .ok()
                        .and_then(|v| text(&v).parse::<f64>().ok())
                        .unwrap_or(0.0);
                    std::thread::sleep(Duration::from_secs_f64(secs.clamp(0.0, 3600.0)));
                }
            }
            let blank = Outcome {
                name: out.name.clone(),
                on: out.on.clone(),
                quiet: out.quiet,
                lenient: out.lenient,
                ..Outcome::default()
            };
            let one = self.single(task, host, scope, maybe.clone(), blank);
            if one.refused.is_some() {
                return one;
            }
            let mut result = one.register.clone();
            if let Value::Object(map) = &mut result {
                open |= map.contains_key(OPEN);
                map.insert(repeat.item.clone(), item.clone());
                map.insert("ansible_loop_var".into(), json!(repeat.item));
            }
            results.push(result);
            all_skipped &= one.skipped;
            out.on = one.on;
            out.change = out.change.or_stronger(one.change);
            if one.change != Change::None {
                whys.extend(one.why);
            }
            for g in one.gone {
                if !out.gone.contains(&g) {
                    out.gone.push(g);
                }
            }
            out.set.extend(one.set);
            out.facts.extend(one.facts);
            out.included.extend(one.included);
            out.murky |= one.murky;
            out.touched.extend(one.touched);
            out.notes.extend(one.notes);
            bad.extend(one.failed);
            if one.gone_dead {
                out.gone_dead = true;
                break;
            }
        }
        out.skipped = all_skipped;
        let changed = whys.len();
        whys.dedup();
        out.why = match whys.len() {
            0 => None,
            1 => whys.pop(),
            n => {
                let more = if n > 3 {
                    format!(", and {} more", n - 3)
                } else {
                    String::new()
                };
                Some(format!(
                    "{changed} of {count}. {}{more}",
                    whys.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
                ))
            }
        };
        let mut all = json!({"results": results, "msg": "All items completed", "changed": out.change != Change::None, "failed": !bad.is_empty()});
        if all_skipped {
            all["skipped"] = json!(true);
        }
        if out.change == Change::Unknown {
            if let Some(map) = all.as_object_mut() {
                map.shift_remove("changed");
            }
        }
        if open || out.change == Change::Unknown {
            all[OPEN] = json!("it is only known once the step has run");
        }
        out.register = all;
        if !bad.is_empty() {
            bad.dedup();
            out.failed = Some(bad.join(". "));
        }
        out
    }

    /// A step whose outcome nobody can know before the run.
    fn unsure(&self, mut out: Outcome, why: String, takes: bool) -> Outcome {
        out.change = Change::Unknown;
        out.why = Some(why.clone());
        if takes && !self.is_new(&out.on) {
            out.gone = vec!["*".into()];
        }
        out.register = json!({OPEN: why});
        out.touched.push(ANYTHING);
        out
    }

    /// On a machine made a moment ago nothing is anybody's to lose.
    fn is_new(&self, host: &str) -> bool {
        self.fresh
            .born
            .iter()
            .chain(&self.fresh.unborn)
            .any(|h| h == host)
    }

    fn single(
        &self,
        task: &Task,
        host: &str,
        mut scope: Scope<'_>,
        mut maybe: Option<String>,
        mut out: Outcome,
    ) -> Outcome {
        let Does::Module {
            name: module,
            args,
            free,
        } = &task.does
        else {
            return out.refuse("that is not a module".into());
        };
        let planning = self.planning();
        match conditions(&scope, &task.ways.when) {
            Ok(true) => {}
            Ok(false) => {
                out.skipped = true;
                out.register = skipped("Conditional result was False");
                return out;
            }
            Err(Bad::Unknown(why)) if planning => {
                maybe = maybe.or(Some(format!("only if a condition holds, and {why}")))
            }
            Err(Bad::Unsupported(why)) => return out.refuse(why),
            Err(e) => return failed(out, e.to_string(), maybe),
        }

        // Everything the task says about how to do it.
        let ways = &task.ways;
        #[allow(clippy::type_complexity)]
        let mut setup = || -> Result<(Option<String>, Vec<(String, String)>, bool, bool), Bad> {
            if let Some(to) = &ways.delegate {
                out.on = text(&Eval::new(&scope).fill(to)?);
            }
            let mut env = Vec::new();
            for part in &ways.environment {
                match Eval::new(&scope).fill(part)? {
                    Value::Object(map) => {
                        for (key, value) in map {
                            if key.is_empty()
                                || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            {
                                return wrong(format!(
                                    "`{key}` can not be the name of a setting in `environment`"
                                ));
                            }
                            env.push((key, text(&value)));
                        }
                    }
                    Value::Null => {}
                    Value::String(s) if s.is_empty() => {}
                    _ => return wrong("`environment` is not a map"),
                }
            }
            let user = if out.on == host {
                root(&scope, ways)?
            } else {
                root(&Scope::task(self, &out.on, task), ways)?
            };
            let mode = ways
                .check_mode
                .as_ref()
                .map(|v| flag(&scope, v))
                .transpose()?;
            // The playbook says it is safe to run while checking, and that it
            // changes nothing. Only both together are good enough for a plan.
            let harmless = mode == Some(false)
                && matches!(module.as_str(), "command" | "shell" | "raw")
                && matches!(&task.changed_when, Some(Value::Bool(false)))
                && maybe.is_none();
            Ok((user, env, harmless, mode == Some(true)))
        };
        let (user, env, harmless, only_look) = match setup() {
            Ok(got) => got,
            Err(Bad::Unsupported(why)) => return out.refuse(why),
            Err(Bad::Unknown(why)) if planning => {
                return self.unsure(out, why, may_take(module, args));
            }
            Err(e) => return failed(out, e.to_string(), maybe),
        };

        // Here, and not on the server.
        if let Some(got) = self.at_home(task, module, args, &scope, &mut out) {
            return self.finish(task, scope, got, out, maybe, false);
        }

        let Some(state) = self.states.get(&out.on) else {
            let why = format!("there is no line to {}", out.on);
            return failed(out, why, maybe);
        };
        let Some(line) = &state.line else {
            let why = format!("{} could not be reached. {}", out.on, state.trouble);
            return failed(out, why, maybe);
        };

        // Each argument on its own, so one unknown does not hide the others.
        let (mut filled, mut unknown) = (Vars::new(), None);
        for (key, value) in args {
            match Eval::new(&scope).fill(value) {
                Ok(v) => {
                    filled.insert(key.clone(), v);
                }
                Err(Bad::Unknown(why)) if planning => {
                    filled.insert(key.clone(), later(&why));
                    unknown = Some(why);
                }
                Err(Bad::Unsupported(why)) => return out.refuse(why),
                Err(e) => return failed(out, e.to_string(), maybe),
            }
        }
        let bare = match free.as_ref().map(|f| Eval::new(&scope).fill(&json!(f))) {
            None => None,
            Some(Ok(v)) => Some(text(&v)),
            Some(Err(Bad::Unknown(why))) if planning => {
                unknown = Some(why);
                None
            }
            Some(Err(Bad::Unsupported(why))) => return out.refuse(why),
            Some(Err(e)) => return failed(out, e.to_string(), maybe),
        };

        let quiet = out.quiet;
        let on = out.on.clone();
        let say = move |gone: &str| {
            let name = if quiet || vault::hide(gone) != gone {
                sha::of(gone.as_bytes())
            } else {
                gone.to_string()
            };
            self.is_new(&on)
                || self
                    .agreed
                    .is_some_and(|list| world::agreed(list, host, &task.id, &name))
        };
        let fill = |body: &str| Eval::new(&scope).file(body);
        let plan = (planning && !harmless) || only_look;
        let nowhere = super::shell::Host::new(host, Reach::Nowhere);
        let act = Act {
            host: if unknown.is_some() { &nowhere } else { line },
            facts: &state.facts,
            user,
            env,
            place: &task.place,
            plan,
            touched: if plan { &state.touched } else { &[] },
            agreed: &say,
            fill: &fill,
            notes: RefCell::default(),
        };
        let takes = may_take(module, &filled);

        if let Some(why) = unknown {
            // The words it uses can still be checked, and a word Molda does not
            // know has to come out now and not halfway through a run.
            if !matches!(module.as_str(), "command" | "shell" | "raw") {
                if let Err(Bad::Unsupported(gap)) = dispatch(&act, module, bare, filled) {
                    if gap.contains(&format!("in `{module}` is not done")) {
                        return out.refuse(gap);
                    }
                }
            }
            return self.unsure(out, why, takes);
        }

        let (tries, pause) = if task.until.is_some() || task.retries.is_some() {
            let number = |v: &Option<Value>, or: u64| -> u64 {
                v.as_ref()
                    .and_then(|v| Eval::new(&scope).fill(v).ok())
                    .and_then(|v| text(&v).trim().parse().ok())
                    .unwrap_or(or)
            };
            (number(&task.retries, 3), number(&task.delay, 5))
        } else {
            (0, 0)
        };
        let mut got = dispatch(&act, module, bare.clone(), filled.clone());
        if !plan {
            for _ in 0..tries {
                let done = match (&got, &task.until) {
                    (Err(Bad::Unsupported(_)), _) => true,
                    (Err(_), _) => false,
                    (Ok(done), None) => done.result.get("failed") != Some(&json!(true)),
                    (Ok(done), Some(until)) => {
                        let mut inner = Scope::task(self, host, task);
                        inner.own = scope.own.clone();
                        if let Some(register) = &task.register {
                            inner.own.insert(register.clone(), registered(done, false));
                        }
                        match conditions(&inner, &as_list(until)) {
                            Ok(yes) => yes,
                            Err(Bad::Unsupported(why)) => return out.refuse(why),
                            Err(_) => false,
                        }
                    }
                };
                if done {
                    break;
                }
                std::thread::sleep(Duration::from_secs(pause));
                got = dispatch(&act, module, bare.clone(), filled.clone());
            }
        }
        out.notes = act.notes.take();
        drop(act);

        match got {
            Ok(mut done) => {
                if self.is_new(&out.on) && !done.gone.is_empty() {
                    done.gone.clear();
                }
                let command = matches!(module.as_str(), "command" | "shell" | "raw");
                if command && plan && done.change != Change::None {
                    done.touched.push(ANYTHING);
                }
                if let Some(register) = &task.register {
                    scope.own.insert(register.clone(), Value::Null);
                }
                let mut got = self.finish(task, scope, done, out, maybe, plan);
                // A question that is asked in a plan as well may well be about
                // something a step before this one brings.
                if planning && !state.touched.is_empty() && task.ways.ignore_errors.is_none() {
                    if let Some(why) = got.failed.take() {
                        got = self.unsure(got, format!("as the server is now it would stop, because {why}. A step before this one may change that"), takes);
                        if harmless {
                            got.touched.clear();
                        }
                    }
                }
                got
            }
            Err(Bad::Unsupported(why)) => out.refuse(why),
            Err(Bad::Unknown(why)) if planning => self.unsure(out, why, takes),
            Err(e) => {
                let why = e.to_string();
                if why.starts_with("the line to ") {
                    out.gone_dead = !ways
                        .ignore_unreachable
                        .as_ref()
                        .is_some_and(|v| flag(&scope, v).unwrap_or(false));
                    out.lenient = !out.gone_dead;
                    return failed(out, why, None);
                }
                // The plan sees the server as it is now. Steps before this one
                // may put right what is in the way.
                if planning && matches!(e, Bad::Wrong(_)) && !state.touched.is_empty() {
                    return self.unsure(out, format!("as the server is now it would stop, because {why}. A step before this one may change that"), takes);
                }
                // `failed_when` can still call it fine.
                // The number these give for a file that is not there.
                let lost = matches!(
                    module.as_str(),
                    "replace" | "lineinfile" | "blockinfile" | "ini_file"
                ) && why.contains("is not there");
                let mut done = Done::same().with("failed", true).with("msg", why);
                if lost {
                    done = done.with("rc", 257);
                }
                done.result.insert(PARTIAL.into(), json!(true));
                self.finish(task, scope, done, out, maybe, plan)
            }
        }
    }

    /// Put `changed_when` and `failed_when` over what the module said.
    fn finish(
        &self,
        task: &Task,
        mut scope: Scope<'_>,
        done: Done,
        mut out: Outcome,
        maybe: Option<String>,
        plan: bool,
    ) -> Outcome {
        let mut change = done.change;
        let mut why = done.why.clone();
        let mut bad = done.result.get("failed") == Some(&json!(true));
        let mut result = registered(&done, plan);
        // These never say a number when all is well, so asking whether there is
        // one has a plain answer.
        if let (Does::Module { name, .. }, Some(mark)) = (&task.does, result.get_mut(PARTIAL)) {
            if matches!(
                name.as_str(),
                "replace"
                    | "lineinfile"
                    | "blockinfile"
                    | "ini_file"
                    | "file"
                    | "copy"
                    | "template"
            ) {
                *mark = json!(["rc"]);
            }
        }
        let mut judge = |what: &Option<Value>| -> Result<Option<bool>, Bad> {
            let Some(what) = what else { return Ok(None) };
            if let Some(register) = &task.register {
                scope.own.insert(register.clone(), result.clone());
            }
            // A list means all of it, for both.
            conditions(&scope, &as_list(what)).map(Some)
        };
        match judge(&task.changed_when) {
            Ok(None) => {}
            Ok(Some(true)) => {
                if change == Change::None || change == Change::Unknown {
                    change = Change::Update;
                }
            }
            Ok(Some(false)) => {
                if change != Change::None && plan {
                    why = Some("the playbook says it changes nothing".into());
                }
                change = Change::None;
            }
            Err(Bad::Unknown(_)) if self.planning() => {
                if change != Change::None {
                    change = Change::Unknown;
                }
            }
            Err(Bad::Unsupported(gap)) => return out.refuse(gap),
            Err(e) => return failed(out, format!("in `changed_when`, {e}"), maybe),
        }
        match judge(&task.failed_when) {
            Ok(None) => {}
            Ok(Some(says)) => bad = says,
            Err(Bad::Unknown(_)) if self.planning() => bad = false,
            Err(Bad::Unsupported(gap)) => {
                // What went wrong first is what a person needs to hear.
                let why = match done.result.get("msg") {
                    Some(msg) if bad && !out.quiet => format!("{gap}. Before that, {}", text(msg)),
                    _ => gap,
                };
                return out.refuse(why);
            }
            Err(e) => return failed(out, format!("in `failed_when`, {e}"), maybe),
        }
        if let Value::Object(map) = &mut result {
            map.insert("failed".into(), json!(bad));
            if change == Change::Unknown {
                map.shift_remove("changed");
                map.insert(OPEN.into(), json!("it is only known once the step has run"));
            } else {
                map.insert("changed".into(), json!(change != Change::None));
            }
        }
        out.gone = done.gone;
        out.facts = done.facts;
        out.touched = done.touched;
        if bad {
            let why = done
                .result
                .get("msg")
                .map(text)
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "`failed_when` says so".into());
            let why = if out.quiet {
                "it went wrong, and `no_log` keeps the reason quiet".into()
            } else {
                why
            };
            out.register = result;
            out.change = change;
            return failed(out, why, maybe);
        }
        if let (Some(perhaps), true) = (&maybe, change != Change::None) {
            change = Change::Unknown;
            why = Some(match why {
                Some(why) => format!("{perhaps}. {why}"),
                None => perhaps.clone(),
            });
        }
        if maybe.is_some() {
            out.murky |= !out.included.is_empty();
            // It may be skipped, and then none of this is so.
            result = json!({OPEN: "the step may not run at all"});
            for (_, value) in out
                .set
                .iter_mut()
                .chain(out.included.iter_mut())
                .chain(out.facts.iter_mut())
            {
                *value = later("it is set by a step that may not run");
            }
        }
        out.register = result;
        out.change = change;
        out.why = if out.quiet {
            why.map(|_| "`no_log` keeps the details quiet".into())
        } else {
            why
        };
        out
    }

    /// The modules that never leave this machine.
    fn at_home(
        &self,
        task: &Task,
        module: &str,
        args: &Vars,
        scope: &Scope<'_>,
        out: &mut Outcome,
    ) -> Option<Done> {
        let planning = self.planning();
        let got = match module {
            "set_fact" => set_fact(args, scope, planning, out),
            "debug" => debug(args, scope, out),
            "assert" => assert(args, scope),
            "fail" => Eval::new(scope)
                .fill(
                    &args
                        .get("msg")
                        .cloned()
                        .unwrap_or(json!("Failed as requested from task")),
                )
                .map(|msg| Done::same().with("failed", true).with("msg", msg)),
            "include_vars" => include_vars(args, scope, &task.place, out),
            "pause" => pause(args, scope, planning),
            _ => return None,
        };
        Some(match got {
            Ok(done) => done,
            Err(Bad::Unknown(why)) if planning => {
                if module == "include_vars" {
                    // Which names it sets is anybody's guess, so none is safe.
                    // On a server still to be made it is found out later, and
                    // before anything on it is changed.
                    if self.states.get(&out.on).is_some_and(|s| s.unborn) {
                        out.murky = true;
                    } else {
                        out.refused = Some(format!(
                            "which values it brings has to be known before the run, and {why}"
                        ));
                    }
                }
                Done::same().because(format!("not known before it runs, because {why}"))
            }
            Err(Bad::Unsupported(why)) => {
                out.refused = Some(why);
                Done::same()
            }
            Err(e) => Done::same().with("failed", true).with("msg", e.to_string()),
        })
    }
}

fn as_list(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(list) => list.clone(),
        one => vec![one.clone()],
    }
}

fn failed(mut out: Outcome, why: String, maybe: Option<String>) -> Outcome {
    if let Some(perhaps) = maybe {
        // It would only go wrong if it ran, and it may not run.
        out.change = Change::Unknown;
        out.why = Some(format!("{perhaps}. It would stop there, because {why}"));
        out.register = json!({OPEN: "the step may not run at all"});
        return out;
    }
    if !out.register.is_object() {
        out.register = json!({"changed": false, "failed": true, "msg": why, PARTIAL: true});
    }
    out.failed = Some(why);
    out
}

/// What `register` keeps.
fn registered(done: &Done, plan: bool) -> Value {
    let change = done.change;
    let mut map = done.result.clone();
    map.entry("failed").or_insert(json!(false));
    if change == Change::Unknown {
        map.insert(OPEN.into(), json!("it is only known once the step has run"));
    } else {
        map.insert("changed".into(), json!(change != Change::None));
        // A step that did not happen has not said all it will say.
        let mark = if plan && change != Change::None {
            OPEN
        } else {
            PARTIAL
        };
        map.insert(mark.into(), json!("it is only known once the step has run"));
    }
    Value::Object(map)
}

fn dispatch(
    act: &Act<'_>,
    module: &str,
    free: Option<String>,
    mut args: Vars,
) -> Result<Done, Bad> {
    // Without SELinux these words do nothing, in Ansible as well.
    let off = act
        .facts
        .known
        .get("selinux")
        .is_none_or(|s| s.get("status") == Some(&json!("disabled")));
    if off {
        for word in ["setype", "seuser", "serole", "selevel"] {
            args.shift_remove(word);
        }
    }
    let given = Given::new(module, args);
    match module {
        "file" => files::file(act, given),
        "copy" => files::copy(act, given),
        "template" => files::template(act, given),
        "lineinfile" => files::lineinfile(act, given),
        "blockinfile" => files::blockinfile(act, given),
        "replace" => files::replace(act, given),
        "ini_file" => files::ini_file(act, given),
        "rpm_key" => system::rpm_key(act, given),
        "find" => files::find(act, given),
        "mount" => system::mount(act, given),
        "selinux" => system::selinux(act, given),
        "pam_limits" => system::pam_limits(act, given),
        "mysql_user" => mysql::user(act, given),
        "mysql_db" => mysql::db(act, given),
        "mysql_replication" => mysql::replication(act, given),
        "mysql_variables" => mysql::variables(act, given),
        "stat" => files::stat(act, given),
        "slurp" => files::slurp(act, given),
        "tempfile" => files::tempfile(act, given),
        "get_url" => files::get_url(act, given),
        "unarchive" => files::unarchive(act, given),
        "package" | "apt" | "dnf" | "apk" | "pacman" => system::package(act, module, given),
        "service" | "systemd" => system::service(act, module, given),
        "command" | "shell" | "raw" => system::command(act, module, free, given),
        "user" => system::user(act, given),
        "group" => system::group(act, given),
        "authorized_key" => system::authorized_key(act, given),
        "cron" => system::cron(act, given),
        "sysctl" => system::sysctl(act, given),
        "hostname" => system::hostname(act, given),
        "timezone" => system::timezone(act, given),
        "getent" => system::getent(act, given),
        "package_facts" => system::package_facts(act, given),
        "setup" => system::setup(act, given),
        "apt_repository" => system::apt_repository(act, given),
        "deb822_repository" => system::deb822_repository(act, given),
        "git" => system::git(act, given),
        "wait_for" => system::wait_for(act, given),
        "wait_for_connection" => system::wait_for_connection(act, given),
        "reboot" => system::reboot(act, given),
        "ping" => {
            let mut given = given;
            let data = given.text(&["data"]).unwrap_or_else(|| "pong".into());
            given.done()?;
            act.ask("true")?.must("asking the server")?;
            Ok(Done::same().with("ping", data))
        }
        other => unsupported(format!("the module `{other}` is not one of Molda's (yet)")),
    }
}

fn set_fact(
    args: &Vars,
    scope: &Scope<'_>,
    planning: bool,
    out: &mut Outcome,
) -> Result<Done, Bad> {
    for (key, value) in args {
        if key == "cacheable" {
            if flag(scope, value)? {
                return unsupported("`cacheable` in `set_fact` is not done (yet)");
            }
            continue;
        }
        let key = text(&Eval::new(scope).fill(&json!(key))?);
        let value = match Eval::new(scope).fill(value) {
            Err(Bad::Unknown(why)) if planning => later(&why),
            got => got?,
        };
        if value != json!(super::jinja::OMIT) {
            out.set.insert(key, value);
        }
    }
    Ok(Done::same())
}

fn debug(args: &Vars, scope: &Scope<'_>, out: &mut Outcome) -> Result<Done, Bad> {
    if args.get("verbosity").is_some_and(|v| text(v) != "0") {
        return Ok(Done::same());
    }
    let shown = if let Some(var) = args.get("var") {
        let name = text(&Eval::new(scope).fill(var)?);
        let value = match Eval::new(scope).expression(&name)?.get() {
            Err(Bad::Undefined(_)) => "it is not set".to_string(),
            got => text(&unmarked(got?)),
        };
        format!("{name} is {value}")
    } else {
        text(&Eval::new(scope).fill(args.get("msg").unwrap_or(&json!("Hello world!")))?)
    };
    if !out.quiet {
        out.notes.push(shown.clone());
    }
    Ok(Done::same().with("msg", shown))
}

fn assert(args: &Vars, scope: &Scope<'_>) -> Result<Done, Bad> {
    let Some(that) = args.get("that") else {
        return wrong("`assert` was given nothing to check");
    };
    for one in as_list(that) {
        if !Eval::new(scope).truth(&one)? {
            let msg = match args.get("fail_msg").or_else(|| args.get("msg")) {
                Some(Value::Array(list)) => list.iter().map(text).collect::<Vec<_>>().join(" "),
                Some(msg) => text(&Eval::new(scope).fill(msg)?),
                None => format!("`{}` does not hold", text(&one)),
            };
            return Ok(Done::same()
                .with("failed", true)
                .with("msg", msg)
                .with("assertion", one)
                .with("evaluated_to", false));
        }
    }
    Ok(Done::same().with("msg", "All assertions passed"))
}

fn include_vars(
    args: &Vars,
    scope: &Scope<'_>,
    place: &Place,
    out: &mut Outcome,
) -> Result<Done, Bad> {
    for key in args.keys() {
        if !matches!(key.as_str(), "file" | "name") {
            return unsupported(format!("`{key}` in `include_vars` is not done (yet)"));
        }
    }
    let Some(file) = args.get("file") else {
        return wrong("`include_vars` names no file");
    };
    let file = text(&Eval::new(scope).fill(file)?);
    let Some(path) = place.file("vars", &file).filter(|p| p.is_file()) else {
        return wrong(format!("{file} is not in this folder"));
    };
    let vars = read_vars(&path)?;
    match args.get("name") {
        Some(name) => {
            let name = text(&Eval::new(scope).fill(name)?);
            out.included.insert(name, Value::Object(vars));
        }
        None => out.included.extend(vars),
    }
    Ok(Done::same())
}

fn pause(args: &Vars, scope: &Scope<'_>, planning: bool) -> Result<Done, Bad> {
    let mut secs = None;
    for (key, value) in args {
        let by = match key.as_str() {
            "seconds" => 1.0,
            "minutes" => 60.0,
            "prompt" | "echo" => continue,
            _ => return unsupported(format!("`{key}` in `pause` is not done (yet)")),
        };
        let n = text(&Eval::new(scope).fill(value)?);
        secs = Some(
            by * n
                .parse::<f64>()
                .map_err(|_| Bad::Wrong(format!("`{n}` is not a time to wait")))?,
        );
    }
    let Some(secs) = secs else {
        return unsupported("a `pause` that waits for a person is not done (yet)");
    };
    if !planning {
        std::thread::sleep(Duration::from_secs_f64(secs.clamp(0.0, 86_400.0)));
    }
    Ok(Done::same().because("it waits, and changes nothing"))
}

/// What a loop goes over, as finished values.
pub fn items(scope: &Scope<'_>, repeat: &Loop, place: &Place) -> Result<Vec<Value>, Bad> {
    let over = Eval::new(scope).fill(&repeat.over)?;
    let flat = |v: Value, deep: bool| {
        fn go(v: Value, deep: usize, out: &mut Vec<Value>) {
            match v {
                Value::Array(list) if deep > 0 => {
                    list.into_iter().for_each(|v| go(v, deep - 1, out))
                }
                other => out.push(other),
            }
        }
        let mut out = Vec::new();
        go(v, if deep { 50 } else { 2 }, &mut out);
        out
    };
    match repeat.kind.as_str() {
        "loop" => match over {
            Value::Array(list) => Ok(list),
            other => wrong(format!(
                "a `loop` needs a list, and this is `{}`",
                text(&other)
            )),
        },
        "items" => Ok(flat(over, false)),
        "flattened" => Ok(flat(over, true)),
        "list" => match over {
            Value::Array(list) => Ok(list),
            _ => wrong("`with_list` needs a list"),
        },
        "dict" => match over {
            Value::Object(map) => Ok(map
                .into_iter()
                .filter(|(k, _)| k != OPEN && k != PARTIAL)
                .map(|(key, value)| json!({"key": key, "value": value}))
                .collect()),
            _ => wrong("`with_dict` needs a map"),
        },
        "indexed_items" => Ok(flat(over, false)
            .into_iter()
            .enumerate()
            .map(|(i, v)| json!([i, v]))
            .collect()),
        "fileglob" => {
            let mut out = Vec::new();
            for pattern in as_list(&over) {
                let pattern = text(&pattern);
                let (dir, name) = pattern.rsplit_once('/').unwrap_or((".", &pattern));
                if dir.contains(['*', '?', '[']) || name.contains('[') {
                    return unsupported(
                        "a pattern in the folder of `with_fileglob` is not done (yet)",
                    );
                }
                let Some(dir) = place.file("files", dir) else {
                    continue;
                };
                let mut found: Vec<String> = std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.path().is_file() && fits(name, &e.file_name().to_string_lossy()))
                    .map(|e| e.path().display().to_string())
                    .collect();
                found.sort();
                out.extend(found.into_iter().map(Value::String));
            }
            Ok(out)
        }
        "subelements" => subelements(&over),
        "nested" | "cartesian" => {
            let mut out: Vec<Vec<Value>> = vec![Vec::new()];
            for part in as_list(&over) {
                let part = as_list(&part);
                out = out
                    .iter()
                    .flat_map(|head| {
                        part.iter().map(move |one| {
                            let mut row = head.clone();
                            row.push(one.clone());
                            row
                        })
                    })
                    .collect();
            }
            Ok(out.into_iter().map(Value::Array).collect())
        }
        "together" => {
            let lists: Vec<Vec<Value>> = as_list(&over).iter().map(as_list).collect();
            let most = lists.iter().map(Vec::len).max().unwrap_or(0);
            Ok((0..most)
                .map(|n| {
                    lists
                        .iter()
                        .map(|l| l.get(n).cloned().unwrap_or(Value::Null))
                        .collect()
                })
                .collect())
        }
        "first_found" => first_found(&over, &|f, n| place.file(f, n))
            .map(|f| f.into_iter().map(Value::String).collect()),
        other => unsupported(format!("`with_{other}` is not done (yet)")),
    }
}

/// Everything in a list inside each thing of a list, next to that thing.
fn subelements(over: &Value) -> Result<Vec<Value>, Bad> {
    let given = as_list(over);
    let (Some(from), Some(key)) = (given.first(), given.get(1)) else {
        return wrong("`with_subelements` needs a list and the name of a list in it");
    };
    let lenient = given
        .get(2)
        .is_some_and(|f| filters::to_bool(&f["skip_missing"]));
    let from: Vec<Value> = match from {
        Value::Object(map) => map.values().cloned().collect(),
        Value::Array(list) => list.clone(),
        _ => return wrong("`with_subelements` needs a list to start with"),
    };
    let key = text(key);
    let mut out = Vec::new();
    for one in from {
        if filters::to_bool(&one["skipped"]) {
            continue;
        }
        let mut at = Some(&one);
        for step in key.split('.') {
            if let Some(why) = at.and_then(|v| v.get(OPEN)).and_then(Value::as_str) {
                return Err(Bad::Unknown(why.to_string()));
            }
            at = at.and_then(|v| v.get(step));
        }
        match at {
            Some(Value::Array(list)) => out.extend(list.iter().map(|sub| json!([one, sub]))),
            None if lenient => {}
            _ => {
                return wrong(format!(
                    "`with_subelements` found no list `{key}` in one of them"
                ));
            }
        }
    }
    Ok(out)
}

/// `*` and `?`, for the name of one file.
fn fits(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) => a == b && go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    // A name with a dot in front has to be asked for by that dot.
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    go(
        &pattern.chars().collect::<Vec<_>>(),
        &name.chars().collect::<Vec<_>>(),
    )
}

pub fn first_found(
    over: &Value,
    find: &dyn Fn(&str, &str) -> Option<std::path::PathBuf>,
) -> Result<Option<String>, Bad> {
    let (mut names, mut paths, mut skip) = (Vec::new(), Vec::new(), false);
    for one in as_list(over) {
        match one {
            Value::Object(map) => {
                for (key, value) in &map {
                    match key.as_str() {
                        "files" => names.extend(as_list(value).iter().map(text)),
                        "paths" => paths.extend(as_list(value).iter().map(text)),
                        "skip" => skip = filters::to_bool(value),
                        _ => {
                            return unsupported(format!(
                                "`{key}` in `first_found` is not done (yet)"
                            ));
                        }
                    }
                }
            }
            Value::Array(list) => names.extend(list.iter().map(text)),
            other => names.push(text(&other)),
        }
    }
    for name in &names {
        if paths.is_empty() {
            // It is asked for by tasks of every kind, so every folder counts.
            let hit = ["files", "templates", "vars", "tasks"]
                .iter()
                .find_map(|f| find(f, name))
                .filter(|p| p.is_file());
            if let Some(hit) = hit {
                return Ok(Some(hit.display().to_string()));
            }
        }
        for dir in &paths {
            let whole = format!("{}/{name}", dir.trim_end_matches('/'));
            if let Some(hit) = find("files", &whole).filter(|p| p.is_file()) {
                return Ok(Some(hit.display().to_string()));
            }
        }
    }
    if skip {
        Ok(None)
    } else {
        wrong(format!(
            "none of these files is there, {}",
            names.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_fits_a_name() {
        assert!(fits("*.conf", "a.conf"));
        assert!(fits("a?c*", "abc"));
        assert!(!fits("*.conf", ".hidden.conf"));
        assert!(!fits("*.conf", "a.conf.bak"));
    }

    #[test]
    fn knows_what_could_take_something_away() {
        let args = |v: Value| v.as_object().cloned().unwrap_or_default();
        assert!(may_take("file", &args(json!({"state": "absent"}))));
        assert!(may_take("file", &args(json!({"state": later("x")}))));
        assert!(may_take("git", &args(json!({"force": true}))));
        assert!(!may_take("copy", &args(json!({"force": true}))));
        assert!(!may_take("package", &args(json!({"state": "present"}))));
    }
}
