## Intent

<!-- What problem does this PR solve? One sentence. -->

## Linked Issue

<!-- Write Refs #123; with no issue, write "No issue: <reason>". Use Refs, not Fixes: the issue is closed by the project manager after acceptance review. -->

## Changes

<!-- Main changes, grouped by module. -->

## Evidence

<!-- Commands and a summary of results, e.g. bash scripts/check.sh --full, cargo nextest run, pnpm -C apps/desktop test.
     UI or behavior changes also need a real-launch walkthrough: entry → action → result → failure → exit; screenshots are not a walkthrough.
     Mark anything you could not verify "Unverified: <what and why>". -->

## Contract Changes

<!-- Write "None", or list the affected spec/ paths; a spec/ change must be named here.
     Cite C#/R# when a product constraint or decision applies. -->

## Security and Privacy

<!-- One line: keys or credentials, log and diagnostic content, audio or text leaving the machine. -->

## UI (only when the interface changed)

<!-- Required when you change .svelte / .css under apps/desktop/src or apps/desktop/src/windows/*/index.html:
     one GitHub attachment screenshot per changed page, written as ![page name](https://github.com/user-attachments/assets/...),
     plus the page list. Check every page against spec/engineering.md §10 and leave the spec line number and screenshot/test evidence. -->

## Platform Isolation

- [ ] Business crates introduce no platform API, `cfg(target_os)`, or platform dependency
- [ ] The frontend makes no platform decision; it only reads `platform_caps`

## AI Assistance

<!-- Which AI tools you used, which parts are AI-generated, and how you verified them. Write "None" if not applicable. -->

## Checklist

- [ ] One concern per pull request
- [ ] Read `CONTRIBUTING.md`
- [ ] Checked the body against "Common PR body mistakes"
- [ ] Ran `bash scripts/check.sh --full`
- [ ] Walked through UI or behavior changes in a real launch (entry → action → result → failure → exit)
- [ ] Updated the docs with the behavior change
- [ ] Registered new or moved docs in `docs/manifest.json` and got `docs-approved` (write "N/A" if not applicable)

<!-- Changed a gate file (GATE_PATTERNS in scripts/pr-body-check.py) or deleted/renamed tests?
     Remove the comment below and explain. -->
<!-- Test changes: <what was relaxed, why, and which test covers it> -->
