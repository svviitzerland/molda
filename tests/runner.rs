//! The whole chain of Molda's own engine, run for real on the machine the
//! test is on. No Ansible, no ssh, no server.

use molda::model::Change;
use molda::runner;
use std::path::{Path, PathBuf};

/// A folder of its own for each test, so two tests never tread on each other.
fn room(what: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("molda-test-{}-{what}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a folder to work in");
    dir
}

fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a folder for the file");
    }
    std::fs::write(&path, body).expect("the file is written");
    path
}

/// An inventory holding only the machine the test is running on.
const HERE: &str = "here ansible_connection=local\n\n[web]\nhere\n\n[web:vars]\nsite_port=8080\n";

fn book(dir: &Path) -> String {
    format!(
        r#"
- name: the test box
  hosts: web
  vars:
    where: {}
  tasks:
    - name: make the folder
      file:
        path: "{{{{ where }}}}/out"
        state: directory
        mode: "0755"
    - name: write the site file
      copy:
        dest: "{{{{ where }}}}/out/site.conf"
        content: "listen {{{{ site_port }}}}\n"
        mode: "0644"
    - name: keep a line in another file
      lineinfile:
        path: "{{{{ where }}}}/out/hosts"
        line: "10.0.1.11 web-1"
    - name: the old file should go
      file:
        path: "{{{{ where }}}}/out/old.txt"
        state: absent
    - name: molda cannot read this one
      template:
        src: a.j2
        dest: "{{{{ where }}}}/out/a"
    - name: only sometimes
      file:
        path: "{{{{ where }}}}/out/maybe"
        state: touch
      when: the_moon_is_full
"#,
        dir.display()
    )
}

#[test]
fn plans_and_runs_a_playbook_without_ansible() {
    let dir = room("run");
    let list = write(&dir, "inventory.ini", HERE);
    let play = write(&dir, "site.yml", &book(&dir));
    write(&dir, "out/old.txt", "take me away\n");

    let (plays, inv) = runner::look(&play, &list).expect("the files read");
    assert_eq!(inv.hosts.len(), 1);

    let planned = runner::plan(&plays, &inv);
    let tasks = planned.tasks_for("here");
    let change = |name: &str| {
        tasks
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is on the list"))
            .change
    };
    assert_eq!(
        change("make the folder"),
        Change::None,
        "the folder is already there"
    );
    assert_eq!(change("write the site file"), Change::Create);
    assert_eq!(change("keep a line in another file"), Change::Create);
    assert_eq!(change("the old file should go"), Change::Delete);
    assert_eq!(change("molda cannot read this one"), Change::Unknown);
    assert_eq!(
        change("only sometimes"),
        Change::Unknown,
        "a condition Molda cannot read is a maybe"
    );

    // Nothing has happened yet. A plan only asks.
    assert!(!dir.join("out/site.conf").exists());
    assert!(dir.join("out/old.txt").exists());

    let mut said = Vec::new();
    let mut log = |line: &str| said.push(line.to_string());
    runner::apply(
        &plays,
        &inv,
        &["the old file should go".to_string()],
        &mut log,
    )
    .expect("it runs");

    assert_eq!(
        std::fs::read_to_string(dir.join("out/site.conf")).expect("it is there"),
        "listen 8080\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("out/hosts")).expect("it is there"),
        "10.0.1.11 web-1\n"
    );
    assert!(
        !dir.join("out/old.txt").exists(),
        "the one that was agreed to is gone"
    );
    assert!(
        !dir.join("out/maybe").exists(),
        "a step Molda could not read is never run"
    );
    assert!(
        !dir.join("out/a").exists(),
        "a module Molda does not know is never guessed at"
    );

    // The second time round there is nothing left to do.
    let again = runner::plan(&plays, &inv);
    for task in again.tasks_for("here") {
        if task.change == Change::Unknown {
            continue;
        }
        assert_eq!(
            task.change,
            Change::None,
            "{} should be settled by now",
            task.name
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nothing_is_taken_away_without_a_yes() {
    let dir = room("consent");
    let list = write(&dir, "inventory.ini", HERE);
    let play = write(&dir, "site.yml", &book(&dir));
    write(&dir, "out/old.txt", "keep me\n");

    let (plays, inv) = runner::look(&play, &list).expect("the files read");
    let mut log = |_: &str| {};
    // Nobody agreed to anything this time.
    runner::apply(&plays, &inv, &[], &mut log).expect("it runs");

    assert!(
        dir.join("out/old.txt").exists(),
        "with no yes, the file stays"
    );
    assert!(
        dir.join("out/site.conf").exists(),
        "the rest of the work still happens"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_host_that_cannot_be_reached_says_so_instead_of_nothing() {
    let dir = room("unreachable");
    let list = write(
        &dir,
        "inventory.ini",
        "ghost ansible_host=127.0.0.1 ansible_port=1 ansible_user=nobody\n\n[web]\nghost\n",
    );
    let play = write(&dir, "site.yml", &book(&dir));

    let (plays, inv) = runner::look(&play, &list).expect("the files read");
    let planned = runner::plan(&plays, &inv);
    let tasks = planned.tasks_for("ghost");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].change, Change::Unknown);
    assert!(
        planned
            .warnings
            .iter()
            .any(|w| w.contains("could not be reached"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_log_keeps_a_secret_out_of_everything_a_person_sees() {
    let dir = room("quiet");
    let list = write(&dir, "inventory.ini", HERE);
    let play = write(
        &dir,
        "site.yml",
        &format!(
            r#"
- name: the quiet one
  hosts: web
  tasks:
    - name: write the database password
      copy:
        dest: "{}/secret.conf"
        content: "password = hunter2\n"
      no_log: true
"#,
            dir.display()
        ),
    );

    let (plays, inv) = runner::look(&play, &list).expect("the files read");
    let planned = runner::plan(&plays, &inv);
    let tasks = planned.tasks_for("here");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].change, Change::Create);
    assert_eq!(tasks[0].why.as_deref(), Some("hidden by `no_log`"));

    let seen = format!("{:?} {:?}", tasks, planned.warnings);
    assert!(!seen.contains("hunter2"), "a secret never reaches the map");

    let mut said = Vec::new();
    let mut log = |line: &str| said.push(line.to_string());
    runner::apply(&plays, &inv, &[], &mut log).expect("it runs");
    assert!(
        !said.join("\n").contains("hunter2"),
        "a secret never reaches the log"
    );
    // It still did the work, in full.
    assert_eq!(
        std::fs::read_to_string(dir.join("secret.conf")).expect("it is there"),
        "password = hunter2\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
