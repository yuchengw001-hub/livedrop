#!/usr/bin/env bash
# Run on the actual Mac: bash scripts/verify-macos.sh [--native]
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Darwin ]]; then
  echo 'This verifier requires a real macOS host and Apple frameworks.' >&2
  exit 1
fi
if [[ $# -gt 1 || ( $# -eq 1 && "$1" != --native ) ]]; then
  echo 'Usage: bash scripts/verify-macos.sh [--native]' >&2
  exit 1
fi
mkdir -p artifacts
evidence="artifacts/macos-verification-$(date +%Y%m%d-%H%M%S).txt"
exec > >(tee "$evidence") 2>&1
echo 'LiveDrop shared-core and stage-0 evidence only; not a completed Mac client. Logs include build paths; do not publish raw logs.'
sw_vers
uname -m
rustc --version
cargo --version
xcode-select -p
run_check() {
  printf '\n>'
  printf ' %q' "$@"
  printf '\n'
  "$@"
}
run_check cargo fmt --all -- --check
run_check cargo clippy --workspace --exclude livedrop-windows --all-targets --locked -- -D warnings
run_check cargo test --workspace --exclude livedrop-windows --locked
run_check cargo build --workspace --exclude livedrop-windows --release --locked
run_check ./target/release/livedrop-probe inspect
run_check ./target/release/livedrop-probe tls-self-test
if [[ "${1:-}" == --native ]]; then
  echo 'Native tests may prompt for TCC access. The user must grant permissions in System Settings.'
  echo 'Keyboard test uses F20; disable any custom F20 binding. Physical input always passes through.'
  run_check ./target/release/livedrop-probe request-permissions
  open 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility' || true
  open 'x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent' || true
  printf 'After granting Accessibility and Input Monitoring, press Enter; otherwise Ctrl+C to stop: '
  read -r _reply
  run_check ./target/release/livedrop-probe inspect
  run_check ./target/release/livedrop-probe capture
  run_check ./target/release/livedrop-probe inject-test
  run_check ./target/release/livedrop-probe keyboard-test
fi
echo 'PASS: selected checks completed. Real cross-device, human hotkey, signing and notarization remain separate.'
echo "Evidence: $evidence"
