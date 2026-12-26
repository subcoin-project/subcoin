use std::{
    fs,
    path::{Path, PathBuf},
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|p| p.join("Cargo.toml").is_file() && p.join("docs").is_dir())
        .expect("workspace root")
        .to_path_buf()
}

fn collect_md(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("read dir")
        .map(|e| e.expect("dir entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_md(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

fn broken_links(file: &Path, content: &str) -> Vec<String> {
    let parent = file.parent().expect("markdown parent");
    let mut broken = Vec::new();
    let mut in_fence = false;
    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        while i + 2 < bytes.len() {
            if bytes[i] == b']' && bytes[i + 1] == b'(' {
                let start = i + 2;
                if let Some(rel_end) = line[start..].find(')') {
                    let raw = line[start..start + rel_end].trim();
                    let external = raw.starts_with("http://")
                        || raw.starts_with("https://")
                        || raw.starts_with("mailto:")
                        || raw.starts_with('#');
                    if !external {
                        let target = raw.split('#').next().unwrap_or("");
                        if !target.is_empty() && !parent.join(target).exists() {
                            broken.push(format!("{}: {}", file.display(), raw));
                        }
                    }
                    i = start + rel_end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    broken
}

#[test]
fn workspace_markdown_relative_links_exist() {
    let root = workspace_root();
    let mut files = vec![root.join("README.md"), root.join("AGENTS.md")];
    collect_md(&root.join("docs"), &mut files);
    for group in ["crates", "bins"] {
        let mut entries: Vec<_> = fs::read_dir(root.join(group))
            .expect("read group")
            .map(|e| e.expect("entry").path().join("README.md"))
            .filter(|p| p.is_file())
            .collect();
        entries.sort();
        files.extend(entries);
    }
    assert!(files.len() >= 15, "expected workspace markdown files");
    let mut broken = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read markdown");
        broken.extend(broken_links(&file, &text));
    }
    assert!(
        broken.is_empty(),
        "broken relative links:\n{}",
        broken.join("\n")
    );
}

#[test]
fn broken_relative_link_is_detected() {
    let root = workspace_root();
    let sample = "See [missing](does-not-exist-anywhere.md) and [ok](README.md).\n```\n[ignored](nope.md)\n```\n";
    let found = broken_links(&root.join("README.md"), sample);
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("does-not-exist-anywhere.md"));
}
