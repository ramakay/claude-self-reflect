#!/usr/bin/env bash
# first-run-leg.sh <curl|npm|npm-upgrade>
# One clean install of the candidate, its checks, its uninstall, and an empty home for the next leg.
# The legs share one Mac, because GitHub has few of them. Expects in $CANDIDATE the platform archive,
# its checksums file and the npm package. It deletes agent settings: only a GitHub-hosted Mac or a throwaway
# virtual Mac may run it.
set -euo pipefail
leg=$1
UPGRADE_FROM=10.1.5   # two versions back
{ [ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ]; } ||
  { [ "${CSR_THROWAWAY_MAC:-}" = 1 ] && [ "$(id -un)" = admin ] && [ "$(sysctl -n kern.hv_vmm_present)" = 1 ]; } ||
  { echo "::error::this script deletes agent settings and runs only on a GitHub-hosted or throwaway virtual Mac"; exit 1; }

archive=csr-engine-aarch64-apple-darwin
export CSR_TARBALL="$CANDIDATE/$archive.tar.gz" CSR_CHECKSUMS="$CANDIDATE/checksums-aarch64-apple-darwin.txt"
binary="$HOME/.local/bin/csr-engine"
job="gui/$(id -u)/com.ramakay.csr-engine.daemon"
want="$RUNNER_TEMP/candidate-engine-$leg"
step() { echo "::group::$leg: $1"; }
done_step() { echo "::endgroup::"; }
bridge() { python3 .github/scripts/first-run-bridge.py "$@"; }

step "empty home"
if launchctl print "$job" >/dev/null 2>&1; then
  "$binary" uninstall --purge --yes || true
  launchctl bootout "$job" || true
fi
npm uninstall -g claude-self-reflect >/dev/null 2>&1 || true
rm -rf "$HOME/.claude" "$HOME/.claude.json" "$HOME/.codex" "$HOME/.gemini" "$HOME/.claude-self-reflect" \
  "$binary" "$HOME/Library/LaunchAgents/com.ramakay.csr-engine.daemon.plist"
if launchctl print "$job" >/dev/null 2>&1; then echo "::error::the service of the leg before is still loaded"; exit 1; fi
if command -v csr-engine claude-self-reflect; then echo "::error::the leg before left a program on PATH"; exit 1; fi
launchctl print "gui/$(id -u)" >/dev/null
bridge seed
mkdir "$want"
tar -xzf "$CSR_TARBALL" -C "$want" csr-engine
done_step

if [ "$leg" = npm-upgrade ]; then
  step "start on published $UPGRADE_FROM"
  env -u CSR_TARBALL -u CSR_CHECKSUMS npm install -g --ignore-scripts "claude-self-reflect@$UPGRADE_FROM"
  env -u CSR_TARBALL -u CSR_CHECKSUMS claude-self-reflect setup </dev/null
  test "$("$binary" --version)" = "csr-engine $UPGRADE_FROM"
  done_step
fi

step "install"
case "$leg" in
  curl) CSR_AUTO_SETUP=1 sh scripts/install.sh </dev/null ;;
  npm|npm-upgrade)
    # The npm download needs a published tag. Give it this run's engine, then use the packed npm program.
    CSR_SKIP_SETUP=1 sh scripts/install.sh
    npm install -g --ignore-scripts "$CANDIDATE"/claude-self-reflect-*.tgz
    CSR_SKIP_BINARY_DOWNLOAD=1 claude-self-reflect setup </dev/null ;;
  *) echo "::error::unknown leg $leg"; exit 64 ;;
esac
done_step

step "exact engine, Bridge on without an answer"
cmp "$binary" "$want/csr-engine"
"$binary" --version
bridge on
grep -q 'csr:bridge:start' "$HOME/.claude/CLAUDE.md"
launchctl print "$job" >/dev/null
done_step

if [ "$leg" = curl ]; then
  step "Codex alone, and an archived transcript read back"
  package_dir="$RUNNER_TEMP/candidate-native-codex"
  npm install --prefix "$package_dir" --ignore-scripts --include=optional --no-audit --no-fund \
    --registry=https://registry.npmjs.org @openai/codex@0.172.0
  codex="$(find "$package_dir/node_modules/@openai/codex-darwin-arm64/vendor" -type f -name codex -print)"
  test -x "$codex"
  python3 -I -B .github/scripts/first-run-codex.py "$want/csr-engine" "$codex"
  done_step

  step "bridge on in a home that never had it"
  (
    export HOME="$RUNNER_TEMP/bridge-on-home"
    mkdir -p "$HOME/.codex" "$HOME/.gemini/config" "$HOME/.gemini/antigravity-cli"
    test ! -e "$HOME/.claude-self-reflect/csr-companion/bridge.toml"
    "$binary" companion bridge on </dev/null
    test -s "$HOME/.claude-self-reflect/csr-companion/bridge.toml"
    "$binary" companion bridge config check
    bridge on "$binary"
  )
  done_step
fi

step "setup with answers from the environment"
CSR_BRIDGE_CONSENT=yes CSR_AUTO_HANDOFF_CONSENT=no "$binary" setup </dev/null
test -s "$HOME/.claude-self-reflect/csr-companion/bridge.toml"
"$binary" companion bridge config check
bridge on
bridge plist
done_step

step "uninstall keeps what is not ours"
"$binary" uninstall --purge --yes
test ! -e "$binary"
test ! -e "$HOME/Library/LaunchAgents/com.ramakay.csr-engine.daemon.plist"
if launchctl print "$job" >/dev/null 2>&1; then echo "::error::the service is still loaded"; exit 1; fi
bridge removed
done_step
echo "$leg: passed"
