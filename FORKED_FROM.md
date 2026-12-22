# Fork provenance (for upstream sync / 迭代跟踪)

- **Upstream repo**: https://github.com/warpdotdev/warp
- **Forked commit**: `576c20cb0d74a150f3601908c2fd5802d71bd861` (`576c20c`)
- **Commit subject**: `Keep terminal pane open on shell exit in autonomous modes (#17256)`
- **Branch**: `master`

## License (MUST be retained — do not remove)

- UI framework (`crates/warpui_core`, `crates/warpui`): MIT → `LICENSE-MIT`
- Application & remaining crates: AGPL-3.0-only → `LICENSE-AGPL`
- Attribution: Original Warp client © Denver Technologies, Inc.

## Warko 0.1.0

Warko runs the agent loop directly on your machine via `crates/byop` (Bring Your Own Provider) with no account requirement, no onboarding gate, and telemetry/crash-reporting/cloud-storage off by default. Warko uses its own product name (`Warko`), app identifier (`dev.warko.Warko`), URL scheme (`warko://`), config directory (`~/.warko`), artwork, and release repository (`https://github.com/MistBreak/warko`). Keep internal Rust crate names (`warpui`, `warp_core`, `warp_terminal`, etc.) intact so upstream merges stay clean.
