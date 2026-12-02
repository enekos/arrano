# arrano

Eagle view over your GitHub PRs and Linear queue. A lazygit-style TUI on top
of the `gh` CLI: every open PR you authored and every review request, across
all repos, in one screen — diff, checks, review threads, a full review
workflow, your assigned Linear issues, and Claude Code reviews built in.

```
curl -fsSL https://raw.githubusercontent.com/enekos/arrano/master/install.sh | bash
```

(or `cargo install --path .` from a checkout)

On Linux, packages:

```bash
yay -S arrano                                     # Arch, from the AUR
sudo apt install ./arrano_<version>_amd64.deb       # Debian, Ubuntu
sudo dnf install ./arrano-<version>-1.x86_64.rpm    # Fedora, RHEL
sudo apk add --allow-untrusted ./arrano_<version>_x86_64.apk   # Alpine
nix run github:enekos/arrano                     # Nix
```

The `.deb`, `.rpm` and `.apk` files are on each [release](https://github.com/enekos/arrano/releases), for x86_64 and arm64.

```
arrano                  # everything, all orgs
arrano --org my-org     # scope both lanes to one org/owner
arrano --eink           # monochrome mode for e-ink displays
```

Requires `gh` (authenticated). For Claude reviews and CI analysis: the `claude`
CLI. For the Linear view: `$LINEAR_API_KEY` (or the `linear` CLI). For comment
humanizing: any local LLM — `ollama`, or llama.cpp's `llama-cli` plus a GGUF
(auto-discovered in the HF / LM Studio caches). Desktop notifications use
`notify-send` (or macOS Notification Center); clipboard actions use `wl-copy`,
`xclip`, `xsel`, `pbcopy`, or `clip.exe`.

## Lanes & views

- **[1] my PRs** — `is:pr is:open author:<you>`, grouped by repo
- **[2] review requested** — `is:pr is:open review-requested:<you>`
- **[3] search** — results of your last `/` search
- **[4] linear** — your assigned issues, grouped by workflow state in
  Linear's own colors; full detail (state, priority, estimate, cycle, due,
  labels, description, comments) on the right

Lanes auto-refresh (`$ARRANO_REFRESH_SECS`, default 180, 0 disables) and show
a "synced Xm ago" age. PR details are cached and prefetched around the
selection, so browsing is instant. A yellow `●` marks new PRs, updates, new
comments/reviews, or CI that went red since you last opened the detail. New
review requests and CI failures can also raise desktop notifications.

Open PRs whose base is another PR's head form a stack: rows show `⑃ position /
length`, and the overview shows the full bottom-to-top merge order.

## Filter & search (`/`)

Typing filters the current lane live — every word must match repo, `#number`,
title, author, or branch, so `ABC-123` and `#7076` just work. On enter:

- plain words with local hits → stays a local filter
- qualifiers (`author:x`, `is:merged`, `repo:o/r`, bare `merged`/`closed`/
  `draft`, `@me`) or zero local hits → GitHub search into lane 3
- your `--org` scope is applied unless the query scopes itself
- in the linear view, filtering is always local

## Keys

| key | action |
| --- | --- |
| `1`–`4` | switch lane / view |
| `/` | filter / search |
| `j` / `k`, `g` / `G` | move / scroll |
| `ctrl-f` / `ctrl-b` | page forward / back (smooth scroll) |
| mouse wheel | scroll the pane under the pointer |
| `enter`, `tab`, `esc` | detail, toggle focus, back; on a check: open its log |
| `h` / `l` | switch detail tab |
| `o` | open in browser (PR, check run, comment, or issue) |
| `t` | rerun the failed jobs of the selected GitHub Actions run (confirm first) |
| `W` | watch an in-progress run; desktop notification when it finishes |
| `c` | comment — PR comment; diff line: queue for review; thread: reply |
| `v` | submit review: approve / request changes / comment |
| `m` | merge — squash / merge commit / rebase |
| `u` | update branch from base — rebase or merge |
| `a` | PR actions — draft/ready, close/reopen, request or re-request reviewers |
| `y` | copy the PR URL or head branch to the system clipboard |
| `x` / `z` | resolve thread / fold thread (comments tab) |
| `]` / `[` | next / previous file in the diff (`}` / `{` jump hunks) |
| `F` | pick a file in the current diff |
| `D` | toggle full diff / changes since your last review |
| `A` | apply the selected thread's latest suggestion in the local PR worktree |
| `w` | create or reuse a local worktree for the PR branch |
| `L` | jump to the PR's Linear ticket (in-app) |
| `s` | update the selected Linear issue's workflow state |
| `R` | Claude review; on checks/logs, explain the selected CI failure |
| `P` | post the finished Claude review or CI analysis as a PR comment |
| `f` | open the link picker for the current context |
| `r` | refresh everything |
| `?` | help |

## Reviews

Inline diff comments (`c` on a diff line) queue locally — marked `●` in the
diff gutter — and are submitted together by `v` as **one** review through the
REST reviews API, so the author gets a single notification. `d` in the review
modal discards the queue. Replies (`c` on a thread) and PR comments post immediately.

## CI logs and incremental reviews

`enter` on a GitHub Actions check loads that job's log (failed steps only for a
failed check) into the logs tab. Logs are capped at 500 KB. `R` sends the log to
Claude for a root-cause diagnosis; `P` can post the result. `W` watches an
in-progress run even when lane auto-refresh is disabled, with a desktop
notification on completion. Set `$ARRANO_NOTIFY=0` to disable all desktop
notifications.

`D` on the diff compares the PR head with the commit attached to your latest
review. Press it again for the full diff. Inline comments still attach to the
current head.

`A` on a review thread applies its latest `suggestion` block to a local PR
worktree. Arrano refuses stale worktrees, outdated/left-side suggestions, dirty
target files, and unsafe paths. The edit is never committed or pushed.

## Linear updates

`s` lists the issue team's real workflow states and updates the issue. When your
own PR gets a new head and its title or branch names a Linear ticket, arrano
offers to move that ticket to the team's In Review state unless it is already
there.

## Composer

`c` and `v` open a small editor. `ctrl-s` posts. `ctrl-r` rewrites your rough
draft with a **local** LLM into your own review voice — informal, direct, no
filler, kind (blame and score-keeping are stripped, verdicts like "lgtm"
survive); `ctrl-z` restores the original. Nothing leaves the machine.
`esc` never loses work: a non-empty buffer is saved as a draft and restored
when the composer reopens on the same target (PR, thread, diff line, or
review); clear the text and `esc` again to discard it.

## Claude reviews

`R` pipes the PR description + diff into `claude -p` and streams the review
into the claude tab. When a local checkout of the repo exists, claude runs
inside it (a worktree on the PR branch if present — press `w` first for the
strongest context) with read-only tools, so it can chase callers and tests
beyond the diff. Nothing is posted unless you press `P` and confirm.

## Rendering

Diffs are syntax-highlighted (zero-dep line tokenizer) with added/removed
shown as background tints, delta-style. Covered: Rust, TS/JS (+Svelte/Vue),
Python, Go, Swift, Kotlin, Ruby, PHP, Elixir, Lua, Zig, Elm, Haskell, SQL,
GraphQL, shell, proto, Terraform/HCL, Dockerfile, Makefile, CSS/SCSS,
C-family (C/C++/Java/Scala/Dart/C#), and config formats — plus decorators
(`@Injectable`) and Rust macros (`println!`). Code fences in comments
highlight by their language tag too.

Comment bodies, descriptions, and claude output render a practical markdown
subset: fenced code (incl. GitHub `suggestion` blocks), inline code, bold,
strikethrough, links, tables, quotes, task lists. Bot noise is stripped
before rendering: Linear linkback comments compact to the ticket link, Cursor
bugbot findings lose their buttons/footers and gain clean `file:line`
locations, HTML wrappers and badge images are removed for everyone. Review
threads show their diff hunk; resolved threads start folded.

`--eink` renders the whole UI in pure monochrome for grayscale displays:
every color becomes a font treatment — added lines bold, removed lines
struck through, secondary text dim, links/highlights underlined, selections
reversed.

## Environment

| var | meaning |
| --- | --- |
| `ARRANO_REPO_ROOTS` | colon-separated dirs containing local checkouts (default: `~/src:~/code:~/projects:~/dev`) |
| `ARRANO_REFRESH_SECS` | auto-refresh cadence, 0 disables (default 180) |
| `ARRANO_NOTIFY` | `0` disables desktop notifications (default enabled) |
| `ARRANO_LLM_GGUF` / `ARRANO_LLM_MODEL` | model for `ctrl-r` humanize (llama.cpp path / ollama name) |
| `LINEAR_API_KEY` | Linear GraphQL auth for the linear view |
| `ARRANO_WORKTREE_DIR` | overrides where `w` places worktrees (default: sibling `<repo>-worktrees/`) |
| `ARRANO_EINK` | `1` enables monochrome e-ink mode (same as `--eink`) |

## License

MIT.
