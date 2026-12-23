#!/bin/bash
# Packs the program that make has built into rumb_VERSION_ARCHITECTURE.deb in the given folder.
# Runs on the oldest system the package is for, because the package needs at least its C library.
set -euo pipefail
umask 022

cd "$(dirname "$0")/.."
out=$(realpath -- "${1:-.}")
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' tui/Cargo.toml | head -n 1)
summary=$(sed -n 's/^description = "\(.*\)\."$/\1/p' tui/Cargo.toml)
architecture=$(dpkg --print-architecture)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/debian/rumb
doc=$root/usr/share/doc/rumb

make -s install DESTDIR="$root" PREFIX=/usr
strip --strip-unneeded "$root/usr/bin/rumb"
gzip -9n "$root/usr/share/man/man1/rumb.1"
mkdir -p "$doc" "$root/DEBIAN"
{
  cat LICENSE
  printf '\nThe font JetBrains Mono, part of the program:\n\n'
  cat "$root/usr/share/licenses/rumb/OFL-JetBrainsMono.txt"
} >"$doc/copyright"
rm -r "$root/usr/share/licenses"

printf 'Source: rumb\n\nPackage: rumb\nArchitecture: any\n' >"$work/debian/control"
libraries=$(cd "$work" && dpkg-shlibdeps -O "$root/usr/bin/rumb" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')
(cd "$root" && find usr -type f -exec md5sum {} + >DEBIAN/md5sums)
cat >"$root/DEBIAN/control" <<CONTROL
Package: rumb
Version: $version
Architecture: $architecture
Maintainer: HANCORE-linux <HANCORE-linux@users.noreply.github.com>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: jq, $libraries
Suggests: foot | kitty
Section: admin
Priority: optional
Homepage: https://github.com/HANCORE-linux/rumb
Description: $summary
 A terminal dashboard for what the next update brings, what is already
 failing, and the live load of CPU, RAM, GPU and network. It only reads and
 never asks for root.
CONTROL
dpkg-deb --root-owner-group --build "$root" "$out/rumb_${version}_$architecture.deb"
