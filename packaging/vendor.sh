#!/usr/bin/env bash
# Copies every crate Michi needs into vendor/ (gitignored, about 1.3 GB), so
# the Flatpak can build without network. Run it again after Cargo.lock
# changes.
set -euo pipefail
cd "$(dirname "$0")/.."
rm -rf vendor
dev/michi-dev cargo vendor --locked vendor >/dev/null
