//! Reading an inventory without Ansible, both the INI kind and the YAML kind,
//! with `group_vars` and `host_vars` beside it.

use super::vars::Known;
use saphyr::{LoadableYamlNode, Yaml};
use std::path::Path;

/// A host of the inventory, with everything known about it.
#[derive(Clone, Debug, Default)]
pub struct Host {
    pub name: String,
    pub groups: Vec<String>,
    pub vars: Known,
}

impl Host {
    /// Where to knock. `ansible_host` first, then the name itself.
    pub fn address(&self) -> String {
        super::vars::look(&self.vars, "ansible_host")
            .or_else(|| super::vars::look(&self.vars, "ansible_ssh_host"))
            .unwrap_or_else(|| self.name.clone())
    }

    pub fn user(&self) -> Option<String> {
        super::vars::look(&self.vars, "ansible_user")
            .or_else(|| super::vars::look(&self.vars, "ansible_ssh_user"))
    }

    pub fn port(&self) -> Option<u16> {
        super::vars::look(&self.vars, "ansible_port")?.parse().ok()
    }

    pub fn key(&self) -> Option<String> {
        super::vars::look(&self.vars, "ansible_ssh_private_key_file")
    }

    /// Is this one of the hosts a play asked for.
    pub fn in_pattern(&self, pattern: &str) -> bool {
        pattern
            .split(&[',', ':'][..])
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .any(|p| {
                p == "all"
                    || p == "*"
                    || p.eq_ignore_ascii_case(&self.name)
                    || self.groups.iter().any(|g| g.eq_ignore_ascii_case(p))
            })
    }
}

/// Everything an inventory holds.
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub hosts: Vec<Host>,
    /// Anything Molda had to leave out, said plainly.
    pub warnings: Vec<String>,
}

impl Inventory {
    fn host_mut(&mut self, name: &str) -> &mut Host {
        if let Some(at) = self.hosts.iter().position(|h| h.name == name) {
            return &mut self.hosts[at];
        }
        self.hosts.push(Host {
            name: name.to_string(),
            ..Host::default()
        });
        self.hosts.last_mut().expect("just pushed")
    }

    fn join(&mut self, name: &str, group: &str) {
        if group == "all" || group == "ungrouped" {
            return;
        }
        let host = self.host_mut(name);
        if !host.groups.iter().any(|g| g == group) {
            host.groups.push(group.to_string());
        }
    }

    fn set(&mut self, name: &str, key: &str, value: &str) {
        let host = self.host_mut(name);
        match host.vars.iter_mut().find(|(k, _)| k == key) {
            // What the host says itself wins over what its group says.
            Some(_) => {}
            None => host.vars.push((key.to_string(), value.to_string())),
        }
    }
}

/// `web-1 ansible_host=10.0.1.11 ansible_user=admin` becomes pairs.
fn pairs(line: &str) -> Vec<(String, String)> {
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

/// The INI kind, which is still the one most people have.
pub fn read_ini(text: &str) -> Inventory {
    let mut inv = Inventory::default();
    let mut group = String::from("ungrouped");
    let mut kind = String::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(head) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let (name, what) = head.split_once(':').unwrap_or((head, ""));
            group = name.to_string();
            kind = what.to_string();
            continue;
        }
        match kind.as_str() {
            // `[web:vars]` gives every host of the group the same value.
            "vars" => {
                let group = group.clone();
                for (key, value) in pairs(line) {
                    let names: Vec<String> = inv
                        .hosts
                        .iter()
                        .filter(|h| h.groups.contains(&group))
                        .map(|h| h.name.clone())
                        .collect();
                    for name in names {
                        inv.set(&name, &key, &value);
                    }
                }
            }
            // `[web:children]` makes one group part of another.
            "children" => {
                let child = line.split_whitespace().next().unwrap_or("").to_string();
                let group = group.clone();
                let names: Vec<String> = inv
                    .hosts
                    .iter()
                    .filter(|h| h.groups.contains(&child))
                    .map(|h| h.name.clone())
                    .collect();
                for name in names {
                    inv.join(&name, &group);
                }
            }
            _ => {
                let name = line.split_whitespace().next().unwrap_or("").to_string();
                if name.is_empty() {
                    continue;
                }
                inv.join(&name, &group.clone());
                for (key, value) in pairs(line) {
                    inv.set(&name, &key, &value);
                }
            }
        }
    }
    inv
}

fn text_of(y: &Yaml<'_>) -> Option<String> {
    match y {
        Yaml::Value(scalar) => match scalar {
            saphyr::Scalar::String(s) => Some(s.to_string()),
            saphyr::Scalar::Integer(n) => Some(n.to_string()),
            saphyr::Scalar::FloatingPoint(n) => Some(n.to_string()),
            saphyr::Scalar::Boolean(b) => Some(if *b { "true".into() } else { "false".into() }),
            saphyr::Scalar::Null => None,
        },
        _ => None,
    }
}

fn get<'a>(map: &'a Yaml<'a>, key: &'a str) -> Option<&'a Yaml<'a>> {
    map.as_mapping()?
        .get(&Yaml::Value(saphyr::Scalar::String(key.into())))
}

fn walk_group(name: &str, body: &Yaml<'_>, inv: &mut Inventory, within: &[String]) {
    let mut mine: Vec<String> = within.to_vec();
    if name != "all" && name != "ungrouped" {
        mine.push(name.to_string());
    }
    if let Some(hosts) = get(body, "hosts").and_then(|h| h.as_mapping()) {
        for (host, vars) in hosts {
            let Some(host) = text_of(host) else { continue };
            for group in &mine {
                inv.join(&host, group);
            }
            inv.host_mut(&host);
            if let Some(vars) = vars.as_mapping() {
                for (key, value) in vars {
                    if let (Some(key), Some(value)) = (text_of(key), text_of(value)) {
                        inv.set(&host, &key, &value);
                    }
                }
            }
        }
    }
    if let Some(children) = get(body, "children").and_then(|c| c.as_mapping()) {
        for (child, body) in children {
            if let Some(child) = text_of(child) {
                walk_group(&child, body, inv, &mine);
            }
        }
    }
}

/// The YAML kind.
pub fn read_yaml(text: &str) -> Result<Inventory, String> {
    let docs = Yaml::load_from_str(text)
        .map_err(|e| format!("this inventory is not YAML Molda can read. {e}"))?;
    let mut inv = Inventory::default();
    for doc in &docs {
        let Some(top) = doc.as_mapping() else {
            continue;
        };
        for (name, body) in top {
            if let Some(name) = text_of(name) {
                walk_group(&name, body, &mut inv, &[]);
            }
        }
    }
    Ok(inv)
}

/// Read whatever is at this path, and the `group_vars` and `host_vars` beside
/// it, the way Ansible would.
pub fn read(path: &Path) -> Result<Inventory, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{} could not be read. {e}", path.display()))?;
    let yaml = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e == "yml" || e == "yaml")
        .unwrap_or(false);
    let mut inv = if yaml {
        read_yaml(&text)?
    } else {
        read_ini(&text)
    };

    let beside = path.parent().unwrap_or(Path::new("."));
    // `group_vars/web.yml` first, then `host_vars/web-1.yml`, because the
    // nearer a value is said to a host, the more it counts.
    let groups: Vec<String> = {
        let mut all: Vec<String> = inv.hosts.iter().flat_map(|h| h.groups.clone()).collect();
        all.sort();
        all.dedup();
        all
    };
    for group in groups {
        if let Some(found) = load_vars(beside, "group_vars", &group) {
            let names: Vec<String> = inv
                .hosts
                .iter()
                .filter(|h| h.groups.contains(&group))
                .map(|h| h.name.clone())
                .collect();
            for name in names {
                for (key, value) in &found {
                    inv.set(&name, key, value);
                }
            }
        }
    }
    let names: Vec<String> = inv.hosts.iter().map(|h| h.name.clone()).collect();
    for name in names {
        if let Some(found) = load_vars(beside, "host_vars", &name) {
            for (key, value) in found {
                // Said about this one host, so it is put at the front.
                let host = inv.host_mut(&name);
                host.vars.retain(|(k, _)| *k != key);
                host.vars.push((key, value));
            }
        }
    }
    inv.hosts.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(inv)
}

fn load_vars(beside: &Path, folder: &str, name: &str) -> Option<Known> {
    for shape in [
        format!("{name}.yml"),
        format!("{name}.yaml"),
        name.to_string(),
    ] {
        let path = beside.join(folder).join(&shape);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(docs) = Yaml::load_from_str(&text) else {
            continue;
        };
        let mut found = Known::new();
        for doc in &docs {
            if let Some(map) = doc.as_mapping() {
                for (key, value) in map {
                    if let (Some(key), Some(value)) = (text_of(key), text_of(value)) {
                        found.push((key, value));
                    }
                }
            }
        }
        return Some(found);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_ini_kind() {
        let inv = read_ini(
            "web-1 ansible_host=10.0.1.11 ansible_user=admin\n\n[web]\nweb-1\nweb-2 ansible_host=10.0.1.12\n\n[web:vars]\nport=8080\n\n[app:children]\nweb\n",
        );
        assert_eq!(inv.hosts.len(), 2);
        let one = inv
            .hosts
            .iter()
            .find(|h| h.name == "web-1")
            .expect("web-1 is there");
        assert_eq!(one.address(), "10.0.1.11");
        assert_eq!(one.user().as_deref(), Some("admin"));
        assert!(one.groups.iter().any(|g| g == "web"));
        assert!(
            one.groups.iter().any(|g| g == "app"),
            "a child group makes its hosts part of the parent"
        );
        assert_eq!(
            super::super::vars::look(&one.vars, "port").as_deref(),
            Some("8080")
        );
        let two = inv
            .hosts
            .iter()
            .find(|h| h.name == "web-2")
            .expect("web-2 is there");
        assert_eq!(two.address(), "10.0.1.12");
    }

    #[test]
    fn reads_the_yaml_kind() {
        let inv = read_yaml(
            "all:\n  children:\n    web:\n      hosts:\n        web-1:\n          ansible_host: 10.0.1.11\n        web-2: {}\n",
        )
        .expect("it is yaml");
        assert_eq!(inv.hosts.len(), 2);
        let one = inv
            .hosts
            .iter()
            .find(|h| h.name == "web-1")
            .expect("web-1 is there");
        assert_eq!(one.address(), "10.0.1.11");
        assert_eq!(one.groups, vec!["web".to_string()]);
        let two = inv
            .hosts
            .iter()
            .find(|h| h.name == "web-2")
            .expect("web-2 is there");
        assert_eq!(
            two.address(),
            "web-2",
            "with no address of its own, the name is the address"
        );
    }

    #[test]
    fn knows_which_hosts_a_play_asked_for() {
        let inv = read_ini("[web]\nweb-1\n[db]\ndb-1\n");
        let web = inv.hosts.iter().find(|h| h.name == "web-1").expect("web-1");
        assert!(web.in_pattern("all"));
        assert!(web.in_pattern("web"));
        assert!(web.in_pattern("web-1"));
        assert!(web.in_pattern("web,db"));
        assert!(!web.in_pattern("db"));
    }
}
