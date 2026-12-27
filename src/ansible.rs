//! Reading `ansible-inventory --list` and `ansible-playbook --check --diff`.
//!
//! Check mode is not a promise. A `shell` task cannot say what it would do, so
//! Molda writes "not known before it runs" instead of "no change". Being wrong
//! quietly is worse than saying nothing.

use crate::model::{Change, Task};
use serde_json::Value;

/// A host as the inventory describes it.
#[derive(Clone, Debug)]
pub struct InventoryHost {
    pub name: String,
    pub groups: Vec<String>,
    /// What `ansible_host` says, or the name of the host itself.
    pub address: Option<String>,
}

/// Modules whose effect cannot be known without running them.
fn is_opaque(action: &str) -> bool {
    let a = action.rsplit('.').next().unwrap_or(action);
    matches!(
        a,
        "shell" | "command" | "raw" | "script" | "expect" | "iptables"
    )
}

/// Read the JSON of `ansible-inventory --list`.
pub fn read_inventory(json: &Value) -> Vec<InventoryHost> {
    let mut hosts: Vec<InventoryHost> = Vec::new();
    let Some(top) = json.as_object() else {
        return hosts;
    };

    let hostvars = json.pointer("/_meta/hostvars");
    let note = |name: &str, group: Option<&str>, hosts: &mut Vec<InventoryHost>| {
        let entry = match hosts.iter_mut().find(|h| h.name == name) {
            Some(h) => h,
            None => {
                let vars = hostvars.and_then(|v| v.get(name));
                let address = ["ansible_host", "ansible_ssh_host"]
                    .iter()
                    .find_map(|k| vars.and_then(|v| v.get(*k)).and_then(Value::as_str))
                    .map(str::to_string);
                hosts.push(InventoryHost {
                    name: name.to_string(),
                    groups: Vec::new(),
                    address,
                });
                hosts.last_mut().expect("just pushed")
            }
        };
        if let Some(g) = group {
            // `all` and `ungrouped` say nothing about what a host is for.
            if g != "all" && g != "ungrouped" && !entry.groups.iter().any(|h| h == g) {
                entry.groups.push(g.to_string());
            }
        }
    };

    for (group, body) in top {
        if group == "_meta" {
            continue;
        }
        if let Some(list) = body.get("hosts").and_then(Value::as_array) {
            for h in list.iter().filter_map(Value::as_str) {
                note(h, Some(group), &mut hosts);
            }
        }
    }
    // A host that only shows up in `_meta` is still a host.
    if let Some(vars) = hostvars.and_then(Value::as_object) {
        for name in vars.keys() {
            note(name, None, &mut hosts);
        }
    }
    hosts.sort_by(|a, b| a.name.cmp(&b.name));
    hosts
}

/// What a check run found, per host.
#[derive(Clone, Debug, Default)]
pub struct CheckResult {
    pub hosts: Vec<(String, Vec<Task>)>,
    /// Anything that makes the answer less trustworthy, said plainly.
    pub warnings: Vec<String>,
}

impl CheckResult {
    pub fn tasks_for(&self, host: &str) -> Vec<Task> {
        self.hosts
            .iter()
            .find(|(h, _)| h == host)
            .map(|(_, t)| t.clone())
            .unwrap_or_default()
    }

    /// The one word for a host, taken from its tasks.
    ///
    /// A task that takes a file or a package away is a change to the host, not
    /// the end of it. Only Terraform can say a server is being destroyed, so
    /// nothing here ever paints a box red.
    pub fn change_for(&self, host: &str) -> Change {
        let change = self
            .tasks_for(host)
            .iter()
            .fold(Change::None, |acc, t| acc.or_stronger(t.change));
        match change {
            Change::Delete | Change::Replace => Change::Update,
            other => other,
        }
    }
}

/// Read the JSON of `ansible-playbook --check --diff` with the json callback.
pub fn read_check(json: &Value) -> CheckResult {
    let mut out = CheckResult::default();
    let Some(plays) = json.get("plays").and_then(Value::as_array) else {
        out.warnings
            .push("The check run gave no plays, so nothing is known about the hosts.".into());
        return out;
    };

    let mut opaque = 0u32;
    for play in plays {
        let Some(tasks) = play.get("tasks").and_then(Value::as_array) else {
            continue;
        };
        for task in tasks {
            let name = task
                .pointer("/task/name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("a task without a name")
                .to_string();
            let Some(hosts) = task.get("hosts").and_then(Value::as_object) else {
                continue;
            };
            for (host, result) in hosts {
                let action = task
                    .pointer("/task/action")
                    .or_else(|| result.get("action"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let failed = result
                    .get("failed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let gone = result
                    .get("unreachable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let skipped = result
                    .get("skipped")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let changed = result
                    .get("changed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let censored = result.get("censored").is_some();

                let (change, why) = if gone {
                    (
                        Change::Unknown,
                        Some("the server does not answer".to_string()),
                    )
                } else if failed {
                    // The rest of the steps on this host were never looked at.
                    let said = result
                        .get("msg")
                        .and_then(Value::as_str)
                        .and_then(|m| m.lines().find(|l| !l.trim().is_empty()));
                    let why = match said {
                        Some(said) if !censored => format!(
                            "the check run stopped here. {}",
                            crate::redact::line(said.trim())
                        ),
                        _ => "the check run stopped here".to_string(),
                    };
                    (Change::Unknown, Some(why))
                } else if is_opaque(action) {
                    opaque += 1;
                    (
                        Change::Unknown,
                        Some(format!("`{action}` cannot say what it would do")),
                    )
                } else if skipped {
                    let reason = result
                        .get("skipped_reason")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if reason.contains("check mode") || reason.contains("check_mode") {
                        (
                            Change::Unknown,
                            Some("it does not work in check mode".to_string()),
                        )
                    } else {
                        (Change::None, None)
                    }
                } else if censored {
                    // `no_log` is on. The task is kept, its content is not.
                    (
                        if changed {
                            Change::Update
                        } else {
                            Change::None
                        },
                        Some("hidden by no_log".to_string()),
                    )
                } else if changed {
                    (Change::Update, None)
                } else {
                    (Change::None, None)
                };

                let task = Task {
                    lock: None,
                    name: name.clone(),
                    change,
                    why,
                };
                match out.hosts.iter_mut().find(|(h, _)| h == host) {
                    Some((_, list)) => list.push(task),
                    None => out.hosts.push((host.clone(), vec![task])),
                }
            }
        }
    }
    if opaque > 0 {
        out.warnings.push(format!(
            "{opaque} task{} run a command, so check mode cannot say what they would do.",
            if opaque == 1 { "" } else { "s" }
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_groups_and_addresses() {
        let inv = json!({
            "_meta": {"hostvars": {"web-1": {"ansible_host": "10.0.1.4"}, "web-2": {}}},
            "all": {"children": ["web"]},
            "web": {"hosts": ["web-1", "web-2"]}
        });
        let hosts = read_inventory(&inv);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].name, "web-1");
        assert_eq!(hosts[0].groups, vec!["web".to_string()]);
        assert_eq!(hosts[0].address.as_deref(), Some("10.0.1.4"));
        assert_eq!(hosts[1].address, None);
    }

    #[test]
    fn a_shell_task_is_never_called_unchanged() {
        let run = json!({"plays": [{"tasks": [
            {"task": {"name": "restart the thing", "action": "ansible.builtin.shell"}, "hosts": {"web-1": {"changed": false}}},
            {"task": {"name": "install nginr", "action": "apt"}, "hosts": {"web-1": {"changed": true}}}
        ]}]});
        let got = read_check(&run);
        assert_eq!(got.change_for("web-1"), Change::Update);
        let tasks = got.tasks_for("web-1");
        assert_eq!(tasks[0].change, Change::Unknown);
        assert_eq!(tasks[1].change, Change::Update);
        assert_eq!(got.warnings.len(), 1);
    }

    #[test]
    fn no_log_keeps_the_task_and_drops_the_rest() {
        let run = json!({"plays": [{"tasks": [
            {"task": {"name": "write the password", "action": "copy"}, "hosts": {"db": {"changed": true, "censored": "the output has been hidden"}}}
        ]}]});
        let got = read_check(&run);
        let tasks = got.tasks_for("db");
        assert_eq!(tasks[0].change, Change::Update);
        assert_eq!(tasks[0].why.as_deref(), Some("hidden by no_log"));
    }
}
