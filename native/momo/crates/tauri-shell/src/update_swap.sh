pid="$1" src="$2" dest="$3" relaunch="$4" log="$5" mark="$6" expect="$7"
shift 7
exec >>"$log" 2>&1
echo "swap $(date): $src -> $dest"
for _ in $(seq 1 150); do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
if kill -0 "$pid" 2>/dev/null; then echo "app still running; swap skipped"; exit 1; fi
[ -d "$src" ] || { echo "staged app missing"; exit 1; }
staging="$dest.updating" old="$dest.previous"
rm -rf "$staging" "$old"
ditto "$src" "$staging" || { rm -rf "$staging"; echo "copy failed"; exit 1; }
xattr -dr com.apple.quarantine "$staging" 2>/dev/null
if [ -e "$dest" ]; then mv "$dest" "$old" || { rm -rf "$staging"; echo "cannot move old app"; exit 1; }; fi
if ! mv "$staging" "$dest"; then
  [ -e "$old" ] && mv "$old" "$dest"
  echo "install failed; previous app restored"; exit 1
fi
rm -rf "$src"
echo "installed"
if [ "$relaunch" != "1" ]; then rm -rf "$old"; exit 0; fi
launch() { if [ "$#" -gt 0 ]; then open -n "$dest" --args "$@"; else open -n "$dest"; fi; }
started() { [ -f "$mark" ] && grep -Fq "\"version\":\"$expect\"" "$mark"; }
under_dest() { ps -axww -o pid= -o command= | while read -r p c; do case "$c" in "$dest/Contents/"*) echo "$p";; esac; done; }
wait_s="${MOMO_SWAP_START_WAIT_S:-120}"
case "$wait_s" in ''|*[!0-9]*) wait_s=120;; esac
rm -f "$mark"
launch "$@"
echo "waiting for the new app to start"
ticks=0
while [ "$ticks" -lt $((wait_s * 5)) ] && ! started; do sleep 0.2; ticks=$((ticks + 1)); done
if started; then rm -rf "$old"; echo "started"; exit 0; fi
pids=$(under_dest)
if [ -n "$pids" ]; then
  kill -TERM $pids 2>/dev/null
  ticks=0
  while [ "$ticks" -lt 25 ] && [ -n "$(under_dest)" ]; do sleep 0.2; ticks=$((ticks + 1)); done
  pids=$(under_dest)
  [ -n "$pids" ] && kill -KILL $pids 2>/dev/null
fi
if [ -d "$old" ] && rm -rf "$dest" && mv "$old" "$dest"; then
  echo "start failed; previous app restored"
  launch "$@"
else
  echo "start failed; previous app lost"
fi
