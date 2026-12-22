#!/usr/bin/env bash
# Build this fork, package it and install it with pacman.
# --no-install stops after creating the package.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"
if ! command -v deno >/dev/null; then
	PATH="$(mise where deno)/bin:$PATH"
	export PATH
fi
(cd .. && deno install && deno task tauri build --no-bundle)
export PKGDEST="$PWD/out" BUILDDIR="$PWD/build"
mkdir -p "$PKGDEST"
makepkg -f
pkg="$(makepkg --packagelist)"
echo "Package: $pkg"
[[ "${1:-}" == --no-install ]] || sudo pacman -U "$pkg"
