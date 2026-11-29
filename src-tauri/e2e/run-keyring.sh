#!/bin/bash
# private session bus (dbus-run-session) + gnome-keyring Secret Service with an unencrypted, empty login keyring
export XDG_RUNTIME_DIR=/tmp/claude-0/xdg-runtime; mkdir -p $XDG_RUNTIME_DIR; chmod 700 $XDG_RUNTIME_DIR
KH=/tmp/claude-0/kr-home; rm -rf $KH; mkdir -p $KH/.local/share/keyrings
printf '[keyring]\ndisplay-name=Login\nctime=0\nmtime=0\nlock-on-idle=false\nlock-after=false\n' > $KH/.local/share/keyrings/login.keyring
printf 'login' > $KH/.local/share/keyrings/default
HOME=$KH gnome-keyring-daemon --start --components=secrets >/dev/null 2>&1
sleep 1
exec python3 -u "$(dirname "$0")/e2e.py" keyring
