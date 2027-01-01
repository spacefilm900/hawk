#!/usr/bin/env bash
# Package one release archive the same way .github/workflows/release.yml does.
#
# usage: tools/package.sh BINARY NAME [DIST_DIR]
# Writes DIST_DIR/NAME.tar.gz (default DIST_DIR: dist) containing:
#   NAME/hawkr
#   NAME/hawkr.1
#   NAME/README.md
#   NAME/LICENSE
#   NAME/MINRX-LICENSE
#   NAME/CHANGELOG.md
#   NAME/examples/   (programs, sample input, saved output and README)
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 ]]; then
  echo "usage: tools/package.sh BINARY NAME [DIST_DIR]" >&2
  exit 2
fi

binary=$1
name=$2
dist=${3:-dist}

if [[ -z "$name" ]]; then
  echo "tools/package.sh: NAME must not be empty" >&2
  exit 2
fi

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

rm -rf "${dist}/${name}"
mkdir -p "${dist}/${name}"
cp "$binary" "${dist}/${name}/hawkr"
cp man/hawkr.1 README.md LICENSE MINRX-LICENSE CHANGELOG.md "${dist}/${name}/"
cp -R examples "${dist}/${name}/examples"
tar -C "$dist" -czf "${dist}/${name}.tar.gz" "$name"
