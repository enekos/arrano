use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;

use crate::app::AppEvent;

const MAX_DIFF_CHARS: usize = 150_000;

/// Where the review runs: inside a checkout of the PR branch, inside the
/// repo's main checkout (branch may differ), or nowhere special.
pub enum ReviewCtx {
    Branch(std::path::PathBuf),
    Repo(std::path::PathBuf),
    None,
}

fn context_note(ctx: &ReviewCtx) -> &'static str {
    match ctx {
        ReviewCtx::Branch(_) => {
            "You are running inside a checkout of the PR's branch. Use Read/Grep/Glob to \
             inspect surrounding code where the diff lacks context (callers, types, tests). \
             Do not modify anything.\n"
        }
        ReviewCtx::Repo(_) => {
            "You are running inside the repository's main checkout — the checked-out branch \
             may differ from the PR branch, so trust the diff over the working tree where \
             they disagree. Use Read/Grep/Glob for surrounding context. Do not modify \
             anything.\n"
        }
        ReviewCtx::None => "Do not use any tools.\n",
    }
}

pub struct ReviewRequest {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub base: String,
    pub head: String,
    pub diff: String,
}

fn build_prompt(request: &ReviewRequest, ctx: &ReviewCtx) -> String {
    let repo = request.repo.as_str();
    let number = request.number;
    let title = request.title.as_str();
    let body = request.body.as_str();
    let base = request.base.as_str();
    let head = request.head.as_str();
    let mut d = request.diff.to_string();
    if d.len() > MAX_DIFF_CHARS {
        let mut cut = MAX_DIFF_CHARS;
        while !d.is_char_boundary(cut) {
            cut -= 1;
        }
        d.truncate(cut);
        d.push_str("\n\n[diff truncated — review what is shown]");
    }
    format!(
        "You are reviewing a GitHub pull request. Produce a concise, high-signal code review in plain text (no markdown headers). {}\
         Structure:\n\
         1. One-line verdict (ship it / needs changes / needs discussion) with a one-sentence reason.\n\
         2. Findings ranked by severity, each with file:line reference and a concrete failure scenario. Real bugs, risky changes, and missing tests only — skip style nits unless they hide a bug.\n\
         3. Open questions for the author, if any.\n\
         If the diff looks fine, say so briefly instead of inventing findings.\n\n\
         PR: {repo}#{number} — {title}\n\
         Base: {base} <- Head: {head}\n\n\
         Description:\n{body}\n\n\
         Diff:\n{d}",
        context_note(ctx)
    )
}

fn build_ci_prompt(repo: &str, number: u64, check: &str, log: &str) -> String {
    let mut log = log.to_string();
    if log.len() > MAX_DIFF_CHARS {
        let mut cut = MAX_DIFF_CHARS;
        while !log.is_char_boundary(cut) {
            cut -= 1;
        }
        log.truncate(cut);
        log.push_str("\n\n[log truncated — analyze what is shown]");
    }
    format!(
        "You are diagnosing a failed CI check for GitHub pull request {repo}#{number}. Do not use any tools.\n\
         Give a concise diagnosis: the most likely root cause, the exact log evidence, and the smallest concrete fix. \
         Distinguish certain failures from guesses. If the log shows an infrastructure or transient failure rather than a code defect, say so.\n\n\
         Check: {check}\n\nLog:\n{log}"
    )
}

fn spawn_prompt(tx: Sender<AppEvent>, repo: String, number: u64, prompt: String, ctx: ReviewCtx) {
    thread::spawn(move || {
        let mut cmd = Command::new("claude");
        cmd.arg("-p");
        match &ctx {
            ReviewCtx::Branch(dir) | ReviewCtx::Repo(dir) => {
                cmd.current_dir(dir);
                cmd.args(["--allowedTools", "Read Grep Glob"]);
            }
            ReviewCtx::None => {}
        }
        let child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(AppEvent::ClaudeDone(
                    repo,
                    number,
                    Err(format!("failed to spawn claude: {e}")),
                ));
                return;
            }
        };
        {
            let mut stdin = child.stdin.take().unwrap();
            if let Err(e) = stdin.write_all(prompt.as_bytes()) {
                let _ = child.kill();
                let _ = tx.send(AppEvent::ClaudeDone(
                    repo,
                    number,
                    Err(format!("failed to write prompt: {e}")),
                ));
                return;
            }
        }
        let stdout = child.stdout.take().unwrap();
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(l) => {
                    let _ = tx.send(AppEvent::ClaudeLine(repo.clone(), number, l));
                }
                Err(_) => break,
            }
        }
        let out = child.wait_with_output();
        let result = match out {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(format!(
                "claude exited with {}: {}",
                o.status,
                String::from_utf8_lossy(&o.stderr).trim()
            )),
            Err(e) => Err(e.to_string()),
        };
        let _ = tx.send(AppEvent::ClaudeDone(repo, number, result));
    });
}

pub fn spawn_review(tx: Sender<AppEvent>, request: ReviewRequest, ctx: ReviewCtx) {
    let prompt = build_prompt(&request, &ctx);
    spawn_prompt(tx, request.repo.clone(), request.number, prompt, ctx);
}

pub fn spawn_ci_analysis(
    tx: Sender<AppEvent>,
    repo: String,
    number: u64,
    check: String,
    log: String,
) {
    let prompt = build_ci_prompt(&repo, number, &check, &log);
    spawn_prompt(tx, repo, number, prompt, ReviewCtx::None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_prompt_bounds_and_identifies_the_check() {
        let prompt = build_ci_prompt("o/r", 7, "test", &"é".repeat(MAX_DIFF_CHARS));
        assert!(prompt.contains("o/r#7"));
        assert!(prompt.contains("Check: test"));
        assert!(prompt.contains("[log truncated"));
        assert!(prompt.len() < MAX_DIFF_CHARS + 2_000);
    }
}
