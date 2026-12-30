use anyhow::{ensure, Result};
use std::{
    fs,
    io::Read,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub fn read_text(path: &Path) -> Result<String> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    ensure!(
        matches!(
            ext.as_str(),
            "md" | "txt" | "csv" | "rs" | "py" | "js" | "json" | "log"
        ),
        "Drop one text, Markdown, CSV, JSON, log, Rust, Python or JavaScript file."
    );
    ensure!(path.is_file(), "Choose a regular file.");
    let mut s = String::new();
    fs::File::open(path)?
        .take(64 * 1024 + 1)
        .read_to_string(&mut s)?;
    ensure!(
        s.len() <= 64 * 1024 && !s.contains('\0'),
        "Use a UTF-8 text file up to 64 KiB."
    );
    Ok(s)
}
pub fn search_term(goal: &str) -> Option<String> {
    let lower = goal.to_lowercase();
    [
        "find files named ",
        "find files called ",
        "find file ",
        "find my file ",
    ]
    .iter()
    .find_map(|p| lower.strip_prefix(p))
    .map(|s| s.trim().trim_end_matches('.').to_string())
    .filter(|s| !s.is_empty())
}
pub fn search(term: &str) -> String {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    let roots = [
        "Downloads",
        "Desktop",
        "Documents",
        "OneDrive/Desktop",
        "OneDrive/Documents",
        "Bungie Jump Notes",
    ]
    .map(|s| home.join(s));
    find(roots.into_iter().collect(), term)
}
fn find(mut dirs: std::collections::VecDeque<PathBuf>, term: &str) -> String {
    let mut matches = Vec::new();
    let mut budget = 15000;
    'search: while let Some(dir) = dirs.pop_front() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            budget -= 1;
            if budget == 0 || matches.len() >= 40 {
                break 'search;
            }
            let Ok(m) = entry.metadata() else { continue };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if m.is_dir() {
                if m.file_attributes() & 0x400 == 0
                    && !name.starts_with('.')
                    && !matches!(name.as_str(), "node_modules" | "target" | "venv")
                {
                    dirs.push_back(entry.path())
                }
            } else if m.is_file() && name.contains(term) {
                matches.push(entry.path().display().to_string());
            }
        }
    }
    format!(
        "{} filename matches in searched folders (up to 40 results, 15,000 entries)\n{}",
        matches.len(),
        matches.join("\n")
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_files() {
        let dir = std::env::temp_dir().join(format!("bj-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("Report.md");
        fs::write(&p, "body").unwrap();
        let term = search_term("Find files named Report.").unwrap();
        assert!(find([dir.clone()].into(), &term).contains("Report.md"));
        assert_eq!(read_text(&p).unwrap(), "body");
        fs::remove_file(p).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
