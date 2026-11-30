# capsulad developer tasks. Run inside the Nix dev shell (direnv or `nix develop`).
set shell := ["bash", "-euo", "pipefail", "-c"]

target := "aarch64-unknown-linux-gnu.2.33"
release_dir := "target/aarch64-unknown-linux-gnu/release"
version := `grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/'`

default:
    @just --list

# Format the tree.
fmt:
    cargo fmt --all

# Check formatting without writing.
fmt-check:
    cargo fmt --all --check

# Static analysis with warnings denied.
clippy:
    cargo clippy --all-targets -- -D warnings

# Host build.
build:
    cargo build

# All tests. The wake-word test skips when its fixture is absent.
test:
    cargo test --all-targets

# Library unit tests only.
test-lib:
    cargo test --lib

# One integration suite: animations, audio_decode, bluez_dbus, cli_config, gestures.
test-suite name:
    cargo test --test {{name}}

# Formatting, clippy, and the full test suite.
check: fmt-check clippy test

# Copy the converted kws.onnx + kws_state.npz from the speaker into the
# gitignored fixture dir. Generation stays in prepare-marusia-wakeword.sh.
model-pull serial="":
    @./deploy/pull-wakeword.sh "{{serial}}"

# Fail unless the converted model is present, then load and run one chunk.
model-test:
    @test -s tests/fixtures/device-data/wakeword/kws.onnx || { echo "missing kws.onnx; run 'just model-pull'" >&2; exit 1; }
    @test -s tests/fixtures/device-data/wakeword/kws_state.npz || { echo "missing kws_state.npz; run 'just model-pull'" >&2; exit 1; }
    cargo test --lib marusia_wakeword_model_loads_and_runs -- --nocapture

# Pull the stock animation/sound fixtures used by integration tests.
fixtures serial="":
    @./deploy/pull-fixtures.sh "{{serial}}"

# List connected adb devices.
devices:
    adb devices -l

# Cross-compiled release binary (shipped profile).
release:
    cargo-zigbuild build --release --target {{target}}

# Fast iteration build: no LTO, parallel codegen.
release-fast:
    cargo-zigbuild build --profile release-fast --target {{target}}

# Source archive: dist/capsulad-<version>.tar.gz.
package-src:
    ./deploy/package.sh src

# Release archive: dist/capsulad-<version>-aarch64-release.tar.gz.
package: release
    ./deploy/package.sh release {{release_dir}}

# Push the release directory to the connected speaker.
push dir="target/aarch64-unknown-linux-gnu/release":
    ./deploy/push-adb.sh {{dir}}

# Build, package, and push the release archive.
deploy: package
    ./deploy/push-adb.sh dist/capsulad-{{version}}-aarch64-release.tar.gz

# Remove all Cargo build artifacts.
clean:
    cargo clean

# Remove only the aarch64 cross-target artifacts.
clean-target:
    cargo clean --target aarch64-unknown-linux-gnu

# Remove generated release archives.
clean-dist:
    rm -f dist/*.tar.gz dist/*.zip

# Remove local device fixtures, including the pulled wake-word model.
clean-fixtures:
    rm -rf tests/fixtures/device-data
