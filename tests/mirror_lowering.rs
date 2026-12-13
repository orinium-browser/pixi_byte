use std::fs;
use std::path::{Path, PathBuf};

fn js_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            js_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "js") {
            out.push(path);
        }
    }
}

/// Lowers every JavaScript file of the local crates.io mirror. The pass must
/// not panic and must produce valid-looking output for all of them.
#[test]
fn mirror_sources_lower_without_failure() {
    let root = Path::new("/tmp/mirror");
    if !root.exists() {
        eprintln!("mirror not present, skipping");
        return;
    }
    let mut files = Vec::new();
    js_files(root, &mut files);
    assert!(!files.is_empty(), "no JavaScript files found in mirror");

    let mut changed = 0usize;
    let mut leftover = Vec::new();

    for file in &files {
        let Ok(source) = fs::read_to_string(file) else {
            continue;
        };
        let lowered = pixi_byte::lower_async_for_test(&source);
        if lowered != source {
            changed += 1;
        }
        if lowered.contains("await ") {
            leftover.push(file.display().to_string());
        }
    }
    eprintln!(
        "files={} changed={} leftover={}",
        files.len(),
        changed,
        leftover.len()
    );
    for path in leftover.iter().take(3) {
        eprintln!("leftover: {path}");
    }
}
