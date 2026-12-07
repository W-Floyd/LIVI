#!/bin/sh
# Saves the shell's screen as a PNG (default /tmp/livi-shell.png) and prints its path.
set -eu
d=${XDG_RUNTIME_DIR:-/run/livi-shell}
rm -f "$d/capture.png"
: > "$d/capture"
i=0
while [ ! -e "$d/capture.png" ]; do
	i=$((i + 1)); [ $i -le 50 ] || { echo "livi-shell-capture: no answer in 5 s (shell not running?)" >&2; rm -f "$d/capture"; exit 1; }
	sleep 0.1
done
out=${1:-/tmp/livi-shell.png}
cp "$d/capture.png" "$out" && echo "$out"
