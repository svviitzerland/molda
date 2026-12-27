//! What Molda must get right, checked against the example that ships with it
//! and against JSON that a real `terraform` wrote.

use molda::model::{Change, Kind};
use molda::{demo_map, engine};

#[test]
fn the_example_reads_as_one_map() {
    let map = demo_map(true);

    // Every layer of the example is there, once each.
    let names: Vec<&str> = map.nodes.iter().map(|n| n.name.as_str()).collect();
    for want in [
        "the internet",
        "example.com",
        "edge",
        "web",
        "database",
        "old-box",
    ] {
        assert_eq!(
            names.iter().filter(|n| **n == want).count(),
            1,
            "{want} should be on the map once, got {names:?}"
        );
    }

    // The database is going, and that is the one thing that needs a yes.
    let db = map
        .node("aws_db_instance.main")
        .expect("the database is on the map");
    assert_eq!(db.change, Change::Delete);
    assert_eq!(db.kind, Kind::Database);
    assert_eq!(map.locks.len(), 1);
    assert_eq!(map.locks[0].name, "database");

    // Two servers in one block, with a host each, found in different ways.
    let web = map
        .node("aws_instance.web")
        .expect("the servers are on the map");
    assert_eq!(web.instances, 2);
    assert_eq!(
        web.change,
        Change::Create,
        "part of a count being made still reads as new"
    );
    assert_eq!(web.note.as_deref(), Some("1 of 2 new"));
    let hosts: Vec<&str> = web.hosts.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(hosts, vec!["web-1", "web-2"]);
    assert_eq!(web.hosts[0].matched_on.as_deref(), Some("the same address"));
    assert_eq!(web.hosts[1].matched_on.as_deref(), Some("the same name"));

    // A host Terraform never made still shows up, standing on its own.
    let loose = map
        .node("host:old-box")
        .expect("the host outside Terraform is drawn");
    assert!(loose.hosts[0].matched_on.is_none());
    assert_eq!(map.summary.loose_hosts, 1);
}

#[test]
fn a_command_is_never_called_unchanged() {
    let map = demo_map(true);
    let web = map
        .node("aws_instance.web")
        .expect("the servers are on the map");
    let shell = web.hosts[0]
        .tasks
        .iter()
        .find(|t| t.name == "reload nginr")
        .expect("the shell task is kept");
    assert_eq!(shell.change, Change::Unknown);
    assert!(
        map.warnings
            .iter()
            .any(|w| w.contains("check mode cannot say"))
    );
}

#[test]
fn no_secret_reaches_the_map() {
    let map = demo_map(true);
    let drawn = serde_json::to_string(&map).expect("the map turns into JSON");
    // The example's database password is in the plan. It may not come out here.
    assert!(
        !drawn.contains("hunter2"),
        "a value marked sensitive reached the map"
    );
}

#[test]
fn lines_cross_module_walls_in_real_terraform_output() {
    // Written by `terraform plan` and `terraform show -json`, not by hand.
    let plan: serde_json::Value =
        serde_json::from_str(include_str!("data/real-plan.json")).expect("the saved plan is JSON");
    let nothing = serde_json::json!({});
    let map = engine::read_saved("a real plan", &nothing, Some(&plan), &nothing, None);

    assert_eq!(map.nodes.len(), 5);
    let inside = map
        .node("module.app.random_pet.server")
        .expect("the module's resources are drawn");
    assert_eq!(
        inside.instances, 2,
        "a count of two is one box that says two"
    );

    let line = |from: &str, to: &str| map.edges.iter().any(|e| e.from == from && e.to == to);
    assert!(
        line("module.app.random_pet.server", "local_file.subnet"),
        "a `var` given to a module leads back to what the parent passed in"
    );
    assert!(
        line("local_file.record", "module.app.local_file.server"),
        "an output of a module leads to the resource behind it"
    );
}
