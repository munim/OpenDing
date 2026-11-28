# Import & Export (Backup JSON, Things 3, Todoist & Markdown)

Your data always belongs to you. OpenDing provides lossless portable JSON export/import, a strictly read-only Things 3 SQLite migration CLI, Todoist CSV/JSON import, and Markdown import/export.

---

## Supported Formats & Endpoints

| Endpoint | Method | Description |
| --- | --- | --- |
| `/api/v1/export/json` | `GET` | Export your complete workspace as lossless `opending-backup-v1` JSON |
| `/api/v1/export/markdown` | `GET` | Export Areas, Projects, Headings, Tasks, checklists, and notes as clean Markdown |
| `/api/v1/import/preview` | `POST` | Dry-run parser returning counts (areas, projects, headings, tasks, checklists, tags, skipped) and warnings without mutating state |
| `/api/v1/import/commit` | `POST` | Atomically validate ACLs and commit imported operations into the sync op-log (max payload size: **16 MiB**) |

Supported `format` values on `/api/v1/import/preview` and `/api/v1/import/commit`:

- `opending_json` — Lossless `opending-backup-v1` portable backup JSON
- `things3_json` — Normalized Things 3 JSON export
- `todoist_json` — Todoist Sync/Backup JSON export
- `todoist_csv` — Todoist project CSV export
- `markdown` — Task lists (`- [ ]` / `- [x]`) with Markdown headings mapped to Projects/Headings

Supported conflict `mode` values:

- `merge` (default) — Deterministically remaps imported UUIDs so imported items never collide with existing workspace entities.
- `replace` — Preserves deterministic source UUIDs (ideal when restoring an `opending-backup-v1.json` export into a clean account).

---

## 1. Lossless Portable JSON (`opending-backup-v1.json`)

Export your entire workspace (Areas, Projects, Headings, Tasks, Checklists, Tags, Repeat Rules, Personal Today Overlay plans, ExternalRefs):

```bash
curl -fsS -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  https://tasks.example.com/api/v1/export/json \
  -o opending-backup-v1.json
```

Preview and commit an import via REST (or upload directly in **Settings -> Data -> Import**):

```bash
python3 - <<'PY'
import json, os, urllib.request

content = open("opending-backup-v1.json", "r", encoding="utf-8").read()
payload = json.dumps({
    "format": "opending_json",
    "mode": "merge",
    "content": content,
}).encode("utf-8")

req = urllib.request.Request(
    f"{os.environ['OPENDING_SERVER_URL']}/api/v1/import/preview",
    data=payload,
    headers={
        "Authorization": f"Bearer {os.environ['OPENDING_TOKEN']}",
        "Content-Type": "application/json",
    },
    method="POST",
)
print(urllib.request.urlopen(req).read().decode())
PY
```

Change `/api/v1/import/preview` to `/api/v1/import/commit` once the dry-run summary looks right.

---

## 2. Things 3 Migration (`opending import-things3`)

OpenDing's CLI reads a **copy** of your Things 3 SQLite database strictly **read-only** (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`) and inspects schema columns dynamically via `PRAGMA table_info(...)` so future Things 3 schema additions never crash the importer.

### Step 1: Copy Your Things 3 Database (Never Point Directly at Live Data)

On macOS, copy `main.sqlite` from Things 3's container to a temporary working directory:

```bash
cp ~/Library/Group\ Containers/JLMPQHK86H.com.culturedcode.ThingsMac/ThingsData-*/Things\ Database.thingsdatabase/main.sqlite \
  ./things3-copy.sqlite
```

### Step 2: Dry-Run Preview

```bash
opending import-things3 ./things3-copy.sqlite --dry-run
```

Inspect the printed counts (`areas`, `projects`, `headings`, `tasks`, `checklist items`, `tags`, `skipped`) and any warnings.

### Step 3: Export to Portable JSON or Commit Directly to OpenDing

```bash
# Option A: Convert to lossless opending-backup-v1.json for inspection or Web UI upload
opending import-things3 ./things3-copy.sqlite --output-json ./things3-backup.json

# Option B: Commit directly to your OpenDing server (uses OPENDING_SERVER_URL / OPENDING_TOKEN if omitted)
opending import-things3 ./things3-copy.sqlite \
  --server https://tasks.example.com \
  --token "${OPENDING_TOKEN}" \
  --mode merge
```

The `--token` PAT requires the `write_tasks` scope.

---

## 3. Todoist CSV & JSON Import

- **Todoist CSV**: Export any project as CSV from Todoist, then upload in **Settings -> Data -> Import** (or `POST /api/v1/import/preview` & `/commit` with `"format": "todoist_csv"`). Sections map to Headings, indented rows map to tasks/checklists, and due dates/labels are preserved.
- **Todoist JSON**: Upload a Todoist Sync JSON dump with `"format": "todoist_json"` to migrate projects, sections, labels, tasks, and notes in one pass.

---

## 4. Markdown Import & Export

### Export Workspace to Markdown

```bash
curl -fsS -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  https://tasks.example.com/api/v1/export/markdown \
  -o opending-export.md
```

### Import Markdown Checklists

Submit Markdown files with `# Project`, `## Heading`, `- [ ] Open task`, and `- [x] Completed task` via **Settings -> Data -> Import** or `POST /api/v1/import/commit` with `"format": "markdown"`.
