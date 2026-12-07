#!/usr/bin/env bash
# Builds a release on this machine and leaves it as a draft on GitHub, ready
# for the Sign workflow (.github/workflows/sign.yml) to publish on Orchard.
#
#   packaging/release.sh v0.1.0
#
# WebKit takes hours to compile and GitHub's runners stop a job after six, so
# the Flatpak is built here, where flatpak-builder keeps WebKit's finished
# module. The publisher key never comes here: this script pushes the image
# and describes it, and the Sign workflow signs with the ORCHARD_NSEC secret.
#
# Before running it:
#   - write the release's section in CHANGELOG.md, and its <release> entry in
#     the metainfo, with the same version and date, and commit them
#   - tag that commit (git tag -a v0.1.0 -m "Michi 0.1.0") and push main and
#     the tag
#   - let gh push to ghcr.io, once: gh auth refresh -s write:packages
#   - the first time, push once to create the ghcr package, make it public in
#     its settings, and run this again: after pushing, the publisher reads
#     the image back anonymously, as Orchard will, which fails while it's
#     private
#
# Then it:
#   1. builds the Flatpak from the tagged commit
#   2. gathers the app tree Orchard publishes (files/, export/, metadata)
#   3. pushes the image to ghcr.io and writes its .asset.json
#   4. makes a .flatpak bundle
#   5. creates a draft release with the notes, the bundle and the .asset.json
set -euo pipefail

tag="${1:?usage: packaging/release.sh vX.Y.Z}"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "release: $tag isn't shaped like v1.2.3" >&2; exit 1; }
version="${tag#v}"
app=io.github.Letdown2491.michi
registry=ghcr.io/letdown2491/michi
# Orchard v0.5.5. Sign.yml builds the same commit; change both together.
orchard_rev=40358859d3847e4a5759a7c0848d19a727e2d37d

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"
out="$repo/target/orchard"

fail() { echo "release: $*" >&2; exit 1; }

# What gets published must be exactly the tagged commit: flatpak-builder
# copies the working tree, not the commit.
[[ -z "$(git status --porcelain)" ]] || fail "the working tree has changes; commit or stash them first"
[[ "$(git rev-parse HEAD)" == "$(git rev-parse "$tag^{commit}" 2>/dev/null)" ]] || fail "HEAD isn't $tag"
git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null || fail "$tag isn't pushed"
grep -q "^## $tag (" CHANGELOG.md || fail "CHANGELOG.md has no section for $tag"
grep -q "<release version=\"$version\"" "packaging/$app.metainfo.xml" || fail "the metainfo has no release $version"
gh release view "$tag" >/dev/null 2>&1 && fail "a release for $tag already exists"
grep -q "write:packages" <<< "$(gh auth status 2>&1)" || fail "gh can't push to ghcr.io; run: gh auth refresh -s write:packages"

echo "release: gathering the crates"
packaging/vendor.sh

echo "release: building the Flatpak"
flatpak run --command=flatpak-builder org.flatpak.Builder \
    --force-clean --jobs=6 --repo=packaging/repo \
    --state-dir=.flatpak-builder packaging/build \
    "packaging/$app.yml"

echo "release: gathering the app tree"
rm -rf "${out:?}/tree" "$out/dist"
mkdir -p "$out/tree" "$out/dist"
cp -a packaging/build/files packaging/build/export packaging/build/metadata "$out/tree/"
# The debug extension isn't published, so the image shouldn't name it.
rm -rf "$out/tree/files/lib/debug"
python3 -I - "$out/tree/metadata" <<'EOF'
import sys
path = sys.argv[1]
kept, skip = [], False
for line in open(path).read().splitlines():
    if line.startswith("["):
        name = line.strip()
        # [Build] only lists the extensions the build made: the debug one.
        skip = name == "[Build]" or (name.startswith("[Extension ") and name.endswith(".Debug]"))
    if not skip:
        kept.append(line)
open(path, "w").write("\n".join(kept).rstrip("\n") + "\n")
EOF
grep -q 'Debug\|^\[Build\]' "$out/tree/metadata" && fail "the debug extension is still named in the tree's metadata"

echo "release: building the publisher (Orchard ${orchard_rev:0:7})"
if [[ "$(cat "$out/rev" 2>/dev/null)" != "$orchard_rev" ]]; then
    dev/michi-dev cargo install --quiet --locked --force --root /src/target/orchard \
        --git https://github.com/Letdown2491/orchard --rev "$orchard_rev" orchard-publish
    echo "$orchard_rev" > "$out/rev"
fi

echo "release: checking the image's symlinks"
# Orchard 0.5.4 and older shipped every symlink pointing at the build
# machine, and Michi couldn't find WebKit once installed. The image is built
# here first, unsigned and without uploading, and each link in it must say
# what the tree's link says, or nothing is pushed.
rm -rf "${out:?}/check"
podman run --rm --security-opt label=disable --volume "$repo:/src" --workdir /src \
    --env ORCHARD_PUBLISH_VERSION="$version" localhost/michi-dev:latest \
    target/orchard/bin/orchard-publish "packaging/$app.publish.toml" \
    --prepare --arch linux-x86_64 --out target/orchard/check >/dev/null
python3 -I - "$out/check/$app-linux-x86_64.manifest.json" "$out/check" "$out/tree" <<'EOF' || fail "the image's symlinks don't match the tree"
import json, os, sys, tarfile
manifest, folder, tree = sys.argv[1:]
layer = json.load(open(manifest))["layers"][0]["digest"].split(":")[1]
with tarfile.open(os.path.join(folder, layer)) as archive:
    shipped = {m.name.lstrip("./"): m.linkname for m in archive if m.issym()}
wanted = {}
for root, dirs, files in os.walk(tree):
    for name in dirs + files:
        path = os.path.join(root, name)
        if os.path.islink(path):
            wanted[os.path.relpath(path, tree)] = os.readlink(path)
wrong = {k: (v, shipped.get(k)) for k, v in wanted.items() if shipped.get(k) != v}
for name, (want, got) in sorted(wrong.items()):
    print(f"release: {name} should point to {want}, the image says {got}", file=sys.stderr)
print(f"release: {len(wanted)} symlinks, all as in the tree" if not wrong else "", end="\n" if not wrong else "")
sys.exit(1 if wrong else 0)
EOF

echo "release: pushing the image to $registry"
# The publisher runs in the container it was built in. The token goes in
# through the environment, never on a command line.
ORCHARD_REGISTRY_USER="$(gh api user -q .login)" \
ORCHARD_REGISTRY_PASSWORD="$(gh auth token)" \
ORCHARD_PUBLISH_VERSION="$version" \
podman run --rm --security-opt label=disable \
    --volume "$repo:/src" --workdir /src \
    --env ORCHARD_REGISTRY_USER --env ORCHARD_REGISTRY_PASSWORD --env ORCHARD_PUBLISH_VERSION \
    localhost/michi-dev:latest \
    target/orchard/bin/orchard-publish "packaging/$app.publish.toml" \
    --upload-only --arch linux-x86_64 --out target/orchard/dist --registry "$registry"
asset="$out/dist/$app-linux-x86_64.asset.json"
[[ -f "$asset" ]] || fail "the publisher wrote no $asset"

echo "release: making the bundle"
bundle="$out/michi-$version-x86_64.flatpak"
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    packaging/repo "$bundle" "$app" stable
(cd "$out" && sha256sum "${bundle##*/}" > SHA256SUMS)

echo "release: creating the draft release"
notes="$out/notes.md"
awk -v tag="$tag" '
    /^## / { if (found) exit; found = index($0, "## " tag " (") == 1; next }
    found
' CHANGELOG.md | sed -e '/./,$!d' > "$notes"
previous="$(git describe --tags --abbrev=0 "$tag^" 2>/dev/null || true)"
if [[ -n "$previous" ]]; then
    printf '\n**Full Changelog**: https://github.com/Letdown2491/michi/compare/%s...%s\n' "$previous" "$tag" >> "$notes"
else
    printf '\n**Full Changelog**: https://github.com/Letdown2491/michi/commits/%s\n' "$tag" >> "$notes"
fi
gh release create "$tag" --draft --verify-tag --title "Michi $version" --notes-file "$notes" \
    "$bundle" "$out/SHA256SUMS" "$asset"

cat <<EOF
release: $tag is a draft on GitHub. To sign it and put it on Orchard:
  gh workflow run sign.yml -f tag=$tag
EOF
