#!/bin/sh
# Use a fresh login keyring and D-Bus for Secret Service and MPRIS tests.
set -eu
[ "$(uname -s)" = Linux ] || { echo "Run on Linux" >&2; exit 1; }
cd "$(dirname "$0")/.."
export CARGO_HOME=${CARGO_HOME:-"$HOME/.cargo"}
export RUSTUP_HOME=${RUSTUP_HOME:-"$HOME/.rustup"}
profile=$(mktemp -d)
trap 'rm -rf "$profile"' EXIT
trap 'exit 1' INT TERM HUP
export HOME=$profile
export XDG_RUNTIME_DIR="$profile/runtime" XDG_CONFIG_HOME="$profile/config"
export XDG_DATA_HOME="$profile/data" XDG_CACHE_HOME="$profile/cache"
export PLAYER_GUI_SESSION_NAMESPACE="isolated-$$"
export PLAYER_GUI_GUEST_DB="$profile/guest.sqlite3" PLAYER_GUI_ACCOUNT_DB="$profile/account.sqlite3"
export PLAYER_SERVER_DB="$profile/server.sqlite3"
unset GNOME_KEYRING_CONTROL SSH_AUTH_SOCK DISPLAY WAYLAND_DISPLAY
mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME"
dbus-run-session -- sh -eu -c '
    head -c 32 /dev/urandom | base64 | gnome-keyring-daemon --unlock --components=secrets >/dev/null
    cargo test --workspace --locked -- --include-ignored --test-threads=1
'
