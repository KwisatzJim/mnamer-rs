# mnamer-rs contributor guidance

Use the Rust version declared in `Cargo.toml`. Run `cargo test --locked` and keep CLI fixtures independent of provider credentials and live media. Use local mock providers or synthetic saved corrections for rename tests. Check exact names by enumerating the directory when testing case-only renames.

Treat the video and its selected subtitle sidecars as one group. Preserve no-clobber behavior, rollback, and JSON Lines receipts. Keep existing configuration, operational receipts and production renamer installations out of routine development validation.
