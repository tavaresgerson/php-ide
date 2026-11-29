#!/usr/bin/env bash
# The Terminal's shell from inside a Flatpak sandbox: builds the check in
# crates/phpide-term/tests/flatpak_host_shell.rs, fetches the host-spawn the
# Flatpak manifest pins (checksum verified) and runs the check in a sandbox
# of the freedesktop runtime with the app's permissions (home folder, the
# org.freedesktop.Flatpak bus name). It checks that the shell runs on the
# host, in the project folder, with a terminal of its own (tty, size,
# resize, Ctrl+Z, fg, Ctrl+C), and that nothing is left on the host after
# exit, closing the tab or the shell ending by itself.
#
#   scripts/flatpak-term-check.sh [org.freedesktop.Platform//BRANCH]
#
# Default runtime: the newest org.freedesktop.Platform installed.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
manifest=packaging/flatpak/io.github.tavaresgerson.PhpIde.yml
arch=$(uname -m)
url=$(grep "url: .*# host-spawn $arch\$" "$manifest" | grep -o 'https://[^ ]*')
sum=$(grep "sha256: .*# host-spawn $arch\$" "$manifest" | awk '{print $2}')
if [ -z "$url" ] || [ -z "$sum" ]; then
  echo "no host-spawn for $arch in $manifest" >&2
  exit 1
fi
bin=target/tmp/flatpak-term/bin
mkdir -p "$bin"
if ! echo "$sum  $bin/host-spawn" | sha256sum -c --status 2>/dev/null; then
  curl -fsSL -o "$bin/host-spawn" "$url"
  echo "$sum  $bin/host-spawn" | sha256sum -c --quiet
fi
chmod +x "$bin/host-spawn"

runtime=${1:-$(flatpak list --runtime --columns=application,branch \
  | awk '$1 == "org.freedesktop.Platform" { print $1 "//" $2 }' | sort -V | tail -1)}
if [ -z "$runtime" ]; then
  echo "no org.freedesktop.Platform runtime installed" >&2
  exit 1
fi

test=$(cargo test -p phpide-term --test flatpak_host_shell --no-run --message-format=json 2>/dev/null \
  | grep -o '"executable":"[^"]*flatpak_host_shell[^"]*"' | tail -1 | cut -d'"' -f4)
if [ -z "$test" ]; then
  echo "the check did not build: cargo test -p phpide-term --test flatpak_host_shell --no-run" >&2
  exit 1
fi

# The session bus (a shell without a desktop session has no address).
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
export DBUS_SESSION_BUS_ADDRESS=${DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}

echo "runtime $runtime, host-spawn $("$bin/host-spawn" -version 2>&1 | head -1)"
flatpak run --command=sh --filesystem=home --talk-name=org.freedesktop.Flatpak \
  --env=PATH="$root/$bin:/usr/bin:/bin" "$runtime" \
  -c "cd '$root' && '$test' --ignored --nocapture --test-threads=1"
