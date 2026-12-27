//! `molda`, `molda plan`, `molda apply`.

use clap::{Parser, Subcommand};
use molda::model::{Change, Map};
use molda::{demo_map, engine, web};
use std::io::{BufRead, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "molda",
    version,
    about = "One live map for Terraform and Ansible.",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    what: Option<What>,
    /// The folder to read. The one you are in by default.
    #[arg(short = 'C', long, global = true, value_name = "FOLDER")]
    dir: Option<PathBuf>,
    /// Print the map instead of opening it.
    #[arg(long, global = true)]
    json: bool,
    /// Do not open a browser.
    #[arg(long, global = true)]
    no_open: bool,
    /// Who configures the servers. Molda itself, Ansible, or whichever can.
    #[arg(long, global = true, value_name = "WHO", default_value = "auto")]
    engine: engine::Which,
}

#[derive(Subcommand)]
enum What {
    /// Work out what would change, and show it on the map.
    Plan,
    /// Run what was agreed. Terraform first, then Ansible.
    Apply,
    /// Draw saved JSON instead of running anything. This is what a test and a
    /// CI job use, and it needs nothing installed.
    Read {
        /// The output of `tofu show -json <plan file>`.
        #[arg(long, value_name = "FILE")]
        plan: Option<PathBuf>,
        /// The output of `tofu show -json`.
        #[arg(long, value_name = "FILE")]
        state: Option<PathBuf>,
        /// The output of `ansible-inventory --list`.
        #[arg(long, value_name = "FILE")]
        inventory: Option<PathBuf>,
        /// The output of a check run with the json callback.
        #[arg(long, value_name = "FILE")]
        check: Option<PathBuf>,
    },
    /// The example that comes with Molda. No cloud account needed.
    Demo {
        /// Show the example with its changes, as `molda plan` would.
        #[arg(long)]
        plan: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let dir = cli
        .dir
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let code = run(&cli, dir);
    std::process::exit(code);
}

fn run(cli: &Cli, dir: PathBuf) -> i32 {
    match &cli.what {
        Some(What::Demo { plan }) => {
            let map = demo_map(*plan);
            if cli.json {
                print_json(&map);
                return 0;
            }
            tell(&map);
            let mut project = engine::Project::open(&dir);
            project.which = cli.engine;
            match web::serve(project, map, None, true, !cli.no_open) {
                Ok(()) => 0,
                Err(e) => fail(&e),
            }
        }
        Some(What::Read {
            plan,
            state,
            inventory,
            check,
        }) => {
            let read = |path: &Option<PathBuf>| -> Result<Option<serde_json::Value>, String> {
                match path {
                    None => Ok(None),
                    Some(p) => {
                        let text = std::fs::read_to_string(p)
                            .map_err(|e| format!("{} could not be read. {e}", p.display()))?;
                        serde_json::from_str(&text)
                            .map(Some)
                            .map_err(|e| format!("{} is not JSON Molda can read. {e}", p.display()))
                    }
                }
            };
            let (plan_json, state_json, inventory_json, check_json) =
                match (read(plan), read(state), read(inventory), read(check)) {
                    (Ok(a), Ok(b), Ok(c), Ok(d)) => (a, b, c, d),
                    (Err(e), ..) | (_, Err(e), ..) | (.., Err(e), _) | (.., Err(e)) => {
                        return fail(&e);
                    }
                };
            if plan_json.is_none() && state_json.is_none() {
                return fail("Give at least --plan or --state.");
            }
            let nothing = serde_json::json!({});
            let map = engine::read_saved(
                "saved JSON",
                state_json.as_ref().unwrap_or(&nothing),
                plan_json.as_ref(),
                inventory_json.as_ref().unwrap_or(&nothing),
                check_json.as_ref(),
            );
            if cli.json {
                print_json(&map);
                return 0;
            }
            tell(&map);
            let mut project = engine::Project::open(&dir);
            project.which = cli.engine;
            match web::serve(project, map, None, true, !cli.no_open) {
                Ok(()) => 0,
                Err(e) => fail(&e),
            }
        }
        Some(What::Plan) | None => {
            let plan = matches!(cli.what, Some(What::Plan));
            let mut project = engine::Project::open(&dir);
            project.which = cli.engine;
            let (map, planned) = engine::read(&project, plan, &mut speak(cli.json));
            if cli.json {
                print_json(&map);
                // Nothing will run, so the plan file goes now.
                if let Some(planned) = planned {
                    planned.forget();
                }
                return 0;
            }
            tell(&map);
            // The interface keeps this very plan, so Run uses what was shown.
            match web::serve(project, map, planned, false, !cli.no_open) {
                Ok(()) => 0,
                Err(e) => fail(&e),
            }
        }
        Some(What::Apply) => {
            let mut project = engine::Project::open(&dir);
            project.which = cli.engine;
            let (map, planned) = engine::read(&project, true, &mut speak(false));
            tell(&map);
            if planned.is_none() {
                if project.has_terraform {
                    return fail("There is no plan to run. Check the messages above.");
                }
                if project.playbook.is_none() {
                    return fail("There is nothing to run in this folder.");
                }
            }
            let Some(agreed) = agreed(&map) else {
                if let Some(planned) = &planned {
                    planned.forget();
                }
                println!("Nothing was run.");
                return 1;
            };
            match engine::apply(&project, planned.as_ref(), &agreed, &mut speak(false)) {
                Ok(()) => 0,
                Err(e) => fail(&e),
            }
        }
    }
}

/// Where the chatter of the tools goes. With `--json` it must leave standard
/// output clean, because something else is reading it.
fn speak(json: bool) -> impl FnMut(&str) {
    move |line: &str| {
        if json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
}

fn print_json(map: &Map) {
    match serde_json::to_string_pretty(map) {
        Ok(text) => println!("{text}"),
        Err(e) => eprintln!("The map could not be written. {e}"),
    }
}

fn fail(message: &str) -> i32 {
    eprintln!("{message}");
    1
}

/// The short version in words, for people who stay in the terminal.
fn tell(map: &Map) {
    println!();
    for node in &map.nodes {
        let mark = match node.change {
            Change::None => " ",
            Change::Create => "+",
            Change::Update => "~",
            Change::Replace => "±",
            Change::Delete => "!",
            Change::Unknown => "?",
        };
        let hosts = if node.hosts.is_empty() {
            String::new()
        } else {
            format!(
                "   [{}]",
                node.hosts
                    .iter()
                    .map(|h| h.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let what = if node.change == Change::None {
            String::new()
        } else {
            format!("   {}", node.change.word())
        };
        println!(
            " {mark} {:<28} {:<22}{hosts}{what}",
            node.name, node.resource_type
        );
    }
    let s = &map.summary;
    println!();
    if map.planned {
        println!(
            "{} new, {} changed, {} made again, {} destroyed. {} hosts.",
            s.create, s.update, s.replace, s.delete, s.hosts
        );
    } else {
        println!(
            "{} {} on the map, {} {}.",
            map.nodes.len(),
            if map.nodes.len() == 1 {
                "thing"
            } else {
                "things"
            },
            s.hosts,
            if s.hosts == 1 { "host" } else { "hosts" }
        );
    }
    for warning in &map.warnings {
        println!("{warning}");
    }
    println!();
}

/// Ask for a yes on every box that would be destroyed, one at a time.
fn agreed(map: &Map) -> Option<Vec<String>> {
    if map.locks.is_empty() {
        return Some(Vec::new());
    }
    let mut yes = Vec::new();
    let input = std::io::stdin();
    for lock in &map.locks {
        print!(
            "{} {}. Type its name to agree, or press enter to stop: ",
            lock.name, lock.why
        );
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if input.lock().read_line(&mut line).is_err() {
            return None;
        }
        if line.trim() != lock.name {
            return None;
        }
        yes.push(lock.id.clone());
    }
    Some(yes)
}
