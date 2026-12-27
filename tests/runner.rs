//! The whole chain of Molda's own engine, run for real on the machine the
//! test is on. No Ansible, no ssh, no server.

use molda::model::{Change, Map, Task};
use molda::runner::{self, Book, Fresh, Plan, Stop, vault};
use std::path::{Path, PathBuf};

/// A folder of its own for each test, so two tests never tread on each other.
struct Room(PathBuf);

impl Drop for Room {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An inventory holding only the machine the test is running on.
const HERE: &str = "here ansible_connection=local\n\n[web]\nhere\n\n[web:vars]\nsite_port=8080\n";

impl Room {
    fn new(what: &str) -> Room {
        let dir = std::env::temp_dir().join(format!("molda-test-{}-{what}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder to work in");
        let room = Room(dir.canonicalize().expect("it is there"));
        room.write("inventory.ini", HERE);
        room
    }

    /// `HOME` in a playbook stands for this folder.
    fn write(&self, name: &str, body: &str) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().expect("it has a folder")).expect("a folder");
        std::fs::write(&path, body.replace("ROOM", &self.0.display().to_string()))
            .expect("it is written");
    }

    fn there(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name))
            .unwrap_or_else(|e| panic!("{name} is there. {e}"))
    }

    /// One play on `web` with these tasks and whatever stands beside them.
    fn play(&self, tasks: &str) {
        self.write(
            "site.yml",
            &format!("- hosts: web\n  gather_facts: false\n  tasks:\n{tasks}"),
        );
    }

    fn book(&self) -> Book {
        Book::open(
            &self.0,
            &self.0.join("site.yml"),
            &self.0.join("inventory.ini"),
        )
        .unwrap_or_else(|e| panic!("it reads. {e}"))
    }

    fn plan(&self) -> Plan {
        runner::plan(&self.book(), &Fresh::default(), &mut |_| {})
    }

    fn run(&self, agreed: &[String]) -> (Result<(), Stop>, String) {
        let mut said = String::new();
        let got = runner::apply(&self.book(), &Fresh::default(), agreed, &mut |l| {
            said.push_str(l);
            said.push('\n');
        });
        (got, said)
    }

    /// Run it, and then see that a second time has nothing left to do.
    fn settles(&self) -> String {
        let plan = self.plan();
        assert_eq!(plan.refused, Vec::<String>::new());
        let (got, said) = self.run(&locks(&plan));
        got.unwrap_or_else(|e| panic!("it runs. {e}\n{said}"));
        for task in self.plan().check.tasks_for("here") {
            assert_eq!(
                task.change,
                Change::None,
                "{} is settled by now, {:?}",
                task.name,
                task.why
            );
        }
        said
    }
}

/// The ids a person agrees to when they say yes to everything on the map.
fn locks(plan: &Plan) -> Vec<String> {
    let mut map = Map::default();
    let mut node = molda::model::Node::new("n", "n", molda::model::Kind::Server);
    for (host, tasks) in &plan.check.hosts {
        node.hosts.push(molda::model::Host {
            name: host.clone(),
            groups: Vec::new(),
            change: Change::None,
            matched_on: None,
            at: None,
            runs: Vec::new(),
            tasks: tasks.clone(),
        });
    }
    map.nodes.push(node);
    map.finish();
    map.locks.into_iter().map(|l| l.id).collect()
}

fn find(plan: &Plan, name: &str) -> Task {
    let all = plan.check.tasks_for("here");
    all.iter()
        .find(|t| t.name == name)
        .cloned()
        .unwrap_or_else(|| panic!("{name} is on the list, {plan:?}"))
}

fn has(plan: &Plan, name: &str) -> bool {
    plan.check.tasks_for("here").iter().any(|t| t.name == name)
}

const FILES: &str = r#"
    - name: make the folder
      file: {path: ROOM/out, state: directory, mode: "0755"}
    - name: write the site file
      copy:
        dest: ROOM/out/site.conf
        content: "listen {{ site_port }}\n"
        mode: "0644"
    - name: keep a line in another file
      lineinfile: {path: ROOM/out/hosts, line: "10.0.1.11 web-1", create: true}
    - name: the old file should go
      file: {path: ROOM/out/old.txt, state: absent}
"#;

#[test]
fn plans_and_runs_a_playbook_without_ansible() {
    let room = Room::new("run");
    room.play(FILES);
    room.write("out/old.txt", "take me away\n");

    let plan = room.plan();
    assert_eq!(find(&plan, "make the folder").change, Change::None);
    assert_eq!(find(&plan, "write the site file").change, Change::Create);
    assert_eq!(
        find(&plan, "keep a line in another file").change,
        Change::Create
    );
    assert_eq!(find(&plan, "the old file should go").change, Change::Delete);
    // Nothing has happened yet. A plan only asks.
    assert!(!room.there("out/site.conf"));
    assert!(room.there("out/old.txt"));

    room.settles();
    assert_eq!(room.read("out/site.conf"), "listen 8080\n");
    assert_eq!(room.read("out/hosts"), "10.0.1.11 web-1\n");
    assert!(!room.there("out/old.txt"));
}

#[test]
fn nothing_starts_without_a_yes_to_what_goes() {
    let room = Room::new("consent");
    room.play(FILES);
    room.write("out/old.txt", "keep me\n");
    let (got, _) = room.run(&[]);
    assert!(matches!(got, Err(Stop::NotStarted(_))), "{got:?}");
    assert!(room.there("out/old.txt"));
    assert!(
        !room.there("out/site.conf"),
        "not even the harmless part ran"
    );
}

#[test]
fn a_yes_is_for_one_thing_on_one_host() {
    let room = Room::new("one-yes");
    room.write(
        "inventory.ini",
        "[web]\none ansible_connection=local file=a\ntwo ansible_connection=local file=b\n",
    );
    room.play("    - name: tidy\n      file: {path: \"ROOM/{{ file }}\", state: absent}\n");
    room.write("a", "");
    room.write("b", "");
    let all = locks(&room.plan());
    assert_eq!(all.len(), 2);
    let (got, _) = room.run(&all[..1]);
    assert!(matches!(got, Err(Stop::NotStarted(_))));
    assert!(room.there("a") && room.there("b"));
    room.run(&all).0.expect("with both it runs");
    assert!(!room.there("a") && !room.there("b"));

    // The same task, and another target by now. The old yes is not for that.
    room.write(
        "inventory.ini",
        "[web]\none ansible_connection=local file=c\ntwo ansible_connection=local file=b\n",
    );
    room.write("c", "");
    assert!(matches!(room.run(&all).0, Err(Stop::NotStarted(_))));
    assert!(room.there("c"));
}

#[test]
fn a_yes_on_one_host_is_not_a_yes_on_another() {
    let room = Room::new("two-hosts");
    room.write(
        "inventory.ini",
        "[web]\none ansible_connection=local\ntwo ansible_connection=local\n",
    );
    room.play("    - name: tidy\n      file: {path: ROOM/same, state: absent}\n");
    room.write("same", "");
    let all = locks(&room.plan());
    assert_eq!(all.len(), 2);
    assert!(matches!(room.run(&all[..1]).0, Err(Stop::NotStarted(_))));
    assert!(room.there("same"));
}

#[test]
fn half_a_playbook_never_runs() {
    let room = Room::new("half");
    for gap in [
        "    - name: gap\n      community.docker.docker_container: {name: x}\n",
        "    - name: gap\n      copy: {dest: ROOM/x, content: x, no_such_word: 1}\n",
        "    - name: gap\n      copy: {dest: ROOM/x, content: x}\n      no_such_word: 1\n",
        "    - name: gap\n      copy: {dest: ROOM/x, content: \"{{ 1 | no_such_filter }}\"}\n",
        "    - name: gap\n      copy: {dest: ROOM/x, content: x}\n      async: 10\n",
    ] {
        room.play(&format!(
            "    - name: before\n      copy: {{dest: ROOM/before, content: x}}\n{gap}"
        ));
        let plan = room.plan();
        assert!(!plan.refused.is_empty(), "{gap}");
        let (got, _) = room.run(&[]);
        assert!(matches!(got, Err(Stop::Refused(_))), "{gap} {got:?}");
        assert!(!room.there("before"), "nothing at all ran, {gap}");
    }
}

#[test]
fn a_gap_that_never_runs_does_not_matter() {
    let room = Room::new("gap");
    room.play("    - name: gap\n      win_feature: {name: x}\n      when: site_port == 1\n    - name: after\n      copy: {dest: ROOM/after, content: x}\n");
    room.settles();
    assert!(room.there("after"));
}

#[test]
fn conditions_count_wherever_they_stand() {
    let room = Room::new("when");
    for role in ["skipped", "wanted"] {
        room.write(
            &format!("roles/{role}/tasks/main.yml"),
            &format!("- name: {role}\n  copy: {{dest: ROOM/{role}, content: x}}\n"),
        );
    }
    room.write(
        "site.yml",
        r#"
- hosts: web
  gather_facts: false
  roles:
    - {role: skipped, when: false}
    - {role: wanted, when: site_port | int == 8080}
  tasks:
    - name: from a block
      when: site_port | int > 9000
      block:
        - copy: {dest: ROOM/block, content: x}
    - name: a list means all of it
      copy: {dest: ROOM/list, content: x}
      when:
        - site_port is defined
        - nobody is defined
"#,
    );
    room.settles();
    assert!(room.there("wanted"));
    for no in ["skipped", "block", "list"] {
        assert!(!room.there(no), "{no}");
    }
}

#[test]
fn never_means_never() {
    let room = Room::new("never");
    room.play("    - copy: {dest: ROOM/wipe, content: x}\n      tags: [never, wipe]\n    - copy: {dest: ROOM/ok, content: x}\n      tags: web\n");
    room.settles();
    assert!(!room.there("wipe") && room.there("ok"));
}

#[test]
fn once_is_once_and_a_delegate_does_the_work() {
    let room = Room::new("once");
    room.write("inventory.ini", "[web]\none ansible_connection=local\ntwo ansible_connection=local\n[db]\nother ansible_connection=local\n");
    room.play(
        r#"
    - shell: echo {{ inventory_hostname }} >> ROOM/once
      run_once: true
    - shell: echo {{ inventory_hostname }} >> ROOM/asked
      delegate_to: other
"#,
    );
    let (got, said) = room.run(&[]);
    got.unwrap_or_else(|e| panic!("{e} {said}"));
    assert_eq!(room.read("once"), "one\n");
    let mut asked: Vec<String> = room.read("asked").lines().map(str::to_string).collect();
    asked.sort();
    assert_eq!(asked, ["one", "two"]);
}

#[test]
fn templates_loops_and_registered_values() {
    let room = Room::new("template");
    room.write("templates/site.j2", "# {{ ansible_managed }}\n{% for s in sites %}\nserver {{ s.name }}:{{ s.port | default(80) }};\n{% endfor %}\n");
    room.write(
        "site.yml",
        r#"
- hosts: web
  gather_facts: false
  vars:
    sites: [{name: a}, {name: b, port: 81}]
  tasks:
    - name: from a template
      template: {src: site.j2, dest: ROOM/site.conf}
    - name: one each
      copy: {dest: "ROOM/{{ item.name }}", content: "{{ item.name | upper }}"}
      loop: "{{ sites }}"
    - name: ask
      command: echo {{ sites | length }}
      register: said
      changed_when: false
    - name: use the answer
      copy: {dest: ROOM/said, content: "{{ said.stdout }}"}
      when: said.rc == 0
"#,
    );
    let plan = room.plan();
    assert_eq!(find(&plan, "ask").change, Change::None);
    assert_eq!(
        find(&plan, "use the answer").change,
        Change::Unknown,
        "it leans on a command that has not run"
    );
    let (got, said) = room.run(&[]);
    got.unwrap_or_else(|e| panic!("{e} {said}"));
    assert_eq!(
        room.read("site.conf"),
        "# Ansible managed\nserver a:80;\nserver b:81;\n"
    );
    assert_eq!(room.read("a"), "A");
    assert_eq!(room.read("said"), "2");
}

#[test]
fn a_server_can_not_slip_a_template_in() {
    let room = Room::new("inject");
    room.write("evil", "{{ lookup('env', 'HOME') }}");
    room.play("    - command: cat ROOM/evil\n      register: got\n    - copy: {dest: ROOM/out, content: \"{{ got.stdout }}\"}\n");
    room.run(&[]).0.expect("it runs");
    assert_eq!(room.read("out"), "{{ lookup('env', 'HOME') }}");
}

#[test]
fn handlers_run_once_at_the_end_and_only_when_called() {
    let room = Room::new("handlers");
    room.write(
        "site.yml",
        r#"
- hosts: web
  gather_facts: false
  tasks:
    - copy: {dest: "ROOM/{{ item }}", content: x}
      loop: [a, b]
      notify: restart
    - copy: {dest: ROOM/c, content: x}
      notify: [restart, all of them]
    - shell: echo task >> ROOM/order
  handlers:
    - name: restart
      shell: echo restart >> ROOM/order
    - name: by a topic
      listen: all of them
      shell: echo topic >> ROOM/order
    - name: nobody calls
      shell: echo never >> ROOM/order
"#,
    );
    let plan = room.plan();
    assert!(has(&plan, "restart") && !has(&plan, "nobody calls"));
    room.run(&[]).0.expect("it runs");
    assert_eq!(room.read("order"), "task\nrestart\ntopic\n");
    room.run(&[]).0.expect("it runs again");
    assert_eq!(
        room.read("order"),
        "task\nrestart\ntopic\ntask\n",
        "nothing changed, so nothing restarts"
    );
}

#[test]
fn a_block_catches_and_cleans_up() {
    let room = Room::new("rescue");
    room.play(
        r#"
    - block:
        - command: "false"
        - copy: {dest: ROOM/after, content: x}
      rescue:
        - copy: {dest: ROOM/rescued, content: "{{ ansible_failed_result.rc }}"}
      always:
        - copy: {dest: ROOM/always, content: x}
    - copy: {dest: ROOM/on, content: x}
"#,
    );
    let (got, said) = room.run(&[]);
    got.unwrap_or_else(|e| panic!("{e} {said}"));
    assert!(!room.there("after"));
    assert_eq!(room.read("rescued"), "1");
    assert!(room.there("always") && room.there("on"));
}

#[test]
fn a_failure_stops_the_host_and_says_so() {
    let room = Room::new("fails");
    room.play("    - command: \"false\"\n      ignore_errors: true\n    - shell: echo no >&2; exit 3\n    - copy: {dest: ROOM/after, content: x}\n");
    let (got, _) = room.run(&[]);
    let Err(Stop::Broke(why)) = got else {
        panic!("{got:?}")
    };
    assert!(why.contains("no"), "{why}");
    assert!(!room.there("after"));
}

#[test]
fn a_playbook_that_is_sure_to_stop_is_not_started() {
    let room = Room::new("stops");
    room.play("    - copy: {dest: ROOM/before, content: x}\n    - copy: {dest: ROOM/x, content: \"{{ nobody_set_this }}\"}\n");
    let plan = room.plan();
    assert!(plan.stops[0].contains("nobody_set_this"), "{plan:?}");
    assert!(matches!(room.run(&[]).0, Err(Stop::NotStarted(_))));
    assert!(!room.there("before"));
}

#[test]
fn values_beat_each_other_in_the_right_order() {
    let room = Room::new("order");
    room.write(
        "inventory.ini",
        "[web]\nhere ansible_connection=local b=host\n[web:vars]\na=group\nb=group\n",
    );
    room.write("group_vars/web.yml", "c: group_vars\n");
    room.write("host_vars/here.yml", "d: host_vars\n");
    room.write(
        "roles/r/defaults/main.yml",
        "a: default\nz: default\ne: default\n",
    );
    room.write("roles/r/vars/main.yml", "f: role\n");
    room.write("roles/r/tasks/main.yml", "- copy:\n    dest: ROOM/out\n    content: \"{{ a }} {{ b }} {{ c }} {{ d }} {{ e }} {{ f }} {{ g }} {{ z }}\"\n  vars: {g: task}\n");
    room.write(
        "site.yml",
        "- hosts: web\n  gather_facts: false\n  vars: {e: play, f: play, g: play}\n  roles: [r]\n",
    );
    room.settles();
    assert_eq!(
        room.read("out"),
        "group host group_vars host_vars play role task default"
    );
}

#[test]
fn includes_and_roles_from_inside() {
    let room = Room::new("include");
    room.write(
        "more/one.yml",
        "- copy: {dest: \"ROOM/{{ name }}-{{ item }}\", content: x}\n",
    );
    room.write(
        "roles/r/tasks/extra.yml",
        "- copy: {dest: \"ROOM/{{ from }}\", content: \"{{ role_name }}\"}\n",
    );
    room.write("roles/r/defaults/main.yml", "from: default\n");
    room.play(
        r#"
    - include_tasks: more/one.yml
      loop: [a, b]
      vars: {name: x}
    - include_role: {name: r, tasks_from: extra}
      vars: {from: given}
    - import_role: {name: r, tasks_from: extra}
    - import_tasks: more/one.yml
      vars: {name: y, item: c}
"#,
    );
    room.settles();
    for file in ["x-a", "x-b", "y-c"] {
        assert!(room.there(file), "{file}");
    }
    assert_eq!(room.read("given"), "r");
    assert_eq!(room.read("default"), "r");
}

#[test]
fn a_command_is_careful_and_a_plan_never_runs_one() {
    let room = Room::new("command");
    room.write("there", "");
    room.play(
        r#"
    - name: done before
      command: touch ROOM/no creates=ROOM/there
    - name: no shell here
      command: echo a;touch ROOM/hacked
    - name: elsewhere
      shell: pwd > here
      args: {chdir: ROOM}
"#,
    );
    let plan = room.plan();
    assert_eq!(find(&plan, "done before").change, Change::None);
    assert_eq!(find(&plan, "elsewhere").change, Change::Unknown);
    assert!(!room.there("here"));
    room.run(&[]).0.expect("it runs");
    assert!(!room.there("no") && !room.there("hacked"));
    assert_eq!(room.read("here").trim(), room.0.display().to_string());
}

#[test]
fn a_host_that_cannot_be_reached_says_so_instead_of_nothing() {
    let room = Room::new("unreachable");
    room.write(
        "inventory.ini",
        "[web]\nghost ansible_host=127.0.0.1 ansible_port=1 ansible_user=nobody\n",
    );
    room.play(FILES);
    let plan = room.plan();
    let tasks = plan.check.tasks_for("ghost");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].change, Change::Unknown);
    assert!(
        plan.check
            .warnings
            .iter()
            .any(|w| w.contains("could not be reached"))
    );
    assert!(matches!(room.run(&[]).0, Err(Stop::Broke(_))));
}

#[test]
fn a_server_that_is_not_there_yet_can_still_be_planned() {
    let room = Room::new("unborn");
    room.write("inventory.ini", "[web]\nnew\n");
    room.write(
        "site.yml",
        "- hosts: web\n  become: true\n  tasks:\n    - name: install\n      package: {name: nginr}\n    - name: only there\n      copy: {dest: /x, content: x}\n      when: ansible_os_family == 'Debian'\n    - name: tidy\n      file: {path: /y, state: absent}\n",
    );
    let fresh = Fresh {
        unborn: vec!["new".into()],
        born: Vec::new(),
    };
    let plan = runner::plan(&room.book(), &fresh, &mut |_| {});
    assert!(plan.refused.is_empty() && plan.stops.is_empty(), "{plan:?}");
    let tasks = plan.check.tasks_for("new");
    assert_eq!(tasks.len(), 3);
    assert!(
        tasks
            .iter()
            .all(|t| t.change == Change::Unknown && t.lock.is_none()),
        "{tasks:?}"
    );
}

#[test]
fn a_password_in_the_inventory_stays_out_of_sight() {
    let room = Room::new("password");
    room.write(
        "inventory.ini",
        "[web]\nhere ansible_connection=local ansible_become_password=quietword77\n",
    );
    room.play("    - name: say quietword77\n      copy: {dest: ROOM/a, content: \"{{ ansible_become_password }}\"}\n");
    let plan = room.plan();
    assert!(plan.refused.is_empty(), "{plan:?}");
    let mut map = molda::demo_map(false);
    map.warn(format!("{:?}", plan.check.tasks_for("here")));
    map.finish();
    assert!(
        !map.warnings.iter().any(|w| w.contains("quietword77")),
        "{:?}",
        map.warnings
    );
}

#[test]
fn values_out_of_a_vault_are_used() {
    let room = Room::new("vault");
    room.write("key", "molda-test-password\n");
    room.write("ansible.cfg", "[defaults]\nvault_password_file = key\n");
    let locked = include_str!("data/vault.txt");
    let inline: String = locked.lines().map(|l| format!("  {l}\n")).collect();
    room.write("group_vars/all/a.yml", &format!("word: !vault |\n{inline}"));
    room.write("files/whole.txt", locked);
    room.play("    - copy: {dest: ROOM/a, content: \"{{ word }}\"}\n    - copy: {dest: ROOM/b, src: files/whole.txt}\n");
    room.settles();
    assert_eq!(room.read("a"), "correct horse battery");
    assert_eq!(room.read("b"), "correct horse battery");
}

#[test]
fn a_question_about_something_not_there_yet_does_not_shut_the_run() {
    let room = Room::new("later");
    room.play("    - copy: {dest: ROOM/tool, content: \"echo 8.4\", mode: \"0755\"}\n    - command: sh ROOM/tool\n      register: got\n      changed_when: false\n      check_mode: false\n    - copy: {dest: ROOM/out, content: \"{{ got.stdout }}\"}\n");
    let plan = room.plan();
    assert!(plan.stops.is_empty() && plan.refused.is_empty(), "{plan:?}");
    room.settles();
    assert_eq!(room.read("out"), "8.4");
}

#[test]
fn a_gap_behind_something_unknown_still_shuts_the_run() {
    for gap in ["{{ word }}", "{{ x | no_such_filter }}"] {
        let room = Room::new("behind");
        room.write(
            "group_vars/all.yml",
            "word: \"{{ lookup('no_such_lookup', 'x') }}\"\n",
        );
        room.play(&format!("    - shell: echo a\n      register: got\n    - copy: {{dest: ROOM/x, content: \"{gap}\"}}\n      with_items: \"{{{{ got.stdout_lines }}}}\"\n"));
        let plan = room.plan();
        assert!(
            plan.refused.iter().any(|r| r.contains("no_such_")),
            "{gap} {plan:?}"
        );
    }
}

#[test]
fn older_kinds_of_loops() {
    let room = Room::new("loops");
    room.play(
        r#"
    - shell: "echo {{ item }}1; echo {{ item }}2"
      loop: [a, b]
      changed_when: false
      check_mode: false
      register: got
    - copy: {dest: "ROOM/{{ item.0.item }}-{{ item.1 }}", content: x}
      with_subelements: ["{{ got.results }}", stdout_lines]
    - copy: {dest: "ROOM/n{{ item.0 }}{{ item.1 }}", content: x}
      with_nested: [[1, 2], [3, 4]]
    - copy: {dest: "ROOM/t{{ item.0 }}{{ item.1 }}", content: x}
      with_together: [[1, 2], [3, 4]]
"#,
    );
    room.settles();
    for name in ["a-a1", "a-a2", "b-b2", "n13", "n24", "t13", "t24"] {
        assert!(room.there(name), "{name}");
    }
    assert!(!room.there("t14"));
}

#[test]
fn a_file_that_is_not_there_has_its_number() {
    let room = Room::new("number");
    room.write("some", "a\n");
    room.play("    - replace: {path: \"ROOM/{{ item }}\", regexp: a, replace: b}\n      loop: [none, some]\n      register: got\n      failed_when: got.rc is defined and got.rc not in (257, 0)\n");
    room.settles();
}

#[test]
fn a_loop_can_build_a_list() {
    let room = Room::new("builds");
    room.play(
        r#"
    - set_fact: {all: "{{ all | default([]) + [item] }}"}
      loop: [a, b, c, d]
      when: item != 'b'
    - copy: {dest: ROOM/out, content: "{{ all | join(',') }}"}
"#,
    );
    room.settles();
    assert_eq!(room.read("out"), "a,c,d");
}

#[test]
fn a_password_is_made_up_once() {
    let room = Room::new("made-up");
    room.play("    - copy: {dest: ROOM/a, content: \"{{ lookup('password', 'keys/one length=12 chars=digits') }}\"}\n    - copy: {dest: ROOM/b, content: \"{{ lookup('password', 'keys/one') }}\"}\n");
    assert_eq!(
        room.plan().check.tasks_for("here")[0].change,
        Change::Unknown
    );
    assert!(!room.there("keys/one"));
    room.settles();
    let word = room.read("a");
    assert!(word.len() == 12 && word.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(word, room.read("b"));
}

#[test]
fn find_looks_and_limits_stay() {
    let room = Room::new("find");
    for name in ["d/a.log", "d/b.txt", "d/.c.log", "d/e/f.log"] {
        room.write(name, "one\ntwo\n");
    }
    room.play(
        r#"
    - find: {paths: ROOM/d, patterns: "*.log", recurse: true}
      register: deep
    - find: {paths: ROOM/d, patterns: "^.*log$", use_regex: true, hidden: true, contains: "tw"}
      register: flat
    - find: {paths: [ROOM/d, ROOM/none], file_type: directory}
      register: folders
    - copy:
        dest: ROOM/out
        content: "{{ deep.files | map(attribute='path') | map('basename') | join(',') }} {{ deep.examined }} {{ flat.matched }} {{ folders.matched }} {{ folders.skipped_paths | length }}"
    - pam_limits: {dest: ROOM/limits, domain: "*", limit_type: hard, limit_item: core, value: 0}
"#,
    );
    room.settles();
    assert_eq!(room.read("out"), "a.log,f.log 5 2 1 1");
    assert_eq!(room.read("limits"), "*\thard\tcore\t0\n");
}

#[test]
fn no_log_keeps_a_secret_out_of_everything_a_person_sees() {
    let room = Room::new("quiet");
    room.play("    - name: write the password\n      copy: {dest: ROOM/secret.conf, content: \"key hunter2\\n\"}\n      no_log: true\n    - debug: {msg: key hunter2}\n      no_log: true\n    - name: tidy\n      file: {path: ROOM/hunter2, state: absent}\n      no_log: true\n    - shell: echo hunter2 >&2; exit 1\n      no_log: true\n");
    room.write("hunter2", "");
    let plan = room.plan();
    assert_eq!(find(&plan, "write the password").change, Change::Create);
    assert!(!format!("{plan:?}").contains("hunter2"), "{plan:?}");
    let (got, said) = room.run(&locks(&plan));
    assert!(
        !format!("{got:?} {said}").contains("hunter2"),
        "{got:?} {said}"
    );
    // It still did the work, in full.
    assert_eq!(room.read("secret.conf"), "key hunter2\n");
    assert!(!room.there("hunter2"));
}

#[test]
fn stat_tells_the_next_step_what_is_there() {
    let room = Room::new("stat");
    room.write("a", "hello\n");
    room.play(
        r#"
    - stat: {path: "ROOM/{{ item }}"}
      loop: [a, b]
      register: seen
    - copy: {dest: "ROOM/{{ item.item }}.new", content: "{{ item.stat.exists }}"}
      loop: "{{ seen.results }}"
      loop_control: {label: "{{ item.item }}"}
    - set_fact: {count: "{{ seen.results | selectattr('stat.exists') | list | length }}"}
    - assert: {that: count | int == 1}
    - replace: {path: ROOM/a, regexp: "^hel+o", replace: bye}
    - blockinfile: {path: ROOM/a, block: "one\ntwo"}
"#,
    );
    room.settles();
    assert_eq!(room.read("a.new"), "True");
    assert_eq!(room.read("b.new"), "False");
    assert_eq!(
        room.read("a"),
        "bye\n# BEGIN ANSIBLE MANAGED BLOCK\none\ntwo\n# END ANSIBLE MANAGED BLOCK\n"
    );
}

#[test]
fn asks_every_library_file_to_stay_out() {
    let room = Room::new("library");
    room.play(FILES);
    std::fs::create_dir_all(room.0.join("library")).expect("a folder");
    let got = Book::open(
        &room.0,
        Path::new(&room.0.join("site.yml")),
        &room.0.join("inventory.ini"),
    );
    assert!(got.is_err());
}

#[test]
fn a_lock_does_not_say_what_a_vault_holds() {
    let room = Room::new("lock-secret");
    room.write("key", "molda-test-password\n");
    room.write("ansible.cfg", "[defaults]\nvault_password_file = key\n");
    let inline: String = include_str!("data/vault.txt")
        .lines()
        .map(|l| format!("  {l}\n"))
        .collect();
    room.write("group_vars/all.yml", &format!("word: !vault |\n{inline}"));
    room.write("correct horse battery", "x");
    room.play("    - name: \"remove {{ word }}\"\n      file: {path: \"ROOM/{{ word }}\", state: absent}\n");
    let plan = room.plan();
    let yes = locks(&plan);
    assert_eq!(yes.len(), 1);
    assert!(!yes[0].contains("horse"), "{yes:?}");
    let (got, said) = room.run(&yes);
    assert!(got.is_ok(), "{got:?}");
    assert!(!vault::hide(&said).contains("horse"), "{said}");
    assert!(!room.there("correct horse battery"));
}
