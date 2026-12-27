//! Reading `terraform show -json`, both for a state and for a plan file.
//!
//! One box on the map is one resource *block*, so a `count` of twelve is one
//! box that says twelve, not twelve boxes. Lines between boxes come from the
//! references in the `configuration` part of a plan, and from `depends_on` in a
//! state, because a state has no references.

use crate::model::{Change, Copy, Kind, Map, Node};
use crate::redact::safe_address;
use serde_json::Value;

/// What a resource type is, worked out from the type alone and never the name.
pub fn kind_of(ty: &str) -> Kind {
    let t = ty.to_ascii_lowercase();
    let has = |s: &str| t.contains(s);
    // Databases first, because `aws_db_instance` also ends in `_instance`.
    if has("db_instance")
        || has("rds")
        || has("sql_database_instance")
        || has("sql_instance")
        || has("database_cluster")
        || has("database_instance")
        || has("elasticache")
        || has("documentdb")
        || has("dynamodb")
        || has("cosmosdb")
        || has("spanner")
        || has("_postgres")
        || has("_mysql")
        || has("_redis")
    {
        return Kind::Database;
    }
    if has("dns_record")
        || has("route53_record")
        || has("_record")
        || has("dns_zone")
        || has("_zone")
    {
        return Kind::Dns;
    }
    if has("load_balancer")
        || has("loadbalancer")
        || has("_lb")
        || has("_alb")
        || has("_elb")
        || has("target_group")
        || has("cloudfront_distribution")
        || has("api_gateway")
        || has("ingress")
    {
        return Kind::Proxy;
    }
    if has("_instance")
        || has("virtual_machine")
        || has("droplet")
        || has("_server")
        || has("compute_engine")
        || has("_container")
        || has("_vm")
        || has("linode")
        || has("_node")
    {
        return Kind::Server;
    }
    if has("bucket")
        || has("_volume")
        || has("_disk")
        || has("_efs")
        || has("storage_account")
        || has("_blob")
        || has("_filestore")
    {
        return Kind::Storage;
    }
    if has("_vpc")
        || has("subnet")
        || has("security_group")
        || has("firewall")
        || has("_network")
        || has("route_table")
        || has("_nat")
        || has("_eip")
        || has("_gateway")
        || has("_acl")
    {
        return Kind::Network;
    }
    Kind::Other
}

/// `module.app.aws_instance.web[0]` becomes `module.app.aws_instance.web`.
/// The map holds one box per block, so every instance lands on the same box.
pub fn block_address(address: &str) -> String {
    let mut out = String::with_capacity(address.len());
    let mut depth = 0u32;
    for c in address.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// The short name under the box.
fn short_name(values: Option<&Value>, name: &str) -> String {
    // A real name beats the name of the block, because that is what a person
    // typed and what Ansible will see.
    for key in ["name", "hostname", "tags.Name", "domain", "fqdn"] {
        let v = match key {
            "tags.Name" => values
                .and_then(|v| v.get("tags"))
                .and_then(|v| v.get("Name")),
            k => values.and_then(|v| v.get(k)),
        };
        if let Some(Value::String(s)) = v {
            if !s.is_empty() && s.len() < 40 {
                return s.clone();
            }
        }
    }
    name.to_string()
}

/// The address Ansible would connect to, when the plan already knows it.
fn connect_address(values: Option<&Value>, sensitive: Option<&Value>) -> Option<String> {
    let values = values?;
    for key in [
        "public_ip",
        "ipv4_address",
        "public_dns",
        "private_ip",
        "private_dns",
        "ip_address",
        "fqdn",
        "ipv6_address",
    ] {
        if let Some(Value::String(s)) = values.get(key) {
            if s.is_empty() {
                continue;
            }
            // Never take an address out of something marked sensitive.
            if !safe_address(sensitive, key) {
                continue;
            }
            return Some(s.clone());
        }
    }
    None
}

fn provider_short(provider_name: Option<&str>) -> String {
    provider_name
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Walk `root_module` and its children, calling `f` for every managed resource.
fn walk_module(module: &Value, f: &mut impl FnMut(&Value, Option<&str>)) {
    let group = module.get("address").and_then(Value::as_str);
    if let Some(list) = module.get("resources").and_then(Value::as_array) {
        for r in list {
            f(r, group);
        }
    }
    if let Some(children) = module.get("child_modules").and_then(Value::as_array) {
        for c in children {
            walk_module(c, f);
        }
    }
}

/// Put every resource of a state-shaped `root_module` on the map. Called twice
/// for a plan, so a box that is already there is filled in, never doubled.
fn nodes_from_values(root: &Value, map: &mut Map) {
    walk_module(root, &mut |r, group| {
        if r.get("mode").and_then(Value::as_str) == Some("data") {
            return;
        }
        let Some(address) = r.get("address").and_then(Value::as_str) else {
            return;
        };
        let id = block_address(address);
        let ty = r.get("type").and_then(Value::as_str).unwrap_or("");
        let block = r.get("name").and_then(Value::as_str).unwrap_or("");
        let values = r.get("values");
        let sensitive = r.get("sensitive_values");
        let mut copy = Copy {
            name: short_name(values, block),
            address: connect_address(values, sensitive),
            at: address.to_string(),
        };
        // With nothing better to go on, a copy is known by its own index.
        if copy.name == block && address.ends_with(']') {
            if let Some(cut) = address.rfind('[') {
                copy.name = format!("{block}{}", &address[cut..]);
            }
        }

        if let Some(node) = map.node_mut(&id) {
            if node.copies.iter().any(|c| c.at == copy.at) {
                return;
            }
            if node.address.is_none() {
                node.address = copy.address.clone();
            }
            node.copies.push(copy);
            node.instances = node.copies.len() as u32;
            // One box standing for many servers takes the name in the code,
            // because no single server's name would be true for all of them.
            node.name = block.to_string();
            return;
        }

        let mut node = Node::new(id, copy.name.clone(), kind_of(ty));
        node.resource_type = ty.to_string();
        node.provider = provider_short(r.get("provider_name").and_then(Value::as_str));
        node.group = group.map(str::to_string);
        node.address = copy.address.clone();
        node.copies.push(copy);
        map.nodes.push(node);
    });
}

/// Lines from `depends_on`, which is all a state has to go on.
fn edges_from_depends_on(root: &Value, map: &mut Map) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    walk_module(root, &mut |r, _| {
        let Some(address) = r.get("address").and_then(Value::as_str) else {
            return;
        };
        let from = block_address(address);
        if let Some(list) = r.get("depends_on").and_then(Value::as_array) {
            for d in list.iter().filter_map(Value::as_str) {
                pairs.push((from.clone(), block_address(d)));
            }
        }
    });
    for (from, to) in pairs {
        if map.node(&to).is_some() && map.node(&from).is_some() {
            map.add_edge(from, to, "ref");
        }
    }
}

/// Read a state, which answers "what is there now".
pub fn read_state(json: &Value, map: &mut Map) {
    let Some(root) = json.pointer("/values/root_module") else {
        map.warn("The state holds nothing yet, so the map is empty.");
        return;
    };
    nodes_from_values(root, map);
    edges_from_depends_on(root, map);
}

/// One reference, resolved to the resources it really points at.
struct Refs<'a> {
    config: &'a Value,
}

impl<'a> Refs<'a> {
    /// `module.app` for a path of `["app"]`.
    fn prefix(path: &[String]) -> String {
        let mut s = String::new();
        for p in path {
            s.push_str("module.");
            s.push_str(p);
            s.push('.');
        }
        s
    }

    /// The configuration of the module at `path`.
    fn module_at(&self, path: &[String]) -> Option<&'a Value> {
        let mut here = self.config.get("root_module")?;
        for name in path {
            here = here.pointer("/module_calls")?.get(name)?.get("module")?;
        }
        Some(here)
    }

    /// Resolve one reference written inside the module at `path`.
    fn resolve(&self, path: &[String], reference: &str, out: &mut Vec<String>, depth: u32) {
        if depth > 8 {
            return;
        }
        let parts: Vec<&str> = reference.split('.').collect();
        match parts.as_slice() {
            // `var.x` is given by whoever called this module.
            ["var", name, ..] => {
                let Some((parent, child)) = path.split_last().map(|(c, p)| (p, c)) else {
                    return;
                };
                let Some(call) = self
                    .module_at(parent)
                    .and_then(|m| m.pointer("/module_calls"))
                    .and_then(|m| m.get(child))
                else {
                    return;
                };
                let Some(expr) = call.pointer("/expressions").and_then(|e| e.get(*name)) else {
                    return;
                };
                for r in references_of(expr) {
                    self.resolve(parent, &r, out, depth + 1);
                }
            }
            // `module.child.out` is given by the child's output.
            ["module", child, name, ..] => {
                let mut inner = path.to_vec();
                inner.push((*child).to_string());
                let Some(expr) = self
                    .module_at(&inner)
                    .and_then(|m| m.pointer("/outputs"))
                    .and_then(|o| o.get(*name))
                    .and_then(|o| o.get("expression"))
                else {
                    return;
                };
                for r in references_of(expr) {
                    self.resolve(&inner, &r, out, depth + 1);
                }
            }
            // `each`, `count`, `local`, `path` and the rest point at no resource.
            ["each", ..]
            | ["count", ..]
            | ["local", ..]
            | ["path", ..]
            | ["terraform", ..]
            | ["self", ..] => {}
            // `data.type.name` is a read, and reads are not drawn.
            ["data", ..] => {}
            // `type.name` is a sibling resource of this module.
            [ty, name, ..] if !ty.is_empty() && !name.is_empty() => {
                out.push(format!("{}{}.{}", Self::prefix(path), ty, name));
            }
            _ => {}
        }
    }
}

/// Every `references` list inside an expression, however deep it sits.
fn references_of(expr: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                for (k, v) in map {
                    if k == "references" {
                        if let Some(list) = v.as_array() {
                            out.extend(list.iter().filter_map(Value::as_str).map(str::to_string));
                        }
                    } else {
                        walk(v, out);
                    }
                }
            }
            Value::Array(list) => list.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    walk(expr, &mut out);
    out
}

/// Lines from the references in the code, walking every module.
fn edges_from_configuration(config: &Value, map: &mut Map) {
    let refs = Refs { config };
    let mut pairs: Vec<(String, String)> = Vec::new();

    fn walk<'a>(refs: &Refs<'a>, path: Vec<String>, pairs: &mut Vec<(String, String)>) {
        let Some(module) = refs.module_at(&path) else {
            return;
        };
        if let Some(list) = module.get("resources").and_then(Value::as_array) {
            for r in list {
                if r.get("mode").and_then(Value::as_str) == Some("data") {
                    continue;
                }
                let (Some(ty), Some(name)) = (
                    r.get("type").and_then(Value::as_str),
                    r.get("name").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let from = format!("{}{}.{}", Refs::prefix(&path), ty, name);
                let mut found = Vec::new();
                for key in [
                    "expressions",
                    "count_expression",
                    "for_each_expression",
                    "depends_on",
                ] {
                    if let Some(expr) = r.get(key) {
                        for reference in references_of(expr) {
                            refs.resolve(&path, &reference, &mut found, 0);
                        }
                    }
                }
                // `depends_on` is a plain list of addresses, not an expression.
                if let Some(list) = r.get("depends_on").and_then(Value::as_array) {
                    for d in list.iter().filter_map(Value::as_str) {
                        refs.resolve(&path, d, &mut found, 0);
                    }
                }
                for to in found {
                    pairs.push((from.clone(), to));
                }
            }
        }
        if let Some(calls) = module.get("module_calls").and_then(Value::as_object) {
            for name in calls.keys() {
                let mut inner = path.clone();
                inner.push(name.clone());
                walk(refs, inner, pairs);
            }
        }
    }

    walk(&refs, Vec::new(), &mut pairs);
    for (from, to) in pairs {
        if map.node(&from).is_some() && map.node(&to).is_some() {
            map.add_edge(from, to, "ref");
        }
    }
}

/// What one entry of `resource_changes` means.
fn change_of(actions: &[&str]) -> Change {
    match actions {
        ["no-op"] | ["read"] => Change::None,
        ["create"] => Change::Create,
        ["update"] => Change::Update,
        ["delete"] => Change::Delete,
        ["delete", "create"] | ["create", "delete"] => Change::Replace,
        _ => Change::Unknown,
    }
}

/// Read a plan file, which answers "what will change".
pub fn read_plan(json: &Value, map: &mut Map) {
    // What the folder will look like afterwards, then whatever only exists now.
    if let Some(root) = json.pointer("/planned_values/root_module") {
        nodes_from_values(root, map);
    }
    if let Some(root) = json.pointer("/prior_state/values/root_module") {
        let before = map.nodes.len();
        nodes_from_values(root, map);
        if map.nodes.len() == before {
            // Nothing new. The prior state only confirmed what is there.
        }
        edges_from_depends_on(root, map);
    }
    if map.nodes.is_empty() {
        map.warn("The plan holds no resources, so there is nothing to draw.");
    }

    // One block can hold many instances with different actions.
    let mut mixed: Vec<(String, u32, u32)> = Vec::new();
    // Blocks that only turn up as a change, which is what a plain destroy does.
    let mut new_blocks: Vec<String> = Vec::new();
    if let Some(list) = json.get("resource_changes").and_then(Value::as_array) {
        for c in list {
            if c.get("mode").and_then(Value::as_str) == Some("data") {
                continue;
            }
            let Some(address) = c.get("address").and_then(Value::as_str) else {
                continue;
            };
            let id = block_address(address);
            let actions: Vec<&str> = c
                .pointer("/change/actions")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let change = change_of(&actions);
            if change == Change::None {
                continue;
            }
            let destroys = change.needs_consent();
            let mut fresh = false;
            if let Some(node) = map.node_mut(&id) {
                node.change = node.change.or_stronger(change);
            } else {
                fresh = true;
                // A resource that is only being destroyed may be missing from
                // the planned values, so draw it from the change itself.
                let ty = c.get("type").and_then(Value::as_str).unwrap_or("");
                let name = c.get("name").and_then(Value::as_str).unwrap_or("");
                let mut node = Node::new(
                    id.clone(),
                    short_name(c.pointer("/change/before"), name),
                    kind_of(ty),
                );
                node.resource_type = ty.to_string();
                node.provider = provider_short(c.get("provider_name").and_then(Value::as_str));
                node.group = c
                    .get("module_address")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                node.change = change;
                node.address = connect_address(
                    c.pointer("/change/before"),
                    c.pointer("/change/before_sensitive"),
                );
                map.nodes.push(node);
            }
            if fresh {
                new_blocks.push(id.clone());
            }
            let entry = match mixed.iter_mut().find(|(a, _, _)| *a == id) {
                Some(e) => e,
                None => {
                    mixed.push((id, 0, 0));
                    mixed.last_mut().expect("just pushed")
                }
            };
            if destroys { entry.2 += 1 } else { entry.1 += 1 }
        }
    }
    for (id, kept, destroyed) in mixed {
        let touched = kept + destroyed;
        if new_blocks.contains(&id) {
            if let Some(node) = map.node_mut(&id) {
                node.instances = touched;
            }
        }
        if let Some(node) = map.node_mut(&id) {
            if kept > 0 && destroyed > 0 {
                node.note = Some(format!("{destroyed} of {touched} destroyed, {kept} not"));
            } else if node.instances > touched {
                // Part of a `count` changes and the rest stays as it is.
                node.note = Some(format!(
                    "{touched} of {} {}",
                    node.instances,
                    node.change.word()
                ));
            }
        }
    }

    if let Some(config) = json.get("configuration") {
        edges_from_configuration(config, map);
    } else {
        map.warn("The plan has no configuration part, so the lines come from depends_on only.");
    }
    map.planned = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_the_index_from_an_address() {
        assert_eq!(block_address("aws_instance.web[0]"), "aws_instance.web");
        assert_eq!(
            block_address("module.app[\"a\"].aws_instance.web[0]"),
            "module.app.aws_instance.web"
        );
        assert_eq!(block_address("aws_instance.web"), "aws_instance.web");
    }

    #[test]
    fn a_database_is_not_a_server() {
        assert_eq!(kind_of("aws_db_instance"), Kind::Database);
        assert_eq!(kind_of("aws_instance"), Kind::Server);
        assert_eq!(kind_of("digitalocean_droplet"), Kind::Server);
        assert_eq!(kind_of("aws_lb"), Kind::Proxy);
        assert_eq!(kind_of("aws_subnet"), Kind::Network);
        assert_eq!(kind_of("cloudflare_record"), Kind::Dns);
    }

    #[test]
    fn reads_the_actions_of_a_change() {
        assert_eq!(change_of(&["create"]), Change::Create);
        assert_eq!(change_of(&["delete", "create"]), Change::Replace);
        assert_eq!(change_of(&["create", "delete"]), Change::Replace);
        assert_eq!(change_of(&["no-op"]), Change::None);
    }
}
