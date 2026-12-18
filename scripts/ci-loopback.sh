#!/usr/bin/env bash
# GitHub-hosted Linux runners only. Dependency installation happens before this
# step. Give the test process loopback for fixtures and no external interfaces.
set -euo pipefail
[[ $(uname -s) == Linux && $(id -u) != 0 && $# -gt 0 ]] || exit 2
home=$(mktemp -d)
trap 'rm -r -- "$home"' EXIT

# Only interface setup needs privileges. Drop them before invoking the test
# command. Use absolute paths in the privileged shell and pass argv verbatim.
sudo -n /usr/bin/unshare --net -- /bin/sh -ec '
    /usr/sbin/ip link set lo up
    uid=$1 gid=$2
    shift 2
    exec /usr/bin/setpriv --reuid="$uid" --regid="$gid" --clear-groups --no-new-privs "$@"
' sh "$(id -u)" "$(id -g)" /usr/bin/env -i \
    PATH="$PATH" HOME="$home" LANG=C.UTF-8 \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    "$@"
