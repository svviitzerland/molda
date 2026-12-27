//! Which official icon belongs to which resource type.
//!
//! The tables in `src/icons/` say it in plain text, one line for the start of
//! a type, and the longest one wins. The pictures come from AWS, Microsoft and
//! Google themselves, and from Simple Icons for everybody else. Where they are
//! from, and what they may be used for, is in `ui/public/icons/README.md`.

const AWS: &str = include_str!("icons/aws.txt");
const AZURE: &str = include_str!("icons/azure.txt");
const GOOGLE: &str = include_str!("icons/google.txt");
const BRAND: &str = include_str!("icons/brand.txt");

fn lines(table: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    table
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.trim().split_once(' '))
}

/// The folder and the table of a cloud that gives out icons of its own.
fn set_of(ty: &str) -> Option<(&'static str, &'static str)> {
    match ty.split('_').next().unwrap_or("") {
        "aws" => Some(("aws", AWS)),
        "azurerm" | "azuread" => Some(("azure", AZURE)),
        "google" => Some(("google", GOOGLE)),
        _ => None,
    }
}

/// The icon of a type. `kind` tells two of one type apart, like the
/// `application` and the `network` of an `aws_lb`.
pub fn icon(ty: &str, kind: Option<&str>) -> Option<String> {
    let (folder, table) = set_of(ty)?;
    if let Some(kind) = kind {
        let exact = format!("{ty}:{kind}");
        if let Some((_, file)) = lines(table).find(|(k, _)| *k == exact) {
            return Some(format!("{folder}/{file}"));
        }
    }
    let best = lines(table)
        .filter(|(k, _)| !k.contains(':'))
        .filter(|(k, _)| {
            ty.strip_prefix(k)
                .is_some_and(|r| r.is_empty() || r.starts_with('_'))
        })
        .max_by_key(|(k, _)| k.len())
        .map(|(_, file)| file);
    let file = best.or_else(|| lines(table).find(|(k, _)| *k == "cloud").map(|(_, f)| f))?;
    Some(format!("{folder}/{file}"))
}

/// The icon a cloud has for a whole account or for a region.
pub fn special(provider: &str, what: &str) -> Option<String> {
    match set_of(provider) {
        Some((folder, table)) => lines(table)
            .find(|(k, _)| *k == what)
            .map(|(_, f)| format!("{folder}/{f}")),
        None if what == "cloud" => brand(provider),
        None => None,
    }
}

/// The logo of a maker or a program, found by a word in `text`. An image called
/// `docker.io/library/nginx:1.27` is nginx, and not docker.
pub fn brand(text: &str) -> Option<String> {
    let text = text.to_ascii_lowercase();
    let last = text.rsplit('/').next().unwrap_or(&text);
    [last, text.as_str()].iter().find_map(|part| {
        part.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .find_map(|w| {
                lines(BRAND)
                    .filter(|(k, _)| w == *k || (k.len() > 4 && w.starts_with(k)))
                    .max_by_key(|(k, _)| k.len())
                    .map(|(_, f)| format!("brand/{f}"))
            })
    })
}

/// What a person calls it, like `Application Load Balancer`.
pub fn title(ty: &str, icon: Option<&str>) -> String {
    let from_type = || {
        let words = ty.split_once('_').map_or(ty, |(_, rest)| rest);
        capital(&words.replace('_', " "))
    };
    let Some((folder, file)) = icon.and_then(|i| i.split_once('/')) else {
        return from_type();
    };
    // An icon stands for a whole family, and its name is only right for the
    // main thing in it.
    if folder == "brand"
        || file == "All-Resources"
        || file == "cloud_generic"
        || ty.contains("_node_")
        || ty.ends_with("_task_definition")
    {
        return from_type();
    }
    let file = file.strip_prefix("Group_").unwrap_or(file);
    let words = match file.strip_prefix("Res_") {
        Some("Amazon-EC2_Instance") => "EC2 Instance".to_string(),
        Some(rest) => rest.rsplit('_').next().unwrap_or(rest).replace('-', " "),
        None if folder == "google" => google(file),
        None => file.replace(['-', '_'], " "),
    };
    // Microsoft names its icons in the plural.
    let many = folder == "azure"
        && words.ends_with('s')
        && !["is", "ss", "us", "ics", "les", "DNS"]
            .iter()
            .any(|e| words.ends_with(e));
    if many {
        words[..words.len() - 1].to_string()
    } else {
        words
    }
}

/// `cloud_nat` is Cloud NAT, and `ComputeEngine` is two words.
fn google(file: &str) -> String {
    if file == "pubsub" {
        return "Pub/Sub".into();
    }
    if file.contains('_') || file.starts_with(|c: char| c.is_ascii_lowercase()) {
        return file.split('_').map(capital).collect::<Vec<_>>().join(" ");
    }
    let mut out = String::new();
    let mut before = ' ';
    for c in file.chars() {
        if c.is_ascii_uppercase() && before.is_ascii_lowercase() {
            out.push(' ');
        }
        out.push(c);
        before = c;
    }
    out
}

fn capital(text: &str) -> String {
    let small = [
        "nat", "dns", "cdn", "vpn", "sql", "api", "vm", "ip", "db", "ssl", "tls", "gke",
    ];
    text.split_whitespace()
        .enumerate()
        .map(|(i, w)| {
            if small.contains(&w) {
                w.to_ascii_uppercase()
            } else if i == 0 {
                let mut c = w.chars();
                c.next()
                    .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_in_the_tables_is_part_of_molda() {
        for (folder, table) in [
            ("aws", AWS),
            ("azure", AZURE),
            ("google", GOOGLE),
            ("brand", BRAND),
        ] {
            for (ty, file) in lines(table) {
                let path = format!("/assets/icons/{folder}/{file}.svg");
                assert!(crate::ui::asset(&path).is_some(), "{ty} wants {path}");
            }
        }
    }

    #[test]
    fn a_load_balancer_gets_the_icon_of_its_own_kind() {
        let of = |k| icon("aws_lb", k).expect("an icon");
        assert!(of(Some("application")).ends_with("Application-Load-Balancer"));
        assert!(of(Some("network")).ends_with("Network-Load-Balancer"));
        assert!(of(None).ends_with("Elastic-Load-Balancing"));
        assert_eq!(
            title("aws_lb", Some(&of(Some("application")))),
            "Application Load Balancer"
        );
    }

    #[test]
    fn the_longest_start_wins_and_words_stay_whole() {
        assert_eq!(
            icon("aws_rds_cluster", None).as_deref(),
            Some("aws/Amazon-Aurora")
        );
        assert_eq!(
            icon("aws_ecs_service", None).as_deref(),
            Some("aws/Amazon-Elastic-Container-Service")
        );
        assert_eq!(
            icon("google_compute_router_nat", None).as_deref(),
            Some("google/cloud_nat")
        );
        assert_eq!(icon("hcloud_server", None), None);
    }

    #[test]
    fn a_program_is_known_by_its_image() {
        assert_eq!(
            brand("docker.io/library/nginx:1.27").as_deref(),
            Some("brand/nginx")
        );
        assert_eq!(
            brand("bitnami/postgresql").as_deref(),
            Some("brand/postgresql")
        );
        assert_eq!(brand("acme/shop"), None);
    }
}
