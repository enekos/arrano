use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::model::Thread;
use crate::repo;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub path: String,
    pub start: i64,
    pub end: i64,
    pub replacement: String,
}

pub fn blocks(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() != "```suggestion" {
            i += 1;
            continue;
        }
        i += 1;
        let start = i;
        while i < lines.len() && lines[i].trim() != "```" {
            i += 1;
        }
        if i < lines.len() {
            out.push(lines[start..i].join("\n"));
        }
        i += 1;
    }
    out
}

pub fn latest(thread: &Thread) -> Result<Option<Suggestion>, String> {
    let Some((_, replacement)) = thread
        .comments
        .iter()
        .rev()
        .find_map(|c| blocks(&c.body).into_iter().last().map(|b| (c, b)))
    else {
        return Ok(None);
    };
    if thread.outdated {
        return Err("outdated suggestions must be applied on GitHub".into());
    }
    if !thread.diff_side.is_empty() && thread.diff_side != "RIGHT" {
        return Err("left-side suggestions are not supported".into());
    }
    let Some(end) = thread.line else {
        return Err("this suggestion has no current line".into());
    };
    Ok(Some(Suggestion {
        path: thread.path.clone(),
        start: thread.start_line.unwrap_or(end),
        end,
        replacement,
    }))
}

pub fn apply(content: &str, start: i64, end: i64, replacement: &str) -> Result<String, String> {
    if start < 1 || end < start {
        return Err("invalid suggestion line range".into());
    }
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let start = usize::try_from(start - 1).map_err(|_| "invalid start line")?;
    let end = usize::try_from(end).map_err(|_| "invalid end line")?;
    if end > lines.len() {
        return Err(format!(
            "suggestion ends at line {end}, but the file has {} lines",
            lines.len()
        ));
    }
    let mut out = String::with_capacity(content.len() + replacement.len());
    for line in &lines[..start] {
        out.push_str(line);
    }
    out.push_str(replacement);
    let suffix = &lines[end..];
    if !replacement.is_empty()
        && !replacement.ends_with('\n')
        && (!suffix.is_empty() || content.ends_with('\n'))
    {
        out.push('\n');
    }
    for line in suffix {
        out.push_str(line);
    }
    Ok(out)
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("failed to spawn git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn target_path(worktree: &Path, path: &str) -> Result<PathBuf, String> {
    let rel = Path::new(path);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err("unsafe suggestion path".into());
    }
    Ok(worktree.join(rel))
}

pub fn apply_to_pr(
    repo_name: &str,
    branch: &str,
    expected_head: &str,
    suggestion: &Suggestion,
) -> Result<String, String> {
    let worktree = repo::ensure_worktree(repo_name, branch)?;
    let actual = git(&worktree, &["rev-parse", "HEAD"])?;
    if !actual.trim().eq_ignore_ascii_case(expected_head) {
        return Err(format!(
            "worktree is not at PR head {expected_head}; update or remove {} before applying",
            worktree.display()
        ));
    }
    let path = target_path(&worktree, &suggestion.path)?;
    let dirty = git(
        &worktree,
        &["status", "--porcelain", "--", &suggestion.path],
    )?;
    if !dirty.trim().is_empty() {
        return Err(format!("{} has local changes", suggestion.path));
    }
    let metadata = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if metadata.len() > 10 * 1024 * 1024 {
        return Err("suggestions are limited to files under 10 MiB".into());
    }
    let content = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let updated = apply(
        &content,
        suggestion.start,
        suggestion.end,
        &suggestion.replacement,
    )?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("suggestion");
    let tmp = path.with_file_name(format!(".arrano-{file_name}-{}.tmp", std::process::id()));
    let mut created = false;
    let write_result = (|| -> Result<(), String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        created = true;
        file.write_all(updated.as_bytes())
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::set_permissions(&tmp, metadata.permissions()).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if write_result.is_err() && created {
        drop(std::fs::remove_file(&tmp));
    }
    write_result?;
    Ok(format!(
        "suggestion applied to {} in {}; not committed or pushed",
        suggestion.path,
        worktree.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_closed_suggestion_fences() {
        let body = "before\n```suggestion\none\ntwo\n```\n```rust\nno\n```";
        assert_eq!(blocks(body), vec!["one\ntwo"]);
        assert!(blocks("```suggestion\nunterminated").is_empty());
    }

    #[test]
    fn applies_multiline_replacement_and_deletion() {
        let content = "zero\none\ntwo\nthree\n";
        assert_eq!(
            apply(content, 2, 3, "new\nlines").unwrap(),
            "zero\nnew\nlines\nthree\n"
        );
        assert_eq!(apply(content, 2, 3, "").unwrap(), "zero\nthree\n");
        assert_eq!(apply("one\ntwo", 2, 2, "new").unwrap(), "one\nnew");
        assert!(apply(content, 0, 1, "bad").is_err());
        assert!(apply(content, 1, 9, "bad").is_err());
    }

    #[test]
    fn rejects_paths_that_escape_the_worktree() {
        assert!(target_path(Path::new("/tmp/work"), "../secret").is_err());
        assert!(target_path(Path::new("/tmp/work"), "/etc/passwd").is_err());
        assert!(target_path(Path::new("/tmp/work"), "src/lib.rs").is_ok());
    }

    #[test]
    fn latest_uses_the_most_recent_suggestion_and_range() {
        let comment = |body: &str| crate::model::Comment {
            author: "bob".into(),
            body: body.into(),
            created_at: String::new(),
            db_id: None,
            url: String::new(),
            reactions: Vec::new(),
        };
        let thread = crate::model::Thread {
            id: "thread".into(),
            path: "src/lib.rs".into(),
            line: Some(8),
            start_line: Some(6),
            diff_side: "RIGHT".into(),
            resolved: false,
            outdated: false,
            hunk: String::new(),
            comments: vec![
                comment("```suggestion\nold\n```"),
                comment("```suggestion\nnew\nvalue\n```"),
            ],
        };
        let edit = latest(&thread).unwrap().unwrap();
        assert_eq!(edit.start, 6);
        assert_eq!(edit.end, 8);
        assert_eq!(edit.replacement, "new\nvalue");
    }
}
