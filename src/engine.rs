//! Running the tools that are already on the machine.
//!
//! Molda writes no HCL and speaks to no cloud. It runs `tofu` or `terraform`
//! and `ansible`, reads their JSON, and puts the answer on the map. Nothing here
//! applies anything until a person has said yes.

use crate::ansible;
use crate::link;
use crate::model::Map;
use crate::runner;
use crate::terraform;
use serde_json::Value;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A program on the PATH, if it is there.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// What is installed, found once and then remembered.
#[derive(Clone, Debug, Default)]
pub struct Tools {
    /// `tofu` is preferred, because it is the one that is still open.
    pub engine: Option<PathBuf>,
    pub engine_name: String,
    pub inventory: Option<PathBuf>,
    pub playbook: Option<PathBuf>,
}

impl Tools {
    pub fn find() -> Tools {
        let (engine, engine_name) = match which("tofu") {
            Some(p) => (Some(p), "tofu".to_string()),
            None => match which("terraform") {
                Some(p) => (Some(p), "terraform".to_string()),
                None => (None, String::new()),
            },
        };
        Tools {
            engine,
            engine_name,
            inventory: which("ansible-inventory"),
            playbook: which("ansible-playbook"),
        }
    }
}

/// Who configures the servers.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Which {
    /// Molda itself where it can, Ansible where it cannot.
    #[default]
    Auto,
    /// Molda's own runner, and nothing else.
    Molda,
    /// Whatever `ansible` is installed.
    Ansible,
}

impl std::str::FromStr for Which {
    type Err = String;

    fn from_str(word: &str) -> Result<Which, String> {
        match word {
            "auto" => Ok(Which::Auto),
            "molda" => Ok(Which::Molda),
            "ansible" => Ok(Which::Ansible),
            other => Err(format!("{other} is not one of auto, molda or ansible")),
        }
    }
}

/// A folder with infrastructure in it.
#[derive(Clone, Debug)]
pub struct Project {
    pub dir: PathBuf,
    pub tools: Tools,
    pub playbook: Option<PathBuf>,
    pub inventory: Option<PathBuf>,
    pub has_terraform: bool,
    /// Who does the configuring half.
    pub which: Which,
}

fn first_existing(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names.iter().map(|n| dir.join(n)).find(|p| p.exists())
}

fn any_file_with_extension(dir: &Path, ext: &str) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.path().extension().and_then(OsStr::to_str) == Some(ext))
        })
        .unwrap_or(false)
}

impl Project {
    pub fn open(dir: &Path) -> Project {
        let sub = |name: &str| {
            let d = dir.join(name);
            if d.is_dir() { Some(d) } else { None }
        };
        let ansible_dir = sub("ansible").or_else(|| sub("playbooks"));
        let look_in: Vec<PathBuf> = [Some(dir.to_path_buf()), ansible_dir]
            .into_iter()
            .flatten()
            .collect();

        let playbook = look_in.iter().find_map(|d| {
            first_existing(
                d,
                &[
                    "site.yml",
                    "site.yaml",
                    "playbook.yml",
                    "playbook.yaml",
                    "main.yml",
                    "deploy.yml",
                ],
            )
        });
        let inventory = look_in.iter().find_map(|d| {
            first_existing(
                d,
                &[
                    "inventory.ini",
                    "inventory.yml",
                    "inventory.yaml",
                    "inventory",
                    "hosts.ini",
                    "hosts.yml",
                    "hosts",
                ],
            )
        });
        let terraform_dir = sub("terraform").or_else(|| sub("infra"));
        let has_terraform = any_file_with_extension(dir, "tf")
            || terraform_dir
                .as_deref()
                .map(|d| any_file_with_extension(d, "tf"))
                .unwrap_or(false);

        Project {
            dir: dir.to_path_buf(),
            tools: Tools::find(),
            playbook,
            inventory,
            has_terraform,
            which: Which::default(),
        }
    }

    /// Where the engine should run, which may be a sub folder.
    pub fn engine_dir(&self) -> PathBuf {
        for name in ["terraform", "infra"] {
            let d = self.dir.join(name);
            if any_file_with_extension(&d, "tf") {
                return d;
            }
        }
        self.dir.clone()
    }
}

/// A line of output on its way to the interface.
pub type Log<'a> = &'a mut dyn FnMut(&str);

/// Run a program and hand every line of its output to `log`, then give back all
/// of standard output as one string.
fn run(
    program: &Path,
    args: &[&str],
    dir: &Path,
    env: &[(&str, &str)],
    log: Log,
) -> Result<String, String> {
    match run_out(program, args, dir, env, log)? {
        (out, None) => Ok(out),
        (_, Some(why)) => Err(why),
    }
}

/// The same, with what it said kept when it fails, next to why it failed.
fn run_out(
    program: &Path,
    args: &[&str],
    dir: &Path,
    env: &[(&str, &str)],
    log: Log,
) -> Result<(String, Option<String>), String> {
    let shown = args
        .iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    log(&format!(
        "$ {} {}",
        program.file_name().and_then(OsStr::to_str).unwrap_or("?"),
        shown
    ));

    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{} could not start. {e}", program.display()))?;

    // Errors are read on a thread of their own, or a full pipe would hang us.
    let mut stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut text);
        }
        text
    });

    let mut out = String::new();
    let mut json = false;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            // JSON comes back in one piece, so only speak for plain output.
            // Ansible spreads it over many lines, with every variable in it.
            json |= line == "{";
            if !json && !line.starts_with('{') && !line.starts_with('[') && !line.is_empty() {
                log(&crate::redact::line(&line));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    for line in errors.lines().filter(|l| !l.trim().is_empty()) {
        log(&crate::redact::line(line));
    }
    if !status.success() {
        let why = format!(
            "{} stopped with {}. {}",
            program
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or("the tool"),
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "a signal".into()),
            errors.lines().next_back().unwrap_or("")
        );
        return Ok((out, Some(why)));
    }
    Ok((out, None))
}

fn parse(text: &str, what: &str) -> Result<Value, String> {
    // The tools print notices before the JSON, so start at the first brace.
    let start = text.find('{').unwrap_or(0);
    serde_json::from_str(&text[start..])
        .map_err(|e| format!("The {what} JSON could not be read. {e}"))
}

/// Everything a check run needs, as env for ansible.
fn ansible_env() -> Vec<(&'static str, &'static str)> {
    vec![
        ("ANSIBLE_STDOUT_CALLBACK", "json"),
        ("ANSIBLE_LOAD_CALLBACK_PLUGINS", "1"),
        ("ANSIBLE_CALLBACKS_ENABLED", "json"),
        // Colours in JSON help nobody.
        ("ANSIBLE_FORCE_COLOR", "0"),
        ("ANSIBLE_NOCOLOR", "1"),
    ]
}

/// A plan file that has been made and not yet used.
#[derive(Clone, Debug)]
pub struct Planned {
    pub file: PathBuf,
    pub dir: PathBuf,
}

impl Planned {
    /// A plan file is a secret of its own, so it goes as soon as it is spent.
    pub fn forget(&self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Read the folder and draw what is there. `plan` also asks what would change.
pub fn read(project: &Project, plan: bool, log: Log) -> (Map, Option<Planned>) {
    let mut map = Map {
        folder: project.dir.display().to_string(),
        ..Map::default()
    };
    let mut planned = None;

    match (&project.tools.engine, project.has_terraform) {
        (Some(engine), true) => {
            let dir = project.engine_dir();
            if plan {
                let file = dir.join(".molda.plan");
                match run(
                    engine,
                    &["plan", "-out", ".molda.plan", "-input=false", "-no-color"],
                    &dir,
                    &[],
                    log,
                ) {
                    Ok(_) => match run(engine, &["show", "-json", ".molda.plan"], &dir, &[], log) {
                        Ok(text) => match parse(&text, "plan") {
                            Ok(json) => {
                                terraform::read_plan(&json, &mut map);
                                planned = Some(Planned {
                                    file,
                                    dir: dir.clone(),
                                });
                            }
                            Err(e) => map.warn(e),
                        },
                        Err(e) => map.warn(e),
                    },
                    Err(e) => map.warn(e),
                }
            } else {
                match run(engine, &["show", "-json"], &dir, &[], log) {
                    Ok(text) => match parse(&text, "state") {
                        Ok(json) => terraform::read_state(&json, &mut map),
                        Err(e) => map.warn(e),
                    },
                    Err(e) => map.warn(e),
                }
            }
        }
        (None, true) => map.warn(
            "Neither tofu nor terraform is installed, so the cloud side is missing.".to_string(),
        ),
        (_, false) => map.warn(
            "No Terraform files in this folder, so only the Ansible side is drawn.".to_string(),
        ),
    }

    // The configuring half, either by Molda itself or by Ansible.
    let (hosts, check) = configure(project, plan, &mut map, log);
    // A folder with no Terraform in it still has a plan, the one for its
    // servers, and Run has to know that there is something to run.
    if plan && !check.hosts.is_empty() {
        map.planned = true;
    }

    link::link(&mut map, &hosts, &check);
    link::entry_point(&mut map);
    map.finish();
    (map, planned)
}

/// Ask the servers what the playbook would do to them, by whichever road is
/// open. Molda's own runner first, and when it falls back to Ansible it says so
/// on the map.
fn configure(
    project: &Project,
    plan: bool,
    map: &mut Map,
    log: Log,
) -> (Vec<ansible::InventoryHost>, ansible::CheckResult) {
    let mut hosts = Vec::new();
    let mut check = ansible::CheckResult::default();
    let Some(list) = &project.inventory else {
        return (hosts, check);
    };
    let has_ansible = project.tools.inventory.is_some() && project.tools.playbook.is_some();

    if project.which != Which::Ansible {
        // All of it or none of it. Half a playbook is worse than no playbook.
        let gaps = match ask(project, list, plan, map, log) {
            Ok((hosts, got)) => {
                for w in &got.check.warnings {
                    map.warn(w.clone());
                }
                if got.refused.is_empty() {
                    for stop in got.stops {
                        map.block(format!("The playbook would not get to its end. {stop}"));
                    }
                    return (hosts, got.check);
                }
                if project.which == Which::Molda || !has_ansible {
                    for gap in got.refused {
                        map.block(gap);
                    }
                    return (hosts, got.check);
                }
                got.refused
            }
            Err(why) if project.which == Which::Molda || !has_ansible => {
                map.block(why);
                return (hosts, check);
            }
            Err(why) => vec![why],
        };
        let more = gaps.len().saturating_sub(3);
        map.warn(format!(
            "Molda does not do all of this playbook (yet), so Ansible does all of it. {}{}",
            gaps.iter().take(3).cloned().collect::<Vec<_>>().join(" "),
            if more > 0 {
                format!(" And {more} more.")
            } else {
                String::new()
            }
        ));
    }

    map.by_ansible = true;
    let (Some(tool), Some(book_tool)) = (&project.tools.inventory, &project.tools.playbook) else {
        map.warn("Ansible is not installed, so its hosts are missing.".to_string());
        return (hosts, check);
    };
    let inv = list.display().to_string();
    let mut lent = Vec::new();
    let handed = match Handed::new(false) {
        Ok(handed) => handed,
        Err(e) => {
            map.block(e);
            return (hosts, check);
        }
    };
    match run(
        tool,
        &with(&["-i", &inv, "--list"], &handed),
        &project.dir,
        &[("ANSIBLE_NOCOLOR", "1")],
        log,
    ) {
        Ok(text) => match parse(&text, "inventory") {
            Ok(json) => {
                hosts = ansible::read_inventory(&json);
                map.unborn = link::unborn(map, &hosts);
                leave_out(map, &hosts);
                lent = link::lent(map, &hosts, known);
                map.lent = lent.iter().map(|(n, _)| n.clone()).collect();
            }
            Err(e) => map.warn(e),
        },
        Err(e) => map.warn(e),
    }
    if plan {
        if let Some(book) = &project.playbook {
            let book = book.display().to_string();
            let mut args = vec![book.as_str(), "-i", &inv, "--check", "--diff"];
            // The file has to stay until Ansible is done with it.
            let extra = if lent.is_empty() {
                None
            } else {
                Extra::write(&lent).map_err(|e| map.warn(e)).ok()
            };
            let extra_path = extra.as_ref().map(|e| e.0.display().to_string());
            if let Some(path) = &extra_path {
                args.extend(["-i", path]);
            }
            let limit = limit(map);
            let handed = Handed::new(true).map_err(|e| map.warn(e)).ok();
            args.extend(handed.iter().flat_map(|h| &h.args).map(String::as_str));
            if let Some(limit) = &limit {
                args.extend(["--limit", limit]);
            }
            match run_out(book_tool, &args, &project.dir, &ansible_env(), log) {
                // A check run that stops half way has still seen the first half.
                Ok((text, stopped)) => match (parse(&text, "check"), stopped) {
                    (Ok(json), stopped) => {
                        check = ansible::read_check(&json);
                        for w in &check.warnings {
                            map.warn(w.clone());
                        }
                        if stopped.is_some() {
                            map.warn("The check run did not get to its end, so the steps after that are missing here. Some playbooks can not be checked before their first run.");
                        }
                    }
                    (Err(_), Some(why)) => map.warn(format!("The check run did not finish. {why}")),
                    (Err(e), None) => map.warn(e),
                },
                Err(e) => map.warn(format!("The check run did not finish. {e}")),
            }
        }
    }
    (hosts, check)
}

/// Let Molda's own engine read the playbook and ask the servers.
fn ask(
    project: &Project,
    list: &Path,
    plan: bool,
    map: &mut Map,
    log: Log,
) -> Result<(Vec<ansible::InventoryHost>, runner::Plan), String> {
    let (Some(path), true) = (&project.playbook, plan) else {
        let inv = runner::inventory::read(list, project.playbook.as_deref())
            .map_err(|e| e.to_string())?;
        for w in &inv.warnings {
            map.warn(w.clone());
        }
        return Ok((runner::hosts_for_map(&inv), runner::Plan::default()));
    };
    let mut book = runner::Book::open(&project.dir, path, list).map_err(|e| e.to_string())?;
    for w in &book.inv.warnings {
        map.warn(w.clone());
    }
    let hosts = runner::hosts_for_map(&book.inv);
    map.unborn = link::unborn(map, &hosts);
    leave_out(map, &hosts);
    book.inv.without(&map.leaving);
    let lent = link::lent(map, &hosts, known);
    map.lent = lent.iter().map(|(n, _)| n.clone()).collect();
    place(&mut book, lent);
    log("Molda is asking the servers itself.");
    let fresh = runner::Fresh {
        unborn: map.unborn.clone(),
        born: Vec::new(),
    };
    Ok((hosts, runner::plan(&book, &fresh, log)))
}

/// Note the hosts that go with their server, and say so once.
fn leave_out(map: &mut Map, hosts: &[ansible::InventoryHost]) {
    map.leaving = link::leaving(map, hosts);
    if !map.leaving.is_empty() {
        map.warn(format!(
            "{} will be destroyed, so the playbook leaves it out. Take it out of the inventory too.",
            map.leaving.join(", ")
        ));
    }
}

/// How Ansible is told to leave hosts out.
fn limit(map: &Map) -> Option<String> {
    (!map.leaving.is_empty()).then(|| format!("all:!{}", map.leaving.join(":!")))
}

/// Tell the book where its hosts are.
fn place(book: &mut runner::Book, at: Vec<(String, String)>) {
    for (name, address) in at {
        if let Some(host) = book.inv.hosts.iter_mut().find(|h| h.name == name) {
            host.vars
                .insert("ansible_host".into(), Value::String(address));
        }
    }
}

/// Whether ssh can find a host by its name, through its own settings or DNS.
fn known(name: &str) -> bool {
    use std::net::ToSocketAddrs;
    if name.starts_with('-') {
        return true;
    }
    let settings = Command::new("ssh")
        .args(["-G", name])
        .stdin(Stdio::null())
        .output();
    let elsewhere = settings.is_ok_and(|o| {
        String::from_utf8_lossy(&o.stdout).lines().any(|l| {
            l.strip_prefix("hostname ")
                .is_some_and(|h| !h.eq_ignore_ascii_case(name))
                || l.starts_with("proxyjump ")
                || l.starts_with("proxycommand ")
        })
    });
    elsewhere
        || (name, 22u16)
            .to_socket_addrs()
            .is_ok_and(|mut a| a.next().is_some())
}

/// Build the map out of saved JSON instead of running anything. This is how the
/// example works, and how a test does.
pub fn read_saved(
    folder: &str,
    state: &Value,
    plan: Option<&Value>,
    inventory: &Value,
    check: Option<&Value>,
) -> Map {
    let mut map = Map {
        folder: folder.to_string(),
        ..Map::default()
    };
    match plan {
        Some(plan) => terraform::read_plan(plan, &mut map),
        None => terraform::read_state(state, &mut map),
    }
    let hosts = ansible::read_inventory(inventory);
    let check = match check {
        Some(c) => {
            let got = ansible::read_check(c);
            for w in &got.warnings {
                map.warn(w.clone());
            }
            got
        }
        None => ansible::CheckResult::default(),
    };
    link::link(&mut map, &hosts, &check);
    link::entry_point(&mut map);
    map.finish();
    map
}

/// Terraform first, then the servers, with every line going to `log`.
///
/// `shown` is the map a person looked at when they said yes. This is the only
/// function in Molda that changes anything.
pub fn apply(
    project: &Project,
    planned: Option<&Planned>,
    shown: &Map,
    agreed: &[String],
    log: Log,
) -> Result<(), String> {
    if let Some(why) = shown.blocked.first() {
        if let Some(planned) = planned {
            planned.forget();
        }
        return Err(format!("Nothing was started. {why}"));
    }

    // Terraform only when there is a plan. A folder with nothing but a
    // playbook in it still has work to do.
    if let Some(planned) = planned {
        let engine = project
            .tools
            .engine
            .as_ref()
            .ok_or("No tofu or terraform to run.")?;
        let name = planned
            .file
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or("The plan file has no name.")?;
        log("Terraform first.");
        let result = run(
            engine,
            &["apply", "-input=false", "-no-color", "-auto-approve", name],
            &planned.dir,
            &[],
            log,
        );
        // The plan is spent either way, and it holds secrets.
        planned.forget();
        result?;
    }

    let (Some(path), Some(list)) = (&project.playbook, &project.inventory) else {
        log("Done.");
        return Ok(());
    };

    // The servers come second, because now they exist and have addresses.
    if shown.by_ansible {
        let tool = project
            .tools
            .playbook
            .as_ref()
            .ok_or("Ansible is not installed any more.")?;
        let mut args = vec![
            path.display().to_string(),
            "-i".into(),
            list.display().to_string(),
            "--diff".into(),
        ];
        let mut extra = None;
        if let Some(limit) = limit(shown) {
            args.extend(["--limit".into(), limit]);
        }
        if !shown.unborn.is_empty() || !shown.lent.is_empty() {
            let json = match &project.tools.inventory {
                Some(tool) => parse(
                    &run(
                        tool,
                        &with(
                            &["-i", &list.display().to_string(), "--list"],
                            &Handed::new(false)?,
                        ),
                        &project.dir,
                        &[("ANSIBLE_NOCOLOR", "1")],
                        log,
                    )?,
                    "inventory",
                )?,
                None => Value::Null,
            };
            let hosts = ansible::read_inventory(&json);
            let new = addresses(project, shown, &hosts, log)?;
            let file = Extra::write(&new)?;
            args.extend(["-i".into(), file.0.display().to_string()]);
            extra = Some(file);
            for name in &shown.unborn {
                let address = new
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, a)| a.clone())
                    .or_else(|| hosts.iter().find(|h| h.name == *name)?.address.clone())
                    .unwrap_or_else(|| name.clone());
                log(&format!("Waiting for {name} to answer."));
                listening(&address)?;
            }
        }
        log("Now Ansible, on the servers.");
        let handed = Handed::new(true)?;
        args.extend(handed.args.iter().cloned());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        run(
            tool,
            &args,
            &project.dir,
            &[("ANSIBLE_FORCE_COLOR", "0"), ("ANSIBLE_NOCOLOR", "1")],
            log,
        )?;
        drop(extra);
    } else {
        // Read again, because Terraform may have written the inventory.
        let mut book = runner::Book::open(&project.dir, path, list).map_err(|e| e.to_string())?;
        book.inv.without(&shown.leaving);
        if !shown.unborn.is_empty() || !shown.lent.is_empty() {
            let hosts = runner::hosts_for_map(&book.inv);
            let at = addresses(project, shown, &hosts, log)?;
            place(&mut book, at);
        }
        if !shown.unborn.is_empty() {
            runner::wait(&book, &shown.unborn, log).map_err(|e| e.to_string())?;
        }
        log("Now the servers, configured by Molda itself.");
        let fresh = runner::Fresh {
            unborn: Vec::new(),
            born: shown.unborn.clone(),
        };
        runner::apply(&book, &fresh, agreed, log).map_err(|e| e.to_string())?;
    }
    log("Done.");
    Ok(())
}

/// The passwords a person gave to Molda, for as long as Ansible needs them.
/// Each stands in a file nobody else can read, which goes right after.
struct Handed {
    args: Vec<String>,
    _files: Vec<Extra>,
}

fn with<'a>(args: &[&'a str], handed: &'a Handed) -> Vec<&'a str> {
    args.iter()
        .copied()
        .chain(handed.args.iter().map(String::as_str))
        .collect()
}

impl Handed {
    fn new(play: bool) -> Result<Handed, String> {
        use runner::vault;
        let (mut args, mut files) = (Vec::new(), Vec::new());
        for file in vault::files() {
            args.extend(["--vault-password-file".into(), file.display().to_string()]);
        }
        for (option, secret) in vault::for_ansible() {
            // `ansible-inventory` speaks to no server.
            if !play && option != "--vault-password-file" {
                continue;
            }
            let file = Extra::file(secret.show(), "pass")?;
            args.extend([option.into(), file.0.display().to_string()]);
            files.push(file);
        }
        Ok(Handed {
            args,
            _files: files,
        })
    }
}

/// Where the servers only Terraform can place are to be reached. An address in the
/// inventory wins, unless it is the one the old server had.
fn addresses(
    project: &Project,
    shown: &Map,
    hosts: &[ansible::InventoryHost],
    log: Log,
) -> Result<Vec<(String, String)>, String> {
    let engine = project
        .tools
        .engine
        .as_ref()
        .ok_or("No tofu or terraform to ask.")?;
    let text = run(engine, &["show", "-json"], &project.engine_dir(), &[], log)?;
    let mut now = Map::default();
    terraform::read_state(&parse(&text, "state")?, &mut now);
    let copies = || now.nodes.iter().flat_map(|n| &n.copies);

    let mut out = Vec::new();
    for name in shown.unborn.iter().chain(&shown.lent) {
        let Some(host) = hosts.iter().find(|h| h.name == *name) else {
            continue;
        };
        // By the name alone, because an old address says nothing any more.
        let bare = ansible::InventoryHost {
            address: None,
            ..host.clone()
        };
        let old = link::copy(shown, &bare).or_else(|| link::copy(shown, host));
        let stale = old.is_some_and(|c| c.address.is_some() && c.address == host.address);
        if host.address.is_some() && !stale {
            continue;
        }
        let new = old
            .and_then(|o| copies().find(|c| c.at == o.at))
            .and_then(|c| c.address.clone());
        match new {
            Some(address) => {
                log(&format!("{name} is at {address}."));
                out.push((name.clone(), address));
            }
            None if stale => {
                return Err(format!(
                    "{name} was made again, and Terraform does not say where it is now."
                ));
            }
            None => log(&format!(
                "Terraform does not say where {name} is, so its name is used."
            )),
        }
    }
    Ok(out)
}

/// A small inventory with the new addresses, for Ansible, which goes when it
/// is no longer needed.
struct Extra(PathBuf);

impl Extra {
    fn write(new: &[(String, String)]) -> Result<Extra, String> {
        let plain = |t: &str| {
            !t.is_empty()
                && !t.starts_with('-')
                && t.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
        };
        let mut body = String::new();
        for (name, address) in new {
            if !plain(name) || !plain(address) {
                return Err(format!(
                    "the address of {name} can not be handed to Ansible"
                ));
            }
            body.push_str(&format!("{name} ansible_host={address}\n"));
        }
        Extra::file(&body, "ini")
    }

    fn file(body: &str, end: &str) -> Result<Extra, String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut chance = [0u8; 8];
        getrandom::fill(&mut chance).map_err(|e| e.to_string())?;
        let word: String = chance.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("molda-{word}.{end}"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("A file for Ansible could not be written. {e}"))?;
        file.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
        Ok(Extra(path))
    }
}

impl Drop for Extra {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Wait until something answers on the ssh port.
fn listening(address: &str) -> Result<(), String> {
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::{Duration, Instant};
    let from = Instant::now();
    while from.elapsed() < Duration::from_secs(300) {
        let found = (address, 22u16)
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next());
        if found.is_some_and(|a| TcpStream::connect_timeout(&a, Duration::from_secs(5)).is_ok()) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    Err(format!(
        "{address} did not answer on port 22 for five minutes."
    ))
}
