#!/usr/bin/env bash
# The pre-tag security check: dependency audits here, CodeQL's verdict from
# GitHub. `scripts/release.sh` runs it before the tag exists.
#
# Usage:
#   scripts/release-security-check.sh <repo-slug> [attempts] [interval_seconds]
#
#   Exits: 0 clean | 1 findings, or no usable scan | 3 the check could not run
#
# WHY IT IS LOCAL. shell.yml (`pnpm audit`) and codeql.yml run on a push to
# main and never on a tag, and release.yml reads "no run for this tag" as a
# paths-filtered skip. So neither could stop a release. The plugin's
# dependencies were audited nowhere.
#
# WHY CODEQL IS ASKED AND NOT RUN. Its CLI is a ~1 GB download. release.sh
# already requires HEAD == origin/main, so GitHub has scanned this commit or
# is scanning it now. While that run is going, this waits (default 90 min,
# the workflow's own timeout).
#
# A SCAN COUNTS only when:
#   - both languages were analysed and neither analysis carries an error (a
#     failed analysis is listed too, with zero results);
#   - it is of HEAD, or of an ancestor that differs from HEAD only in paths
#     codeql.yml ignores. That list is read from the workflow, not copied; if
#     it cannot be read, nothing is ignored and only a scan of HEAD counts.
# An answer GitHub did not give is never a pass.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 3

SLUG="${1:-}"
ATTEMPTS="${2:-90}"
INTERVAL="${3:-60}"
WORKFLOW=.github/workflows/codeql.yml
LANGUAGES="/language:rust /language:javascript-typescript"

if [[ -z "$SLUG" ]]; then
  echo "usage: $0 <repo-slug> [attempts] [interval_seconds]" >&2
  exit 3
fi
for tool in gh git cargo cargo-audit pnpm npm; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: the security check could not run: '$tool' is not on PATH." >&2
    exit 3
  fi
done
HEAD_SHA="$(git rev-parse HEAD)" || exit 3

# ── 1. The dependency audits. All of them run, so one report names them all.
failed=""
audit() { # <name> <directory> <command...>
  local name="$1" dir="$2" out
  shift 2
  if out="$(cd "$dir" && "$@" 2>&1)"; then
    echo ">> audit clean: $name"
  else
    echo "error: audit failed: $name" >&2
    printf '%s\n' "$out" | tail -40 >&2
    failed=1
  fi
}

# From the repo root, so the one .cargo/audit.toml applies to every lockfile.
LOCKS="$(git ls-files -- 'Cargo.lock' '*/Cargo.lock')"
if [[ -z "$LOCKS" ]]; then
  echo "error: no tracked Cargo.lock found, so nothing would be audited." >&2
  exit 3
fi
while IFS= read -r lock; do
  audit "cargo $lock" . cargo audit --file "$lock" </dev/null
done <<< "$LOCKS"
audit "pnpm shell" shell pnpm audit --prod --audit-level high
audit "npm plugin" plugin npm audit --omit=dev --audit-level=high
[[ -n "$failed" ]] && exit 1

# ── 2. CodeQL's verdict on this tree.
# GitHub's `**.md` crosses directories; git's glob needs `**/*.md` for that.
EXCLUDES=()
while IFS= read -r path; do
  [[ -n "$path" ]] && EXCLUDES+=(":(exclude,glob)$path")
done < <(awk '
  /^ *paths-ignore:/ { seen = 1; next }
  seen && /^ *- / { gsub(/^ *- *|["\047]|[ \r]*$/, ""); sub(/^\*\*\./, "**/*."); print; next }
  seen { exit }
' "$WORKFLOW" 2>/dev/null)

covers_head() { # <sha>
  [[ "$1" == "$HEAD_SHA" ]] && return 0
  git merge-base --is-ancestor "$1" "$HEAD_SHA" 2>/dev/null || return 1
  git diff --quiet "$1" "$HEAD_SHA" -- . ${EXCLUDES[@]+"${EXCLUDES[@]}"} 2>/dev/null
}

# Prints the newest scanned commit that stands for HEAD, or fails.
usable_scan() { # <analyses: sha \t category \t error>
  local good sha lang
  good="$(awk -F'\t' '$3 == "" { print $1 "\t" $2 }' <<< "$1")"
  while IFS= read -r sha; do
    [[ -z "$sha" ]] && continue
    for lang in $LANGUAGES; do
      grep -qxF "$sha"$'\t'"$lang" <<< "$good" || continue 2
    done
    covers_head "$sha" && { echo "$sha"; return 0; }
  done < <(cut -f1 <<< "$good" | awk '!seen[$0]++')
  return 1
}

ask() {
  gh api "$@" || {
    echo "error: GitHub did not answer, so CodeQL's verdict is unknown. Refusing." >&2
    exit 3
  }
}

SCANNED=""
for ((i = 1; i <= ATTEMPTS; i++)); do
  # The runs are read BEFORE the analyses: a run that has finished has already
  # uploaded, so "finished, and still no usable scan" is an answer, not a race.
  RUNS="$(ask "repos/$SLUG/actions/workflows/codeql.yml/runs?head_sha=$HEAD_SHA&per_page=100" \
    --jq '.workflow_runs[].status')" || exit 3
  ANALYSES="$(ask "repos/$SLUG/code-scanning/analyses?ref=refs/heads/main&per_page=100" \
    --jq '.[] | [.commit_sha, .category, (.error // "")] | @tsv')" || exit 3
  SCANNED="$(usable_scan "$ANALYSES")" && break
  if ! grep -qvE '^(completed)?$' <<< "$RUNS"; then
    echo "error: no usable CodeQL scan covers ${HEAD_SHA:0:10}, and none is running." >&2
    echo "       If you pushed main seconds ago, try again in a minute. Otherwise see" >&2
    echo "       https://github.com/$SLUG/actions/workflows/codeql.yml" >&2
    exit 1
  fi
  echo ">> CodeQL is still scanning ${HEAD_SHA:0:10} (check $i of $ATTEMPTS)"
  [[ "$i" -lt "$ATTEMPTS" ]] && sleep "$INTERVAL"
done
if [[ -z "$SCANNED" ]]; then
  echo "error: CodeQL has not finished on ${HEAD_SHA:0:10}. Refusing; run this again later." >&2
  exit 1
fi

OPEN="$(ask --paginate "repos/$SLUG/code-scanning/alerts?state=open&ref=refs/heads/main&per_page=100" \
  --jq '.[] | "#\(.number) \(.rule.id) \(.most_recent_instance.location.path):\(.most_recent_instance.location.start_line)"')" || exit 3
if [[ -n "$OPEN" ]]; then
  echo "error: code scanning has open alerts. Fix them, or dismiss each with a reason:" >&2
  printf '%s\n' "$OPEN" | sed 's/^/       /' >&2
  echo "       https://github.com/$SLUG/security/code-scanning" >&2
  exit 1
fi
echo ">> CodeQL clean: scan of ${SCANNED:0:10} covers ${HEAD_SHA:0:10}, no open alerts."
