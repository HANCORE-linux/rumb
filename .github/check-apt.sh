#!/bin/bash
# Checks the scanner on Ubuntu and Debian against apt itself. Needs root in a throwaway container.
set -euo pipefail

work=$(mktemp -d)
chmod 755 "$work"
mkdir "$work/repo"
export DEBIAN_FRONTEND=noninteractive
useradd --create-home scan

user=(setpriv --reuid=scan --regid=scan --init-groups env HOME=/home/scan)

expect() {
  jq -e "$1" "$work/scan.json" >/dev/null && return
  echo "Not true: $1"
  jq '{manager, last_upgrade, update_check_errors, news_checked, summary, updates, kernel}' "$work/scan.json"
  exit 1
}

# The forecast plus the kernel from the event stream, which stays open until it is stopped.
says() {
  grep -qE -- "$1" "$work/report.txt" || { echo "Not in the report: $1"; cat "$work/report.txt"; exit 1; }
}

scan() {
  local stream kernel='"event":"done".*"label":"reading the running kernel"'
  "${user[@]}" rumb-scan --json >"$work/forecast.json"
  "${user[@]}" timeout 60 rumb-scan --stream >"$work/stream.ndjson" &
  stream=$!
  until grep -q "$kernel" "$work/stream.ndjson" || ! kill -0 "$stream" 2>/dev/null; do sleep 0.2; done
  kill "$stream" 2>/dev/null || true
  wait "$stream" || true
  grep -m 1 "$kernel" "$work/stream.ndjson" | jq '{kernel: .value}' >"$work/kernel.json"
  jq -s 'add' "$work/forecast.json" "$work/kernel.json" >"$work/scan.json"
}

# Builds NAME VERSION [DEPENDS] and prints the path of the package.
package() {
  local deb="$work/repo/$1_$2.deb"
  mkdir -p "$work/$1_$2/DEBIAN"
  printf 'Package: %s\nVersion: %s\nArchitecture: all\nMaintainer: rumb\n%sDescription: stand-in\n' "$1" "$2" "${3:+Depends: $3$'\n'}" >"$work/$1_$2/DEBIAN/control"
  dpkg-deb --build "$work/$1_$2" "$deb" >/dev/null
  echo "$deb"
}

offer() {
  local deb
  deb=$(package "$@")
  cat "$work/$1_$2/DEBIAN/control"
  printf 'Filename: ./%s\nSize: %s\nSHA256: %s\n\n' "${deb##*/}" "$(stat -c %s "$deb")" "$(sha256sum "$deb" | cut -d ' ' -f 1)"
}

running=$(uname -r)
next=999.0-${running##*-}
dpkg -i "$(package rumb-probe 1.0-1)" "$(package rumb-overtaken 1.0-1)" "$(package "linux-image-$running" 1.0-1)" "$(package linux-image-probe 1.0-1 "linux-image-$running")" >/dev/null
{
  offer rumb-probe 1.1-1
  offer rumb-overtaken 1.2-1
  offer "linux-image-$next" 1.1-1
  offer linux-image-probe 1.1-1 "linux-image-$next"
} >"$work/repo/Packages"
security=dists/rumb-security/main/binary-$(dpkg --print-architecture)
mkdir -p "$work/repo/$security"
{
  offer rumb-overtaken 1.1-1
  offer rumb-probe 2.0-1
} >"$work/repo/$security/Packages"
printf 'Package: rumb-probe\nPin: version 2.0-1\nPin-Priority: -1\n' >/etc/apt/preferences.d/rumb-probe
printf 'deb [trusted=yes] file:%s %s\n' "$work/repo" ./ "$work/repo" "rumb-security main" >/etc/apt/sources.list.d/rumb-probe.list

echo "Scan with updates waiting"
scan
expect '.manager == "apt" and .update_check_errors == [] and .news_checked == false'
expect '.updates | any(.name == "rumb-probe" and .old == "1.0-1" and .new == "1.1-1" and .bump == "minor" and .source == "repo")'
expect '.updates | map(select(.name | startswith("rumb-"))) | map({(.name): [.new, .security]}) | add == {"rumb-overtaken": ["1.2-1", true], "rumb-probe": ["1.1-1", null]}'
expect '.kernel.package == "linux-image-probe" and .kernel.reboot_pending == false'
"${user[@]}" rumb </dev/null >"$work/report.txt"
says '^ +low +rumb-overtaken \(security\) +1\.0-1 -> 1\.2-1$'
says '^ +low +rumb-probe +1\.0-1 -> 1\.1-1$'
says "^Pending updates \\($(jq -r '"\(.updates | length): \(.updates | map(select(.security)) | length) security"' "$work/scan.json"), "

apt-get update -qq 2>"$work/update.log" || { cat "$work/update.log"; exit 1; }
waiting=$(LC_ALL=C apt-get -s full-upgrade | grep -c '^Inst [^ ]* \[')
expect ".updates | length == $waiting"
echo "$waiting updates, as many as apt itself finds"

echo "Scan after the upgrade"
apt-get full-upgrade -y -qq >"$work/upgrade.log" 2>&1 || { cat "$work/upgrade.log"; exit 1; }
scan
expect '.updates == [] and .update_check_errors == [] and .last_upgrade != null'
expect '[.activity[].changes[]] | any(.name == "rumb-probe" and .version == "1.0-1 -> 1.1-1")'
expect '.kernel.reboot_pending == true'

echo "Dashboard"
"${user[@]}" rumb </dev/null | grep "Pending updates (0"
