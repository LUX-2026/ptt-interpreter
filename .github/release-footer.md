
## Install

1. Download `TongChuanXiang-<version>-full-universal.dmg` (Apple silicon and Intel). The full package bundles the required speech models; v1 ships this package. The `…-lite-…` package omits models and is for development/troubleshooting only.
2. Open the DMG and drag TongChuanXiang to Applications.
3. These builds are **ad-hoc signed and not notarized** (no Apple Developer ID). On first launch macOS Gatekeeper will block the app: right-click the app, choose Open, then confirm; or run `xattr -dr com.apple.quarantine /Applications/TongChuanXiang.app`.
4. Virtual microphone output needs BlackHole 2ch; see the README.

Requires macOS 15.0 or later. Licensed under PolyForm Noncommercial 1.0.0 (non-commercial use only).

## Verify your download

```bash
shasum -a 256 -c SHA256SUMS
gh attestation verify TongChuanXiang-<version>-full-universal.dmg --repo LUX-2026/ptt-interpreter
```

`sbom.spdx.json` lists the dependencies of this release.
