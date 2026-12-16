use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(base, &path, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(base) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                out.push((rel_str, path));
            }
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=os_bridge/win32");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let win32_dir = manifest_dir.join("os_bridge").join("win32");

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if win32_dir.is_dir() {
        collect_files(&manifest_dir, &win32_dir, &mut files);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut code = String::new();
    code.push_str("const EMBED_WIN32_ASSETS: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let abs_str = abs.to_string_lossy().replace('\\', "/");
        code.push_str(&format!(
            "    ({rel:?}, include_bytes!({abs_str:?})),\n"
        ));
    }
    code.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("win32_assets.rs"), code)
        .expect("failed to write win32_assets.rs");
}
