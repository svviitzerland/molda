//! Tying a host of an Ansible inventory to the server Terraform made for it.
//!
//! This is the one thing no other tool does, so it says out loud how each pair
//! was found, and it never guesses twice about the same host. A host that finds
//! nothing still appears, standing on its own.

use crate::ansible::{CheckResult, InventoryHost};
use crate::model::{Change, Copy, Host, Kind, Map, Node};

/// Boxes a host could sit on. A network or a bucket never runs a playbook.
fn can_host(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Server | Kind::Proxy | Kind::Database | Kind::Other
    )
}

/// The name of the block, so `module.app.aws_instance.web` gives `web`.
fn block_name(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

/// How a host was tied to a box, in the order Molda trusts them.
///
/// A box can stand for many servers, so every copy is tried, not only the box.
fn how(host: &InventoryHost, node: &Node) -> Option<&'static str> {
    let first_part = |s: &str| -> Option<String> {
        let head = s.split('.').next()?;
        // `10.0.1.11` has parts too, and none of them is a name.
        if s.contains('.') && !s.chars().all(|c| c.is_ascii_digit() || c == '.') {
            Some(head.to_ascii_lowercase())
        } else {
            None
        }
    };
    let mut best: Option<&'static str> = None;
    let rank = |r: &str| match r {
        "the same address" => 0,
        "the same name" => 1,
        "the name of the resource" => 2,
        _ => 3,
    };
    let mut keep = |reason: &'static str| {
        if best.is_none_or(|had| rank(reason) < rank(had)) {
            best = Some(reason);
        }
    };

    if host.name.eq_ignore_ascii_case(&node.name) {
        keep("the same name");
    }
    if host.name.eq_ignore_ascii_case(block_name(&node.id)) {
        keep("the name of the resource");
    }
    // Every copy of the block, plus the box itself for a block of one.
    let copies = node
        .copies
        .iter()
        .map(|c| (c.name.as_str(), c.address.as_deref()));
    let itself = std::iter::once((node.name.as_str(), node.address.as_deref()));
    for (name, address) in copies.chain(itself) {
        if let (Some(a), Some(b)) = (host.address.as_deref(), address) {
            if a.eq_ignore_ascii_case(b) {
                keep("the same address");
            }
        }
        if host.name.eq_ignore_ascii_case(name) {
            keep("the same name");
        }
        if let Some(b) = address.and_then(first_part) {
            if b.eq_ignore_ascii_case(&host.name) {
                keep("the first part of the DNS name");
            }
        }
        if let Some(a) = host.address.as_deref().and_then(first_part) {
            if a.eq_ignore_ascii_case(name) {
                keep("the first part of the DNS name");
            }
        }
    }
    best
}

/// The best box is the one found by the most trusted rule.
fn find(map: &Map, host: &InventoryHost) -> Option<(usize, &'static str)> {
    let mut best: Option<(usize, &'static str)> = None;
    for (i, node) in map.nodes.iter().enumerate() {
        if !can_host(node.kind) {
            continue;
        }
        let Some(reason) = how(host, node) else {
            continue;
        };
        let rank = |r: &str| match r {
            "the same address" => 0,
            "the same name" => 1,
            "the name of the resource" => 2,
            _ => 3,
        };
        if best.is_none_or(|(_, had): (usize, &str)| rank(reason) < rank(had)) {
            best = Some((i, reason));
        }
    }
    best
}

/// The one server of a block a host lives on, if that can be said for sure.
pub fn copy<'m>(map: &'m Map, host: &InventoryHost) -> Option<&'m Copy> {
    let node = &map.nodes[find(map, host)?.0];
    let same = |a: Option<&str>, b: Option<&str>| matches!((a, b), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b));
    match node.copies.as_slice() {
        [only] => Some(only),
        many => many
            .iter()
            .find(|c| same(c.address.as_deref(), host.address.as_deref()))
            .or_else(|| {
                // Two copies with one name can not be told apart by it.
                let mut named = many
                    .iter()
                    .filter(|c| c.name.eq_ignore_ascii_case(&host.name));
                named.next().filter(|_| named.next().is_none())
            }),
    }
}

/// Hosts whose server is made, or made again, by this plan. A host that may
/// live on a server that stays is never one of them.
pub fn unborn(map: &Map, hosts: &[InventoryHost]) -> Vec<String> {
    let new = |c: Change| matches!(c, Change::Create | Change::Replace);
    hosts
        .iter()
        .filter(|h| match (copy(map, h), find(map, h)) {
            (Some(copy), _) => new(copy.change),
            (None, Some((i, _))) => {
                let copies = &map.nodes[i].copies;
                !copies.is_empty() && copies.iter().all(|c| new(c.change))
            }
            _ => false,
        })
        .map(|h| h.name.clone())
        .collect()
}

/// Hosts whose server this plan destroys for good. Only the ones that are
/// certain, because a host left out by mistake is a host not configured.
pub fn leaving(map: &Map, hosts: &[InventoryHost]) -> Vec<String> {
    hosts
        .iter()
        .filter(|h| copy(map, h).is_some_and(|c| c.change == Change::Delete))
        .map(|h| h.name.clone())
        .collect()
}

/// Hosts the inventory gives no address for, on a server that stays, with the
/// address Terraform knows. A name that is `known` already is left alone.
pub fn lent(
    map: &Map,
    hosts: &[InventoryHost],
    known: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    hosts
        .iter()
        .filter(|h| h.address.is_none() && !map.unborn.contains(&h.name))
        .filter_map(|h| {
            Some((
                h.name.clone(),
                copy(map, h)
                    .filter(|c| c.change != Change::Delete)?
                    .address
                    .clone()?,
            ))
        })
        .filter(|(name, _)| !known(name))
        .collect()
}

/// Put every host on the map, next to its server where there is one.
pub fn link(map: &mut Map, hosts: &[InventoryHost], check: &CheckResult) {
    let mut loose: Vec<&InventoryHost> = Vec::new();

    for host in hosts {
        let best = find(map, host);

        let entry = Host {
            name: host.name.clone(),
            groups: host.groups.clone(),
            change: check.change_for(&host.name),
            matched_on: best.map(|(_, r)| r.to_string()),
            at: copy(map, host).map(|c| c.at.clone()),
            runs: Vec::new(),
            tasks: check.tasks_for(&host.name),
        };

        match best {
            Some((i, _)) => {
                let node = &mut map.nodes[i];
                // A server that does not exist yet has no address to give.
                if node.address.is_none() && node.change == Change::Create && node.note.is_none() {
                    node.note = Some("the address is filled in after the server is made".into());
                }
                node.hosts.push(entry);
            }
            None => loose.push(host),
        }
    }

    for host in loose {
        let mut node = Node::new(
            format!("host:{}", host.name),
            host.name.clone(),
            Kind::Server,
        );
        node.resource_type = "ansible host".into();
        node.what = "Host in the inventory".into();
        node.provider = "ansible".into();
        node.change = check.change_for(&host.name);
        node.note = Some("Terraform does not know this server".into());
        node.address = host.address.clone();
        node.hosts.push(Host {
            name: host.name.clone(),
            groups: host.groups.clone(),
            change: check.change_for(&host.name),
            matched_on: None,
            at: None,
            runs: Vec::new(),
            tasks: check.tasks_for(&host.name),
        });
        map.nodes.push(node);
    }
}

/// Where the visitors come from. Molda adds this box itself, because no
/// provider has a resource for the internet, and a map without it reads wrong.
pub fn entry_point(map: &mut Map) {
    let front: Vec<String> = {
        let dns: Vec<String> = map
            .nodes
            .iter()
            .filter(|n| n.kind == Kind::Dns)
            .map(|n| n.id.clone())
            .collect();
        if !dns.is_empty() {
            dns
        } else {
            map.nodes
                .iter()
                .filter(|n| n.kind == Kind::Proxy)
                .map(|n| n.id.clone())
                .collect()
        }
    };
    if front.is_empty() {
        return;
    }
    let mut node = Node::new("internet", "the internet", Kind::Internet);
    node.resource_type = "everybody outside".into();
    node.what = "Everybody outside".into();
    map.nodes.push(node);
    for id in front {
        map.add_edge("internet", id, "ref");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ansible::CheckResult;

    fn server(id: &str, name: &str, address: Option<&str>) -> Node {
        let mut n = Node::new(id, name, Kind::Server);
        n.address = address.map(str::to_string);
        n
    }

    #[test]
    fn an_address_beats_a_name() {
        let mut map = Map::default();
        map.nodes
            .push(server("aws_instance.a", "web-2", Some("10.0.1.4")));
        map.nodes
            .push(server("aws_instance.b", "web-1", Some("10.0.1.9")));
        let hosts = vec![InventoryHost {
            name: "web-2".into(),
            groups: vec!["web".into()],
            address: Some("10.0.1.9".into()),
        }];
        link(&mut map, &hosts, &CheckResult::default());
        assert!(map.node("aws_instance.a").expect("node").hosts.is_empty());
        let on = map.node("aws_instance.b").expect("node");
        assert_eq!(on.hosts[0].matched_on.as_deref(), Some("the same address"));
    }

    #[test]
    fn a_host_with_no_server_still_shows_up() {
        let mut map = Map::default();
        map.nodes
            .push(server("aws_instance.a", "web-1", Some("10.0.1.4")));
        let hosts = vec![InventoryHost {
            name: "old-box".into(),
            groups: vec![],
            address: Some("192.168.1.5".into()),
        }];
        link(&mut map, &hosts, &CheckResult::default());
        let loose = map.node("host:old-box").expect("the loose host is drawn");
        assert_eq!(
            loose.note.as_deref(),
            Some("Terraform does not know this server")
        );
        assert!(loose.hosts[0].matched_on.is_none());
    }

    #[test]
    fn a_new_server_says_the_address_comes_later() {
        let mut map = Map::default();
        let mut n = server("aws_instance.web", "web-2", None);
        n.change = Change::Create;
        map.nodes.push(n);
        let hosts = vec![InventoryHost {
            name: "web-2".into(),
            groups: vec![],
            address: None,
        }];
        link(&mut map, &hosts, &CheckResult::default());
        let node = map.node("aws_instance.web").expect("node");
        assert_eq!(node.hosts.len(), 1);
        assert!(
            node.note
                .as_deref()
                .expect("note")
                .contains("filled in after")
        );
    }

    #[test]
    fn terraform_lends_an_address_only_where_none_is_known() {
        let mut map = Map::default();
        for (id, name, address) in [
            ("aws_instance.a", "web-1", Some("10.0.1.4")),
            ("aws_instance.b", "web-2", Some("10.0.1.5")),
            ("aws_instance.c", "web-3", None),
        ] {
            let mut node = server(id, name, address);
            node.copies = vec![Copy {
                name: name.into(),
                address: address.map(str::to_string),
                at: id.into(),
                change: Change::None,
            }];
            map.nodes.push(node);
        }
        let host = |name: &str, address: Option<&str>| InventoryHost {
            name: name.into(),
            groups: vec![],
            address: address.map(str::to_string),
        };
        let hosts = [
            host("web-1", None),
            host("web-2", Some("10.9.9.9")),
            host("web-3", None),
            host("other", None),
        ];
        assert_eq!(
            lent(&map, &hosts, |_| false),
            [("web-1".to_string(), "10.0.1.4".to_string())]
        );
        assert!(lent(&map, &hosts, |name| name == "web-1").is_empty());
        map.nodes[0].copies[0].change = Change::Delete;
        assert!(lent(&map, &hosts, |_| false).is_empty());
        assert_eq!(leaving(&map, &hosts), ["web-1"]);
    }
}
