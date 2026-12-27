//! What a map is made of. Everything the interface draws comes from here.
//!
//! Nothing in this module may hold a value that Terraform or Ansible marked
//! sensitive. See `redact.rs` for what is allowed through.

use crate::layers::{Wiring, cloud_name};
use serde::Serialize;
use std::collections::HashMap;

/// What will happen to a thing when the plan runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    /// It is there and the plan leaves it alone.
    #[default]
    None,
    Create,
    Update,
    /// Destroyed and made again. The old one does not survive.
    Replace,
    Delete,
    /// Something that cannot be known before it runs, like a `shell` task.
    Unknown,
}

impl Change {
    /// Does a human have to say yes to this one by hand.
    pub fn needs_consent(self) -> bool {
        matches!(self, Change::Delete | Change::Replace)
    }

    pub fn word(self) -> &'static str {
        match self {
            Change::None => "no change",
            Change::Create => "new",
            Change::Update => "changed",
            Change::Replace => "made again",
            Change::Delete => "will be destroyed",
            Change::Unknown => "not known before it runs",
        }
    }

    /// The stronger of two changes, used when a host and its server disagree.
    pub fn or_stronger(self, other: Change) -> Change {
        let rank = |c: Change| match c {
            Change::None => 0,
            Change::Unknown => 1,
            Change::Update => 2,
            Change::Create => 3,
            Change::Replace => 4,
            Change::Delete => 5,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// What a box on the map is. Drawn from the resource type, never from its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Where the visitors come from. Molda adds this one itself.
    Internet,
    Dns,
    /// A load balancer or anything else that hands traffic on.
    Proxy,
    Server,
    Database,
    Storage,
    /// A network, a subnet, a firewall rule. Drawn as a floor, not a box.
    Network,
    Other,
}

impl Kind {
    /// How far down the map it sits. The interface puts tier 0 at the top.
    pub fn tier(self) -> u8 {
        match self {
            Kind::Internet => 0,
            Kind::Dns => 1,
            Kind::Proxy => 2,
            Kind::Server => 3,
            Kind::Database | Kind::Storage => 4,
            Kind::Network => 5,
            Kind::Other => 5,
        }
    }
}

/// A task of a playbook, as far as a check run can tell.
#[derive(Clone, Debug, Serialize)]
pub struct Task {
    pub name: String,
    pub change: Change,
    /// Why it is not known, when it is not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// What it would take away, which a person has to agree to first.
    #[serde(skip)]
    pub lock: Option<TaskLock>,
}

/// The things a task takes away, each by name. A `*` means nobody can say
/// before the run what it will be.
#[derive(Clone, Debug, Default)]
pub struct TaskLock {
    pub id: String,
    pub gone: Vec<String>,
}

/// A host of an Ansible inventory, once it has found its server.
#[derive(Clone, Debug, Serialize)]
pub struct Host {
    pub name: String,
    pub groups: Vec<String>,
    pub change: Change,
    /// How the host was tied to the server, for the interface to show.
    pub matched_on: Option<String>,
    /// The one copy it lives on, when that is certain.
    #[serde(skip)]
    pub at: Option<String>,
    /// Logos of the programs the playbook names for it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
    pub tasks: Vec<Task>,
}

/// One copy made by a `count` or a `for_each`. A block of twelve servers is
/// one box with twelve of these, because that is what the code says.
#[derive(Clone, Debug, Serialize)]
pub struct Copy {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The full Terraform address of this one copy, which is the only thing
    /// certain to tell two copies apart.
    #[serde(skip)]
    pub at: String,
    /// What happens to this one copy, which can differ from the block.
    #[serde(skip)]
    pub change: Change,
}

/// One box on the map.
#[derive(Clone, Debug, Serialize)]
pub struct Node {
    /// The Terraform address, like `module.app.aws_instance.web[0]`.
    pub id: String,
    /// The short name a person reads.
    pub name: String,
    pub kind: Kind,
    pub tier: u8,
    pub change: Change,
    /// `module.app`, or none for the root module.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub resource_type: String,
    pub provider: String,
    /// How many copies a `count` or `for_each` makes.
    pub instances: u32,
    /// Those copies, one by one, so a host can find the right one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<Copy>,
    /// The address Ansible would connect to, when it is already known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// A short line under the name, like "filled after the server is made".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The hosts of the inventory that live on this box. A `count` of two
    /// servers is one box with two hosts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<Host>,
    /// The picture for it, from the maker of the cloud where there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The logo of the provider, when it has no picture for this very thing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    /// What a person calls it, like `Application Load Balancer`.
    pub what: String,
    /// A small part, only shown when asked for.
    pub minor: bool,
    /// How far a visitor has come when they get here, for the order on a floor.
    pub stage: u8,
}

impl Node {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: Kind) -> Self {
        Node {
            id: id.into(),
            name: name.into(),
            kind,
            tier: kind.tier(),
            change: Change::None,
            group: None,
            resource_type: String::new(),
            provider: String::new(),
            instances: 1,
            copies: Vec::new(),
            address: None,
            note: None,
            hosts: Vec::new(),
            icon: None,
            badge: None,
            what: String::new(),
            minor: false,
            stage: kind.tier(),
        }
    }
}

/// What sort of floor it is, from the widest to the narrowest.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FloorKind {
    Cloud,
    Region,
    /// A resource group or a namespace.
    Group,
    Network,
    Zone,
    Subnet,
}

/// The programs a list of tasks puts on a server, by their logos. A task that
/// takes one away does not count.
fn programs(tasks: &[Task]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tasks {
        let name = t.name.to_ascii_lowercase();
        let mut words = name.split(|c: char| !c.is_ascii_alphanumeric());
        if words.any(|w| {
            matches!(
                w,
                "remove" | "uninstall" | "delete" | "stop" | "disable" | "purge"
            )
        }) {
            continue;
        }
        for w in name.split_whitespace() {
            if let Some(logo) = crate::icons::brand(w).filter(|l| !out.contains(l)) {
                out.push(logo);
            }
        }
    }
    out.truncate(4);
    out
}

/// Something other things stand on, like a network or a subnet.
#[derive(Clone, Debug, Serialize)]
pub struct Floor {
    pub id: String,
    pub name: String,
    pub kind: FloorKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub provider: String,
    pub resource_type: String,
    /// The addresses in it, like `10.0.1.0/24`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Whether servers in it get an address the world can reach, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public: Option<bool>,
    /// This folder uses it, and something else made it.
    pub elsewhere: bool,
    pub change: Change,
    /// The box it belongs to, when Terraform makes it here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
}

impl Floor {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: FloorKind) -> Self {
        Floor {
            id: id.into(),
            name: name.into(),
            kind,
            parent: None,
            provider: String::new(),
            resource_type: String::new(),
            detail: None,
            icon: None,
            public: None,
            elsewhere: false,
            change: Change::None,
            block: None,
        }
    }
}

/// One thing standing on a floor. A block of four servers in two subnets is
/// one node and stands in two places.
#[derive(Clone, Debug, Serialize)]
pub struct Spot {
    pub id: String,
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub floor: Option<String>,
    /// The subnets it is in, when it is in more than one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub across: Vec<String>,
    pub name: String,
    pub count: u32,
    pub change: Change,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The hosts of the inventory that are this very thing.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
}

/// Traffic from one spot to another.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Flow {
    pub from: String,
    pub to: String,
    /// Only worth showing when one of its ends is picked.
    pub quiet: bool,
}

/// A line between two boxes.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    /// `ref` for a reference in the code, `run` for Ansible reaching a server.
    pub kind: &'static str,
}

/// A thing that may not run before a person says yes to it by hand.
#[derive(Clone, Debug, Serialize)]
pub struct Lock {
    pub id: String,
    pub name: String,
    pub why: &'static str,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Summary {
    pub create: u32,
    pub update: u32,
    pub replace: u32,
    pub delete: u32,
    pub hosts: u32,
    /// Hosts of the inventory with no server of their own on the map.
    pub loose_hosts: u32,
}

/// Everything the interface needs, and nothing more.
#[derive(Clone, Debug, Serialize, Default)]
pub struct Map {
    pub folder: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// The floors, the things on them and the traffic between those.
    pub floors: Vec<Floor>,
    pub spots: Vec<Spot>,
    pub flows: Vec<Flow>,
    #[serde(skip)]
    pub wiring: Wiring,
    /// Which of the examples this is, when it is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example: Option<String>,
    pub summary: Summary,
    pub locks: Vec<Lock>,
    /// Anything Molda could not do, said plainly.
    pub warnings: Vec<String>,
    /// True once a plan has been read, so the interface knows to show changes.
    pub planned: bool,
    /// Why Run has to stay shut, when it has to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<String>,
    /// The servers go through Ansible and not through Molda.
    #[serde(skip)]
    pub by_ansible: bool,
    /// Hosts whose server the plan makes, so they can not be asked yet.
    #[serde(skip)]
    pub unborn: Vec<String>,
    /// Hosts the inventory gives no address for, so Terraform's is used.
    #[serde(skip)]
    pub lent: Vec<String>,
    /// Hosts whose server the plan destroys, so the playbook leaves them out.
    #[serde(skip)]
    pub leaving: Vec<String>,
}

impl Map {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn add_edge(&mut self, from: impl Into<String>, to: impl Into<String>, kind: &'static str) {
        let e = Edge {
            from: from.into(),
            to: to.into(),
            kind,
        };
        if e.from != e.to && !self.edges.contains(&e) {
            self.edges.push(e);
        }
    }

    /// Counts and locks, worked out from the boxes. Call it last.
    pub fn finish(&mut self) {
        // Nothing out of a vault gets onto the map.
        use crate::runner::vault::hide;
        for n in &mut self.nodes {
            for h in &mut n.hosts {
                for t in &mut h.tasks {
                    t.name = hide(&t.name);
                    t.why = t.why.as_deref().map(hide);
                }
                h.runs = programs(&h.tasks);
            }
        }
        for line in self.warnings.iter_mut().chain(&mut self.blocked) {
            *line = hide(line);
        }
        let mut s = Summary::default();
        let mut locks = Vec::new();
        for n in &self.nodes {
            match n.change {
                Change::Create => s.create += 1,
                Change::Update => s.update += 1,
                Change::Replace => s.replace += 1,
                Change::Delete => s.delete += 1,
                _ => {}
            }
            if n.change.needs_consent() {
                let why = |c: Change| {
                    if c == Change::Delete {
                        "will be destroyed"
                    } else {
                        "made again, so it is destroyed first"
                    }
                };
                let going: Vec<&Copy> = n
                    .copies
                    .iter()
                    .filter(|c| c.change.needs_consent())
                    .collect();
                if going.is_empty() || n.copies.len() < 2 {
                    locks.push(Lock {
                        id: n.id.clone(),
                        name: n.name.clone(),
                        why: why(n.change),
                    });
                } else if going.len() == n.copies.len()
                    && going.iter().all(|c| c.change == n.change)
                {
                    // All of them, so one yes says it all.
                    locks.push(Lock {
                        id: n.id.clone(),
                        name: format!("all {} of {}", going.len(), n.name),
                        why: why(n.change),
                    });
                } else {
                    // Some stay, so each one that goes is named.
                    for c in going {
                        locks.push(Lock {
                            id: c.at.clone(),
                            name: c.name.clone(),
                            why: why(c.change),
                        });
                    }
                }
            }
            for h in &n.hosts {
                s.hosts += 1;
                if h.matched_on.is_none() {
                    s.loose_hosts += 1;
                }
                // A task that takes software or a file away is as serious as
                // destroying a server, so it is agreed to the same way.
                // The agreement names every single thing, so it can not be
                // stretched to something else later.
                for t in &h.tasks {
                    let (id, gone) = match &t.lock {
                        Some(lock) => (lock.id.clone(), lock.gone.clone()),
                        None if t.change.needs_consent() => (t.name.clone(), vec!["*".into()]),
                        None => continue,
                    };
                    let unsure = gone.iter().any(|g| g == "*");
                    locks.push(Lock {
                        id: format!("task:{}", serde_json::json!([h.name, id, gone])),
                        name: format!("{} on {}", t.name, h.name),
                        why: if unsure {
                            "may take something away"
                        } else {
                            "takes something away"
                        },
                    });
                }
            }
        }
        self.summary = s;
        self.locks = locks;
        self.nodes
            .sort_by(|a, b| a.tier.cmp(&b.tier).then_with(|| a.name.cmp(&b.name)));
        self.stand();
    }

    /// Put every node on its floor, and draw the traffic between them.
    fn stand(&mut self) {
        /// More than this many of one block on one floor become one stack.
        const APART: usize = 4;
        let mut spots: Vec<Spot> = Vec::new();
        // Where each copy ended up.
        let mut at: HashMap<&str, usize> = HashMap::new();
        for n in &self.nodes {
            let is_floor = self
                .floors
                .iter()
                .any(|f| f.block.as_deref() == Some(n.id.as_str()));
            if is_floor {
                continue;
            }
            if n.copies.is_empty() {
                let floor =
                    n.id.starts_with("host:")
                        .then(|| "cloud:ansible".to_string());
                spots.push(Spot {
                    id: n.id.clone(),
                    node: n.id.clone(),
                    floor,
                    across: Vec::new(),
                    name: n.name.clone(),
                    count: 1,
                    change: n.change,
                    address: n.address.clone(),
                    hosts: n.hosts.iter().map(|h| h.name.clone()).collect(),
                });
                continue;
            }
            // Together when they stand together and the same happens to them.
            let mut heaps: Vec<(Option<&String>, Change, Vec<&Copy>)> = Vec::new();
            for c in &n.copies {
                let floor = self.wiring.places.get(&c.at);
                match heaps
                    .iter_mut()
                    .find(|(f, ch, _)| *f == floor && *ch == c.change)
                {
                    Some((_, _, list)) => list.push(c),
                    None => heaps.push((floor, c.change, vec![c])),
                }
            }
            for (floor, change, list) in heaps {
                let sizes: Vec<&[&Copy]> = if list.len() <= APART {
                    list.chunks(1).collect()
                } else {
                    vec![&list]
                };
                for part in sizes {
                    for c in part {
                        at.insert(&c.at, spots.len());
                    }
                    let one = part.len() == 1;
                    let hosts = n
                        .hosts
                        .iter()
                        .filter(|h| {
                            n.copies.len() == 1
                                || part.iter().any(|c| h.at.as_deref() == Some(c.at.as_str()))
                        })
                        .map(|h| h.name.clone())
                        .collect();
                    spots.push(Spot {
                        id: part[0].at.clone(),
                        node: n.id.clone(),
                        floor: floor.cloned(),
                        across: self
                            .wiring
                            .across
                            .get(&part[0].at)
                            .cloned()
                            .unwrap_or_default(),
                        name: match (one, n.copies.len()) {
                            // A `count` of one is a switch, not a list.
                            (true, 1) => part[0].name.trim_end_matches("[0]").to_string(),
                            (true, _) => part[0].name.clone(),
                            _ => n.name.clone(),
                        },
                        count: part.len() as u32,
                        change,
                        address: part[0].address.clone().filter(|_| one),
                        hosts,
                    });
                }
            }
        }
        let mut flows: Vec<Flow> = Vec::new();
        for (from, to, quiet) in &self.wiring.flows {
            let (Some(a), Some(b)) = (at.get(from.as_str()), at.get(to.as_str())) else {
                continue;
            };
            let (from, to) = (&spots[*a].id, &spots[*b].id);
            if from != to && !flows.iter().any(|f| f.from == *from && f.to == *to) {
                flows.push(Flow {
                    from: from.clone(),
                    to: to.clone(),
                    quiet: *quiet,
                });
            }
        }
        // Visitors come in where nothing on the map comes before.
        if spots.iter().any(|s| s.id == "internet") {
            let minor = |s: &Spot| self.node(&s.node).is_none_or(|n| n.minor);
            let doors: Vec<String> = spots
                .iter()
                .filter(|s| {
                    !minor(s)
                        && self.node(&s.node).is_some_and(|n| {
                            (n.tier == 1 || n.tier == 2) && !n.resource_type.contains("private")
                        })
                })
                .filter(|s| {
                    !flows.iter().any(|f| {
                        f.to == s.id
                            && !f.quiet
                            && spots.iter().any(|o| o.id == f.from && !minor(o))
                    })
                })
                .map(|s| s.id.clone())
                .collect();
            for to in doors {
                flows.push(Flow {
                    from: "internet".into(),
                    to,
                    quiet: false,
                });
            }
        }
        for f in &mut self.floors {
            let copy = f.block.as_ref().and_then(|b| {
                self.nodes
                    .iter()
                    .find(|n| n.id == *b)?
                    .copies
                    .iter()
                    .find(|c| c.at == f.id)
            });
            f.change = copy.map_or(Change::None, |c| c.change);
        }
        if spots
            .iter()
            .any(|s| s.floor.as_deref() == Some("cloud:ansible"))
            && !self.floors.iter().any(|f| f.id == "cloud:ansible")
        {
            let mut f = Floor::new("cloud:ansible", cloud_name("ansible"), FloorKind::Cloud);
            f.provider = "ansible".into();
            self.floors.push(f);
        }
        self.spots = spots;
        self.flows = flows;
    }

    /// Something that has to be put right before anything may run.
    pub fn block(&mut self, line: impl Into<String>) {
        let line = line.into();
        if !self.blocked.contains(&line) {
            self.blocked.push(line);
        }
    }

    pub fn warn(&mut self, line: impl Into<String>) {
        let line = line.into();
        if !self.warnings.contains(&line) {
            self.warnings.push(line);
        }
    }
}
