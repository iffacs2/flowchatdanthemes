# Flowchat and Themes

This repository contains the newly adapted Spatial theme and the raw Rust/Slint
source for the Mr. Flow desktop chat. It intentionally excludes legacy themes,
compiled binaries, and build output.

## Source layout

- `engine/flowork-slint-preview/` - desktop shell, Spatial theme, and Mr. Flow chat source
- `icons/screenshot-camera.png` - shared screenshot action icon used by the build

## Build

From the repository root, with a Rust toolchain compatible with `Cargo.lock`:

```sh
cargo check --manifest-path engine/flowork-slint-preview/Cargo.toml
cargo run --manifest-path engine/flowork-slint-preview/Cargo.toml
```

The full test suite is intended to run from the complete Flowork OS source tree;
one legacy workflow-mapping test expects the separate `bin/flowork-render-4k-studio`
tool, which is not included in this theme/chat-only repository.
