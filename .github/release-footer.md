
## Install

1. Download `TongChuanXiang-<version>-recommended-universal.dmg` (Apple silicon and Intel). The recommended package bundles the speech models; the `-minimal-` package omits them and downloads at first run, for development and troubleshooting.
2. Open the DMG and drag TongChuanXiang to Applications.
3. These builds are **ad-hoc signed and not notarized** (no Apple Developer ID), so macOS blocks the first launch. To allow it, without a terminal:
   1. Double-click TongChuanXiang. When macOS says it cannot be opened, click **Done** (not *Move to Trash*).
   2. Open **System Settings → Privacy & Security**, scroll to the bottom, and click **Open Anyway** next to TongChuanXiang.
   3. Confirm with Touch ID or your password, then double-click the app again.

   The **Open Anyway** button only appears for a short time after an attempt; if it is missing, repeat step 1. Upgrading by downloading a new DMG re-applies the quarantine flag, so the app has to be allowed again.
4. If the button never appears, or macOS reports the app is damaged, confirm the download came from these Releases and see item 10 in `docs/pitfalls.md` for the terminal fallback.
5. Virtual microphone output needs BlackHole 2ch; see the README.

Requires macOS 15.0 or later. Licensed under PolyForm Noncommercial 1.0.0 (non-commercial use only).

## Verify your download

```bash
shasum -a 256 -c SHA256SUMS
gh attestation verify TongChuanXiang-<version>-recommended-universal.dmg --repo LUX-2026/ptt-interpreter
```

`sbom.spdx.json` lists the dependencies of this release.
