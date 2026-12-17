#!/usr/bin/env sh
set -eu

SERVER_BIN="${PLAYER_SERVER_BIN:-target/debug/player-server}"
if [ ! -x "$SERVER_BIN" ]; then
    echo "Missing executable $SERVER_BIN (run cargo build --locked -p player-server)" >&2
    exit 1
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/player-server-ops.XXXXXX")"
SERVER_PID=""

cleanup() {
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill -TERM "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

free_port() {
    python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

wait_healthy() {
    url="$1"
    i=0
    while [ "$i" -lt 100 ]; do
        if curl -fsS -o /dev/null "$url/health" 2>/dev/null; then
            return 0
        fi
        if ! kill -0 "$SERVER_PID" 2>/dev/null; then
            return 1
        fi
        sleep 0.1
        i=$((i + 1))
    done
    return 1
}

DB="$TMP_DIR/server.sqlite3"
BACKUP="$TMP_DIR/backup.sqlite3"
LOG1="$TMP_DIR/server1.log"
LOG2="$TMP_DIR/server2.log"
HEADERS="$TMP_DIR/headers.txt"
PASSWORD="ops-test-password-12345"

export PLAYER_SERVER_DB="$DB"

# 1. Migrations: 0 -> 3, then idempotent 3 -> 3
MIGRATE1="$("$SERVER_BIN" migrate)"
MIGRATE2="$("$SERVER_BIN" migrate)"
python3 - "$MIGRATE1" "$MIGRATE2" <<'PY'
import json, sys
m1 = json.loads(sys.argv[1])
m2 = json.loads(sys.argv[2])
assert m1["from_version"] == 0 and m1["to_version"] == 3 and m1["applied"] == 3, m1
assert m2["from_version"] == 3 and m2["to_version"] == 3 and m2["applied"] == 0, m2
PY

# 2. Start server on free loopback port
PORT1="$(free_port)"
ADDR1="127.0.0.1:$PORT1"
URL1="http://$ADDR1"
PLAYER_SERVER_ADDR="$ADDR1" PLAYER_SERVER_LOGIN_FAILURE_LIMIT=2 "$SERVER_BIN" serve >"$TMP_DIR/stdout1.log" 2>"$LOG1" &
SERVER_PID="$!"
wait_healthy "$URL1"

# 3. Verify /health returns 204 + security/trace headers
STATUS="$(curl -sS -D "$HEADERS" -o /dev/null -w '%{http_code}' "$URL1/health")"
[ "$STATUS" = "204" ]
python3 - "$HEADERS" <<'PY'
import sys
raw = open(sys.argv[1], "r", encoding="utf-8").read().lower()
for needle in [
    "cache-control: no-store",
    "x-content-type-options: nosniff",
    "x-frame-options: deny",
    "referrer-policy: no-referrer",
    "x-request-id:",
]:
    assert needle in raw, f"Missing header {needle!r} in:\n{raw}"
PY

# 4. Register account and write initial like
REG_JSON="$(curl -fsS -X POST "$URL1/v1/accounts" \
    -H "Content-Type: application/json" \
    -d "{\"login\":\"opsuser\",\"password\":\"$PASSWORD\"}")"
TOKEN="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["token"])' "$REG_JSON")"
[ "${#TOKEN}" = "64" ]

curl -fsS -X POST "$URL1/v2/likes/changes" \
    -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/json" \
    -d '{"base_revision":0,"changes":[{"op":"like","track":{"service":"yandex_music","track_id":"dQw4w9WgXcQ","title":"Before Backup","artist":"Tester"}}]}' >/dev/null

# 5. Online backup while server is serving + read-only check
BACKUP_JSON="$("$SERVER_BIN" backup "$BACKUP")"
CHECK_JSON="$(PLAYER_SERVER_DB="$BACKUP" "$SERVER_BIN" check)"
python3 - "$BACKUP_JSON" "$CHECK_JSON" <<'PY'
import json, sys
b = json.loads(sys.argv[1])
c = json.loads(sys.argv[2])
assert b["accounts"] == 1 and b["likes"] == 1, b
assert c["integrity"] == "ok" and c["accounts"] == 1 and c["likes"] == 1 and c["active_sessions"] == 1, c
PY

# 6. Mutate live DB and revoke sessions; confirm token becomes 401
curl -fsS -X POST "$URL1/v2/likes/changes" \
    -H "Authorization: Bearer $TOKEN" \
    -H "Content-Type: application/json" \
    -d '{"base_revision":1,"changes":[{"op":"like","track":{"service":"spotify","track_id":"after123","title":"After Backup","artist":"Tester"}}]}' >/dev/null

REVOKE_JSON="$("$SERVER_BIN" revoke-sessions opsuser)"
python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["revoked_sessions"]==1, d' "$REVOKE_JSON"
REVOKED_CODE="$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $TOKEN" "$URL1/v1/likes")"
[ "$REVOKED_CODE" = "401" ]

# 7. Graceful shutdown via SIGTERM
kill -TERM "$SERVER_PID"
wait "$SERVER_PID"
SERVER_PID=""

# 8. Refuse overwrite without --force, then restore with --force
if "$SERVER_BIN" restore "$BACKUP" >/dev/null 2>&1; then
    echo "Expected restore without --force to fail" >&2
    exit 1
fi
RESTORE_JSON="$("$SERVER_BIN" restore "$BACKUP" --force)"
python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["accounts"]==1 and d["likes"]==1, d' "$RESTORE_JSON"

# 9. Restart server on restored DB and confirm pre-mutation state & session
PORT2="$(free_port)"
ADDR2="127.0.0.1:$PORT2"
URL2="http://$ADDR2"
PLAYER_SERVER_ADDR="$ADDR2" PLAYER_SERVER_LOGIN_FAILURE_LIMIT=2 "$SERVER_BIN" serve >"$TMP_DIR/stdout2.log" 2>"$LOG2" &
SERVER_PID="$!"
wait_healthy "$URL2"

LIKES_JSON="$(curl -fsS -H "Authorization: Bearer $TOKEN" "$URL2/v1/likes")"
python3 - "$LIKES_JSON" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
assert d["revision"] == 1, d
assert len(d["tracks"]) == 1 and d["tracks"][0]["title"] == "Before Backup", d
PY

# 10. Trigger login-failure brute-force limit (429 + Retry-After)
for _ in 1 2; do
    CODE="$(curl -sS -o /dev/null -w '%{http_code}' -X POST "$URL2/v1/session" \
        -H "Content-Type: application/json" \
        -d '{"login":"opsuser","password":"wrong-password-attempt"}')"
    [ "$CODE" = "401" ]
done
RL_HEADERS="$TMP_DIR/rl_headers.txt"
RL_CODE="$(curl -sS -D "$RL_HEADERS" -o /dev/null -w '%{http_code}' -X POST "$URL2/v1/session" \
    -H "Content-Type: application/json" \
    -d "{\"login\":\"opsuser\",\"password\":\"$PASSWORD\"}")"
[ "$RL_CODE" = "429" ]
grep -qi '^retry-after:' "$RL_HEADERS"

# 11. Graceful shutdown and prune check
kill -TERM "$SERVER_PID"
wait "$SERVER_PID"
SERVER_PID=""
PRUNE_JSON="$("$SERVER_BIN" prune)"
python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert "expired_sessions_removed" in d, d' "$PRUNE_JSON"

# 12. Audit structured JSONL logs for validity, expected events, and zero leaked secrets
python3 - "$LOG1" "$LOG2" "$PASSWORD" "$TOKEN" <<'PY'
import json, sys
logs = [open(sys.argv[1], encoding="utf-8").read(), open(sys.argv[2], encoding="utf-8").read()]
secrets = [sys.argv[3], sys.argv[4]]
for idx, raw in enumerate(logs, 1):
    for secret in secrets:
        assert secret not in raw, f"Secret leaked in log {idx}"
    events = []
    for line in raw.splitlines():
        obj = json.loads(line)
        assert "ts" in obj and "level" in obj and "event" in obj, obj
        events.append(obj["event"])
    for expected in ("server.start", "http.request", "server.shutdown_start", "server.shutdown_complete"):
        assert expected in events, f"Missing {expected} in log {idx}: {events}"
    for line in raw.splitlines():
        obj = json.loads(line)
        if obj["event"] == "server.shutdown_complete":
            assert obj["checkpoint_ok"] is True, obj
PY

echo "test-server-ops: ok"
