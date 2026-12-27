//! The four examples come from real providers, so they show whether the floors
//! of the map say what the files say.

use molda::examples::{NAMES, map};
use molda::model::{Floor, Map, Spot};
use std::collections::HashSet;

fn floor<'a>(m: &'a Map, name: &str) -> &'a Floor {
    m.floors
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no floor {name}"))
}

fn spot<'a>(m: &'a Map, node: &str, name: &str) -> &'a Spot {
    m.spots
        .iter()
        .find(|s| s.node == node && s.name == name)
        .unwrap_or_else(|| panic!("no spot {node} {name}"))
}

/// The names of the floors a thing stands on, from the inside out.
fn way_out(m: &Map, from: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = from.map(str::to_string);
    while let Some(id) = at {
        let f = m.floors.iter().find(|f| f.id == id).expect("a floor");
        out.push(f.name.clone());
        at = f.parent.clone();
        assert!(out.len() < 20, "floors go round in a circle");
    }
    out
}

#[test]
fn every_example_is_whole() {
    for (name, _) in NAMES {
        for planned in [false, true] {
            let m = map(name, planned).expect("an example");
            assert_eq!(m.planned, planned, "{name}");
            assert!(m.warnings.is_empty(), "{name} {:?}", m.warnings);
            let floors: HashSet<_> = m.floors.iter().map(|f| f.id.as_str()).collect();
            let spots: HashSet<_> = m.spots.iter().map(|s| s.id.as_str()).collect();
            assert_eq!(floors.len(), m.floors.len(), "{name} has a floor twice");
            assert_eq!(spots.len(), m.spots.len(), "{name} has a thing twice");
            for f in &m.floors {
                way_out(&m, Some(&f.id));
            }
            for s in &m.spots {
                assert!(m.node(&s.node).is_some(), "{name} {}", s.id);
                way_out(&m, s.floor.as_deref());
                for a in &s.across {
                    assert!(floors.contains(a.as_str()), "{name} {a}");
                }
            }
            for f in &m.flows {
                assert!(spots.contains(f.from.as_str()), "{name} {}", f.from);
                assert!(spots.contains(f.to.as_str()), "{name} {}", f.to);
            }
            assert!(m.flows.iter().any(|f| f.from == "internet"), "{name}");
        }
    }
    assert!(map("nowhere", false).is_none());
}

#[test]
fn aws_stands_where_the_files_put_it() {
    let m = map("aws", true).unwrap();
    let web = spot(&m, "aws_instance.web", "web-1");
    assert_eq!(
        way_out(&m, web.floor.as_deref()),
        ["app-a", "ap-southeast-1a", "shop", "ap-southeast-1", "AWS"]
    );
    assert_eq!(floor(&m, "public-a").public, Some(true));
    assert_eq!(floor(&m, "app-a").public, Some(false));
    // In two zones at once, so it belongs to neither.
    let edge = spot(&m, "aws_lb.edge", "edge");
    assert_eq!(edge.across.len(), 2);
    assert_eq!(way_out(&m, edge.floor.as_deref())[0], "shop");
    assert!(m.flows.iter().any(|f| f.from == edge.id && f.to == web.id));
}

#[test]
fn azure_and_google_stand_where_the_files_put_them() {
    let m = map("azure", false).unwrap();
    let web = m.spots.iter().find(|s| s.name == "web-1").unwrap();
    assert_eq!(
        way_out(&m, web.floor.as_deref()),
        ["app", "shop-net", "shop", "southeastasia", "Azure"]
    );
    let m = map("google", false).unwrap();
    let web = m.spots.iter().find(|s| s.name == "web-1").unwrap();
    assert_eq!(
        way_out(&m, web.floor.as_deref()),
        ["app", "shop", "asia-southeast2", "Google Cloud"]
    );
}

#[test]
fn a_smaller_cloud_gets_floors_as_well() {
    let m = map("hetzner", false).unwrap();
    let web = m.spots.iter().find(|s| s.name == "web-1").unwrap();
    assert_eq!(
        way_out(&m, web.floor.as_deref()),
        ["app", "shop", "Hetzner Cloud"]
    );
}

/// Whatever the providers call sensitive stays off the page.
#[test]
fn no_secret_reaches_the_page() {
    fn secrets(v: &serde_json::Value, marks: &serde_json::Value, out: &mut Vec<String>) {
        use serde_json::Value::*;
        match (v, marks) {
            (String(s), Bool(true)) if s.len() > 5 => out.push(s.clone()),
            (Object(a), Object(b)) => {
                for (k, x) in a {
                    secrets(x, b.get(k).unwrap_or(&Null), out);
                }
            }
            (Array(a), Array(b)) => a.iter().zip(b).for_each(|(x, y)| secrets(x, y, out)),
            _ => {}
        }
    }
    fn walk(m: &serde_json::Value, out: &mut Vec<String>) {
        for r in m["resources"].as_array().into_iter().flatten() {
            secrets(&r["values"], &r["sensitive_values"], out);
        }
        for c in m["child_modules"].as_array().into_iter().flatten() {
            walk(c, out);
        }
    }
    let mut found = Vec::new();
    for (name, _) in NAMES {
        let file = format!("{}/examples/{name}/state.json", env!("CARGO_MANIFEST_DIR"));
        let state: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        walk(&state["values"]["root_module"], &mut found);
        for planned in [false, true] {
            let page = serde_json::to_string(&map(name, planned).unwrap()).unwrap();
            for s in &found {
                assert!(!page.contains(s.as_str()), "{name} shows a secret");
            }
        }
    }
    assert!(!found.is_empty(), "the examples hold no secret to look for");
}
