#!/usr/bin/env bash
# brain-server — the operator's morning check (E3).
#
# Run this BEFORE opening the console. It answers one question: did the
# system come back CORRECT, not merely back up.
#
#   1. is the store structurally sound (PRAGMA integrity_check)?
#   2. is the audit chain intact?
#   3. was the LAST shutdown clean, or was the process killed?
#
# Exit 0 = PASS. Non-zero = FAIL, with the reason on stdout.
set -uo pipefail

BIN="${BRAIN_BIN:-/usr/local/bin/brain}"
DB="${BRAIN_DB_PATH:-/var/lib/brain-server/brain.db}"
STAMP="${BRAIN_STAMP:-/var/lib/brain-server/.shutdown-clean}"

pass() { printf '  [ok]   %s\n' "$1"; }
fail() { printf '  [FAIL] %s\n' "$1"; FAILED=1; }
FAILED=0

printf 'brain-server clean-cycle check — %s\n' "$(date -Is)"
printf '  db:   %s\n' "$DB"
printf '  bin:  %s\n\n' "$BIN"

[ -f "$DB" ] || { fail "no database at $DB — nothing to check"; exit 1; }

# SQLite creates -wal and -shm beside the store while a connection is open,
# and the reads below leave them there (measured 2026-12-19, SQLite 3.54.0: a
# clean `PRAGMA integrity_check` leaves a 0-byte -wal and a 32 KiB -shm). They
# belong to whoever runs this check — root, on a default install — and the
# service runs as its own user, which cannot write them: the next start fails.
# When this check is what brought the pair into being, it hands the pair to
# the store's owner. It never deletes it: a server that started while the
# check ran owns its own -wal, and an unlinked WAL loses what it holds.
wal_owner_fixed=0
fix_wal_owner() {
  [ "$wal_owner_fixed" = 0 ] || return 0
  wal_owner_fixed=1
  [ "$WAL_ABSENT" = 1 ] && [ -e "$DB-wal" ] || return 0
  owner="$(stat -c '%u:%g' "$DB" 2>/dev/null || stat -f '%u:%g' "$DB")" || return 0
  chown "$owner" "$DB-wal" "$DB-shm" 2>/dev/null \
    || fail "the store's -wal and -shm belong to another user; the service cannot open its store on them — chown them to $owner"
}
WAL_ABSENT=0
[ -e "$DB-wal" ] || [ -e "$DB-shm" ] || WAL_ABSENT=1
trap fix_wal_owner EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# (1) structural integrity
if command -v sqlite3 >/dev/null 2>&1; then
  RES=$(sqlite3 "$DB" 'PRAGMA integrity_check;' 2>&1)
  if [ "$RES" = "ok" ]; then
    pass "integrity_check: ok"
  else
    fail "integrity_check: $RES"
  fi
  # (E4) the storage invariant. A local block filesystem reaches 'wal'; a
  # network filesystem silently does not, and the server now refuses to start
  # on one. Reporting it here tells you BEFORE you restart the service.
  MODE=$(sqlite3 "$DB" 'PRAGMA journal_mode;' 2>&1)
  if [ "$MODE" = "wal" ] || [ "$MODE" = "memory" ]; then
    pass "journal_mode: $MODE"
  else
    fail "journal_mode: $MODE — NOT wal. This volume cannot do write-ahead logging. Move the data to a local block filesystem (ext4/xfs); a network filesystem cannot provide the advisory locking and shared memory WAL requires (sqlite.org/lockingv3.html §6.0)."
  fi
else
  printf '  [skip] sqlite3 not installed — integrity and journal mode not checked\n'
fi

# (2) the audit-chain anchor: `brain anchor` prints a fresh anchor line for
#     the operator to keep off-host. The check requires the command to
#     succeed; it compares nothing against an earlier record
#     (docs/clean-cycle.md). The line is printed, because it is the thing to
#     record: it used to go to a file that was deleted with it. That file is
#     mktemp's, under /tmp itself — on a root run an inherited TMPDIR can
#     point into the invoking user's space.
if [ -x "$BIN" ]; then
  if OUT="$(mktemp /tmp/brain-anchor.XXXXXX)"; then
    if "$BIN" anchor --db "$DB" >"$OUT" 2>&1; then
      pass "anchor fingerprint below (record it OFF-HOST — paper, password manager, second machine)"
      sed 's/^/          /' "$OUT"
    else
      fail "anchor failed: $(tail -1 "$OUT")"
    fi
    rm -f "$OUT"
  else
    fail "could not create a private file for the anchor output (mktemp /tmp/brain-anchor.XXXXXX)"
  fi
else
  printf '  [skip] %s not found — audit chain not verified\n' "$BIN"
fi

# (3) the last shutdown. This is the signal that turns a three-week-later
# mystery into a message at 08:00.
if [ -f "$STAMP" ]; then
  pass "last shutdown was CLEAN ($(cat "$STAMP"))"
else
  fail "no clean-shutdown stamp at $STAMP — the previous process was KILLED, not stopped. The database recovers its WAL automatically, but expect a slower first query and investigate what killed it."
fi

fix_wal_owner

printf '\n'
if [ "$FAILED" -eq 0 ]; then
  printf 'RESULT: PASS — safe to serve.\n'
  exit 0
fi
printf 'RESULT: FAIL — resolve the above before serving.\n'
exit 1
