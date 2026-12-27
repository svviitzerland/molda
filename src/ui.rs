//! The interface, built into the program so there is nothing to install.
//!
//! It is written in Svelte in `ui/`, and what comes out of that is in
//! `ui/dist`. While Molda itself is being worked on, `MOLDA_UI=ui/dist` reads
//! the files from the folder instead, so a change shows up on a reload.

use std::borrow::Cow;

include!(concat!(env!("OUT_DIR"), "/ui.rs"));

/// One file, by the name it has in `ui/dist`. A name that is not in the list is
/// never looked for on the disk.
fn file(name: &str) -> Option<Cow<'static, [u8]>> {
    let (_, built_in) = FILES.iter().find(|(n, _)| *n == name)?;
    if let Some(dir) = std::env::var_os("MOLDA_UI") {
        if let Ok(fresh) = std::fs::read(std::path::Path::new(&dir).join(name)) {
            return Some(Cow::Owned(fresh));
        }
    }
    Some(Cow::Borrowed(built_in))
}

/// The page itself, with the keys still to be filled in.
pub fn index() -> String {
    file("index.html").map_or_else(String::new, |f| String::from_utf8_lossy(&f).into_owned())
}

/// What to serve for a path under `/assets/`, and what it is.
pub fn asset(path: &str) -> Option<(Cow<'static, [u8]>, &'static str)> {
    let name = path.strip_prefix("/assets/")?;
    let kind = match name.rsplit('.').next()? {
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        _ => return None,
    };
    Some((file(name)?, kind))
}
