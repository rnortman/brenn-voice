#!/bin/bash
# push.sh <host> <payload path>=<file>...
# push.sh -o <archive> <payload path>=<file>...
#
# Builds //payload/reachy in the checkout this script is in, adds each named
# file to the public archive at its payload path, mode 0644, and either sends
# the complete archive to the release store of brenn-os on <host>, as root
# over the workstation's ssh, printing how to run the release it made, or,
# with -o, writes it to <archive>, mode 0600, and contacts no unit. One
# argument must name settings.toml. Relative file and archive paths are taken
# from the directory the script is run in.
#
# On the unit it writes nothing outside /run/brenn-app: one ssh unpacks into a
# new release directory under the store's lock, with the flags brenn-os's own
# install uses, and removes that directory if the unpack fails. It runs
# neither activation nor the release.
set -eu
umask 022

usage() {
    echo "usage: push.sh <host> <payload path>=<file>..." >&2
    echo "       push.sh -o <archive> <payload path>=<file>..." >&2
    exit 2
}

fail() {
    echo "push: $*" >&2
    exit 1
}

absolute() {
    case $1 in
        /*) printf '%s' "$1" ;;
        *) printf '%s/%s' "$PWD" "$1" ;;
    esac
}

[ $# -ge 1 ] || usage
host=
out=
case $1 in
    -o)
        [ $# -ge 2 ] && [ -n "$2" ] || usage
        out=$(absolute "$2")
        shift 2
        ;;
    -*) usage ;;
    *)
        [ -n "$1" ] || usage
        host=$1
        shift
        ;;
esac

args=("$@")
paths=()
files=()
for arg in "${args[@]}"; do
    case $arg in
        *=*) ;;
        *) usage ;;
    esac
    path=${arg%%=*}
    file=${arg#*=}
    [ -n "$path" ] && [ -n "$file" ] || usage
    paths+=("$path")
    files+=("$(absolute "$file")")
done

if [ -n "$out" ]; then
    [ ! -d "$out" ] || fail "-o $out: is a directory"
    [ -d "$(dirname "$out")" ] || fail "-o $out: $(dirname "$out") is not a directory"
fi

# The rules _check_path and _PATH_CHARS in tools/brenn_app/defs.bzl apply to
# the public archive's own entries, the character set included though tar
# needs no mtree escaping here, so every path in the payload meets one rule.
# A change to them changes these. The characters are listed, not given as
# ranges, because a range in a bracket expression follows the locale's
# collation and takes in letters outside ASCII in most UTF-8 locales.
path_chars=abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._+/-
path_re="^[$path_chars]+\$"
has_settings=
for i in "${!args[@]}"; do
    arg=${args[$i]}
    path=${paths[$i]}
    case $path in
        /*) fail "$arg: $path is absolute" ;;
    esac
    [[ $path =~ $path_re ]] || fail "$arg: $path holds a character outside a-zA-Z0-9._-+/"
    case /$path/ in
        *//* | */./* | */../*) fail "$arg: $path is not a plain relative path" ;;
    esac
    [ "$path" != run ] || fail "$arg: run is the payload's own"
    for ((j = 0; j < i; j++)); do
        [ "${paths[$j]}" != "$path" ] || fail "$arg: $path given twice"
    done
    [ -f "${files[$i]}" ] || fail "$arg: ${files[$i]} is not a file"
    [ "$path" != settings.toml ] || has_settings=yes
done

# A payload without settings.toml is the public one: the assistant it starts
# refuses to run without settings.toml, and brenn-app.service would restart
# it every 5 s.
[ -n "$has_settings" ] || fail "no settings.toml=<file> among the arguments; the assistant refuses a payload without one"

root=$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")/../.." && pwd)
status=0
(cd "$root" && bazel build //payload/reachy) || status=$?
[ "$status" -eq 0 ] || exit "$status"
public=$root/bazel-bin/payload/reachy/reachy.tar.gz
[ -f "$public" ] || fail "$public: not a file after the build"

tmp=$(mktemp -d)
out_tmp=
cleanup() {
    rm -rf "$tmp"
    if [ -n "$out_tmp" ]; then
        rm -f "$out_tmp"
    fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

staging=$tmp/payload
mkdir "$staging"
tar -xzf "$public" -C "$staging"
# The archive's root entry becomes the release directory's mode on the unit,
# which the app's account must be able to enter.
chmod 0755 "$staging"

for i in "${!args[@]}"; do
    arg=${args[$i]}
    path=${paths[$i]}
    dest=$staging/$path
    if [ -e "$dest" ] || [ -L "$dest" ]; then
        fail "$arg: $path is already in the payload"
    fi
    parent=${path%/*}
    while [ "$parent" != "$path" ] && [ -n "$parent" ]; do
        if [ -e "$staging/$parent" ] && [ ! -d "$staging/$parent" ]; then
            fail "$arg: $parent is a file in the payload"
        fi
        case $parent in
            */*) parent=${parent%/*} ;;
            *) parent= ;;
        esac
    done
    install -D -m 0644 "${files[$i]}" "$dest"
done

if [ -n "$out" ]; then
    out_tmp=$(mktemp "$out.XXXXXX")
    tar -czf "$out_tmp" -C "$staging" .
    chmod 0600 "$out_tmp"
    mv -fT "$out_tmp" "$out"
    out_tmp=
    echo "Wrote $out"
    exit 0
fi

complete=$tmp/payload.tar.gz
tar -czf "$complete" -C "$staging" .

name=dev-$(date -u +%Y%m%dT%H%M%SZ)
release=/run/brenn-app/releases/$name

status=0
ssh "root@$host" "flock /run/brenn-app/.lock sh -c 'umask 022 && mkdir $release && { tar -xzf - -C $release --no-same-owner --no-same-permissions || { rm -rf $release; exit 1; }; }'" <"$complete" || status=$?
if [ "$status" -ne 0 ]; then
    echo "push: ssh exited $status; nothing to run" >&2
    exit "$status"
fi

# The foreground command runs `run` with the account, environment and sandbox
# of brenn-os's brenn-app.service ([Service] in
# etc/systemd/system/brenn-app.service), without its restart policy, and with
# this release in place of `current`. It is a copy and does not follow a later
# change to that unit; activation runs the unit itself.
foreground="systemctl stop brenn-app.service && systemd-run --pty --wait --collect --uid=app --gid=app --working-directory=$release --setenv=TMPDIR=/run/brenn-app/scratch --setenv=BRENN_DATA_DIR=/data/app --setenv=BRENN_CA_FILE=/run/brenn/provisioning/ca/brenn-ca.pem --setenv=BRENN_APP_ROOT=$release --property=ProtectSystem=strict --property=ProtectHome=yes \"--property=ReadWritePaths=/run/brenn-app/scratch /persistent/app /persistent/models\" --property=NoNewPrivileges=yes --property=ProtectKernelTunables=yes --property=ProtectKernelModules=yes --property=ProtectControlGroups=yes --property=RestrictSUIDSGID=yes --property=LockPersonality=yes $release/run"

cat <<EOF
Pushed to $host: $release

Activate, to run it as brenn-os runs a fetched payload:
  ssh root@$host brenn-app-activate $release
  ssh root@$host journalctl -fu brenn-app.service
Activating removes every other release in the store, the running one
included. A start that fails is restarted every 5 s until
  ssh root@$host systemctl stop brenn-app.service

In the foreground, for bring-up: its output on this terminal, a failing
start seen once, Ctrl-C ending it with the routing restored:
  ssh -t root@$host '$foreground'
This stops brenn-app.service first, and the service stays stopped until an
activation or
  ssh root@$host systemctl start brenn-app.service

Every push stays in the store, which is capped and holds the recordings and
checkpoints too, until an activation removes it or the unit reboots. Pushes
run only in the foreground pile up there; to remove the earlier ones,
activate this release before running it in the foreground.
EOF
