#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CACHE_ROOT="$REPO_ROOT/target/tools"
CACHED_TOOL="$CACHE_ROOT/binaryen-version_124/bin/wasm-opt"

supports_required_passes() {
    local help
    help="$("$1" --help 2>/dev/null)" || return 1
    [[ "$help" == *"--gsi "* && "$help" == *"--gufa-optimizing "* ]]
}

if [[ -n "${WASM_OPT:-}" ]]; then
    if ! supports_required_passes "$WASM_OPT"; then
        echo "WASM_OPT=$WASM_OPT does not support --gsi and --gufa-optimizing. Use Binaryen 124 or newer." >&2
        exit 1
    fi
    printf '%s\n' "$WASM_OPT"
    exit
fi

if command -v wasm-opt >/dev/null && supports_required_passes "$(command -v wasm-opt)"; then
    command -v wasm-opt
    exit
fi

if [[ -x "$CACHED_TOOL" ]] && supports_required_passes "$CACHED_TOOL"; then
    printf '%s\n' "$CACHED_TOOL"
    exit
fi

if [[ "$(uname -s):$(uname -m)" != "Linux:x86_64" ]]; then
    echo "Install Binaryen 124 or newer and set WASM_OPT to its wasm-opt executable." >&2
    exit 1
fi

# Match the tool used by the release workflow. Keep the system installation intact.
mkdir -p "$CACHE_ROOT"
DOWNLOAD_DIR="$(mktemp -d "$CACHE_ROOT/.binaryen-XXXXXXXX")"
trap 'rm -rf "$DOWNLOAD_DIR"' EXIT
echo "Installing Binaryen 124 in $CACHE_ROOT for release Wasm optimization..." >&2
curl -fL --retry 2 --connect-timeout 15     https://github.com/WebAssembly/binaryen/releases/download/version_124/binaryen-version_124-x86_64-linux.tar.gz     -o "$DOWNLOAD_DIR/binaryen.tar.gz" >&2
tar -xzf "$DOWNLOAD_DIR/binaryen.tar.gz" -C "$DOWNLOAD_DIR"
supports_required_passes "$DOWNLOAD_DIR/binaryen-version_124/bin/wasm-opt"
mv "$DOWNLOAD_DIR/binaryen-version_124" "$CACHE_ROOT/"
printf '%s\n' "$CACHED_TOOL"
