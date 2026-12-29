#!/usr/bin/env bash
# docs-carry.sh <workflow file> <job name>...
# A push that changes only docs needs no new build, test shard or Mac. This finds the newest green
# run of the workflow on an ancestor of HEAD_SHA with only docs changed since, and in which every
# named job really ran. Outputs: carry=true|false, carry_sha, carry_run, readme=true|false.
# Any doubt or error gives carry=false, so every job runs. It never fails its own job.
set -uo pipefail
WF=$1; shift
# Named files and folders only, never *.md: two .md files under csr-engine/data are compiled in.
DOCS_RE='^(README\.md|CHANGELOG\.md|docs/.+|docs-site/.+|site/.+)$'
no() { echo "::notice::no carry-over: $1"; echo "carry=false" >> "$GITHUB_OUTPUT"; exit 0; }
[ "${EVENT_NAME:-}" = pull_request ] || no "not a pull request run"
[ "${HEAD_REPO:-}" = "$GITHUB_REPOSITORY" ] || no "head is not in this repository"
[[ "${HEAD_SHA:-}" =~ ^[0-9a-f]{40}$ ]] || no "no head commit"
cutoff=$(python3 -I -c 'import datetime as d; print((d.datetime.now(d.timezone.utc)-d.timedelta(days=7)).strftime("%Y-%m-%dT%H:%M:%SZ"))') || no "no clock"
runs=$(gh api --method GET "repos/$GITHUB_REPOSITORY/actions/workflows/$WF/runs" \
  -f event=pull_request -f status=success -F per_page=50 \
  --jq ".workflow_runs[] | select(.head_repository.full_name == \"$GITHUB_REPOSITORY\" and .created_at >= \"$cutoff\" and .head_sha != \"$HEAD_SHA\") | \"\(.id) \(.head_sha)\"") || no "run list not readable"
while read -r run sha; do
  [ -n "$run" ] || continue
  git merge-base --is-ancestor "$sha" "$HEAD_SHA" 2>/dev/null || continue
  changed=$(git diff --name-only --no-renames "$sha" "$HEAD_SHA") || no "diff failed"
  [ -n "$changed" ] || continue
  if printf '%s\n' "$changed" | grep -Ev "$DOCS_RE" | grep -q .; then
    no "program files changed since the newest green run ($sha)"
  fi
  jobs=$(gh api --paginate "repos/$GITHUB_REPOSITORY/actions/runs/$run/jobs?filter=latest&per_page=100" \
    --jq '.jobs[] | "\(.conclusion)\t\(.name)"') || no "jobs of run $run not readable"
  # That run must have run these jobs itself; a run that carried them is not a source.
  for need in "$@"; do
    printf '%s\n' "$jobs" | grep -Fxq "success"$'\t'"$need" || continue 2
  done
  readme=false
  if printf '%s\n' "$changed" | grep -Fxq README.md; then readme=true; fi
  if [ "$readme" = true ] && [ "$WF" = ci.yml ]; then
    gh api "repos/$GITHUB_REPOSITORY/actions/runs/$run/artifacts?per_page=100" \
      --jq '.artifacts[] | select(.name == "nextest-archive-x86" and .expired == false) | .id' | grep -q . \
      || no "README changed and the test build of run $run is gone"
  fi
  { echo "carry=true"; echo "carry_sha=$sha"; echo "carry_run=$run"; echo "readme=$readme"; } >> "$GITHUB_OUTPUT"
  { echo "### Carried over from run $run ($sha)"; printf '%s\n' "$changed" | sed 's/^/- /'; } >> "$GITHUB_STEP_SUMMARY"
  exit 0
done <<< "$runs"
no "no green run on an ancestor"
