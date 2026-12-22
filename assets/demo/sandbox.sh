#!/usr/bin/env bash
# Run a command as "alex", whose home is $DEMO_DIR/home. Nothing else on this machine can be written to,
# and the trash is alex's own. With no arguments, opens the shell that is filmed.
set -euo pipefail
here=$(dirname "$(realpath "$0")")
[ $# -gt 0 ] || set -- bash --noprofile --rcfile /etc/bashrc -i

system=(--ro-bind-try /nix /nix --ro-bind-try /usr /usr --ro-bind-try /lib /lib --ro-bind-try /lib64 /lib64 --ro-bind-try /bin /bin)
exec bwrap "${system[@]}" --proc /proc --dev /dev --tmpfs /tmp --tmpfs /opt \
    --ro-bind "$CHONKER" /opt/chonker --ro-bind "$here/bashrc" /etc/bashrc \
    --bind "$DEMO_DIR/home" /home/alex --chdir /home/alex \
    --unshare-all --hostname laptop --die-with-parent --clearenv \
    --setenv PATH "/opt:$(dirname "$(realpath "$(command -v bash)")"):/usr/bin:/bin" \
    --setenv HOME /home/alex --setenv USER alex --setenv LANG C.UTF-8 --setenv TZ UTC \
    --setenv XDG_DATA_HOME /home/alex/.local/share --setenv XDG_CACHE_HOME /home/alex/.cache \
    --setenv TERM xterm-256color --setenv COLORTERM truecolor "$@"
