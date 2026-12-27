//! The interface, built into the program so there is nothing to install.
//!
//! While Molda itself is being worked on, `MOLDA_UI=ui` reads the files from
//! the folder instead, so a change shows up on a reload.

pub const INDEX: &str = include_str!("../ui/index.html");
const STYLE: &str = include_str!("../ui/style.css");
const ISO: &str = include_str!("../ui/iso.js");
const MAP: &str = include_str!("../ui/map.js");

fn from_folder(name: &str) -> Option<String> {
    let dir = std::env::var_os("MOLDA_UI")?;
    std::fs::read_to_string(std::path::Path::new(&dir).join(name)).ok()
}

/// The page itself, with the keys still to be filled in.
pub fn index() -> String {
    from_folder("index.html").unwrap_or_else(|| INDEX.to_string())
}

/// What to serve for a path under `/assets/`, and what it is.
pub fn asset(path: &str) -> Option<(String, &'static str)> {
    let (built_in, kind) = match path {
        "/assets/style.css" => (STYLE, "text/css; charset=utf-8"),
        "/assets/iso.js" => (ISO, "text/javascript; charset=utf-8"),
        "/assets/map.js" => (MAP, "text/javascript; charset=utf-8"),
        _ => return None,
    };
    let name = path.trim_start_matches("/assets/");
    Some((
        from_folder(name).unwrap_or_else(|| built_in.to_string()),
        kind,
    ))
}
