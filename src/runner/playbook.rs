//! Reading a playbook that was written for Ansible, as far as Molda can.
//!
//! Nothing is guessed. A task Molda does not understand is kept with the
//! reason why, shows up on the map as a maybe, and is handed to Ansible when
//! Ansible is there to hand it to.

use super::task::{Shape, Step, Want};
use super::vars::{self, Known};
use saphyr::{LoadableYamlNode, Scalar, Yaml};
use std::path::{Path, PathBuf};

/// Words that belong to the task itself, so whatever is left is the module.
const KEYWORDS: [&str; 30] = [
    "name",
    "become",
    "become_user",
    "become_method",
    "when",
    "loop",
    "with_items",
    "with_dict",
    "notify",
    "tags",
    "register",
    "vars",
    "args",
    "ignore_errors",
    "changed_when",
    "failed_when",
    "delegate_to",
    "run_once",
    "until",
    "retries",
    "delay",
    "no_log",
    "environment",
    "check_mode",
    "listen",
    "any_errors_fatal",
    "block",
    "rescue",
    "always",
    "throttle",
];

/// One task, still as it was written, with nothing filled in yet. The values
/// only become real once Molda knows which host it is talking about.
#[derive(Clone, Debug)]
pub struct Task {
    pub name: String,
    pub module: String,
    pub args: Vec<(String, String)>,
    /// What a `shell` or `command` was given, when it was given a bare string.
    pub free: Option<String>,
    pub root: bool,
    pub when: Option<String>,
    /// A `loop` Molda could read as a plain list.
    pub items: Option<Vec<String>>,
    /// Why this whole task is beyond Molda, when it is.
    pub trouble: Option<String>,
    /// `no_log: true`, so what it holds is never shown.
    pub quiet: bool,
    /// The role it came from, which is where its files live.
    pub home: Option<PathBuf>,
}

/// One play of a playbook.
#[derive(Clone, Debug)]
pub struct Play {
    pub name: String,
    pub hosts: String,
    pub root: bool,
    pub vars: Known,
    pub tasks: Vec<Task>,
}

fn text(y: &Yaml<'_>) -> Option<String> {
    match y {
        Yaml::Value(Scalar::String(s)) => Some(s.to_string()),
        Yaml::Value(Scalar::Integer(n)) => Some(n.to_string()),
        Yaml::Value(Scalar::FloatingPoint(n)) => Some(n.to_string()),
        Yaml::Value(Scalar::Boolean(b)) => Some(if *b { "true".into() } else { "false".into() }),
        _ => None,
    }
}

fn truth(y: &Yaml<'_>) -> bool {
    matches!(y, Yaml::Value(Scalar::Boolean(true)))
        || text(y)
            .map(|t| matches!(t.as_str(), "yes" | "true" | "True"))
            .unwrap_or(false)
}

fn at<'a>(map: &'a Yaml<'a>, key: &'a str) -> Option<&'a Yaml<'a>> {
    map.as_mapping()?
        .get(&Yaml::Value(Scalar::String(key.into())))
}

/// `name=nginr state=present` becomes pairs, the way Ansible's short form does.
fn short_form(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = line.trim();
    while let Some(at) = rest.find('=') {
        let key = rest[..at]
            .trim()
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or("")
            .to_string();
        rest = &rest[at + 1..];
        let value = if let Some(stripped) = rest.strip_prefix('"') {
            let end = stripped.find('"').unwrap_or(stripped.len());
            let value = stripped[..end].to_string();
            rest = &stripped[(end + 1).min(stripped.len())..];
            value
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let value = rest[..end].to_string();
            rest = &rest[end..];
            value
        };
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

fn read_task(node: &Yaml<'_>, home: Option<&Path>, root_here: bool) -> Option<Task> {
    let map = node.as_mapping()?;
    let mut task = Task {
        name: String::new(),
        module: String::new(),
        args: Vec::new(),
        free: None,
        root: root_here,
        when: None,
        items: None,
        trouble: None,
        quiet: false,
        home: home.map(Path::to_path_buf),
    };

    for (key, value) in map {
        let Some(key) = text(key) else { continue };
        match key.as_str() {
            "name" => task.name = text(value).unwrap_or_default(),
            "become" => task.root = truth(value),
            "no_log" => task.quiet = truth(value),
            "when" => task.when = text(value).or(Some("a condition".into())),
            "loop" | "with_items" => match value {
                Yaml::Sequence(list) => {
                    let items: Vec<String> = list.iter().filter_map(text).collect();
                    if items.len() == list.len() {
                        task.items = Some(items);
                    } else {
                        task.trouble = Some("its loop is not a plain list".into());
                    }
                }
                _ => task.trouble = Some("its loop is not a plain list".into()),
            },
            "block" | "rescue" | "always" => {
                task.trouble = Some("`block` is not read (yet)".into());
            }
            k if KEYWORDS.contains(&k) => {}
            module => {
                if !task.module.is_empty() {
                    continue;
                }
                task.module = module.to_string();
                match value {
                    Yaml::Mapping(args) => {
                        for (key, value) in args {
                            if let (Some(key), Some(value)) = (text(key), text(value)) {
                                task.args.push((key, value));
                            }
                        }
                    }
                    other => {
                        let Some(line) = text(other) else { continue };
                        let pairs = short_form(&line);
                        if pairs.is_empty() {
                            task.free = Some(line);
                        } else {
                            task.args = pairs;
                        }
                    }
                }
            }
        }
    }
    if task.module.is_empty() && task.trouble.is_none() {
        return None;
    }
    if task.name.is_empty() {
        task.name = task.module.clone();
    }
    Some(task)
}

fn read_tasks(body: &str, home: Option<&Path>, root: bool) -> Result<Vec<Task>, String> {
    let docs = Yaml::load_from_str(body)
        .map_err(|e| format!("this file is not YAML Molda can read. {e}"))?;
    let mut out = Vec::new();
    for doc in &docs {
        let Yaml::Sequence(list) = doc else { continue };
        for node in list {
            if let Some(task) = read_task(node, home, root) {
                out.push(task);
            }
        }
    }
    Ok(out)
}

/// Where a role lives, looked for next to the playbook.
fn role_home(beside: &Path, name: &str) -> Option<PathBuf> {
    for place in ["roles", "../roles", "."] {
        let home = beside.join(place).join(name);
        if home.join("tasks").join("main.yml").exists()
            || home.join("tasks").join("main.yaml").exists()
        {
            return Some(home);
        }
    }
    None
}

fn read_main(home: &Path, folder: &str) -> Option<String> {
    for shape in ["main.yml", "main.yaml"] {
        if let Ok(text) = std::fs::read_to_string(home.join(folder).join(shape)) {
            return Some(text);
        }
    }
    None
}

/// Read a playbook and everything it pulls in.
pub fn read(path: &Path) -> Result<Vec<Play>, String> {
    let body = std::fs::read_to_string(path)
        .map_err(|e| format!("{} could not be read. {e}", path.display()))?;
    let beside = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    read_body(&body, &beside).map_err(|e| format!("{}. {e}", path.display()))
}

/// The same, for a playbook that is already in hand. `beside` is the folder
/// its roles and files are looked for in.
pub fn read_body(body: &str, beside: &Path) -> Result<Vec<Play>, String> {
    let beside = beside.to_path_buf();
    let docs =
        Yaml::load_from_str(body).map_err(|e| format!("this is not YAML Molda can read. {e}"))?;

    let mut plays = Vec::new();
    for doc in &docs {
        let Yaml::Sequence(list) = doc else { continue };
        for node in list {
            let Some(_) = node.as_mapping() else { continue };
            let mut play = Play {
                name: at(node, "name").and_then(text).unwrap_or_default(),
                hosts: at(node, "hosts")
                    .and_then(text)
                    .unwrap_or_else(|| "all".into()),
                root: at(node, "become").map(truth).unwrap_or(false),
                vars: Known::new(),
                tasks: Vec::new(),
            };
            if let Some(vars) = at(node, "vars").and_then(|v| v.as_mapping()) {
                for (key, value) in vars {
                    if let (Some(key), Some(value)) = (text(key), text(value)) {
                        play.vars.push((key, value));
                    }
                }
            }

            // Roles first, because that is the order Ansible runs them in.
            if let Some(Yaml::Sequence(roles)) = at(node, "roles") {
                for entry in roles {
                    let name = text(entry).or_else(|| at(entry, "role").and_then(text));
                    let Some(name) = name else { continue };
                    let Some(home) = role_home(&beside, &name) else {
                        play.tasks.push(Task {
                            name: format!("the role {name}"),
                            module: "role".into(),
                            args: Vec::new(),
                            free: None,
                            root: play.root,
                            when: None,
                            items: None,
                            trouble: Some(format!("the role {name} is not in this folder")),
                            quiet: false,
                            home: None,
                        });
                        continue;
                    };
                    // A role's own defaults and vars, lowest first.
                    for folder in ["defaults", "vars"] {
                        let Some(body) = read_main(&home, folder) else {
                            continue;
                        };
                        if let Ok(docs) = Yaml::load_from_str(&body) {
                            for doc in &docs {
                                if let Some(map) = doc.as_mapping() {
                                    for (key, value) in map {
                                        if let (Some(key), Some(value)) = (text(key), text(value)) {
                                            play.vars.retain(|(k, _)| *k != key);
                                            play.vars.push((key, value));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    match read_main(&home, "tasks") {
                        Some(body) => play
                            .tasks
                            .extend(read_tasks(&body, Some(&home), play.root)?),
                        None => play.tasks.push(Task {
                            name: format!("the role {name}"),
                            module: "role".into(),
                            args: Vec::new(),
                            free: None,
                            root: play.root,
                            when: None,
                            items: None,
                            trouble: Some(format!("the role {name} has no tasks Molda could find")),
                            quiet: false,
                            home: None,
                        }),
                    }
                }
            }

            for key in ["pre_tasks", "tasks", "post_tasks"] {
                let Some(Yaml::Sequence(list)) = at(node, key) else {
                    continue;
                };
                for entry in list {
                    // A file of tasks pulled in by name.
                    let pulled = ["include_tasks", "import_tasks"]
                        .iter()
                        .find_map(|k| at(entry, k).and_then(text));
                    if let Some(name) = pulled {
                        let path = beside.join(&name);
                        match std::fs::read_to_string(&path) {
                            Ok(body) => {
                                play.tasks
                                    .extend(read_tasks(&body, Some(&beside), play.root)?)
                            }
                            Err(_) => play.tasks.push(Task {
                                name: format!("the tasks in {name}"),
                                module: "include_tasks".into(),
                                args: Vec::new(),
                                free: None,
                                root: play.root,
                                when: None,
                                items: None,
                                trouble: Some(format!("{name} is not in this folder")),
                                quiet: false,
                                home: None,
                            }),
                        }
                        continue;
                    }
                    if let Some(task) = read_task(entry, Some(&beside), play.root) {
                        play.tasks.push(task);
                    }
                }
            }
            plays.push(play);
        }
    }
    if plays.is_empty() {
        return Err("it holds no plays".into());
    }
    Ok(plays)
}

/// Turn one task into something Molda can ask a host about. Everything it
/// cannot do comes back as a `Want::Unknown` that says why.
pub fn want_of(task: &Task, known: &Known) -> Want {
    let unknown = |why: String| Want::Unknown {
        module: task.module.clone(),
        why,
    };
    if let Some(trouble) = &task.trouble {
        return unknown(trouble.clone());
    }

    // Fill in the values for this host before anything is decided.
    let mut args: Vec<(String, String)> = Vec::new();
    for (key, raw) in &task.args {
        match vars::fill(raw, known) {
            Ok(value) => args.push((key.clone(), value)),
            Err(why) => return unknown(why),
        }
    }
    let free = match &task.free {
        Some(raw) => match vars::fill(raw, known) {
            Ok(value) => Some(value),
            Err(why) => return unknown(why),
        },
        None => None,
    };
    let arg = |name: &str| args.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let yes = |name: &str| {
        arg(name).map(|v| matches!(v.as_str(), "yes" | "true" | "True" | "started" | "present"))
    };

    match task.module.rsplit('.').next().unwrap_or("") {
        "apt" | "dnf" | "yum" | "apk" | "pacman" | "zypper" | "package" => {
            let Some(names) = arg("name").or_else(|| arg("pkg")) else {
                return unknown("it names no package".into());
            };
            let state = arg("state").unwrap_or_else(|| "present".into());
            if state == "latest" {
                return unknown("`state: latest` cannot be known without asking the index".into());
            }
            Want::Package {
                names: names
                    .split(',')
                    .map(|n| n.trim().to_string())
                    .filter(|n| !n.is_empty())
                    .collect(),
                present: state != "absent",
            }
        }
        "service" | "systemd" => {
            let Some(name) = arg("name") else {
                return unknown("it names no service".into());
            };
            Want::Service {
                name,
                running: arg("state").map(|s| {
                    matches!(s.as_str(), "started" | "running" | "restarted" | "reloaded")
                }),
                enabled: yes("enabled"),
            }
        }
        "file" => {
            let Some(path) = arg("path").or_else(|| arg("dest")) else {
                return unknown("it names no path".into());
            };
            let shape = match arg("state").unwrap_or_else(|| "file".into()).as_str() {
                "absent" => Shape::Gone,
                "directory" => Shape::Folder,
                "link" | "hard" => return unknown("a link is not read (yet)".into()),
                _ => Shape::There,
            };
            Want::File {
                path,
                shape,
                mode: arg("mode"),
                owner: arg("owner"),
                group: arg("group"),
            }
        }
        "copy" => {
            let Some(dest) = arg("dest").or_else(|| arg("path")) else {
                return unknown("it names no place to put the file".into());
            };
            let content = match (arg("content"), arg("src")) {
                (Some(content), _) => content,
                (None, Some(src)) => {
                    let home = task.home.clone().unwrap_or_else(|| PathBuf::from("."));
                    let places = [
                        home.join("files").join(&src),
                        home.join(&src),
                        PathBuf::from(&src),
                    ];
                    match places.iter().find_map(|p| std::fs::read_to_string(p).ok()) {
                        Some(found) => found,
                        None => return unknown(format!("{src} is not in this folder")),
                    }
                }
                (None, None) => return unknown("it has nothing to write".into()),
            };
            Want::Copy {
                dest,
                content,
                mode: arg("mode"),
            }
        }
        "lineinfile" => {
            let Some(path) = arg("path").or_else(|| arg("dest")) else {
                return unknown("it names no file".into());
            };
            let Some(line) = arg("line") else {
                return unknown("it has no line to put there".into());
            };
            Want::Line {
                path,
                line,
                regexp: arg("regexp").or_else(|| arg("regex")),
                present: arg("state").unwrap_or_else(|| "present".into()) != "absent",
            }
        }
        "command" | "shell" | "raw" => {
            let run = free.or_else(|| arg("cmd")).or_else(|| arg("_raw_params"));
            match run {
                Some(run) => Want::Command {
                    run,
                    creates: arg("creates"),
                },
                None => unknown("it has nothing to run".into()),
            }
        }
        "template" => unknown("a template needs Jinja, which Molda does not do (yet)".into()),
        other => unknown(format!("is not a module Molda knows (yet), `{other}`")),
    }
}

/// One task, as the map will show it for one host.
pub fn step_of(task: &Task, known: &Known) -> Step {
    Step {
        name: task.name.clone(),
        want: want_of(task, known),
        root: task.root,
        maybe: task.when.clone(),
        quiet: task.quiet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOK: &str = r#"
- name: web servers
  hosts: web
  become: true
  vars:
    port: "8080"
  tasks:
    - name: remove nginx
      apt: name=nginx state=absent
    - name: install nginr
      apt:
        name: nginr
        state: present
    - name: write the site file
      copy:
        dest: /etc/nginr/site.conf
        content: "listen {{ port }}\n"
        mode: "0644"
    - name: reload nginr
      ansible.builtin.shell: systemctl reload nginr
    - name: only on tuesdays
      file:
        path: /srv/x
        state: directory
      when: weekday == 'tue'
    - name: make a template
      template:
        src: a.j2
        dest: /etc/a
"#;

    #[test]
    fn reads_a_playbook_the_way_it_was_written() {
        let plays = read_body(BOOK, Path::new(".")).expect("it reads");
        assert_eq!(plays.len(), 1);
        let play = &plays[0];
        assert_eq!(play.hosts, "web");
        assert!(play.root);
        assert_eq!(play.tasks.len(), 6);
        assert!(
            play.tasks.iter().all(|t| t.root),
            "the play's become reaches every task"
        );
    }

    fn tasks() -> Vec<Task> {
        read_body(BOOK, Path::new(".")).expect("it reads")[0]
            .tasks
            .clone()
    }

    #[test]
    fn turns_tasks_into_something_a_host_can_be_asked_about() {
        let known: Known = vec![("port".into(), "8080".into())];
        let tasks = tasks();

        match want_of(&tasks[0], &known) {
            Want::Package { names, present } => {
                assert_eq!(names, vec!["nginx".to_string()]);
                assert!(!present, "state=absent means it should go");
            }
            other => panic!("the short form should read as a package, got {other:?}"),
        }
        match want_of(&tasks[1], &known) {
            Want::Package { names, present } => {
                assert_eq!(names, vec!["nginr".to_string()]);
                assert!(present);
            }
            other => panic!("the long form should read as a package, got {other:?}"),
        }
        match want_of(&tasks[2], &known) {
            Want::Copy {
                dest,
                content,
                mode,
            } => {
                assert_eq!(dest, "/etc/nginr/site.conf");
                assert_eq!(
                    content, "listen 8080\n",
                    "the play's own variable is filled in"
                );
                assert_eq!(mode.as_deref(), Some("0644"));
            }
            other => panic!("copy should read as a file to write, got {other:?}"),
        }
        match want_of(&tasks[3], &known) {
            Want::Command { run, .. } => assert_eq!(run, "systemctl reload nginr"),
            other => panic!("a shell task should read as a command, got {other:?}"),
        }
    }

    #[test]
    fn a_when_makes_the_step_a_maybe() {
        let known: Known = vec![("port".into(), "8080".into())];
        let step = step_of(&tasks()[4], &known);
        assert_eq!(step.maybe.as_deref(), Some("weekday == 'tue'"));
    }

    #[test]
    fn a_module_molda_does_not_know_says_so_instead_of_guessing() {
        let known: Known = vec![];
        match want_of(&tasks()[5], &known) {
            Want::Unknown { module, why } => {
                assert_eq!(module, "template");
                assert!(why.contains("Jinja"));
            }
            other => panic!("a template is not guessed at, got {other:?}"),
        }
    }

    #[test]
    fn a_value_molda_cannot_fill_in_stops_the_task_honestly() {
        let task = Task {
            name: "x".into(),
            module: "copy".into(),
            args: vec![
                ("dest".into(), "/etc/x".into()),
                ("content".into(), "{{ port | int }}".into()),
            ],
            free: None,
            root: false,
            when: None,
            items: None,
            trouble: None,
            quiet: false,
            home: None,
        };
        match want_of(&task, &vec![("port".into(), "80".into())]) {
            Want::Unknown { why, .. } => assert!(why.contains("filter")),
            other => panic!("a filter should stop it, got {other:?}"),
        }
    }
}
