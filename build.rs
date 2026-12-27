//! Puts the finished interface into the program. `ui/dist` is made by
//! `npm run build` in `ui/` and is part of the repository, so building Molda
//! needs Rust and nothing else.

use std::fmt::Write;
use std::path::Path;

fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    let Ok(list) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in list.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, root, out);
        } else if let (Ok(name), Some(full)) = (path.strip_prefix(root), path.to_str()) {
            out.push((name.to_string_lossy().replace('\\', "/"), full.to_string()));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=ui/dist");
    println!("cargo:rerun-if-changed=build.rs");
    let home = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let root = Path::new(&home).join("ui/dist");
    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    files.sort();
    let mut code = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (name, full) in files {
        let _ = writeln!(code, "    ({name:?}, include_bytes!({full:?})),");
    }
    code.push_str("];\n");
    let out = std::env::var("OUT_DIR").expect("cargo sets it");
    std::fs::write(Path::new(&out).join("ui.rs"), code).expect("the list of files is written");
}
