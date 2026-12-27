//! Molda's own way of configuring a server, so Ansible is not needed to do it.
//!
//! The shape of it, and why it is this shape:
//!
//! - [`inventory`] and [`playbook`] read the files people already have
//! - [`task`] turns one task into a question for the host and an answer Molda
//!   can judge, and [`sha`] lets it compare a file without copying it back
//! - [`shell`] holds one connection per host, and every question for that host
//!   goes down it in a single round trip. Ansible pays a round trip per task,
//!   which is most of the reason a long playbook takes minutes
//! - nothing here is ever run twice to find out what it does. A plan is read,
//!   never rehearsed, and what cannot be read is called unknown

pub mod inventory;
pub mod playbook;
pub mod sha;
pub mod shell;
pub mod task;
pub mod vars;

use crate::ansible::{CheckResult, InventoryHost};
use crate::model::{Change, Task};
use crate::redact;
use inventory::Inventory;
use playbook::Play;
use shell::{Host, Reach};
use std::path::{Path, PathBuf};
use task::{Facts, Step};

/// Where the shared ssh connections live while Molda runs.
fn sockets() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("molda-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// How to reach one host of the inventory.
fn reach(host: &inventory::Host) -> Host {
    let address = host.address();
    // This machine when it is asked for by name, or when the inventory points
    // at home and says nothing else. A port or a user means ssh, because that
    // is somebody forwarding a port to a machine that is not this one.
    let home = matches!(address.as_str(), "localhost" | "127.0.0.1" | "::1")
        && host.port().is_none()
        && host.user().is_none();
    let local = home || vars::look(&host.vars, "ansible_connection").as_deref() == Some("local");
    if local {
        return Host::here(&host.name);
    }
    Host {
        name: host.name.clone(),
        reach: Reach::Ssh {
            address,
            user: host.user(),
            port: host.port(),
            key: host.key(),
        },
        socket: Some(sockets().join(format!("{}.sock", shell::plain(&host.name)))),
    }
}

/// Everything one host is asked, in one script.
///
/// A step that will be done as root is also asked about as root. Without that
/// a file only root can read looks missing, and Molda would promise to write a
/// file that is already there.
fn questions(steps: &[Step], facts: &Facts) -> String {
    let mut script = String::from("set +e\n");
    for (i, step) in steps.iter().enumerate() {
        script.push_str(&format!("echo '@@ {i}'\n"));
        let asked = step.want.probe(facts);
        if asked.is_empty() {
            continue;
        }
        if step.root && !facts.root && facts.sudo {
            script.push_str(&task::as_root(&asked, facts));
        } else {
            script.push_str(&asked);
        }
        script.push('\n');
    }
    script.push_str("exit 0\n");
    script
}

/// Split what came back into the answers for each step.
fn answers(said: &str, how_many: usize) -> Vec<task::Said> {
    let mut out = vec![task::Said::new(); how_many];
    let mut at: Option<usize> = None;
    for line in said.lines() {
        if let Some(number) = line.strip_prefix("@@ ") {
            at = number
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|i| *i < how_many);
            continue;
        }
        let (Some(i), Some((key, value))) = (at, line.split_once('=')) else {
            continue;
        };
        out[i].push((key.trim().to_string(), value.trim().to_string()));
    }
    out
}

/// The steps of every play that speaks to this host, with its own values
/// filled in.
fn steps_for(plays: &[Play], host: &inventory::Host) -> Vec<Step> {
    let mut steps = Vec::new();
    for play in plays {
        if !host.in_pattern(&play.hosts) {
            continue;
        }
        // What the host says about itself wins over what the play says.
        let mut known = play.vars.clone();
        for (key, value) in &host.vars {
            known.retain(|(k, _)| k != key);
            known.push((key.clone(), value.clone()));
        }
        known.push(("inventory_hostname".into(), host.name.clone()));
        known.push(("ansible_host".into(), host.address()));

        for raw in &play.tasks {
            match &raw.items {
                // A plain list becomes one step for each thing in it.
                Some(items) => {
                    for item in items {
                        let mut mine = known.clone();
                        mine.retain(|(k, _)| k != "item");
                        mine.push(("item".into(), item.clone()));
                        let mut step = playbook::step_of(raw, &mine);
                        step.name = format!("{} ({item})", step.name);
                        steps.push(step);
                    }
                }
                None => steps.push(playbook::step_of(raw, &known)),
            }
        }
    }
    steps
}

/// What one host answered, once it has been judged.
struct Answered {
    host: String,
    tasks: Vec<Task>,
    trouble: Option<String>,
}

fn ask(host: &inventory::Host, steps: &[Step]) -> Answered {
    let reach = reach(host);
    let name = host.name.clone();
    let facts = match reach.say(task::FACTS) {
        Ok(said) if said.ok() => Facts::read(&said.out),
        Ok(said) => {
            let why = said
                .errors
                .lines()
                .next_back()
                .unwrap_or("it gave nothing back")
                .to_string();
            return Answered {
                host: name,
                tasks: Vec::new(),
                trouble: Some(why),
            };
        }
        Err(why) => {
            return Answered {
                host: name,
                tasks: Vec::new(),
                trouble: Some(why),
            };
        }
    };

    let said = match reach.say(&questions(steps, &facts)) {
        Ok(said) => said,
        Err(why) => {
            return Answered {
                host: name,
                tasks: Vec::new(),
                trouble: Some(why),
            };
        }
    };
    let answers = answers(&said.out, steps.len());

    let mut tasks = Vec::new();
    for (step, said) in steps.iter().zip(answers) {
        let (change, mut why) = step.want.decide(&said, &facts);
        // A step that needs root on a host where root is out of reach cannot
        // be promised, however clear the rest of it is.
        let (change, why) = if step.root && !facts.can_become() && change != Change::None {
            (
                Change::Unknown,
                Some("it needs root, and sudo here wants a password".to_string()),
            )
        } else if change != Change::None && step.maybe.is_some() {
            let when = step.maybe.clone().unwrap_or_default();
            (
                Change::Unknown,
                Some(format!(
                    "it only happens when `{when}`, which Molda does not work out (yet)"
                )),
            )
        } else {
            if change == Change::Unknown && why.is_none() {
                why = Some("Molda could not tell".into());
            }
            (change, why)
        };
        // `no_log` means a person asked for this one to stay quiet, so only
        // the name and the one word for it are kept.
        let why = if step.quiet {
            why.map(|_| "hidden by `no_log`".to_string())
        } else {
            why.map(|w| redact::line(&w))
        };
        tasks.push(Task {
            name: step.name.clone(),
            change,
            why,
        });
    }
    reach.done();
    Answered {
        host: name,
        tasks,
        trouble: None,
    }
}

/// Ask every host what the playbook would do to it. Nothing is changed.
pub fn plan(plays: &[Play], inv: &Inventory) -> CheckResult {
    let mut result = CheckResult {
        hosts: Vec::new(),
        warnings: inv.warnings.clone(),
    };
    let work: Vec<(&inventory::Host, Vec<Step>)> = inv
        .hosts
        .iter()
        .map(|h| (h, steps_for(plays, h)))
        .filter(|(_, s)| !s.is_empty())
        .collect();

    // Hosts are asked at the same time, because waiting on one is no reason to
    // wait on the rest.
    let answered: Vec<Answered> = std::thread::scope(|scope| {
        let running: Vec<_> = work
            .iter()
            .map(|(host, steps)| scope.spawn(move || ask(host, steps)))
            .collect();
        running.into_iter().filter_map(|t| t.join().ok()).collect()
    });

    let mut unsure = 0;
    for one in answered {
        if let Some(trouble) = one.trouble {
            result
                .warnings
                .push(format!("{} could not be reached. {trouble}", one.host));
            result.hosts.push((
                one.host,
                vec![Task {
                    name: "reaching the host".into(),
                    change: Change::Unknown,
                    why: Some(trouble),
                }],
            ));
            continue;
        }
        unsure += one
            .tasks
            .iter()
            .filter(|t| t.change == Change::Unknown)
            .count();
        result.hosts.push((one.host, one.tasks));
    }
    if unsure > 0 {
        result.warnings.push(format!(
            "{unsure} task{} could not be read, so Molda says maybe instead of no.",
            if unsure == 1 { "" } else { "s" }
        ));
    }
    result
}

/// Do the work, host by host, in the order the playbook lists it.
///
/// `agreed` holds the names of the steps a person said yes to, and any step
/// that takes something away and is not in it is left undone.
pub fn apply(
    plays: &[Play],
    inv: &Inventory,
    agreed: &[String],
    log: &mut dyn FnMut(&str),
) -> Result<(), String> {
    // Everything this prints passes the same gate as the output of a tool.
    let log = &mut |line: &str| log(&redact::line(line));
    let mut trouble = Vec::new();
    for host in &inv.hosts {
        let steps = steps_for(plays, host);
        if steps.is_empty() {
            continue;
        }
        let reach = reach(host);
        log(&format!("{}:", host.name));
        let facts = match reach.say(task::FACTS) {
            Ok(said) if said.ok() => Facts::read(&said.out),
            Ok(said) => {
                let why = said
                    .errors
                    .lines()
                    .next_back()
                    .unwrap_or("it gave nothing back")
                    .to_string();
                log(&format!("  could not be reached. {why}"));
                trouble.push(host.name.clone());
                continue;
            }
            Err(why) => {
                log(&format!("  could not be reached. {why}"));
                trouble.push(host.name.clone());
                continue;
            }
        };

        let asked = reach
            .say(&questions(&steps, &facts))
            .map(|s| answers(&s.out, steps.len()))
            .unwrap_or_default();
        for (i, step) in steps.iter().enumerate() {
            let said = asked.get(i).cloned().unwrap_or_default();
            let (change, _) = step.want.decide(&said, &facts);
            if change == Change::None {
                log(&format!("  {} is already so", step.name));
                continue;
            }
            // A step Molda could not read is a step Molda does not run. It
            // said maybe on the map, and doing it anyway would make that a lie.
            if let Some(when) = &step.maybe {
                log(&format!(
                    "  {} was left alone, because Molda cannot work out `when: {when}`",
                    step.name
                ));
                continue;
            }
            if change.needs_consent() && !agreed.contains(&step.name) {
                log(&format!(
                    "  {} was left alone, because nobody agreed to it",
                    step.name
                ));
                continue;
            }
            let work = step.want.work(&facts);
            if work.is_empty() {
                log(&format!(
                    "  {} was left alone, because Molda does not know how",
                    step.name
                ));
                continue;
            }
            let script = if step.root {
                task::as_root(&work, &facts)
            } else {
                work
            };
            match reach.say(&script) {
                Ok(said) if said.ok() => log(&format!("  {} {}", step.name, done(change))),
                Ok(said) => {
                    let last = said
                        .errors
                        .lines()
                        .next_back()
                        .unwrap_or("it did not say why");
                    log(&format!("  {} stopped. {last}", step.name));
                    trouble.push(host.name.clone());
                    break;
                }
                Err(why) => {
                    log(&format!("  {} stopped. {why}", step.name));
                    trouble.push(host.name.clone());
                    break;
                }
            }
        }
        reach.done();
    }
    if trouble.is_empty() {
        Ok(())
    } else {
        Err(format!("it did not finish on {}", trouble.join(", ")))
    }
}

/// What to say once a step has run.
fn done(change: Change) -> &'static str {
    match change {
        Change::Create => "made",
        Change::Delete => "taken away",
        Change::Replace => "made again",
        _ => "changed",
    }
}

/// The hosts of an inventory, in the shape the map wants them.
pub fn hosts_for_map(inv: &Inventory) -> Vec<InventoryHost> {
    inv.hosts
        .iter()
        .map(|h| InventoryHost {
            name: h.name.clone(),
            groups: h.groups.clone(),
            address: Some(h.address()),
        })
        .collect()
}

/// Read a playbook and an inventory, then ask every host what would change.
pub fn look(book: &Path, list: &Path) -> Result<(Vec<Play>, Inventory), String> {
    let plays = playbook::read(book)?;
    let inv = inventory::read(list)?;
    Ok((plays, inv))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_split_by_step() {
        let said = "@@ 0\npackage nginr=yes\n@@ 1\nstat=missing\nsha=\n";
        let got = answers(said, 2);
        assert_eq!(
            got[0],
            vec![("package nginr".to_string(), "yes".to_string())]
        );
        assert_eq!(got[1].len(), 2);
        assert_eq!(got[1][0], ("stat".to_string(), "missing".to_string()));
    }

    #[test]
    fn one_script_asks_about_every_step() {
        let steps = vec![
            Step {
                name: "a".into(),
                want: task::Want::File {
                    path: "/etc/a".into(),
                    shape: task::Shape::There,
                    mode: None,
                    owner: None,
                    group: None,
                },
                root: false,
                maybe: None,
                quiet: false,
            },
            Step {
                name: "b".into(),
                want: task::Want::Package {
                    names: vec!["nginr".into()],
                    present: true,
                },
                root: false,
                maybe: None,
                quiet: false,
            },
        ];
        let facts = Facts {
            packager: "apt-get".into(),
            stat_gnu: true,
            ..Facts::default()
        };
        let script = questions(&steps, &facts);
        assert_eq!(
            script.matches("@@ ").count(),
            2,
            "both steps are asked in the one script"
        );
        assert!(script.contains("stat -c"));
        assert!(script.contains("dpkg-query"));
    }
}
