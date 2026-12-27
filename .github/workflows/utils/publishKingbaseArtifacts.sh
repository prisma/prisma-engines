#!/usr/bin/env bash
set -euo pipefail

artifacts=$(realpath "${1:?Artifacts directory is required}")
mirror=$(realpath "${2:?Mirror repository is required}")
revision=${3:?Engine revision is required}

if [[ ! "$revision" =~ ^[0-9a-f]{40}$ ]]; then
  echo 'Expected a full engine commit hash.' >&2
  exit 1
fi
if [[ "$(git -C "$mirror" rev-parse --show-toplevel)" != "$mirror" ]]; then
  echo 'Mirror directory must be the root of its own Git repository.' >&2
  exit 1
fi
if [[ -n "$(git -C "$mirror" status --porcelain)" ]]; then
  echo 'Mirror checkout must be clean before publishing.' >&2
  exit 1
fi

for platform in debian-openssl-3.0.x windows; do
  binary=schema-engine
  if [[ "$platform" == windows ]]; then
    binary=schema-engine.exe
  fi
  source_dir="$artifacts/$platform"
  destination="$mirror/all_commits/$revision/$platform"
  (
    cd "$source_dir"
    # PowerShell writes CRLF checksum files; GNU sha256sum keeps CR in filenames.
    tr -d '\r' < "$binary.gz.sha256" | sha256sum -c -
    expected_hash=$(awk 'NR == 1 { print $1 }' "$binary.sha256")
    if [[ ! "$expected_hash" =~ ^[0-9a-f]{64}$ ]]; then
      echo "Invalid uncompressed checksum for $platform." >&2
      exit 1
    fi
    decoded_hash=$(gzip -dc "$binary.gz" | sha256sum)
    if [[ "${decoded_hash%% *}" != "$expected_hash" ]]; then
      echo "Uncompressed checksum mismatch for $platform." >&2
      exit 1
    fi
  )
  # Published revisions must remain immutable for existing npm installations.
  for file in "$binary.gz" "$binary.gz.sha256" "$binary.sha256"; do
    if [[ -e "$destination/$file" ]] && ! cmp -s "$source_dir/$file" "$destination/$file"; then
      echo "Refusing to replace published artifact: $revision/$platform/$file" >&2
      exit 1
    fi
  done
done

for platform in debian-openssl-3.0.x windows; do
  binary=schema-engine
  if [[ "$platform" == windows ]]; then
    binary=schema-engine.exe
  fi
  destination="$mirror/all_commits/$revision/$platform"
  mkdir -p "$destination"
  for file in "$binary.gz" "$binary.gz.sha256" "$binary.sha256"; do
    cp "$artifacts/$platform/$file" "$destination/$file"
  done
done

git -C "$mirror" add -- "all_commits/$revision"
if git -C "$mirror" diff --cached --quiet; then
  echo "Artifacts for $revision are already published."
  exit 0
fi
git -C "$mirror" -c user.name='github-actions[bot]' \
  -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
  commit -m "Publish Kingbase Schema Engines for $revision"
git -C "$mirror" push origin HEAD:main
