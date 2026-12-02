use std::io::{Read, Write};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::model::{parse_detail, parse_run_status, parse_search, Pr, PrDetail, RunStatus};

const MAX_LOG_BYTES: u64 = 500_000;

pub type GhResult<T> = Result<T, String>;

fn run(args: &[&str]) -> GhResult<String> {
    let out = Command::new("gh")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to spawn gh: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        let err = if err.is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else {
            err.to_string()
        };
        Err(format!("gh {}: {}", args.first().unwrap_or(&""), err))
    }
}

fn append_capped(bytes: &mut Vec<u8>, chunk: &[u8], max: usize) -> bool {
    bytes.extend_from_slice(chunk);
    if bytes.len() <= max {
        return false;
    }
    let excess = bytes.len() - max;
    bytes.drain(..excess);
    true
}

fn run_capped(args: &[&str], max_bytes: u64) -> GhResult<String> {
    let mut child = Command::new("gh")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn gh: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("gh stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("gh stderr unavailable")?;
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        stderr.take(64 * 1024).read_to_end(&mut buf).map(|_| buf)
    });
    let mut bytes = Vec::new();
    let mut truncated = false;
    let read = (|| -> std::io::Result<()> {
        let mut chunk = [0_u8; 16 * 1024];
        loop {
            let n = stdout.read(&mut chunk)?;
            if n == 0 {
                return Ok(());
            }
            truncated |= append_capped(&mut bytes, &chunk[..n], max_bytes as usize);
        }
    })();
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_reader
        .join()
        .map_err(|_| "gh stderr reader panicked".to_string())?
        .map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if !status.success() {
        let msg = String::from_utf8_lossy(&err);
        return Err(if msg.trim().is_empty() {
            format!("gh {} failed with {status}", args.first().unwrap_or(&""))
        } else {
            msg.trim().to_string()
        });
    }
    let out = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        Ok(format!("[older log output truncated by arrano]\n\n{out}"))
    } else {
        Ok(out)
    }
}

fn run_stdin(args: &[&str], input: &str) -> GhResult<String> {
    let mut child = Command::new("gh")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn gh: {e}"))?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// GitHub intermittently 502/503s heavier GraphQL queries — worth retrying.
fn is_transient(err: &str) -> bool {
    let e = err.to_lowercase();
    e.contains("http 50")
        || e.contains("service unavailable")
        || e.contains("bad gateway")
        || e.contains("something went wrong")
        || e.contains("timeout")
        || e.contains("timed out")
}

fn graphql(query: &str, fields: &[(&str, &str)], ints: &[(&str, u64)]) -> GhResult<Value> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}"),
    ];
    for (k, v) in fields {
        args.push("-f".into());
        args.push(format!("{k}={v}"));
    }
    for (k, v) in ints {
        args.push("-F".into());
        args.push(format!("{k}={v}"));
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let mut delay = std::time::Duration::from_millis(400);
    let mut attempt = 0;
    loop {
        match run(&refs) {
            Ok(out) => return serde_json::from_str(&out).map_err(|e| format!("bad gh json: {e}")),
            Err(e) if attempt < 2 && is_transient(&e) => {
                std::thread::sleep(delay);
                delay *= 2;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn viewer_login() -> GhResult<String> {
    Ok(run(&["api", "user", "-q", ".login"])?.trim().to_string())
}

// statusCheckRollup inside a search is the classic GitHub GraphQL timeout
// trigger — CI states are fetched separately in small batches (fetch_ci).
const LIST_QUERY: &str = r#"
query($q: String!) {
  search(query: $q, type: ISSUE, first: 50) {
    nodes {
      ... on PullRequest {
        id number title url state isDraft updatedAt headRefName headRefOid baseRefName
        additions deletions reviewDecision
        repository { nameWithOwner }
        author { login }
      }
    }
  }
}
"#;

pub fn search_prs(search: &str) -> GhResult<Vec<Pr>> {
    let v = graphql(LIST_QUERY, &[("q", search)], &[])?;
    Ok(parse_search(&v))
}

/// Batched CI lookup: one aliased query per chunk of PRs, far cheaper than
/// asking the search endpoint to compute rollups.
pub fn fetch_ci(keys: &[(String, u64)]) -> GhResult<Vec<(String, u64, crate::model::Ci)>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut q = String::from("query {");
    for (i, (repo, number)) in keys.iter().enumerate() {
        let Some((owner, name)) = repo.split_once('/') else {
            continue;
        };
        q.push_str(&format!(
            " p{i}: repository(owner: \"{owner}\", name: \"{name}\") {{ \
             pullRequest(number: {number}) {{ \
             commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ state }} }} }} }} }} }}"
        ));
    }
    q.push('}');
    let v = graphql(&q, &[], &[])?;
    Ok(keys
        .iter()
        .enumerate()
        .map(|(i, (repo, number))| {
            let state = v
                .pointer(&format!(
                    "/data/p{i}/pullRequest/commits/nodes/0/commit/statusCheckRollup/state"
                ))
                .and_then(|x| x.as_str());
            (repo.clone(), *number, crate::model::ci_from(state))
        })
        .collect())
}

const DETAIL_QUERY: &str = r#"
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      id number title body url isDraft state baseRefName headRefName headRefOid
      additions deletions changedFiles
      mergeable mergeStateStatus reviewDecision updatedAt
      author { login }
      comments(first: 50) { nodes {
        author { login } body createdAt url
        reactionGroups { content reactors { totalCount } }
      } }
      reviews(last: 50) { nodes { author { login } state body createdAt url commit { oid } } }
      reviewThreads(first: 100) {
        nodes {
          id isResolved isOutdated path line startLine diffSide
          comments(first: 50) { nodes {
            author { login } body createdAt databaseId url diffHunk
            reactionGroups { content reactors { totalCount } }
          } }
        }
      }
      commits(last: 1) { nodes { commit { statusCheckRollup {
        state
        contexts(first: 100) { nodes {
          __typename
          ... on CheckRun { name status conclusion detailsUrl checkSuite { workflowRun { workflow { name } } } }
          ... on StatusContext { context state targetUrl }
        } }
      } } } }
    }
  }
}
"#;

pub fn pr_detail(repo: &str, number: u64) -> GhResult<PrDetail> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| format!("bad repo: {repo}"))?;
    let v = graphql(
        DETAIL_QUERY,
        &[("owner", owner), ("name", name)],
        &[("number", number)],
    )?;
    parse_detail(&v, repo).ok_or_else(|| format!("PR {repo}#{number} not found"))
}

pub fn pr_diff(repo: &str, number: u64) -> GhResult<String> {
    run(&["pr", "diff", &number.to_string(), "--repo", repo])
}

pub fn pr_diff_since(repo: &str, base: &str, head: &str) -> GhResult<String> {
    run(&[
        "api",
        &format!("repos/{repo}/compare/{base}...{head}"),
        "-H",
        "Accept: application/vnd.github.v3.diff",
    ])
}

pub fn set_draft(repo: &str, number: u64, draft: bool) -> GhResult<String> {
    let number = number.to_string();
    let mut args = vec!["pr", "ready", &number, "--repo", repo];
    if draft {
        args.push("--undo");
    }
    run(&args)?;
    Ok(if draft {
        format!("converted {repo}#{number} to draft")
    } else {
        format!("marked {repo}#{number} ready for review")
    })
}

pub fn set_closed(repo: &str, number: u64, closed: bool) -> GhResult<String> {
    let command = if closed { "close" } else { "reopen" };
    run(&["pr", command, &number.to_string(), "--repo", repo])?;
    Ok(if closed {
        format!("closed {repo}#{number}")
    } else {
        format!("reopened {repo}#{number}")
    })
}

pub fn request_reviewers(repo: &str, number: u64, reviewers: &[String]) -> GhResult<String> {
    if reviewers.is_empty() || reviewers.len() > 20 {
        return Err("enter between 1 and 20 reviewers".into());
    }
    if reviewers.iter().any(|r| {
        r.is_empty() || r.len() > 39 || !r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return Err("reviewers must be comma-separated GitHub logins".into());
    }
    let payload = serde_json::json!({ "reviewers": reviewers }).to_string();
    run_stdin(
        &[
            "api",
            "-X",
            "POST",
            &format!("repos/{repo}/pulls/{number}/requested_reviewers"),
            "--input",
            "-",
        ],
        &payload,
    )?;
    Ok(format!(
        "requested review from {} on {repo}#{number}",
        reviewers.join(", ")
    ))
}

/// method: "squash" | "merge" | "rebase"
pub fn merge_pr(repo: &str, number: u64, method: &str) -> GhResult<String> {
    run(&[
        "pr",
        "merge",
        &number.to_string(),
        "--repo",
        repo,
        &format!("--{method}"),
    ])?;
    Ok(format!("merged {repo}#{number} ({method})"))
}

const UPDATE_BRANCH_MUTATION: &str = r#"
mutation($id: ID!, $m: PullRequestUpdateMethod!) {
  updatePullRequestBranch(input: { pullRequestId: $id, updateMethod: $m }) {
    pullRequest { number }
  }
}
"#;

/// method: "REBASE" | "MERGE"
pub fn update_branch(pr_id: &str, method: &str) -> GhResult<String> {
    graphql(UPDATE_BRANCH_MUTATION, &[("id", pr_id), ("m", method)], &[])?;
    Ok(format!(
        "branch update requested ({})",
        method.to_lowercase()
    ))
}

const RESOLVE_MUTATION: &str = r#"
mutation($id: ID!) {
  resolveReviewThread(input: { threadId: $id }) { thread { isResolved } }
}
"#;

const UNRESOLVE_MUTATION: &str = r#"
mutation($id: ID!) {
  unresolveReviewThread(input: { threadId: $id }) { thread { isResolved } }
}
"#;

pub fn set_thread_resolved(thread_id: &str, resolved: bool) -> GhResult<String> {
    let q = if resolved {
        RESOLVE_MUTATION
    } else {
        UNRESOLVE_MUTATION
    };
    graphql(q, &[("id", thread_id)], &[])?;
    Ok(if resolved {
        "thread resolved".into()
    } else {
        "thread unresolved".into()
    })
}

pub fn post_comment(repo: &str, number: u64, body: &str) -> GhResult<String> {
    run_stdin(
        &[
            "pr",
            "comment",
            &number.to_string(),
            "--repo",
            repo,
            "--body-file",
            "-",
        ],
        body,
    )?;
    Ok(format!("comment posted on {repo}#{number}"))
}

/// Reply to an existing review thread (REST: replies to its first comment).
pub fn reply_thread(repo: &str, number: u64, comment_id: i64, body: &str) -> GhResult<String> {
    let payload = serde_json::json!({ "body": body }).to_string();
    run_stdin(
        &[
            "api",
            "-X",
            "POST",
            &format!("repos/{repo}/pulls/{number}/comments/{comment_id}/replies"),
            "--input",
            "-",
        ],
        &payload,
    )?;
    Ok(format!("reply posted on {repo}#{number}"))
}

/// Submit one review (REST) with any queued inline comments attached, so the
/// colleague gets a single notification instead of one per comment.
/// event: "APPROVE" | "REQUEST_CHANGES" | "COMMENT"
pub fn submit_review(
    repo: &str,
    number: u64,
    event: &str,
    body: &str,
    comments: &[crate::model::PendingComment],
) -> GhResult<String> {
    let comments_json: Vec<serde_json::Value> = comments
        .iter()
        .map(|c| {
            serde_json::json!({
                "path": c.path,
                "line": c.line,
                "side": c.side,
                "body": c.body,
            })
        })
        .collect();
    let payload = serde_json::json!({
        "event": event,
        "body": body,
        "comments": comments_json,
    })
    .to_string();
    run_stdin(
        &[
            "api",
            "-X",
            "POST",
            &format!("repos/{repo}/pulls/{number}/reviews"),
            "--input",
            "-",
        ],
        &payload,
    )?;
    let with = if comments.is_empty() {
        String::new()
    } else {
        format!(" with {} inline comment(s)", comments.len())
    };
    Ok(format!(
        "review submitted ({}){} on {repo}#{number}",
        event.to_lowercase().replace('_', " "),
        with
    ))
}

pub fn run_log(
    repo: &str,
    run_id: u64,
    job_id: Option<u64>,
    failed_only: bool,
) -> GhResult<String> {
    let run_id = run_id.to_string();
    let job = job_id.map(|id| id.to_string());
    let mut args = vec!["run", "view", &run_id, "--repo", repo];
    if let Some(job) = &job {
        args.extend(["--job", job]);
    }
    args.push(if failed_only { "--log-failed" } else { "--log" });
    run_capped(&args, MAX_LOG_BYTES)
}

pub fn run_status(repo: &str, run_id: u64) -> GhResult<RunStatus> {
    let out = run(&[
        "run",
        "view",
        &run_id.to_string(),
        "--repo",
        repo,
        "--json",
        "name,status,conclusion,url",
    ])?;
    serde_json::from_str(&out)
        .map(|v| parse_run_status(&v))
        .map_err(|e| format!("bad gh run json: {e}"))
}

/// Rerun the failed jobs of a GitHub Actions workflow run (mutates CI).
pub fn rerun_run(repo: &str, run_id: u64) -> GhResult<String> {
    run(&[
        "run",
        "rerun",
        &run_id.to_string(),
        "--failed",
        "--repo",
        repo,
    ])?;
    Ok(format!("rerun requested for run {run_id} ({repo})"))
}

pub fn open_url(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = Command::new(opener)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capped_output_retains_the_newest_bytes() {
        let mut bytes = Vec::new();
        assert!(!append_capped(&mut bytes, b"abc", 5));
        assert!(!append_capped(&mut bytes, b"de", 5));
        assert!(append_capped(&mut bytes, b"fghij", 5));
        assert_eq!(bytes, b"fghij");
        assert!(append_capped(&mut bytes, b"klm", 5));
        assert_eq!(bytes, b"ijklm");
        assert!(append_capped(&mut bytes, b"abcdefgh", 5));
        assert_eq!(bytes, b"defgh");
    }
}
