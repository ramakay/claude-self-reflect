#!/bin/zsh
# install-local.sh <expected-sha256>
# Installs the verified Studio artifact on the owner's Mac.
# Recipe: memory latest_always_runs_here.md (2026-11-26 path). Do not edit while it runs.
set -euo pipefail
EXPECT=${1:?expected sha256}
SHA=${SHA:-sha256-${EXPECT[1,8]}}
SRC=${SRC:-/tmp/csr-1014/csr-engine}
BIN=/usr/local/bin/csr-engine
BK=/Users/ramakrishnanannaswamy/.claude-self-reflect/bin-backups/csr-engine.pre-$SHA-$(date +%m%d%H%M)
LABEL=gui/$(id -u)/com.ramakay.csr-engine.daemon
PLIST=/Users/ramakrishnanannaswamy/Library/LaunchAgents/com.ramakay.csr-engine.daemon.plist
IDENT="Apple Development: Ramakrishnan Annaswamy (7Z38WWFY87)"
ts() { date '+%H:%M:%S'; }

echo "$(ts) 1. verify artifact"
actual=$(shasum -a 256 "$SRC" | cut -d' ' -f1)
[[ "$actual" == "$EXPECT" ]] || { echo "sha mismatch: $actual"; exit 1; }
for m in "CSR BRIDGE room brief" "side-notes.jsonl" "ysk_watch" ${MARKER:+"$MARKER"}; do
  n=$(strings "$SRC" | grep -c "$m" || true)
  (( n > 0 )) || { echo "marker missing: $m"; exit 1; }
done
"$SRC" --version

# The live binary carries the user-immutable flag (uchg) between installs, so a stray
# agent's cp/mv/cargo install gets EPERM (12-01: a ChatGPT Work thread swapped in a dev
# build). Only this script unlocks it, for the swap in step 5. The owner can still run
# `chflags nouchg`; this stops accidents, not a determined process. The trap relocks
# whatever binary is in place if the script stops after the unlock.
lock() { [[ -e "$BIN" ]] && chflags uchg "$BIN" && echo "$(ts) locked $BIN (uchg)"; }

echo "$(ts) 2. back up bridge and wait for daemon exit"
stopped_plist=$("$SRC" companion bridge prepare-install)
finish_install() {
  lock
  if [[ -n "$stopped_plist" ]] && ! launchctl print "$LABEL" >/dev/null 2>&1; then
    launchctl bootstrap "gui/$(id -u)" "$stopped_plist"
  fi
}
trap finish_install EXIT
if [[ -n "$stopped_plist" ]]; then
  PLIST=$stopped_plist
  LABEL="gui/$(id -u)/$(/usr/bin/plutil -extract Label raw -o - "$PLIST")"
  echo "Stopped daemon from $PLIST"
fi

echo "$(ts) 3. back up current binary -> $BK"
cp -p "$BIN" "$BK"
chflags nouchg "$BK"
"$BIN" --version

echo "$(ts) 4. sign the new copy"
cp "$SRC" "$BIN.new"
codesign --force --sign "$IDENT" -i com.ramakay.csr-engine "$BIN.new"
codesign -dvv "$BIN.new" 2>&1 | grep -E "^Identifier|^Authority=Apple Development"

echo "$(ts) 5. swap binary"
chflags nouchg "$BIN"
mv -f "$BIN.new" "$BIN"
lock
"$BIN" --version

echo "$(ts) 6. setup (non-interactive: rewrites plugin, starts daemon, wakes panes)"
"$BIN" setup < /dev/null 2>&1 | tail -40

echo "$(ts) 7. daemon check"
if ! launchctl print "$LABEL" >/dev/null 2>&1; then
  echo "daemon not loaded after setup; bootstrapping"
  launchctl bootstrap "gui/$(id -u)" "$PLIST" 2>&1 || { sleep 3; launchctl bootstrap "gui/$(id -u)" "$PLIST"; }
fi
sleep 3
launchctl print "$LABEL" | grep -E "^\tpid|^\tstate|last exit"
echo "$(ts) done"
