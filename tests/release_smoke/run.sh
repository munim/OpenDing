#!/usr/bin/env bash
set -euo pipefail

# OpenDing v1.0 Black-Box Docker Release Smoke Gate
#
# Builds (unless OPENDING_IMAGE is set) and boots the hardened production Docker
# container, then runs end-to-end verification across probes, admin CLI, sync +
# sharing Personal Today Overlay isolation, REST capture, Email-to-Inbox,
# outbound .ics, scoped MCP, hot backup/verify/restore, and Playwright UI smoke.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

RUN_ID="smoke-$$-$(date +%s)"
IMAGE="${OPENDING_IMAGE:-opending:release-smoke}"
CONTAINER_NAME="opending-${RUN_ID}"
VOLUME_NAME="opending-data-${RUN_ID}"

METRICS_TOKEN="smoke-metrics-bearer-token-9f8e7d6c5b4a"
SECRET_KEY="0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
BACKUP_KEY="fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"

cleanup() {
  local exit_code=$?
  set +e
  if docker ps -a --format '{{.Names}}' 2>/dev/null | grep -qx "${CONTAINER_NAME}"; then
    if [[ ${exit_code} -ne 0 ]]; then
      echo "--- Container logs (${CONTAINER_NAME}) ---" >&2
      docker logs --tail 60 "${CONTAINER_NAME}" >&2 || true
    fi
    docker rm -f "${CONTAINER_NAME}" >/dev/null 2>&1 || true
  fi
  if docker volume ls --format '{{.Name}}' 2>/dev/null | grep -qx "${VOLUME_NAME}"; then
    docker volume rm -f "${VOLUME_NAME}" >/dev/null 2>&1 || true
  fi
  exit "${exit_code}"
}
trap cleanup EXIT

pick_free_port() {
  python3 -c '
import socket
with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
    s.bind(("127.0.0.1", 0))
    print(s.getsockname()[1])
'
}

HOST_PORT="${OPENDING_SMOKE_PORT:-$(pick_free_port)}"
BASE_URL="http://127.0.0.1:${HOST_PORT}"

echo "==> [0/9] Preparing Docker image (${IMAGE})"
if [[ -z "${OPENDING_IMAGE:-}" ]]; then
  if docker buildx version >/dev/null 2>&1; then
    docker build -t "${IMAGE}" "${REPO_ROOT}"
  else
    DAEMON_ARCH="$(docker info --format '{{.Architecture}}')"
    case "${DAEMON_ARCH}" in
      aarch64|arm64) TARGET_ARCH="arm64" ;;
      x86_64|amd64)  TARGET_ARCH="amd64" ;;
      *)             TARGET_ARCH="${DAEMON_ARCH}" ;;
    esac
    docker build \
      --build-arg "BUILDPLATFORM=linux/${TARGET_ARCH}" \
      --build-arg "TARGETARCH=${TARGET_ARCH}" \
      -t "${IMAGE}" "${REPO_ROOT}"
  fi
fi

echo "==> Booting hardened container ${CONTAINER_NAME} on ${BASE_URL}"
docker volume create "${VOLUME_NAME}" >/dev/null

docker run -d \
  --name "${CONTAINER_NAME}" \
  --read-only \
  --user 10001:10001 \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --tmpfs /tmp \
  -v "${VOLUME_NAME}:/data" \
  -p "127.0.0.1:${HOST_PORT}:8080" \
  -e "OPENDING_PUBLIC_URL=${BASE_URL}" \
  -e "OPENDING_SIGNUP_POLICY=invite_only" \
  -e "OPENDING_METRICS_TOKEN=${METRICS_TOKEN}" \
  -e "OPENDING_SECRET_KEY=${SECRET_KEY}" \
  -e "OPENDING_BACKUP_LOCAL_DIR=/data/backups" \
  -e "OPENDING_BACKUP_ENCRYPTION_KEY=${BACKUP_KEY}" \
  "${IMAGE}" >/dev/null

echo "==> Waiting for ${BASE_URL}/readyz"
for _ in $(seq 1 60); do
  if curl -fsS "${BASE_URL}/readyz" >/dev/null 2>&1; then
    break
  fi
  sleep 0.5
done

echo "==> [1/9] Verifying /healthz, /readyz, and authenticated /metrics"
python3 - "${BASE_URL}" "${METRICS_TOKEN}" <<'PY'
import json, sys, urllib.error, urllib.request

base_url, metrics_token = sys.argv[1], sys.argv[2]

with urllib.request.urlopen(f"{base_url}/healthz", timeout=10) as r:
    assert r.status == 200, f"/healthz status={r.status}"
    h = json.loads(r.read().decode())
    assert h["status"] == "ok", h
    assert isinstance(h.get("version"), str) and h["version"], h
    assert isinstance(h.get("uptime_s"), int), h

with urllib.request.urlopen(f"{base_url}/readyz", timeout=10) as r:
    assert r.status == 200, f"/readyz status={r.status}"
    rd = json.loads(r.read().decode())
    assert rd["database"] == "ok", rd

try:
    urllib.request.urlopen(f"{base_url}/metrics", timeout=10)
    raise AssertionError("/metrics without token must return 401")
except urllib.error.HTTPError as e:
    assert e.code == 401, f"expected 401 on unauthenticated /metrics, got {e.code}"

req = urllib.request.Request(
    f"{base_url}/metrics",
    headers={"Authorization": f"Bearer {metrics_token}"},
)
with urllib.request.urlopen(req, timeout=10) as r:
    assert r.status == 200, f"/metrics status={r.status}"
    body = r.read().decode()
    assert "# HELP" in body or "opending_" in body, f"unexpected metrics output: {body[:200]}"

print("    OK: /healthz, /readyz, /metrics (401 unauth -> 200 Bearer)")
PY

echo "==> [2/9] Provisioning Alice & Bob via admin CLI + testing admin invite create"
ALICE_PASS="AliceSmokePassphrase!2026"
BOB_PASS="BobSmokePassphrase!2026"

printf '%s\n' "${ALICE_PASS}" | docker exec -i "${CONTAINER_NAME}" \
  opending-server admin user create \
    --email alice@example.com \
    --name "Alice Smoke" \
    --role admin \
    --password-stdin >/dev/null

printf '%s\n' "${BOB_PASS}" | docker exec -i "${CONTAINER_NAME}" \
  opending-server admin user create \
    --email bob@example.com \
    --name "Bob Smoke" \
    --role user \
    --password-stdin >/dev/null

INVITE_OUT="$(docker exec "${CONTAINER_NAME}" \
  opending-server admin invite create --uses 1 --expires 7d)"
if ! grep -q "od_inv_" <<<"${INVITE_OUT}"; then
  echo "ERROR: admin invite create did not emit an od_inv_ token: ${INVITE_OUT}" >&2
  exit 1
fi
echo "    OK: Alice & Bob created; admin invite token issued"

echo "==> [3-7/9] Exercising Auth, Sync, Personal Today Overlay, REST, Email, Outbound .ics & MCP"
python3 - "${BASE_URL}" "${ALICE_PASS}" "${BOB_PASS}" <<'PY'
import datetime, json, sys, urllib.error, urllib.request, uuid

base_url, alice_pass, bob_pass = sys.argv[1], sys.argv[2], sys.argv[3]


def http_json(method, path, body=None, headers=None, expected_status=None):
    hdrs = {"Origin": base_url}
    if headers:
        hdrs.update(headers)
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(f"{base_url}{path}", data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=15) as r:
            raw = r.read().decode("utf-8")
            status = r.status
            resp_headers = r.headers
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        status = e.code
        resp_headers = e.headers
    if expected_status is not None:
        if isinstance(expected_status, tuple):
            assert status in expected_status, f"{method} {path} -> {status} (expected {expected_status}): {raw}"
        else:
            assert status == expected_status, f"{method} {path} -> {status} (expected {expected_status}): {raw}"
    parsed = json.loads(raw) if raw.strip().startswith(("{", "[")) else raw
    return status, parsed, resp_headers


def login_and_mint_pat(email, password, pat_name, scopes):
    _, data, hdrs = http_json(
        "POST",
        "/api/v1/auth/login",
        {"email": email, "password": password},
        expected_status=200,
    )
    user_id = data["user"]["id"]
    set_cookie = hdrs.get("Set-Cookie", "")
    cookie = set_cookie.split(";", 1)[0]
    assert cookie.startswith("opending_session="), f"missing session cookie: {set_cookie}"

    _, tok, _ = http_json(
        "POST",
        "/api/v1/tokens",
        {"name": pat_name, "scopes": scopes},
        headers={"Cookie": cookie},
        expected_status=(200, 201),
    )
    return user_id, cookie, tok["token"]


# Login Alice & Bob and mint scoped PATs
alice_id, alice_cookie, alice_pat = login_and_mint_pat(
    "alice@example.com",
    alice_pass,
    "alice-full",
    ["read", "capture_inbox", "write_tasks", "sync", "webhooks"],
)
bob_id, bob_cookie, bob_pat = login_and_mint_pat(
    "bob@example.com",
    bob_pass,
    "bob-full",
    ["read", "capture_inbox", "write_tasks", "sync"],
)

# Mint dedicated capture_inbox-only PAT and scoped MCP PAT for Alice
_, cap_tok, _ = http_json(
    "POST",
    "/api/v1/tokens",
    {"name": "alice-capture", "scopes": ["capture_inbox"]},
    headers={"Cookie": alice_cookie},
    expected_status=(200, 201),
)
alice_capture_pat = cap_tok["token"]

_, mcp_tok, _ = http_json(
    "POST",
    "/api/v1/tokens",
    {"name": "alice-mcp", "scopes": ["mcp", "read", "capture_inbox", "write_tasks"]},
    headers={"Cookie": alice_cookie},
    expected_status=(200, 201),
)
alice_mcp_pat = mcp_tok["token"]

alice_auth = {"Authorization": f"Bearer {alice_pat}"}
bob_auth = {"Authorization": f"Bearer {bob_pat}"}
cap_auth = {"Authorization": f"Bearer {alice_capture_pat}"}
mcp_auth = {"Authorization": f"Bearer {alice_mcp_pat}"}

# [3/9] Sync push/pull/snapshot + Shared Project + Personal Today Overlay isolation
project_id = str(uuid.uuid4())
shared_task_id = str(uuid.uuid4())
today_iso = datetime.datetime.now(datetime.timezone.utc).date().isoformat()
now_ms = int(datetime.datetime.now(datetime.timezone.utc).timestamp() * 1000)

_, push_resp, _ = http_json(
    "POST",
    "/api/v1/sync/push",
    {
        "protocol_version": 1,
        "device_id": "smoke-alice",
        "ops": [
            {
                "protocol_version": 1,
                "op_id": str(uuid.uuid4()),
                "actor_id": alice_id,
                "actor_type": "human",
                "timestamp_ms": now_ms,
                "client_seq": 1,
                "action": {
                    "type": "create_project",
                    "project_id": project_id,
                    "title": "Shared Smoke Project",
                    "notes": "",
                    "area_id": None,
                    "planning": "active",
                    "deadline": None,
                    "tag_ids": [],
                },
            },
            {
                "protocol_version": 1,
                "op_id": str(uuid.uuid4()),
                "actor_id": alice_id,
                "actor_type": "human",
                "timestamp_ms": now_ms + 1,
                "client_seq": 2,
                "action": {
                    "type": "create_task",
                    "task_id": shared_task_id,
                    "title": "Shared Overlay Test Task",
                    "notes": "Verify Personal Today Overlay isolation",
                    "processing": "processed",
                    "parent": {
                        "project": {"project_id": project_id, "heading_id": None}
                    },
                    "deadline": None,
                    "effort_minutes": 15,
                    "assignee_id": None,
                    "source_url": None,
                    "tag_ids": [],
                },
            },
            {
                "protocol_version": 1,
                "op_id": str(uuid.uuid4()),
                "actor_id": alice_id,
                "actor_type": "human",
                "timestamp_ms": now_ms + 2,
                "client_seq": 3,
                "action": {
                    "type": "assign_personal_plan",
                    "user_id": alice_id,
                    "task_id": shared_task_id,
                    "planning": {"scheduled": today_iso},
                    "evening_intent": False,
                    "today_order": "unchanged",
                },
            },
        ],
    },
    headers=alice_auth,
    expected_status=200,
)
assert all(ack["status"] == "applied" for ack in push_resp["acks"]), push_resp

_, pull_resp, _ = http_json(
    "GET", "/api/v1/sync/pull?since=0&limit=50", headers=alice_auth, expected_status=200
)
assert len(pull_resp["ops"]) >= 3, pull_resp

_, snap_alice, _ = http_json(
    "GET", "/api/v1/sync/snapshot", headers=alice_auth, expected_status=200
)
assert any(t["id"] == shared_task_id for t in snap_alice["entities"]["tasks"]), snap_alice

# Share project from Alice -> Bob via token invite + accept
_, inv_resp, _ = http_json(
    "POST",
    f"/api/v1/shares/project/{project_id}/invites",
    {"role": "editor", "max_uses": 1, "expires_in_secs": 3600},
    headers=alice_auth,
    expected_status=(200, 201),
)
assert inv_resp["kind"] == "token_invite", inv_resp
share_token = inv_resp["token"]

_, accept_resp, _ = http_json(
    "POST",
    f"/api/v1/shares/invites/{share_token}/accept",
    {},
    headers=bob_auth,
    expected_status=200,
)
assert accept_resp["grant"]["user_id"] == bob_id, accept_resp

# Confirm Bob sees the shared task in snapshot...
_, snap_bob, _ = http_json(
    "GET", "/api/v1/sync/snapshot", headers=bob_auth, expected_status=200
)
assert any(t["id"] == shared_task_id for t in snap_bob["entities"]["tasks"]), (
    "Bob should see shared project task in snapshot"
)


def extract_task_ids(view_payload):
    ids = set()
    def walk(obj):
        if isinstance(obj, dict):
            if "task_id" in obj and isinstance(obj["task_id"], str):
                ids.add(obj["task_id"])
            if "task" in obj and isinstance(obj["task"], dict) and "id" in obj["task"]:
                ids.add(obj["task"]["id"])
            for v in obj.values():
                walk(v)
        elif isinstance(obj, list):
            for v in obj:
                walk(v)
    walk(view_payload)
    return ids


# ...AND confirm Personal Today Overlay isolation: Alice Today has it, Bob Today does NOT!
_, alice_today, _ = http_json(
    "GET", "/api/v1/views/today", headers=alice_auth, expected_status=200
)
_, bob_today, _ = http_json(
    "GET", "/api/v1/views/today", headers=bob_auth, expected_status=200
)
assert shared_task_id in extract_task_ids(alice_today), f"missing in Alice Today: {alice_today}"
assert shared_task_id not in extract_task_ids(bob_today), f"LEAKED into Bob Today: {bob_today}"
print("    OK [3/9]: Sync push/pull/snapshot + shared Project Personal Today Overlay isolation")

# [4/9] REST POST /api/v1/inbox/capture (capture_inbox PAT) + GET /api/v1/views/inbox
_, cap_resp, _ = http_json(
    "POST",
    "/api/v1/inbox/capture",
    {
        "title": "REST Smoke Capture Task #release",
        "notes": "Captured via scoped capture_inbox PAT",
    },
    headers={**cap_auth, "Idempotency-Key": str(uuid.uuid4())},
    expected_status=201,
)
rest_task_id = cap_resp["task_id"]

_, alice_inbox, _ = http_json(
    "GET", "/api/v1/views/inbox", headers=alice_auth, expected_status=200
)
assert rest_task_id in extract_task_ids(alice_inbox), f"REST capture missing from inbox: {alice_inbox}"
print("    OK [4/9]: REST POST /api/v1/inbox/capture + GET /api/v1/views/inbox")

# [5/9] Email-to-Inbox webhook + Message-ID deduplication
_, rot_email, _ = http_json(
    "POST",
    "/api/v1/integrations/email/rotate",
    {"label": "Smoke Email Inbox"},
    headers=alice_auth,
    expected_status=(200, 201),
)
email_slug = rot_email["secret_slug"]
msg_id = f"<smoke-{uuid.uuid4()}@example.com>"
email_payload = {
    "from": "sender@example.com",
    "subject": "Re: Smoke Email Captured Task #email",
    "text": "Forwarded email body for smoke test.",
    "message_id": msg_id,
}
_, eml_resp1, _ = http_json(
    "POST",
    f"/api/v1/inbound/email/{email_slug}",
    email_payload,
    expected_status=(200, 201),
)
assert eml_resp1["deduplicated"] is False, eml_resp1
email_task_id = eml_resp1["task_id"]

_, eml_resp2, _ = http_json(
    "POST",
    f"/api/v1/inbound/email/{email_slug}",
    email_payload,
    expected_status=(200, 201),
)
assert eml_resp2["deduplicated"] is True and eml_resp2["task_id"] == email_task_id, eml_resp2

_, alice_inbox_after_email, _ = http_json(
    "GET", "/api/v1/views/inbox", headers=alice_auth, expected_status=200
)
assert email_task_id in extract_task_ids(alice_inbox_after_email), "Email task missing in Inbox"
print("    OK [5/9]: Email-to-Inbox webhook ingestion + Message-ID deduplication")

# [6/9] Outbound .ics feed (public token auth without cookie/PAT)
_, rot_ics, _ = http_json(
    "POST",
    "/api/v1/calendar/outbound/rotate",
    {},
    headers=alice_auth,
    expected_status=(200, 201),
)
ics_token = rot_ics["token"]
with urllib.request.urlopen(f"{base_url}/api/v1/calendar/feed/{ics_token}.ics", timeout=10) as r:
    assert r.status == 200, f".ics status={r.status}"
    ics_body = r.read().decode("utf-8")
    assert "BEGIN:VCALENDAR" in ics_body and "END:VCALENDAR" in ics_body, ics_body[:200]
print("    OK [6/9]: Outbound .ics feed rotate + public VCALENDAR fetch")

# [7/9] Scoped MCP (/mcp): initialize, tools/list, capture_to_inbox, hard-delete rejection
_, mcp_init, _ = http_json(
    "POST",
    "/mcp",
    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
    headers=mcp_auth,
    expected_status=200,
)
assert "result" in mcp_init and "protocolVersion" in mcp_init["result"], mcp_init

_, mcp_tools, _ = http_json(
    "POST",
    "/mcp",
    {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
    headers=mcp_auth,
    expected_status=200,
)
tool_names = [t["name"] for t in mcp_tools["result"]["tools"]]
assert "capture_to_inbox" in tool_names, tool_names
assert not any("purge" in n or "hard_delete" in n for n in tool_names), tool_names

_, mcp_cap, _ = http_json(
    "POST",
    "/mcp",
    {
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "capture_to_inbox",
            "arguments": {"title": "MCP Agent Smoke Task #agent"},
        },
    },
    headers=mcp_auth,
    expected_status=200,
)
assert "result" in mcp_cap and not mcp_cap["result"].get("isError"), mcp_cap

_, mcp_del, _ = http_json(
    "POST",
    "/mcp",
    {
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {"name": "purge_trashed", "arguments": {"task_id": rest_task_id}},
    },
    headers=mcp_auth,
)
assert "error" in mcp_del, f"hard-delete tool must be rejected via MCP: {mcp_del}"
print("    OK [7/9]: MCP initialize, tools/list, capture_to_inbox, hard-delete blocked")
PY

echo "==> [8/9] Exercising encrypted hot SQLite backup now -> verify -> restore inside container"
BACKUP_NOW_OUT="$(docker exec "${CONTAINER_NAME}" opending-server backup now)"
echo "    ${BACKUP_NOW_OUT}"
BACKUP_FILE="$(sed -n 's/.*backup=\([^ ]*\).*/\1/p' <<<"${BACKUP_NOW_OUT}")"
if [[ -z "${BACKUP_FILE}" ]]; then
  echo "ERROR: failed to parse backup filename from: ${BACKUP_NOW_OUT}" >&2
  exit 1
fi

VERIFY_OUT="$(docker exec "${CONTAINER_NAME}" \
  opending-server backup verify "/data/backups/${BACKUP_FILE}")"
echo "    ${VERIFY_OUT}"

RESTORE_OUT="$(docker exec "${CONTAINER_NAME}" \
  opending-server backup restore "/data/backups/${BACKUP_FILE}" --target /data/restored-test.db)"
echo "    ${RESTORE_OUT}"

echo "==> [9/9] Running Playwright Desktop (1360x880) & Phone (390x844) smoke against ${BASE_URL}/"
node "${SCRIPT_DIR}/smoke_browser.mjs" "${BASE_URL}/"

echo ""
echo "PASS: OpenDing v1.0 end-to-end Docker release smoke gate succeeded (all 9 stages)."
