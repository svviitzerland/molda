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
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            // JSON comes back in one piece, so only speak for plain output.
            if !line.starts_with('{') && !line.starts_with('[') && !line.is_empty() {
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
        return Err(format!(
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
        ));
    }
    Ok(out)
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
    let mine = match project.which {
        Which::Ansible => false,
        Which::Molda => true,
        Which::Auto => true,
    };

    if mine {
        match runner::inventory::read(list) {
            Ok(inv) => {
                hosts = runner::hosts_for_map(&inv);
                for w in &inv.warnings {
                    map.warn(w.clone());
                }
                if !plan {
                    return (hosts, check);
                }
                let Some(book) = &project.playbook else {
                    return (hosts, check);
                };
                match runner::playbook::read(book) {
                    Ok(plays) => {
                        log("Molda is asking the servers itself.");
                        check = runner::plan(&plays, &inv);
                        for w in &check.warnings {
                            map.warn(w.clone());
                        }
                        return (hosts, check);
                    }
                    Err(e) => {
                        if project.which == Which::Molda || !has_ansible {
                            map.warn(format!("Molda could not read the playbook. {e}"));
                            return (hosts, check);
                        }
                        map.warn(format!(
                            "Molda could not read the playbook, so Ansible was asked instead. {e}"
                        ));
                        hosts.clear();
                    }
                }
            }
            Err(e) => {
                if project.which == Which::Molda || !has_ansible {
                    map.warn(e);
                    return (hosts, check);
                }
                map.warn(format!("{e} Ansible was asked instead."));
            }
        }
    }

    let (Some(tool), Some(book_tool)) = (&project.tools.inventory, &project.tools.playbook) else {
        map.warn("Ansible is not installed, so its hosts are missing.".to_string());
        return (hosts, check);
    };
    let inv = list.display().to_string();
    match run(
        tool,
        &["-i", &inv, "--list"],
        &project.dir,
        &[("ANSIBLE_NOCOLOR", "1")],
        log,
    ) {
        Ok(text) => match parse(&text, "inventory") {
            Ok(json) => hosts = ansible::read_inventory(&json),
            Err(e) => map.warn(e),
        },
        Err(e) => map.warn(e),
    }
    if plan {
        if let Some(book) = &project.playbook {
            let book = book.display().to_string();
            match run(
                book_tool,
                &[&book, "-i", &inv, "--check", "--diff"],
                &project.dir,
                &ansible_env(),
                log,
            ) {
                Ok(text) => match parse(&text, "check") {
                    Ok(json) => {
                        check = ansible::read_check(&json);
                        for w in &check.warnings {
                            map.warn(w.clone());
                        }
                    }
                    Err(e) => map.warn(e),
                },
                // A check run that fails is normal on a server that is not
                // there yet, so it is a note and not a stop.
                Err(e) => map.warn(format!("The check run did not finish. {e}")),
            }
        }
    }
    (hosts, check)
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

/// Terraform first, then Ansible, with every line going to `log`.
///
/// This is the only function in Molda that changes anything.
pub fn apply(
    project: &Project,
    planned: Option<&Planned>,
    agreed: &[String],
    log: Log,
) -> Result<(), String> {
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

    let (Some(book), Some(list)) = (&project.playbook, &project.inventory) else {
        log("Done.");
        return Ok(());
    };

    // The servers come second, because now they exist and have addresses.
    let mine = match project.which {
        Which::Ansible => false,
        Which::Molda => true,
        Which::Auto => {
            runner::playbook::read(book).is_ok() && runner::inventory::read(list).is_ok()
        }
    };
    if mine {
        log("Now the servers, configured by Molda itself.");
        let (plays, inv) = runner::look(book, list)?;
        // They were locked as `task:<host>:<name>`, and the runner knows them
        // by their own name.
        let names: Vec<String> = agreed
            .iter()
            .filter_map(|id| id.strip_prefix("task:"))
            .filter_map(|rest| rest.split_once(':'))
            .map(|(_, name)| name.to_string())
            .collect();
        runner::apply(&plays, &inv, &names, log)?;
    } else if let Some(tool) = &project.tools.playbook {
        log("Now Ansible, on the servers Terraform just finished.");
        run(
            tool,
            &[
                &book.display().to_string(),
                "-i",
                &list.display().to_string(),
                "--diff",
            ],
            &project.dir,
            &[("ANSIBLE_FORCE_COLOR", "0"), ("ANSIBLE_NOCOLOR", "1")],
            log,
        )?;
    }
    log("Done.");
    Ok(())
}
