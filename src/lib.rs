//! Molda reads a folder of Terraform and Ansible, draws it as one map, and
//! shows what a change would do before anything runs.
//!
//! The parts, in the order the work happens:
//! [`terraform`] and [`ansible`] read the JSON the tools print, [`link`] ties a
//! host to the server it lives on, [`model`] is what comes out, [`engine`] runs
//! the tools, and [`web`] puts the answer in a browser on this machine only.

pub mod ansible;
pub mod engine;
pub mod link;
pub mod model;
pub mod redact;
pub mod runner;
pub mod terraform;
pub mod ui;
pub mod web;

use model::Map;

/// The example that ships with Molda, so the map can be seen with no cloud
/// account, no state and nothing installed.
pub mod demo {
    pub const STATE: &str = include_str!("../examples/demo/state.json");
    pub const PLAN: &str = include_str!("../examples/demo/plan.json");
    pub const INVENTORY: &str = include_str!("../examples/demo/inventory.json");
    pub const CHECK: &str = include_str!("../examples/demo/check.json");
}

/// Build the example map. `planned` shows what would change, instead of only
/// what is there.
pub fn demo_map(planned: bool) -> Map {
    let state = serde_json::from_str(demo::STATE).expect("the example state is part of Molda");
    let plan = serde_json::from_str(demo::PLAN).expect("the example plan is part of Molda");
    let inventory =
        serde_json::from_str(demo::INVENTORY).expect("the example inventory is part of Molda");
    let check = serde_json::from_str(demo::CHECK).expect("the example check is part of Molda");
    engine::read_saved(
        "the example that comes with Molda",
        &state,
        if planned { Some(&plan) } else { None },
        &inventory,
        if planned { Some(&check) } else { None },
    )
}
