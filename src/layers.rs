//! Where everything stands. Which cloud, which region, which network, which
//! zone and which subnet, and who sends traffic to whom.
//!
//! Nothing here is guessed from a name a person typed. A server is in a subnet
//! because it points at that subnet, either with the subnet's own id in its
//! values or with a reference in the code. Where that can not be known before
//! the plan has run, the thing stands on the next floor down that is certain.

use crate::icons;
use crate::model::{Floor, FloorKind, Kind, Map};
use crate::terraform::{Refs, block_address, kind_of, references_of};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// What was found out while reading, kept until the map is finished.
#[derive(Clone, Debug, Default)]
pub struct Wiring {
    /// The full address of a copy, and the floor it stands on.
    pub places: HashMap<String, String>,
    /// The subnets of something that is in more than one of them.
    pub across: HashMap<String, Vec<String>>,
    /// From one copy to another, and whether it is worth a line by itself.
    pub flows: Vec<(String, String, bool)>,
}

/// One copy of one resource.
struct Res<'a> {
    at: String,
    block: String,
    ty: String,
    provider: String,
    /// What it will be, then what it is now.
    values: Vec<&'a Value>,
    hidden: Vec<&'a Value>,
}

impl<'a> Res<'a> {
    fn get(&self, path: &str) -> Option<&'a Value> {
        self.values.iter().zip(&self.hidden).find_map(|(v, h)| {
            let (mut v, mut h) = (*v, *h);
            for step in path.split('/') {
                if h == &Value::Bool(true) {
                    return None;
                }
                let n = step.parse::<usize>().ok();
                v = n.map_or_else(|| v.get(step), |n| v.get(n))?;
                h = n
                    .map_or_else(|| h.get(step), |n| h.get(n))
                    .unwrap_or(&Value::Null);
            }
            (h != &Value::Bool(true) && !v.is_null()).then_some(v)
        })
    }

    fn text(&self, path: &str) -> Option<&'a str> {
        self.get(path)?.as_str().filter(|s| !s.is_empty())
    }

    /// The key of a `count` or a `for_each`, with its brackets.
    fn index(&self) -> &str {
        if self.at.ends_with(']') {
            self.at.rfind('[').map_or("", |cut| &self.at[cut..])
        } else {
            ""
        }
    }

    /// The type without the name of the provider.
    fn short(&self) -> &str {
        self.ty.split_once('_').map_or("", |(_, r)| r)
    }
}

/// One thing pointing at another, and the word it is written under.
struct Ref {
    from: usize,
    attr: String,
    to: usize,
}

// ---------- what a type is ----------

/// A network or a subnet, or something else that holds other things.
fn floor_kind(ty: &str) -> Option<FloorKind> {
    let (_, t) = ty.split_once('_')?;
    let t = t.trim_end_matches("_v1").trim_end_matches("_v2");
    if t.ends_with("subnet")
        || t.ends_with("subnetwork")
        || t.ends_with("vswitch")
        || matches!(t, "vpc_private_network" | "vpc_network_segment")
    {
        return Some(FloorKind::Subnet);
    }
    if matches!(
        t,
        "vpc"
            | "vpc2"
            | "default_vpc"
            | "virtual_network"
            | "compute_network"
            | "compute_network_vpc"
            | "network"
            | "networking_network"
            | "vpc_network"
            | "core_vcn"
            | "core_virtual_network"
            | "is_vpc"
            | "private_network"
            | "cloud_project_network_private"
    ) {
        return Some(FloorKind::Network);
    }
    if matches!(t, "resource_group" | "namespace") {
        return Some(FloorKind::Group);
    }
    None
}

/// Providers that make nothing anybody can visit.
fn is_helper(provider: &str) -> bool {
    matches!(
        provider,
        "random"
            | "null"
            | "local"
            | "tls"
            | "time"
            | "archive"
            | "http"
            | "external"
            | "template"
            | "cloudinit"
            | "terraform"
            | "utils"
    )
}

/// The small parts that hold a thing together. They are on the map when
/// somebody asks for them, or when one of them is about to go.
pub fn is_minor(ty: &str, provider: &str) -> bool {
    if is_helper(provider) {
        return true;
    }
    let t = ty.split_once('_').map_or(ty, |(_, r)| r);
    let has = |s: &str| t.contains(s);
    let ends = |l: &[&str]| l.iter().any(|s| t.ends_with(s));
    if floor_kind(ty).is_some() {
        return true;
    }
    if kind_of(ty) == Kind::Network {
        // The doors of a network are worth seeing, the rest of it is not.
        return !(ends(&[
            "nat_gateway",
            "router_nat",
            "internet_gateway",
            "vpn_gateway",
            "network_gateway",
            "transit_gateway",
            "bastion_host",
            "vpc_endpoint",
            "private_endpoint",
        ]) || matches!(t, "firewall" if ty.starts_with("azurerm"))
            || t == "networkfirewall_firewall");
    }
    if has("forwarding_rule") {
        return false;
    }
    ends(&[
        "_attachment",
        "_association",
        "_policy",
        "_policies",
        "_role",
        "_profile",
        "_permission",
        "_rule",
        "_rules",
        "_key_pair",
        "_ssh_key",
        "_key",
        "_binding",
        "_member",
        "_membership",
        "_subnet_group",
        "_parameter_group",
        "_option_group",
        "_mapping",
        "_subscription",
        "_version",
        "_versioning",
        "_configuration",
        "_settings",
        "_setting",
        "_acl",
        "_ownership_controls",
        "_public_access_block",
        "_notification",
        "_target",
        "_listener",
        "_target_group",
        "_alias",
        "_grant",
        "_validation",
        "_log_group",
        "_log_stream",
        "_launch_template",
        "_service_account",
        "_project_service",
        "_url_map",
        "_health_check",
        "_target_http_proxy",
        "_target_https_proxy",
        "_target_tcp_proxy",
        "_backend_service",
        "_backend_address_pool",
        "_probe",
        "_instance_group",
        "_endpoint_group",
        "_integration",
        "_deployment",
        "_stage",
        "_route",
        "_method",
        "_resource",
        "_response",
        "_authorizer",
        "_account",
        "_user",
        "_group",
        "_database",
        "_object",
        "_blob",
        "_dashboard",
        "_peering",
        "_lb_target",
        "_balancer_target",
        "_balancer_service",
        "_balancer_network",
        "_server_network",
        "_router",
        "_node_group",
        "_node_pool",
        "_capacity_providers",
        "_connection",
        "_origin_access_identity",
        "_origin_access_control",
        "_domain_name",
        "_secret",
        "_config_map",
        "_task_definition",
        "_link",
        "_config",
        "_ssl_certificate",
    ]) && !ends(&[
        "storage_account",
        "autoscaling_group",
        "node_group",
        "node_pool",
        "container_group",
        "cosmosdb_account",
        "replication_group",
        "cognitive_account",
        "autonomous_database",
        "managed_database",
        "kubernetes_deployment",
        "mssql_database",
        "secretsmanager_secret",
        "batch_account",
        "automation_account",
        "vpn_connection",
    ]) && !(ty.starts_with("kubernetes_") && has("deployment"))
        || matches!(
            ty,
            "aws_key_pair" | "aws_iam_role" | "aws_iam_user" | "aws_launch_template"
        )
        || t.starts_with("iam_")
        || t.starts_with("project_iam")
        || matches!(ty.split('_').next(), Some("azuread"))
}

/// Things everything else leans on. A line to each of them says nothing.
fn is_background(ty: &str) -> bool {
    [
        "kms",
        "key_vault",
        "log_analytics",
        "cloudwatch",
        "monitor",
        "logging",
        "monitoring",
        "secret",
        "certificate",
        "_acm",
        "artifact_registry",
        "container_registry",
        "_ecr",
        "application_insights",
        "ssh",
        "backup",
        "private_dns",
        "service_plan",
    ]
    .iter()
    .any(|w| ty.contains(w))
}

/// How far a visitor has come when they get here. Traffic runs down this list.
fn stage(ty: &str) -> u8 {
    let has = |l: &[&str]| l.iter().any(|w| ty.contains(w));
    match kind_of(ty) {
        Kind::Internet => 0,
        Kind::Dns => 1,
        _ if has(&[
            "cloudfront",
            "frontdoor",
            "_cdn",
            "traffic_manager",
            "waf",
            "globalaccelerator",
        ]) =>
        {
            2
        }
        Kind::Proxy => 3,
        Kind::Server => 4,
        Kind::Database | Kind::Storage => 6,
        _ if has(&[
            "lambda",
            "function",
            "_ecs_",
            "_eks_",
            "kubernetes",
            "container",
            "cloud_run",
            "app_service",
            "web_app",
            "autoscaling_group",
            "scale_set",
            "apprunner",
            "app_engine",
            "docker_container",
            "helm_release",
            "worker",
            "batch",
        ]) =>
        {
            4
        }
        _ if has(&[
            "sqs",
            "sns",
            "queue",
            "topic",
            "pubsub",
            "eventhub",
            "servicebus",
            "kinesis",
            "_msk",
            "_mq_",
            "eventgrid",
            "event_bus",
        ]) =>
        {
            5
        }
        _ => 7,
    }
}

/// Small parts that traffic runs through, so a line may pass them.
fn is_passage(ty: &str) -> bool {
    [
        "listener",
        "target_group",
        "_target",
        "backend",
        "url_map",
        "_proxy",
        "instance_group",
        "endpoint_group",
        "event_source_mapping",
        "subscription",
        "integration",
        "_route",
        "network_interface",
        "cloudwatch_event_rule",
        "lb_rule",
        "balancer_service",
        "origin_",
        "autoscaling_attachment",
        "elb_attachment",
        "lambda_permission",
        "node_pool",
        "node_group",
        "task_definition",
        "launch_template",
    ]
    .iter()
    .any(|w| ty.contains(w))
        && !ty.contains("route_table")
        && !ty.contains("route53")
        && !ty.contains("server_side")
        && !ty.ends_with("_db_proxy")
}

/// Small parts that know in which network a thing stands.
fn is_joint(ty: &str) -> bool {
    [
        "network_interface",
        "subnet_group",
        "networking_port",
        "security_group",
        "secgroup",
        "target_group",
        "_cluster",
        "_router",
        "launch_template",
        "launch_configuration",
        "connector",
        "mount_target",
        "service_plan",
        "app_environment",
    ]
    .iter()
    .any(|w| ty.contains(w))
}

/// Parts that do nothing but tie a thing to a network.
fn is_tie(ty: &str) -> bool {
    [
        "_attachment",
        "_association",
        "_server_network",
        "_balancer_network",
        "_connection",
        "_mount_target",
    ]
    .iter()
    .any(|w| ty.ends_with(w))
        && !ty.contains("peering")
}

/// Services that belong to a whole account and to no region.
fn is_global(ty: &str) -> bool {
    let has = |l: &[&str]| l.iter().any(|w| ty.starts_with(w));
    has(&[
        "aws_route53_record",
        "aws_route53_zone",
        "aws_cloudfront",
        "aws_iam",
        "aws_waf_",
        "aws_globalaccelerator",
        "aws_organizations",
        "aws_shield",
        "aws_budgets",
        "azurerm_cdn",
        "azurerm_frontdoor",
        "azurerm_dns",
        "azurerm_private_dns",
        "azurerm_traffic_manager",
        "azurerm_role",
        "azuread",
        "google_dns",
        "google_compute_global",
        "google_project",
        "google_iam",
        "google_service_account",
        "google_pubsub",
        "google_compute_url_map",
        "google_compute_target",
        "google_compute_backend",
        "google_compute_firewall",
        "google_compute_health",
        "google_compute_managed_ssl",
        "google_secret_manager",
        "cloudflare_",
    ])
}

/// What a person calls a provider.
pub fn cloud_name(provider: &str) -> String {
    match provider {
        "aws" => "AWS",
        "azurerm" | "azuread" => "Azure",
        "google" => "Google Cloud",
        "alicloud" => "Alibaba Cloud",
        "ansible" => "Outside Terraform",
        "cloudflare" => "Cloudflare",
        "digitalocean" => "DigitalOcean",
        "docker" => "Docker",
        "github" => "GitHub",
        "hcloud" => "Hetzner Cloud",
        "helm" | "kubernetes" => "Kubernetes",
        "huaweicloud" => "Huawei Cloud",
        "linode" => "Akamai Cloud",
        "oci" => "Oracle Cloud",
        "openstack" => "OpenStack",
        "ovh" => "OVHcloud",
        "tencentcloud" => "Tencent Cloud",
        "upcloud" => "UpCloud",
        "vsphere" => "VMware vSphere",
        "" => "This folder",
        p if is_helper(p) => "Helpers",
        p => {
            let mut c = p.chars();
            return c
                .next()
                .map_or(String::new(), |f| f.to_uppercase().chain(c).collect());
        }
    }
    .into()
}

// ---------- reading ----------

/// Put floors under everything the JSON of a state or a plan holds.
pub fn read(json: &Value, map: &mut Map) {
    let all = gather(json);
    let refs = references(json, &all);
    let regions = provider_regions(json);
    let mut b = Builder {
        all,
        refs,
        regions,
        floors: Vec::new(),
        out: HashMap::new(),
        back: HashMap::new(),
    };
    for (i, r) in b.refs.iter().enumerate() {
        b.out.entry(r.from).or_default().push(i);
        b.back.entry(r.to).or_default().push(i);
    }
    b.lay_floors();
    let mut wiring = Wiring::default();
    for i in 0..b.all.len() {
        if b.all[i].at.starts_with("data.") || b.all[i].at.contains(".data.") {
            continue;
        }
        let (floor, across) = b.place(i);
        if across.len() > 1 {
            wiring.across.insert(b.all[i].at.clone(), across);
        }
        wiring.places.insert(b.all[i].at.clone(), floor);
    }
    wiring.flows = b.flows();
    // Icons and the small print, which need the values as well.
    for r in &b.all {
        if let Some(node) = map.node_mut(&r.block) {
            if node.what.is_empty() {
                let kind = r.text("load_balancer_type");
                node.icon = icons::icon(&r.ty, kind);
                node.what = icons::title(&r.ty, node.icon.as_deref());
                let program = [
                    "image",
                    "chart",
                    "spec/0/template/0/spec/0/container/0/image",
                ]
                .iter()
                .find_map(|k| r.text(k))
                .filter(|_| {
                    ["docker_", "helm_", "kubernetes_"]
                        .iter()
                        .any(|p| r.ty.starts_with(p))
                })
                .and_then(icons::brand);
                if node.icon.is_none() {
                    node.badge = icons::brand(&r.provider);
                    node.icon = program;
                }
                node.minor = is_minor(&r.ty, &r.provider);
                node.stage = stage(&r.ty);
            }
        }
    }
    // A zone says nothing next to a record in it.
    let zones: Vec<String> = b
        .refs
        .iter()
        .filter(|r| b.all[r.from].ty.contains("record") && b.all[r.to].ty.contains("zone"))
        .map(|r| b.all[r.to].block.clone())
        .collect();
    for z in zones {
        if let Some(node) = map.node_mut(&z) {
            node.minor = true;
        }
    }
    map.floors = b.floors;
    map.wiring = wiring;
}

static NOTHING: Value = Value::Null;

fn gather(json: &Value) -> Vec<Res<'_>> {
    fn walk<'a>(module: &'a Value, out: &mut Vec<(&'a Value, &'a Value, &'a Value)>) {
        for r in module["resources"].as_array().into_iter().flatten() {
            let hidden = r.get("sensitive_values").unwrap_or(&NOTHING);
            out.push((r, &r["values"], hidden));
        }
        for c in module["child_modules"].as_array().into_iter().flatten() {
            walk(c, out);
        }
    }
    let mut found = Vec::new();
    for path in [
        "/planned_values/root_module",
        "/prior_state/values/root_module",
        "/values/root_module",
    ] {
        if let Some(root) = json.pointer(path) {
            walk(root, &mut found);
        }
    }
    // A thing that is only being destroyed may be in none of those lists.
    for c in json["resource_changes"].as_array().into_iter().flatten() {
        let hidden = c["change"].get("before_sensitive").unwrap_or(&NOTHING);
        found.push((c, &c["change"]["before"], hidden));
    }
    let mut all: Vec<Res<'_>> = Vec::new();
    let mut known: HashMap<&str, usize> = HashMap::new();
    for (r, values, hidden) in found {
        let Some(address) = r["address"].as_str() else {
            continue;
        };
        if let Some(i) = known.get(address) {
            all[*i].values.push(values);
            all[*i].hidden.push(hidden);
        } else {
            known.insert(address, all.len());
            all.push(res(r, values, hidden));
        }
    }
    all
}

fn res<'a>(r: &'a Value, values: &'a Value, hidden: &'a Value) -> Res<'a> {
    let at = r["address"].as_str().unwrap_or("").to_string();
    let provider = r["provider_name"].as_str().unwrap_or("");
    let provider = provider.rsplit('/').next().unwrap_or("");
    let provider = match provider {
        "google-beta" => "google",
        "azuread" => "azurerm",
        "helm" => "kubernetes",
        p => p,
    };
    Res {
        block: block_address(&at),
        ty: r["type"].as_str().unwrap_or("").to_string(),
        provider: provider.to_string(),
        values: vec![values],
        hidden: vec![hidden],
        at,
    }
}

/// The region written next to a provider, when it is a plain word or a
/// variable with a known value.
fn provider_regions(json: &Value) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let list = json
        .pointer("/configuration/provider_config")
        .and_then(Value::as_object);
    for (key, p) in list.into_iter().flatten() {
        if key.contains('.') {
            continue;
        }
        let region = &p["expressions"]["region"];
        let known = region["constant_value"].as_str().or_else(|| {
            let var = references_of(region)
                .into_iter()
                .find_map(|r| r.strip_prefix("var.").map(str::to_string))?;
            json["variables"][&var]["value"].as_str()
        });
        if let Some(r) = known {
            out.insert(key.clone(), r.to_string());
        }
    }
    out
}

/// The values other things use to point at this one.
const NAMES: [&str; 17] = [
    "id",
    "arn",
    "self_link",
    "name",
    "invoke_arn",
    "dns_name",
    "domain_name",
    "fqdn",
    "url",
    "bucket_regional_domain_name",
    "connection_name",
    "uri",
    "ipv4",
    "ipv4_address",
    "ip_address",
    "private_ip",
    "private_ip_address",
];

/// Google writes one address in two ways, so the front of it is dropped.
fn plain(s: &str) -> &str {
    s.find("/projects/")
        .filter(|_| s.starts_with("https://"))
        .map_or(s, |cut| &s[cut + 1..])
}

fn references(json: &Value, all: &[Res<'_>]) -> Vec<Ref> {
    let mut refs: Vec<Ref> = Vec::new();
    let mut seen: HashSet<(usize, String, usize)> = HashSet::new();
    let mut add = |refs: &mut Vec<Ref>, from: usize, attr: &str, to: usize| {
        if from != to && seen.insert((from, attr.to_string(), to)) {
            refs.push(Ref {
                from,
                attr: attr.to_string(),
                to,
            });
        }
    };

    // First by value. An id that is there can not be read in two ways.
    let mut ids: HashMap<String, Vec<(usize, &str)>> = HashMap::new();
    for (i, r) in all.iter().enumerate() {
        for key in NAMES {
            for v in r.values.iter().filter_map(|v| v.get(key)) {
                let v = match v {
                    Value::String(s) if !s.is_empty() => plain(s).to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => continue,
                };
                let list = ids.entry(v).or_default();
                if !list.contains(&(i, key)) {
                    list.push((i, key));
                }
            }
        }
    }
    fn leaves(v: &Value, path: &str, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(m) => m.iter().for_each(|(k, v)| {
                let path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                leaves(v, &path, out);
            }),
            Value::Array(l) => l.iter().for_each(|v| leaves(v, path, out)),
            Value::String(s) if !s.is_empty() => out.push((path.into(), plain(s).into())),
            Value::Number(n) => out.push((path.into(), n.to_string())),
            _ => {}
        }
    }
    for (i, r) in all.iter().enumerate() {
        let mut found = Vec::new();
        r.values.iter().for_each(|v| leaves(v, "", &mut found));
        for (path, text) in found {
            if matches!(path.as_str(), "id" | "arn" | "name" | "self_link")
                || path.starts_with("tags")
            {
                continue;
            }
            let Some(list) = ids.get(&text) else { continue };
            let last = path.rsplit('.').next().unwrap_or(&path);
            let stem = stem(last);
            let fits: Vec<usize> = list
                .iter()
                .filter(|(to, _)| *to != i && !stem.is_empty() && all[*to].short().contains(stem))
                .map(|(to, _)| *to)
                .collect();
            if !fits.is_empty() {
                // `network` fits a network and its subnet, and the exact one is meant.
                let exact: Vec<usize> = fits
                    .iter()
                    .copied()
                    .filter(|t| all[*t].short().ends_with(stem))
                    .collect();
                for to in if exact.is_empty() { fits } else { exact } {
                    add(&mut refs, i, &path, to);
                }
                continue;
            }
            // Without the word for it, only something nobody writes by chance.
            let strong = text.len() >= 7
                && text
                    .chars()
                    .any(|c| c.is_ascii_digit() || "/:.".contains(c))
                && text.parse::<f64>().is_err();
            let others: Vec<usize> = list
                .iter()
                .filter(|(to, key)| *to != i && *key != "name")
                .map(|(to, _)| *to)
                .collect();
            let blocks: HashSet<&str> = others.iter().map(|t| all[*t].block.as_str()).collect();
            if strong && blocks.len() == 1 && blocks.iter().next() != Some(&r.block.as_str()) {
                for to in others {
                    add(&mut refs, i, &path, to);
                }
            }
        }
    }

    // Then by the code, for whatever has no id yet.
    let mut blocks: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, r) in all.iter().enumerate() {
        blocks.entry(&r.block).or_default().push(i);
    }
    let by_value: HashSet<(usize, String, String)> = refs
        .iter()
        .map(|r| (r.from, top(&r.attr).to_string(), all[r.to].ty.clone()))
        .collect();
    if let Some(config) = json.get("configuration") {
        let code = Refs { config, data: true };
        let mut wanted = Vec::new();
        written(&code, &mut Vec::new(), &mut wanted);
        for (block, attr, targets, same) in wanted {
            for &from in blocks.get(block.as_str()).into_iter().flatten() {
                for target in &targets {
                    let whole = block_address(target);
                    let exact = target.ends_with(']');
                    if !exact
                        && targets
                            .iter()
                            .any(|t| t != target && block_address(t) == whole)
                    {
                        continue;
                    }
                    let Some(list) = blocks.get(whole.as_str()) else {
                        continue;
                    };
                    if by_value.contains(&(from, top(&attr).to_string(), all[list[0]].ty.clone())) {
                        continue;
                    }
                    let tail = |i: &usize| {
                        if exact {
                            target
                                .rfind('[')
                                .is_some_and(|c| all[*i].index() == &target[c..])
                        } else {
                            same && all[*i].index() == all[from].index()
                        }
                    };
                    let mut to: Vec<usize> = list.iter().copied().filter(|i| tail(i)).collect();
                    if to.is_empty() {
                        to.clone_from(list);
                    }
                    // Of a module made more than once, the parts of one stay together.
                    let near = |i: &usize| {
                        let (a, b) = (&all[*i].at, &all[from].at);
                        a.split('.')
                            .zip(b.split('.'))
                            .take_while(|(a, b)| a == b)
                            .count()
                    };
                    let best = to.iter().map(near).max().unwrap_or(0);
                    if whole.starts_with("module.") && best > 0 {
                        to.retain(|i| near(i) == best);
                    }
                    for to in to {
                        add(&mut refs, from, &attr, to);
                    }
                }
            }
        }
    }

    // A state only says what comes after what, and says it for everything
    // further down as well. Only the nearest ones are kept.
    let linked: HashSet<(usize, &str)> = refs
        .iter()
        .map(|r| (r.from, all[r.to].block.as_str()))
        .collect();
    let mut leans: HashMap<&str, HashSet<String>> = HashMap::new();
    let state = json
        .pointer("/values/root_module")
        .or_else(|| json.pointer("/prior_state/values/root_module"));
    fn lean<'a>(m: &'a Value, all: &'a [Res<'_>], out: &mut HashMap<&'a str, HashSet<String>>) {
        for r in m["resources"].as_array().into_iter().flatten() {
            let block = block_address(r["address"].as_str().unwrap_or(""));
            if let Some(r2) = all.iter().find(|x| x.block == block) {
                let list = out.entry(r2.block.as_str()).or_default();
                for d in r["depends_on"].as_array().into_iter().flatten() {
                    list.extend(d.as_str().map(block_address));
                }
            }
        }
        for c in m["child_modules"].as_array().into_iter().flatten() {
            lean(c, all, out);
        }
    }
    if let Some(state) = state {
        lean(state, all, &mut leans);
    }
    let mut more = Vec::new();
    for (i, r) in all.iter().enumerate() {
        let Some(list) = leans.get(r.block.as_str()) else {
            continue;
        };
        for d in list {
            let further = list
                .iter()
                .any(|o| o != d && leans.get(o.as_str()).is_some_and(|l| l.contains(d)));
            if further || linked.contains(&(i, d.as_str())) {
                continue;
            }
            let Some(to) = blocks.get(d.as_str()) else {
                continue;
            };
            let same: Vec<usize> = to
                .iter()
                .copied()
                .filter(|t| !r.index().is_empty() && all[*t].index() == r.index())
                .collect();
            for t in if same.is_empty() { to.clone() } else { same } {
                more.push((i, t));
            }
        }
    }
    for (from, to) in more {
        add(&mut refs, from, "depends_on", to);
    }
    refs
}

fn top(attr: &str) -> &str {
    attr.split('.').next().unwrap_or(attr)
}

/// `vpc_security_group_ids` is about a `security_group`.
fn stem(key: &str) -> &str {
    let mut k = key;
    for end in [
        "_self_link",
        "_ids",
        "_id",
        "_names",
        "_name",
        "_arns",
        "_arn",
    ] {
        if let Some(s) = k.strip_suffix(end) {
            k = s;
            break;
        }
    }
    let k = k.strip_prefix("vpc_").filter(|r| r.len() > 3).unwrap_or(k);
    let k = k
        .strip_prefix("source_")
        .or_else(|| k.strip_prefix("referenced_"))
        .unwrap_or(k);
    if k.len() < 3 || matches!(k, "type" | "version" | "server_type" | "state") {
        return "";
    }
    k.strip_suffix('s').unwrap_or(k)
}

type Written = (String, String, Vec<String>, bool);

/// Every reference in the code. The block, the word, what it points at, and
/// whether it goes along with `each.key` or `count.index`.
fn written(code: &Refs<'_>, path: &mut Vec<String>, out: &mut Vec<Written>) {
    let Some(module) = code.module_at(path) else {
        return;
    };
    fn expressions(
        code: &Refs<'_>,
        path: &[String],
        v: &Value,
        attr: &str,
        block: &str,
        out: &mut Vec<Written>,
    ) {
        match v {
            Value::Object(m) if m.contains_key("references") => {
                let list: Vec<String> = m["references"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.as_str().map(str::to_string))
                    .collect();
                let same = list
                    .iter()
                    .any(|r| r.starts_with("each.") || r == "count.index");
                let mut found = Vec::new();
                for r in &list {
                    code.resolve(path, r, &mut found, 0);
                }
                found.sort();
                found.dedup();
                if !found.is_empty() {
                    out.push((block.into(), attr.into(), found, same));
                }
            }
            Value::Object(m) => m.iter().for_each(|(k, v)| {
                let attr = if attr.is_empty() {
                    k.clone()
                } else {
                    format!("{attr}.{k}")
                };
                expressions(code, path, v, &attr, block, out);
            }),
            Value::Array(l) => l
                .iter()
                .for_each(|v| expressions(code, path, v, attr, block, out)),
            _ => {}
        }
    }
    for r in module["resources"].as_array().into_iter().flatten() {
        let data = if r["mode"] == "data" { "data." } else { "" };
        let block = format!(
            "{}{data}{}.{}",
            Refs::prefix(path),
            r["type"].as_str().unwrap_or(""),
            r["name"].as_str().unwrap_or("")
        );
        expressions(code, path, &r["expressions"], "", &block, out);
    }
    for name in module["module_calls"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
    {
        path.push(name.clone());
        written(code, path, out);
        path.pop();
    }
}

// ---------- the floors ----------

struct Builder<'a> {
    all: Vec<Res<'a>>,
    refs: Vec<Ref>,
    regions: HashMap<String, String>,
    floors: Vec<Floor>,
    /// Numbers into `refs`, by who points and by who is pointed at.
    out: HashMap<usize, Vec<usize>>,
    back: HashMap<usize, Vec<usize>>,
}

impl Builder<'_> {
    fn has(&self, id: &str) -> bool {
        self.floors.iter().any(|f| f.id == id)
    }

    fn floor(&self, id: &str) -> Option<&Floor> {
        self.floors.iter().find(|f| f.id == id)
    }

    fn cloud(&mut self, provider: &str) -> String {
        let id = format!("cloud:{provider}");
        if !self.has(&id) {
            let mut f = Floor::new(&id, cloud_name(provider), FloorKind::Cloud);
            f.icon = icons::special(provider, "cloud");
            f.provider = provider.into();
            self.floors.push(f);
        }
        id
    }

    fn region(&mut self, provider: &str, name: &str) -> String {
        let id = format!("region:{provider}:{name}");
        if !self.has(&id) {
            let mut f = Floor::new(&id, name, FloorKind::Region);
            f.parent = Some(self.cloud(provider));
            f.icon = icons::special(provider, "region");
            f.provider = provider.into();
            self.floors.push(f);
        }
        id
    }

    /// The zone of a thing, when it says one with letters in it. Azure counts
    /// its zones, and a bare `1` names nothing.
    fn zone_of(&self, i: usize) -> Option<String> {
        let r = &self.all[i];
        ["availability_zone", "zone", "zone_id"]
            .iter()
            .find_map(|k| r.text(k))
            .filter(|z| z.contains('-') && z.len() < 30)
            .map(str::to_string)
    }

    fn region_of(&self, i: usize) -> Option<String> {
        let r = &self.all[i];
        if is_global(&r.ty) {
            return None;
        }
        let tidy = |s: &str| s.to_ascii_lowercase().replace(' ', "");
        if let Some(s) = ["region", "location", "region_id", "datacenter"]
            .iter()
            .find_map(|k| r.text(k))
        {
            let s = tidy(s);
            // Google takes a zone where a region goes.
            if r.provider == "google" {
                return Some(without_zone(&s));
            }
            return (s != "global").then_some(s);
        }
        if let Some(z) = self.zone_of(i) {
            return Some(without_zone(&z));
        }
        if let Some(arn) = r.text("arn") {
            if let Some(s) = arn.split(':').nth(3).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
        }
        if r.provider == "google" && r.ty == "google_compute_network" {
            return None;
        }
        self.regions.get(&r.provider).map(|s| tidy(s))
    }

    /// What `i` points at, with the word it is written under.
    fn points_at(&self, i: usize) -> impl Iterator<Item = (usize, &str)> {
        self.out
            .get(&i)
            .into_iter()
            .flatten()
            .map(|r| (self.refs[*r].to, self.refs[*r].attr.as_str()))
            .filter(|(_, attr)| *attr != "depends_on")
    }

    /// The floors of one sort that `i` points at.
    fn direct(&self, i: usize, kind: FloorKind) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .points_at(i)
            .map(|(to, _)| to)
            .filter(|to| floor_kind(&self.all[*to].ty) == Some(kind))
            .filter(|to| self.all[*to].provider == self.all[i].provider)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn lay_floors(&mut self) {
        let of = |b: &Self, kind| -> Vec<usize> {
            (0..b.all.len())
                .filter(|i| floor_kind(&b.all[*i].ty) == Some(kind))
                .collect()
        };
        for i in of(self, FloorKind::Group) {
            let parent = self.outside(i);
            self.lay(i, FloorKind::Group, parent);
        }
        let nets = of(self, FloorKind::Network);
        let subs = of(self, FloorKind::Subnet);
        for &i in &nets {
            // A network without a region of its own stands where all its
            // subnets are.
            let mut regions: Vec<String> = subs
                .iter()
                .filter(|s| self.direct(**s, FloorKind::Network).contains(&i))
                .filter_map(|s| self.region_of(*s))
                .collect();
            regions.sort();
            regions.dedup();
            let group = self
                .direct(i, FloorKind::Group)
                .first()
                .map(|g| self.all[*g].at.clone());
            let parent = match (group, self.region_of(i), regions.as_slice()) {
                (Some(g), _, _) => g,
                (None, None, [one]) => {
                    let p = self.all[i].provider.clone();
                    self.region(&p, one)
                }
                _ => self.outside(i),
            };
            self.lay(i, FloorKind::Network, parent);
        }
        for i in subs {
            let net = self
                .direct(i, FloorKind::Network)
                .first()
                .map(|n| self.all[*n].at.clone())
                .or_else(|| {
                    self.stranger(
                        i,
                        &["vpc_id", "network_id", "virtual_network_name"],
                        FloorKind::Network,
                        None,
                    )
                });
            let mut parent = match net {
                Some(n) => n,
                None => self.outside(i),
            };
            // Under a network come its zones, or its regions when it spans them.
            let split = self.zone_of(i).or_else(|| {
                let own = self.region_of(i)?;
                let above = self.floor(&parent)?;
                (above.kind == FloorKind::Network
                    && above
                        .parent
                        .as_deref()
                        .is_some_and(|p| p.starts_with("cloud:")))
                .then_some(own)
            });
            if let Some(z) = split {
                let id = format!("zone:{parent}:{z}");
                if !self.has(&id) {
                    let mut f = Floor::new(&id, z, FloorKind::Zone);
                    f.parent = Some(parent);
                    f.provider = self.all[i].provider.clone();
                    self.floors.push(f);
                }
                parent = id;
            }
            self.lay(i, FloorKind::Subnet, parent);
        }
    }

    fn lay(&mut self, i: usize, kind: FloorKind, parent: String) {
        let r = &self.all[i];
        let block = r.block.rsplit('.').next().unwrap_or("").to_string();
        let name = [
            "tags/Name",
            "name",
            "metadata/0/name",
            "label",
            "display_name",
        ]
        .iter()
        .find_map(|k| r.text(k))
        .map_or(block, str::to_string);
        let mut f = Floor::new(&r.at, name, kind);
        f.provider = r.provider.clone();
        f.resource_type = r.ty.clone();
        f.detail = [
            "cidr_block",
            "address_prefixes/0",
            "address_space/0",
            "ip_cidr_range",
            "ip_range",
            "cidr",
            "cidr_blocks/0",
            "v4_cidr_blocks/0",
            "ipv4_subnet/0/subnet",
        ]
        .iter()
        .find_map(|k| r.text(k))
        .map(str::to_string);
        f.block = Some(r.block.clone());
        if kind == FloorKind::Subnet {
            let open = r.get("map_public_ip_on_launch") == Some(&Value::Bool(true));
            if r.provider == "aws" || open {
                f.public = Some(open);
            }
        }
        f.icon = icons::icon(&r.ty, (f.public == Some(true)).then_some("public"));
        f.parent = Some(parent);
        self.floors.push(f);
    }

    /// The floor for something in no network at all.
    fn outside(&mut self, i: usize) -> String {
        let (provider, ty) = (self.all[i].provider.clone(), self.all[i].ty.clone());
        // A namespace is known by its name, everywhere in Kubernetes.
        if provider == "kubernetes" && floor_kind(&ty) != Some(FloorKind::Group) {
            let name = ["metadata/0/namespace", "namespace"]
                .iter()
                .find_map(|k| self.all[i].text(k))
                .unwrap_or("default")
                .to_string();
            if let Some(f) = self
                .floors
                .iter()
                .find(|f| f.kind == FloorKind::Group && f.provider == provider && f.name == name)
            {
                return f.id.clone();
            }
            let id = format!("group:{provider}:{name}");
            let mut f = Floor::new(&id, name, FloorKind::Group);
            f.parent = Some(self.cloud(&provider));
            f.provider = provider;
            self.floors.push(f);
            return id;
        }
        if let Some(g) = self.direct(i, FloorKind::Group).first() {
            let at = self.all[*g].at.clone();
            if self.has(&at) {
                return at;
            }
        }
        match self.region_of(i) {
            Some(r) => self.region(&provider, &r),
            None => self.cloud(&provider),
        }
    }

    /// A network this folder uses and does not make. It is drawn, because the
    /// things in it are, and it says that it comes from somewhere else.
    fn stranger(
        &mut self,
        i: usize,
        keys: &[&str],
        kind: FloorKind,
        parent: Option<String>,
    ) -> Option<String> {
        let given = keys.iter().find_map(|k| self.all[i].text(k))?.to_string();
        let id = format!("elsewhere:{given}");
        if !self.has(&id) {
            let parent = match parent {
                Some(p) => p,
                None => self.outside(i),
            };
            let name = given.rsplit('/').next().unwrap_or(&given).to_string();
            let mut f = Floor::new(&id, name, kind);
            f.provider = self.all[i].provider.clone();
            f.elsewhere = true;
            f.icon = icons::icon(
                match (f.provider.as_str(), kind) {
                    ("aws", FloorKind::Subnet) => "aws_subnet",
                    ("aws", _) => "aws_vpc",
                    ("azurerm", FloorKind::Subnet) => "azurerm_subnet",
                    ("azurerm", _) => "azurerm_virtual_network",
                    _ => "",
                },
                None,
            );
            f.parent = Some(parent);
            self.floors.push(f);
        }
        Some(id)
    }

    /// The nearest floor that is under all of these.
    fn common(&self, floors: &[String]) -> Option<String> {
        let up = |id: &String| {
            let mut out = vec![id.clone()];
            while let Some(p) = self
                .floor(out.last().expect("one"))
                .and_then(|f| f.parent.clone())
            {
                if out.contains(&p) {
                    break;
                }
                out.push(p);
            }
            out
        };
        let mut shared = up(floors.first()?);
        for f in &floors[1..] {
            let other = up(f);
            shared.retain(|x| other.contains(x));
        }
        // Two subnets in one zone are still one network to a load balancer.
        if floors.len() > 1 && self.floor(shared.first()?)?.kind == FloorKind::Zone {
            shared.remove(0);
        }
        shared.into_iter().next()
    }

    fn place(&mut self, i: usize) -> (String, Vec<String>) {
        let id = self.all[i].at.clone();
        if let Some(f) = self.floor(&id) {
            return (f.parent.clone().unwrap_or(id), Vec::new());
        }
        if !is_global(&self.all[i].ty) {
            let list = self.inside(i, &mut HashSet::new());
            if let Some(f) = self.common(&list) {
                let subnets = list
                    .into_iter()
                    .filter(|f| self.floor(f).is_some_and(|f| f.kind == FloorKind::Subnet))
                    .collect();
                return (f, subnets);
            }
        }
        (self.outside(i), Vec::new())
    }

    /// The networks or subnets a thing is in, straight or through something
    /// small like a network card.
    fn inside(&mut self, i: usize, seen: &mut HashSet<usize>) -> Vec<String> {
        if !seen.insert(i) || seen.len() > 60 {
            return Vec::new();
        }
        for kind in [FloorKind::Subnet, FloorKind::Network] {
            let list: Vec<String> = self
                .direct(i, kind)
                .into_iter()
                .map(|f| self.all[f].at.clone())
                .filter(|at| self.has(at))
                .collect();
            if !list.is_empty() {
                return list;
            }
            if kind == FloorKind::Subnet
                && self.all[i].provider == "aws"
                && self.all[i].text("subnet_id").is_some()
            {
                // The subnet is not made here, and its network may still be known.
                let near = self.joints(i, seen);
                let net = self
                    .common(&near)
                    .or_else(|| self.stranger(i, &["vpc_id"], FloorKind::Network, None));
                return self
                    .stranger(i, &["subnet_id"], FloorKind::Subnet, net)
                    .into_iter()
                    .collect();
            }
        }
        let near = self.joints(i, seen);
        if !near.is_empty() {
            return near;
        }
        // Something else may tie it to its network.
        let ties: Vec<usize> = self
            .back
            .get(&i)
            .into_iter()
            .flatten()
            .map(|r| self.refs[*r].from)
            .filter(|t| is_tie(&self.all[*t].ty))
            .collect();
        for t in ties {
            let list = self.inside(t, seen);
            if !list.is_empty() {
                return list;
            }
        }
        if self.all[i].provider == "aws" {
            return self
                .stranger(
                    i,
                    &["vpc_id", "vpc_config/0/vpc_id"],
                    FloorKind::Network,
                    None,
                )
                .into_iter()
                .collect();
        }
        Vec::new()
    }

    fn joints(&mut self, i: usize, seen: &mut HashSet<usize>) -> Vec<String> {
        // A disk is where the server is that it hangs on.
        let disk = ["_volume", "_disk"]
            .iter()
            .any(|w| self.all[i].ty.ends_with(w));
        let next: Vec<usize> = self
            .points_at(i)
            .map(|(to, _)| to)
            .filter(|to| {
                let t = &self.all[*to];
                t.provider == self.all[i].provider
                    && (is_joint(&t.ty) || disk && kind_of(&t.ty) == Kind::Server)
            })
            .collect();
        let mut found: Vec<String> = next
            .into_iter()
            .flat_map(|n| self.inside(n, seen))
            .collect();
        // A subnet says more than the network around it.
        let subnet = |f: &String| self.floor(f).is_some_and(|f| f.kind == FloorKind::Subnet);
        if found.iter().any(subnet) {
            found.retain(subnet);
        }
        found.sort();
        found.dedup();
        found
    }

    // ---------- the traffic ----------

    fn flows(&self) -> Vec<(String, String, bool)> {
        let n = self.all.len();
        let shown: Vec<bool> = (0..n)
            .map(|i| {
                let r = &self.all[i];
                !r.at.contains("data.") && !is_minor(&r.ty, &r.provider)
            })
            .collect();
        let mut out: Vec<(usize, usize, bool)> = Vec::new();
        let mut put = |a: usize, b: usize, quiet: bool| {
            if a != b
                && !out
                    .iter()
                    .any(|(x, y, _)| (*x, *y) == (a, b) || (*x, *y) == (b, a))
            {
                out.push((a, b, quiet));
            }
        };
        // Doors of a network and what everything leans on have no traffic
        // worth a line of its own.
        let quiet =
            |i: usize| is_background(&self.all[i].ty) || kind_of(&self.all[i].ty) == Kind::Network;
        for i in 0..n {
            if shown[i] {
                // Straight from one to the other.
                for r in self
                    .out
                    .get(&i)
                    .into_iter()
                    .flatten()
                    .map(|r| &self.refs[*r])
                {
                    if !shown[r.to] || r.to == i {
                        continue;
                    }
                    let (a, b) = if stage(&self.all[r.to].ty) < stage(&self.all[i].ty) {
                        (r.to, i)
                    } else {
                        (i, r.to)
                    };
                    put(a, b, quiet(i) || quiet(r.to));
                }
            } else if is_passage(&self.all[i].ty) {
                // A subscription says itself who sends and who gets.
                let ty = &self.all[i].ty;
                if [
                    "event_source_mapping",
                    "subscription",
                    "event_rule",
                    "event_target",
                ]
                .iter()
                .any(|w| ty.contains(w))
                {
                    let sends = |attr: &str| {
                        ["source", "topic", "queue", "bus", "stream", "scope"]
                            .iter()
                            .any(|w| attr.contains(w))
                    };
                    let list: Vec<(usize, &str)> =
                        self.points_at(i).filter(|(t, _)| shown[*t]).collect();
                    for (a, _) in list.iter().filter(|(_, at)| sends(at)) {
                        for (b, _) in list.iter().filter(|(_, at)| !sends(at)) {
                            put(*a, *b, false);
                        }
                    }
                }
            }
        }
        // Through listeners, target groups and the like.
        for i in (0..n).filter(|i| shown[*i] && stage(&self.all[*i].ty) <= 4) {
            let mut seen = HashSet::from([i]);
            let mut next = vec![i];
            while let Some(at) = next.pop() {
                let near = self
                    .out
                    .get(&at)
                    .into_iter()
                    .flatten()
                    .map(|r| self.refs[*r].to)
                    .chain(
                        self.back
                            .get(&at)
                            .into_iter()
                            .flatten()
                            .map(|r| self.refs[*r].from),
                    );
                for t in near {
                    if !seen.insert(t) {
                        continue;
                    }
                    if shown[t] {
                        if at != i && stage(&self.all[t].ty) > stage(&self.all[i].ty) {
                            put(i, t, quiet(t) || quiet(i));
                        }
                    } else if is_passage(&self.all[t].ty)
                        && !["subscription", "event_"]
                            .iter()
                            .any(|w| self.all[t].ty.contains(w))
                    {
                        next.push(t);
                    }
                }
            }
        }
        // A security group that lets another one in is the clearest word there
        // is for who may talk to whom.
        let group = |i: usize| {
            let t = &self.all[i].ty;
            t.ends_with("security_group") || t.ends_with("secgroup_v2")
        };
        let mut lets: Vec<(usize, usize)> = Vec::new();
        for r in &self.refs {
            let from = &self.all[r.from];
            if group(r.from) && group(r.to) && r.attr.starts_with("ingress") {
                lets.push((r.to, r.from));
            }
            let open = from.ty.ends_with("ingress_rule")
                || (from.ty.ends_with("security_group_rule")
                    && from.text("type") == Some("ingress"));
            if open && group(r.to) && (r.attr.contains("source") || r.attr.contains("referenced")) {
                for (own, attr) in self.points_at(r.from) {
                    if group(own) && attr == "security_group_id" {
                        lets.push((r.to, own));
                    }
                }
            }
        }
        let members = |g: usize| -> Vec<usize> {
            self.back
                .get(&g)
                .into_iter()
                .flatten()
                .map(|r| self.refs[*r].from)
                .filter(|i| shown[*i])
                .collect()
        };
        for (a, b) in lets {
            for x in members(a) {
                for y in members(b) {
                    put(x, y, false);
                }
            }
        }
        out.into_iter()
            .map(|(a, b, q)| (self.all[a].at.clone(), self.all[b].at.clone(), q))
            .collect()
    }
}

/// `ap-southeast-1a` and `asia-southeast2-a` lose their last letter.
fn without_zone(zone: &str) -> String {
    let b = zone.as_bytes();
    match b {
        [.., b'-', c] if c.is_ascii_lowercase() => zone[..zone.len() - 2].to_string(),
        [.., d, c] if d.is_ascii_digit() && c.is_ascii_lowercase() => {
            zone[..zone.len() - 1].to_string()
        }
        _ => zone.to_string(),
    }
}
