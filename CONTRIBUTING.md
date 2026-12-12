# Contributing

This guide covers the development environment, commands, contract rules, the commit and PR flow, and the full path from source to building, testing, packaging and signing. Read it top to bottom once and you can start.

## Quick index

| I want to… | Command / doc |
|---|---|
| Set up the dev environment | `bash scripts/bootstrap.sh` |
| Run in development | `pnpm -C apps/desktop tauri dev` |
| Run Rust tests | `cargo nextest run` (`cargo test` without nextest; the full suite needs models and `scripts/gen-fixtures.sh` first, and CI skips cases that depend on the local machine) |
| Run frontend tests / smoke | `pnpm -C apps/desktop test`; for smoke, `pnpm -C apps/desktop exec playwright install chromium` first, then `pnpm -C apps/desktop exec playwright test --grep @smoke` |
| Check before committing | `bash scripts/check.sh --full` |
| Save one CI group on a PR (only when it cannot run on your machine) | Add `SKIP_CI_MAC_TEST` / `SKIP_CI_FRONTEND_TEST` / `SKIP_CI_E2E_TEST` and say in the body why that group cannot run and who ran it elsewhere; see "CI switches" below |
| Self-check the PR body / screenshots / gate loosening | `python3 scripts/pr-body-check.py --body-file <file> --base origin/main --head HEAD` |
| Check a branch or merge by hand (diff contents, identity, tree) | `bash scripts/accept-diff.sh <base> <head> [--allow <path>]… [--tree <rev>]` |
| Index an evidence folder (digest, scene, data source) | `bash scripts/evidence-index.sh <dir>` |
| Check contracts / platform isolation / config truth | `bash scripts/check-contracts.sh`, `bash scripts/check-platform-isolation.sh`, `bash scripts/check-config-truth.sh` |
| Fetch / verify models | `bash scripts/fetch-models.sh`, `bash scripts/verify-models.sh` |
| Build DMGs | `bash scripts/build-dmg.sh --pack minimal\|recommended` (both by default) |
| Create a local signing certificate | `bash scripts/make-signing-cert.sh` (preview first, then `--apply`) |
| Self-check the local environment | `bash scripts/doctor.sh` |
| Run end-to-end tests (optional) | `bash scripts/e2e-setup.sh` → `e2e-doctor.sh` → `e2e.sh` |
| Prepare a new worktree | `bash scripts/setup-worktree.sh` |
| Run a long command in a given directory (timeout / log) | `bash scripts/wt-run.sh --timeout 280 --log /tmp/x.log <absolute dir> <command>` |
| Compact cargo output | `cargo nextest run 2>&1 \| bash scripts/filter-cargo-output.sh` |

## Reporting bugs and feature requests

- **Bug:** use the bug report template. Search existing issues first; include app version, macOS version, chip, install method (DMG / source), the audio path involved (listening / speaking), repro steps, and expected vs actual result. Scrub logs and diagnostics first: no API keys, no recognized or translated text, no meeting content, no personal data.
- **Feature request:** use the feature request template; state the problem, the solution you want, alternatives you considered, and whether you are willing to send a PR.
- **Security vulnerabilities:** do not open a public issue; report privately per [SECURITY.md](SECURITY.md).

## Requirements

- macOS ≥ 15.0 (Apple silicon or Intel).
- Xcode command line tools: `xcode-select --install`.
- Rust: the version is pinned by `rust-toolchain.toml` (currently 1.99.1); install via [rustup](https://rustup.rs).
- Node.js 24 and pnpm: the repo ships `.nvmrc`, and `packageManager` pins the pnpm version; `corepack enable` is recommended.
- Basic tools: `jq` (contract checks), `sqlite3` (ships with macOS); install everything with `brew install jq node pnpm uv`.
- Optional: `cargo-nextest` (faster tests), `cargo-deny` (license check), `cargo-about` (generates the shipped `third-party-notices.html`), `uv` (e2e Python environment), BlackHole 2ch (to feed speech into meetings).
- Optional: Playwright browsers (frontend smoke). `@playwright/test` is already a pinned devDependency in `apps/desktop/package.json`, so `pnpm install` installs the package but not the browser; run `pnpm -C apps/desktop exec playwright install chromium` once before the first run. How the smoke cases are organized and run is described in [Playwright smoke tests](apps/desktop/e2e/README.md); CI's `ui-smoke` job runs the same cases when frontend paths change.
- Optional: Pillow for the fast screenshot loop's labeled grids and baseline diffs (`python3 -m pip install Pillow`); `bash scripts/ui-shots-fast.sh --no-grid` runs capture without it.

## Setup

```bash
bash scripts/bootstrap.sh
```

It checks the toolchain, installs frontend dependencies, downloads and verifies the local models, fetches the sherpa-onnx static libraries, and finally runs the basic checks. It is safe to rerun; steps that are already done are skipped.

Networked dependencies needed to build and develop are enabled by default (sherpa-onnx, genai, tauri-nspanel, rusqlite, rubato/rtrb and others), so after `bootstrap.sh` you can develop and build directly; `enable-online-deps.sh` is only for single optional items such as the Playwright smoke dependencies.

Common flags:

- `--skip-models`: skip the model download (fine when you only work on the UI).
- `--skip-frontend`: do not install frontend dependencies.
- `--with-dev-tools`: install helper tools such as nextest / cargo-deny / cargo-about / typos.

Models can also be fetched later; see step 1 (preparing models) in [docs/build-and-package.md](docs/build-and-package.md). They are written to `.cache/` (already git-ignored) and never enter the repository.

## Running in development

```bash
pnpm -C apps/desktop tauri dev
```

The first run asks for two permissions:

- **Microphone**: for speaking and for e2e recording.
- **Screen & System Audio Recording**: for listening to system audio.

To receive translated speech in a meeting app, install BlackHole 2ch and set the meeting app's microphone input to it. Without it you can still listen and use original-audio passthrough.

The system translation helper (`system-mt-helper`) needs no manual build: on the first build `apps/desktop/src-tauri/build.rs` compiles it with `swiftc` into `src-tauri/binaries/`, and Tauri copies it next to the executable. `scripts/build-system-mt-helper.sh` is only for packaging (`build-dmg.sh` calls it) or to refresh the development copy. If the helper is missing or crashes at runtime, only system translation degrades to `E_TR_SYSMT_UNAVAILABLE` (captions keep the source text); startup and the other translation modes are unaffected.

For fast Rust iteration while keeping TCC permissions on an already-built `.app`, rebuild only `ptt-app` with the bundled frontend (no dev server) and swap the binary (no model re-staging, no DMG):

- `pnpm -C apps/desktop build` once so `apps/desktop/dist` exists; without `tauri/custom-protocol` the app keeps `devUrl` and needs the dev server.
- `cargo build -p ptt-app --target aarch64-apple-darwin --features tauri/custom-protocol`, then replace `Contents/MacOS/ptt-app` inside that `.app`.
- Re-sign the replaced binary with `codesign -f -s "$PTT_SIGN_SHA1"`, then `open` the `.app` directly.
- For manual mic verification, check `mic capture stopped` / `mic capture started` and `diag_speak_capture` (`raw_peak`, `raw_rms`) in `app.log`.

## Tests and checks

```bash
# Full Rust suite (models and the synthetic audio in tests/fixtures must exist first)
cargo nextest run
# The same groups CI uses (filters, retries and parallelism live in the profiles in
# .config/nextest.toml; models and fixtures are covered in docs/build-and-package.md):
# ci runs the full suite in parallel, realtime runs timing- and rate-sensitive cases
# single-threaded with retries; together the two profiles are the full suite.
cargo nextest run --workspace --profile ci
cargo nextest run -p ptt-app -p ptt-platform-macos --profile realtime
# or
cargo test

# A single crate (faster)
cargo nextest run -p ptt-core

# Frontend
cd apps/desktop && node_modules/.bin/vitest run
# Type check and lint
pnpm -C apps/desktop check
```

Never run two `cargo nextest` / `cargo test` invocations in the same workspace: the second cargo rebuilds the test binary and the running process then fails when it spawns, with `double-spawn ... No such file or directory`, which looks like a failing test case. Run them serially, or give the second process its own `CARGO_TARGET_DIR`.

The full local suite has the same prerequisites as CI, which does them on the runner: `bash scripts/fetch-models.sh` for the required models, then `bash scripts/fetch-models.sh --only tts_fixed` for Kokoro, then `bash scripts/gen-fixtures.sh` uses Kokoro to generate `tests/fixtures/synthetic/` (needs `uv`). The purpose and origin of `tests/audio-golden/` and `tests/fixtures/` are described in [test audio](tests/audio-golden/README.md) and [test fixtures](tests/fixtures/README.md).

Missing prerequisites are not a uniform SKIP: `e2e_replay_*` fails outright and tells you to generate the fixtures first; self-test assembly cases missing a required model are reported as `models_broken`; model integration tests marked `#[ignore]` do not run by default, and with `--ignored` they print SKIP and return when the model is missing.

CI's `rust` job fetches models through `.github/actions/speech-assets`: required models are fetched and sha256-verified every run; `tests/fixtures/synthetic/` and the model directory are cached by the hashes in `spec/models-manifest.json` and `scripts/py/gen_fixtures.py` and generated on a miss (PRs restore the cache but never save it). The default tests do not depend on the Apple Translation helper (cases inject a fake shell helper); a missing helper only affects the runtime degradation (`E_TR_SYSMT_UNAVAILABLE`).

Run the one-shot gate before committing:

```bash
bash scripts/check.sh --full
```

`scripts/check.sh` runs the Rust group (fmt, clippy, IPC binding drift, licenses), the static group (platform isolation, config truth, model plan, rejection codes, command coverage, UI copy, script suite, discarded results, shell variable encoding, design tokens, docs manifest) and the frontend group (check/test/build) in parallel. By default it selects groups from the changed paths; the rules and PR skip conditions are in `spec/engineering.md` §7 and §9. `--all` forces all three groups; `--full` adds the contract checks on top of `--all` and requires frontend dependencies to be present, failing when they are missing (use `--require-frontend` if you only want that failure). Single checks can still be run alone with `bash scripts/check-contracts.sh`, `bash scripts/check-platform-isolation.sh`, `bash scripts/check-config-truth.sh`, `bash scripts/check-contract-drift.sh`.

The static group runs `scripts/check-scripts.py --selftest`, so the offline selftest of every gate script that has one runs locally and in CI (about 20 s for all of them). A selftest failure prints which self-test failed, its output, and the command that reruns that one alone; a gate whose selftest rots turns the static group red instead of waiting for someone to run it by hand.

### Multiple worktrees (parallel development)

Every worktree is a clean checkout, so the read-only parts of `.cache`, `apps/desktop/node_modules` and the synthetic audio are not in it; run `bash scripts/setup-worktree.sh` after creating one. The script links only read-only cache subdirectories, so each worktree keeps its own e2e outputs and generated targets. Setup, relinking after a worktree is deleted, disk cleanup and the local environment are covered in [docs/worktrees.md](docs/worktrees.md).

- Symlinks are local resources; remove them with `--unlink` when you are done and never commit them.
- Stage by path only (`git add <file>`); in a shared worktree never run `git stash`, `reset`, `checkout --` or `clean`, which would mix in parallel changes.
- Do not rerun `pnpm install` inside a worktree; each worktree has its own `target/`, the shared compile cache is sccache, and a shared `CARGO_TARGET_DIR` only makes builds wait on the lock.
- After deleting a worktree, check the shared `node_modules` in the main checkout for dangling links and relink them, or lint will not start; the commands are in docs/worktrees.md.

## Spec first

`spec/` is the single source of truth for behaviour. The following changes must update `spec/` first, then the code, in the same PR:

- Config keys, defaults and ranges: `spec/config.schema.json`.
- IPC commands, events and error codes: `spec/ipc.md`, `spec/ipc/*.md`, `spec/errors.md`.
- State machines: `spec/state-machine.md` and its parts.
- Database schema or migrations: `spec/db.sql`, `spec/migrations.md`.
- Audio pipeline: `spec/audio-pipeline.md` and its parts.
- Packaging and model delivery: `spec/packaging.md`, `spec/models-manifest.json`.

Implementation order: contract → traits and types (mock and unit tests first) → implementation → the thin command/event layer in `app` → regenerate `bindings.ts` → frontend (copy goes into `zh-CN.json`) → tests → update the affected specs and docs in the same commit.

After changing a contract, run `scripts/check-contracts.sh` and `scripts/check-contract-drift.sh`. Frontend IPC types are generated by tauri-specta; **do not hand-edit** `apps/desktop/src/lib/bindings.ts`, and run `scripts/gen-bindings.sh` after a contract change.

"First" is mechanical only where symbols exist: commands, events, error codes and config keys are cross-checked in both directions on the same PR tree by `check-contract-drift.sh`, which fails when either side is missing. State machines, behavioural semantics and dynamically built config keys have no symbol-level counterpart, so they rely on review and the "Contract Changes" section of the PR body; before writing "none", re-read the change list in this section.

## Platform isolation red lines

The rules and dependency direction are in [spec/engineering.md](spec/engineering.md) §1 and [docs/architecture.md](docs/architecture.md); violating them is a bug. `scripts/check-platform-isolation.sh` checks them automatically (already part of the static group in `scripts/check.sh`), and a new crate needs no script change.

## Other hard rules

Product constraints that cannot be violated are in [docs/constraints.md](docs/constraints.md); engineering rules are in [spec/engineering.md](spec/engineering.md) (§10 maps rules to checks), and privacy, logging and key boundaries are its §8 and §13. The root [AGENTS.md](AGENTS.md) is the entry summary for AI agents. When you find a defect, add the check layer that would have caught it first (unit test, gate script or self-check); only if you cannot, write it in [docs/pitfalls.md](docs/pitfalls.md). A fix with no landing spot counts as unfinished. Whatever can be checked mechanically is covered by `bash scripts/check.sh --full`.

## Code style

Rust and frontend rules (naming, modules, error handling, logging, tokens, `bindings.ts`, `platform_caps`, UI review direction) are in [spec/engineering.md](spec/engineering.md) §2, §3, §10 and the "hard rules" in [AGENTS.md](AGENTS.md). Common commands:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
pnpm -C apps/desktop check
pnpm -C apps/desktop test
```

## Build and packaging

Steps, dry runs and troubleshooting (models, DMGs, signing, release, local e2e) are in [docs/build-and-package.md](docs/build-and-package.md). Hard rules:

- A release (`scripts/release.sh`, tag push) requires e2e evidence from the same commit and fails without it; use `build-dmg.sh` when you only need a local installer.
- Signing uses a fixed certificate by default; `--adhoc` is for temporary verification only, and microphone and system audio permissions are lost after every rebuild.

## Commits and PRs

1. Fork the repository and branch from `main`.
2. One PR does one thing, and `main` stays buildable before the merge; use Conventional Commits for commit messages (for example `feat(asr): add streaming draft`), and write `BREAKING CHANGE:` when a contract breaks.
3. A PR that changes a contract must contain both `spec/` and the code, and must describe the contract change.
4. Run the commands in "Tests and checks" before committing and attach the evidence to the PR (the commands and a summary of the results).
5. When a PR conflicts with `main`, the `pull_request` checks do not start (there is no usable merge commit) and it looks as if CI never ran; resolve the conflict or update the branch, push, then wait for the checks.
6. Fill in the body per the PR template; `PR self-check` mechanically validates the sections, the issue, the screenshots and gate loosening, and the common mistakes are in the table below.
7. If you used AI tools, state in the PR description which tools, which parts the AI contributed, and how you verified the result.
8. Maintainers may squash-merge; delete the topic branch afterwards.
9. Commit as the account whose patches you send: `PR self-check` runs `scripts/check-commit-identity.py` over the PR's commits and fails on any author or committer other than `Lux2026 <294643103qq@gmail.com>` or `Lux2026 <lux2026@users.noreply.github.com>`. `GitHub <noreply@github.com>` is allowed as the committer only, which is what an edit made through the web UI or the API records; the author still has to be one of the two. GitHub credits a commit to its author email, so a stray `user.email` from a global git config adds a second account to the Contributors list; check `git config user.name` and `git config user.email` with the script's allow list before you commit.
10. `.github/CODEOWNERS` declares maintainer ownership: external PRs automatically request a maintainer review. It does not change the merge conditions, which the ruleset still decides.

### Language of PRs, issues, commits and reviews

PR titles and bodies, PR comments and review replies, commit messages (`git commit` and the squash commit on `main`) and GitHub issue titles and bodies must all be in **English** — do not mix Chinese into them. The PR and issue templates are English too. Because a squash merge takes the commit message from the PR title and body, quoted command output, tables and `Test changes:` notes in the body count as well; rewrite or excerpt them in English instead of pasting Chinese. Code, commands, identifiers, error strings and UI copy may be quoted verbatim, and the prose around a quote stays English. README, `docs/` and `spec/` follow their own language conventions (#73 is deferred).

### Common PR body mistakes

| Mistake | What to do instead |
|---|---|
| A section left with only the template hint | The hint is an HTML comment and does not count; write real content in every section |
| "No issue" without a reason | `No issue: <reason>` |
| Screenshots from a local path or an external host | Drop the image into the PR and paste `https://github.com/user-attachments/assets/…` as `![page name](…)`; without a browser session, `gh release upload <tag> <image>` and the repo's own `…/releases/download/<tag>/<image>` works too (same repo only, image extensions only). While the PR is open, never delete or overwrite that asset or tag — deleting it breaks the evidence link, and the check script cannot tell |
| `.svelte` / `.css` under `apps/desktop/src` or `apps/desktop/src/windows/*/index.html` changed without screenshots | One entry per page under `## UI`, titled with the page name |
| `spec/` changed but `Contract Changes` does not name it | List the affected `spec/` paths under `Contract Changes` |
| Docs changed (`spec/`, `docs/`, `README.md`, `CONTRIBUTING.md`) but `Docs touched:` is incomplete | Complete the list; a missing entry is only a warning against the merge-base three-dot diff, it does not block |
| `#[allow(clippy::…)]`, a bare `#[ignore]`, `.only`, a narrowed test selection or a deleted test to get past CI | Write the test first; if loosening is really needed, add `Test changes: <what is loosened, why, which test covers it>` |

### What runs before merge

The required checks are defined by the repository ruleset (not in git); there are currently four, since the `Rust` jobs were merged. The former `Rust real-time bounds, run alone (macOS)` check was removed with that merge: the old required check no longer appears in the merged CI, so keeping it would leave every PR stuck on `Expected` forever; passing by being skipped does not work either, because skipped is not verified.

| Required check | What it blocks | Local reproduction |
|---|---|---|
| `CI OK` | The summary of `changes` / `static` / `contracts` / `frontend` / `ui-smoke` / `e2e-l1` / `rust` / `e2e-gate`, which accepts only success or skipped (groups in [spec/engineering.md](spec/engineering.md) §9). `ui-smoke` runs the `@smoke` Playwright cases against a mocked Tauri IPC, so it proves rendering only — it is not e2e evidence and does not satisfy the release gate | `bash scripts/check.sh --full` |
| `docs-manifest` | New or moved documents are registered, relative links and image targets inside docs exist, and the budget and process-artifact gates hold | `python3 scripts/check-docs-manifest.py`; PRs that change the docs manifest or the gate scripts need `docs-approved` |
| `PR self-check` | Required body sections, `Fixes #N` / `Refs #N` or `No issue: <reason>`, UI screenshots, spec paths, and whether gate loosening is explained by `Test changes:` | `gh pr view --json body --jq .body > /tmp/pr.md`, then `python3 scripts/pr-body-check.py --body-file /tmp/pr.md --base origin/main --head HEAD` |
| `Conventional PR title` | The title is `type(scope?): summary`; the type list is in [`.github/workflows/pr-title.yml`](.github/workflows/pr-title.yml) | Compare against the `types` in that workflow by hand |

The gate accepts both `Fixes #N` and `Refs #N`, but this team always writes `Refs #N`: the issue is the only tracker, and the project manager closes it after checking the acceptance criteria.

Two by-hand helpers back that flow and never replace it. `bash scripts/accept-diff.sh <base> <head>` prints one √/× per item for a commit range — both SHAs, the head tree, the diff and its changed files, an optional allow list, commit identity, worktree state, and whether the head is still on a remote branch. `bash scripts/evidence-index.sh <dir>` writes `索引.md` for a flat evidence folder and flags an image whose provenance is missing or wrong. Run either with `--help` for the exact options and the rules it applies.

### Merging

Once the required checks are green, merge with squash (the ruleset allows squash only): there is no merge queue and no extra group run, so the PR's own run is the only gate, and the branch does not have to be updated to `main` because the ruleset does not require it to be current. A later merge does not rerun the earlier PR's checks, but the push to `main` after every merge ignores `SKIP_*` labels and runs every group selected by `.github/ci-paths.yml` (skipping `rust` and `frontend` on docs-only merges while still running `static`, `contracts`, and `e2e-l1`), so any PR group skipped by a label is still covered post-merge.

The `rust` job runs the `ci` and `realtime` profiles back to back on one runner, about 24 minutes per PR. If a run is cancelled for capacity (`runner_name` empty, `cancelled`) you may rerun it once; if the same root cause turns red twice in a row, stop, open an issue with the details, and do not keep retrying.

Before you open a PR, save the body you intend to use as a file and self-check it with the same command. `PR self-check` is triggered by `pull_request` but takes the checker from the **base commit**, so changing the check logic in a PR does not change its own verdict; changing `pr-check.yml` or `pr-body-check.py` requires a maintainer to add `docs-approved`. `bash scripts/check.sh --full` does not cover the PR body, so the body, screenshots and gate loosening can only be self-checked with the table above.

A PR that only changes README, CONTRIBUTING or explanatory docs and does not touch `docs/manifest.json` skips the independent review: once `docs-manifest`, `PR self-check` and CodeRabbit are green, one person who is not the author checks the meaning and the author may squash-merge. The checker must not be the author and must not run on the same pipeline as the author (checking your own work is self-review); the verdict is a PR comment, one sentence on whether the meaning changed, with no review labels. The author writes one line in the PR body, `Docs-only: does this change gate/cleanup wording = yes/no`; a "yes" goes back to the full review — the decision lives in the body, not in the checker's memory. The full review still applies to `spec/`, `docs/constraints.md`, `PRODUCT.md`, `SECURITY.md`, license texts, new or moved documents, and anything that changes gate semantics (`GATE_PATTERNS`, CI jobs, merge rules). If you cannot tell whether a document is explanatory, take the full review.

### CI switches

A PR runs every group `.github/ci-paths.yml` selects, and it must be all green before it goes to review or gets auto-merge. Running the groups your machine can run locally is still the floor before you push; the remote run does not replace it, and a group your machine cannot run is covered by whoever runs it on another machine, named in the body. One round takes about 21 minutes, so plan the queue around how many lines a person is running and how long the review queue is, not around runner capacity.

The `SKIP_*` labels are reserved for one extreme case: a group that cannot run on your machine. When you use one, state in the body why it cannot run and who ran it elsewhere. A normal PR never carries them.

| Label | Effect |
|---|---|
| `SKIP_CI_MAC_TEST` | This PR does not run the macOS Rust job |
| `SKIP_CI_FRONTEND_TEST` | No frontend or UI smoke run |
| `SKIP_CI_E2E_TEST` | No E2E layer |

All three labels already exist in the repository, and their descriptions are the effects above; they take effect on the next push, reopen, `ready_for_review`, or manual rerun.

Label events (`labeled` / `unlabeled`) do not trigger `ci.yml`, so adding or removing review or approval labels such as `docs-approved` will not cancel an in-flight CI run. `SKIP_*` labels take effect on the next push, reopen, `ready_for_review`, or manual rerun.

There is exactly one place that decides: `scripts/ci_policy.py`, which the `changes` job calls while every other job only reads its output. Labels apply to pull request events only: a push to `main` ignores `SKIP_*` labels and follows `.github/ci-paths.yml` (skipping `rust` and `frontend` on docs-only merges), while tag pushes and `workflow_dispatch` always run everything.

Labels only work for people on the allowlist (`ALLOWED_ACTORS`, currently the maintainer account); a label from anyone else is ignored and the default applies — an untrusted label can only make CI stricter. This repository's bots share the maintainer account, so this layer stops outside collaborators, not a permission boundary. Each run records the labels actually in effect, who added them and which groups were skipped in the `CI OK` job's step summary.

Automated review: CodeRabbit reviews a PR once when it is opened and leaves code-level comments. Its opinion is not a required check, but unresolved threads block the merge (the ruleset requires all threads resolved), so blocking comments must be handled and non-blocking ones get one summary reply from the author and are then resolved in one go. Later pushes are not re-reviewed automatically; to get another round, comment `@coderabbitai review` on the PR.

Submitting a contribution means you agree to license it under [PolyForm Noncommercial 1.0.0](LICENSE) (inbound = outbound) and that the copyright holder may grant commercial licenses separately. Participating means you agree to follow [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

Before adding a dependency, explain its purpose, license and maintenance status, and confirm the license is allowed by `deny.toml`.

## Document admission and budget

`docs/manifest.json` is the only registry for product documentation; a document that is not listed cannot enter the repository.

New documents take two steps: first add the entry under `pending` in a PR, get the maintainer's `docs-approved` label and merge; then add the file and move the entry into `documents`. The budget (document and spec counts and lines, per-document `max_lines`) is defined in `policy` in `docs/manifest.json` and enforced by `python3 scripts/check-docs-manifest.py`.

Documentation keeps only the current state: no changelogs, revision histories or work logs. Task cards, research, temporary designs, meeting notes and process directories such as `docs/agents/`, `docs/product/` and `.personal/` must not enter the repository. Delete outdated content or fold it into an existing document instead of appending a historical section.

Write short documents, not everything you know:

- If one sentence says it, do not write two; state each fact in one place and link to it elsewhere.
- Lead with the command, the criterion and the exception; keep the reason to one sentence; cut filler such as "note that" or "simply put".
- Prefer lists or tables over long paragraphs; keep a paragraph under 5 lines and a line under about 300 characters, and split anything longer.
- Trimming removes words, never facts, commands, exceptions or verbatim errors; do not rewrite an example just to make it shorter.
- When the budget is close to its limit, delete duplicated content first rather than asking for more budget.

Run `python3 scripts/check-docs-manifest.py` before committing; it also verifies that relative links and image targets in the docs really exist (examples inside inline code and fenced blocks do not count as links). A PR that changes the docs manifest, gate scripts or CI (including `.github/workflows/release.yml`) must carry `docs-approved`; the exact files are in `SENSITIVE_PATHS`. A maintainer has to create the `docs-approved` label in GitHub by hand and configure branch protection.

Personal, machine-local rules may only be defined in `AGENTS.local.md` or `CLAUDE.local.md` at the repository root (either or both; both are git-ignored and never committed), and those point at `.personal/` at the root: personal rules, `.personal/scratch/` and locally installed `.personal/harness/` all live there, and the whole directory is ignored and never committed. Do not use other local rule files; they only affect your machine, so anything the team must follow belongs in the official documents.

## Docs

- Product constraints [docs/constraints.md](docs/constraints.md), architecture [docs/architecture.md](docs/architecture.md), known pitfalls [docs/pitfalls.md](docs/pitfalls.md)
- Visual truth [docs/design/DESIGN.md](docs/design/DESIGN.md) and [docs/design/令牌.md](docs/design/令牌.md); contracts [spec/](spec/)

Do not open a public issue for a security problem; report it privately per [SECURITY.md](SECURITY.md).
