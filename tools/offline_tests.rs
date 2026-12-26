//! Run from the repository root without Cargo, registry access or a sound card.
//! rustc --edition=2021 --test -O tools/offline_tests.rs -o /tmp/sonata-tests
#![allow(dead_code)]
#[path = "../crates/audio/src/output.rs"]
mod output;
#[path = "../crates/audio/src/ring.rs"]
mod ring;
#[path = "../crates/tui/src/viewport.rs"]
mod viewport;
