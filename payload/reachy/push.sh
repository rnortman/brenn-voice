#!/bin/bash
# push.sh <archive> <mtree> <host>, run as `bazel run //payload/reachy:push --
# <host>`: sends a Reachy payload archive to the release store of brenn-os on
# <host>, as root over the workstation's ssh, and prints how to run the
# release it made. It runs neither. On the unit it writes nothing outside
# /run/brenn-app: it unpacks into a new release directory under the store's
# lock, with the flags brenn-os's own install uses, and removes that
# directory if the unpack fails.
set -eu

if [ $# -ne 3 ] || [ -z "$3" ]; then
    echo "usage: push.sh <archive> <mtree> <host>" >&2
    exit 2
fi
archive=$1
mtree=$2
host=$3

for file in "$archive" "$mtree"; do
    if [ ! -f "$file" ]; then
        echo "push: $file: not a file" >&2
        exit 1
    fi
done

# An archive without settings.toml is the public one: its run exits naming
# settings.toml, and brenn-app.service would restart it every 5 s.
if ! grep -q '^\./settings\.toml ' "$mtree"; then
    echo "push: $archive holds no settings.toml; build it with --//payload/reachy:extra naming the files that add one" >&2
    exit 1
fi

name=dev-$(date -u +%Y%m%dT%H%M%SZ)
release=/run/brenn-app/releases/$name

status=0
ssh "root@$host" "flock /run/brenn-app/.lock sh -c 'umask 022 && mkdir $release && { tar -xzf - -C $release --no-same-owner --no-same-permissions || { rm -rf $release; exit 1; }; }'" <"$archive" || status=$?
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
