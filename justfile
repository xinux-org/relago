# Development config and data, inside the repository (both git-ignored).
LOCAL_DATA_DIR := source_dir() + "/tmp"
LOCAL_CONFIG := source_dir() + "/config.toml"
# The daemon and the agent as yourself: session bus, local config (docs/poc.md).
DEV_ENV := "RELAGO_DBUS=session RELAGO_CONFIG=" + LOCAL_CONFIG

set dotenv-filename := ".env"
set dotenv-load
set export

[doc('Run one of the binaries: relago or relago-fixture-scrub')]
run bin *args:
    cargo run --bin {{ bin }} -- {{ args }}

[doc('Lint every crate as CI does')]
lint:
    cargo clippy --workspace --all-targets --all-features -- --deny warnings

[doc('Format your codebase with rust formatter')]
format:
    cargo fmt

[confirm("Delete the build output and the development config, store and keys?")]
[doc('Delete the build output and what daemon-dev created')]
clean:
    rm -rf target result .nix-shell {{ LOCAL_DATA_DIR }} {{ LOCAL_CONFIG }}

[doc('Record journal fixtures in a VM and scrub them into crates/collect/tests/fixtures')]
record-fixtures:
    #!/usr/bin/env bash
    set -euo pipefail
    out=$(nix build --no-link --print-out-paths .#record-fixtures)
    # Scrub outside the repository, all files in one run (one shared mapping),
    # and copy only if nothing was left.
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cp -r --no-preserve=mode "$out"/fixtures/. "$tmp"/
    find "$tmp" -name input.export -print0 | xargs -0 cargo run --quiet -p relago-fixture-scrub -- --in-place
    cp -r "$tmp"/. crates/collect/tests/fixtures/

[doc('Run the daemon as yourself: session bus, config and store in the repository')]
daemon-dev: dev-config
    {{ DEV_ENV }} cargo run -- daemon

[doc('Run the agent for daemon-dev, in another terminal')]
gui-dev: dev-config
    {{ DEV_ENV }} cargo run -- gui

[private]
dev-config:
    mkdir -p {{ LOCAL_DATA_DIR }}
    {{ DEV_ENV }} cargo run -q -- configure --data-dir {{ LOCAL_DATA_DIR }}/data --tmp-dir {{ LOCAL_DATA_DIR }}/tmp --keys {{ LOCAL_DATA_DIR }}/keys
