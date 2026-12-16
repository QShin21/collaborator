#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

target=x86_64-pc-windows-gnullvm
package=collaborator-windows-x64.zip
mkdir -p dist
rm -f -- "dist/$package" "dist/$package.sha256" dist/install.ps1
cargo build --offline --release --target "$target" -p collab-cli

release="${CARGO_TARGET_DIR:-target}/$target/release"
zip -MM -j -X "dist/$package" "$release/collaborator.exe" "$release/collaboratorw.exe"
(cd dist && sha256sum "$package" > "$package.sha256")
cp packaging/install.ps1 dist/
