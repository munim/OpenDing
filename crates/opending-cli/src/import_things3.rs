//! Read-only Things 3 SQLite importer (`opending import-things3 <main.sqlite>`).
//!
//! Safety guarantees:
//! - Opens ONLY the user-supplied SQLite file path (never touches live Things 3 paths).
//! - Opens strictly with `OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX`.
//! - Inspects columns dynamically via `PRAGMA table_info(...)` so missing or newer
//!   Things 3 columns never crash.
//! - Supports `--dry-run` summary preview, `--output-json` lossless `PortableBackupV1`
//!   export, and `--server` + `--token` atomic commit via `POST /api/v1/import/commit`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Args, ValueEnum};
use opending_core::import_export::{
    ImportContext, ImportFormat, ImportMode, ImportPlan, ImportPreview, PortableBackupV1,
    TMAreaRow, TMAreaTagRow, TMChecklistItemRow, TMTagRow, TMTaskRow, TMTaskTagRow,
    Things3DateValue, Things3RawDump, import_things3_dump, utc_date_from_timestamp,
};
use opending_core::{
    ActionContext, ActionMetadata, ActorCapabilities, ActorId, ActorType, OpId, Timestamp, UserId,
    WorkspaceState, apply_action_with_context,
};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::capture::{CliError, SERVER_URL_ENV, TOKEN_ENV, validate_safe_url};

const HTTP_IMPORT_TIMEOUT: Duration = Duration::from_secs(30);

/// CLI conflict-handling mode for `opending import-things3`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum ImportModeArg {
    /// Deterministically remap UUIDs so imported items never collide with existing data.
    #[default]
    Merge,
    /// Preserve deterministic source UUIDs.
    Replace,
}

impl From<ImportModeArg> for ImportMode {
    fn from(value: ImportModeArg) -> Self {
        match value {
            ImportModeArg::Merge => Self::Merge,
            ImportModeArg::Replace => Self::Replace,
        }
    }
}

/// Arguments for `opending import-things3 <main.sqlite>`.
#[derive(Debug, Clone, Args)]
pub struct ImportThings3Args {
    /// Path to a user-supplied copy of Things 3 `main.sqlite` (opened strictly read-only).
    #[arg(value_name = "MAIN_SQLITE")]
    pub db_path: PathBuf,

    /// Print dry-run counts and warnings without writing files or committing to a server.
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Optional output path to write a lossless `opending-backup-v1` JSON file.
    #[arg(long, value_name = "FILE")]
    pub output_json: Option<PathBuf>,

    /// Optional OpenDing server base URL to commit via `POST /api/v1/import/commit`
    /// (falls back to `OPENDING_SERVER_URL`).
    #[arg(long, value_name = "URL")]
    pub server: Option<String>,

    /// Personal Access Token (PAT) with `write_tasks` scope for `--server`
    /// (falls back to `OPENDING_TOKEN`).
    #[arg(long, value_name = "PAT")]
    pub token: Option<String>,

    /// Conflict strategy (`merge` or `replace`).
    #[arg(long, value_enum, default_value_t = ImportModeArg::Merge)]
    pub mode: ImportModeArg,
}

/// Structured outcome returned by [`run_import_things3`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportThings3Outcome {
    /// Dry-run counts and warnings.
    pub preview: ImportPreview,
    /// Path written if `--output-json` was supplied (and not `--dry-run`).
    pub output_json: Option<PathBuf>,
    /// Number of server operations applied if `--server` commit succeeded.
    pub committed_ops: Option<usize>,
    /// Latest server sequence number if `--server` commit succeeded.
    pub latest_seq: Option<u64>,
    /// `true` when executed in `--dry-run` mode.
    pub dry_run: bool,
}

#[derive(Debug, Deserialize)]
struct ServerCommitResponse {
    applied_ops: usize,
    latest_seq: u64,
}

/// Opens a user-supplied Things 3 SQLite file STRICTLY read-only and extracts
/// normalized [`Things3RawDump`] rows by dynamically inspecting `PRAGMA table_info(...)`.
pub fn read_things3_sqlite_readonly(path: &Path) -> Result<Things3RawDump, CliError> {
    if !path.is_file() {
        return Err(CliError::InvalidArgument(format!(
            "Things 3 SQLite file does not exist or is not a regular file: {}",
            path.display()
        )));
    }

    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| {
        CliError::Protocol(format!(
            "failed to open Things 3 SQLite read-only at {}: {err}",
            path.display()
        ))
    })?;

    let mut dump = Things3RawDump::default();

    // Verify TMTask exists (required table for a valid Things 3 database).
    let task_cols = table_columns(&conn, "TMTask")?;
    if task_cols.is_empty() {
        return Err(CliError::InvalidArgument(format!(
            "{} does not appear to be a Things 3 database (missing TMTask table)",
            path.display()
        )));
    }

    let area_cols = table_columns(&conn, "TMArea")?;
    if !area_cols.is_empty() {
        dump.tm_areas = read_areas(&conn, &area_cols)?;
    }

    let tag_cols = table_columns(&conn, "TMTag")?;
    if !tag_cols.is_empty() {
        dump.tm_tags = read_tags(&conn, &tag_cols)?;
    }

    dump.tm_tasks = read_tasks(&conn, &task_cols)?;

    let checklist_cols = table_columns(&conn, "TMChecklistItem")?;
    if !checklist_cols.is_empty() {
        dump.tm_checklist_items = read_checklist_items(&conn, &checklist_cols)?;
    }

    let task_tag_cols = table_columns(&conn, "TMTaskTag")?;
    if !task_tag_cols.is_empty() {
        dump.tm_task_tags = read_task_tags(&conn, &task_tag_cols)?;
    }

    let area_tag_cols = table_columns(&conn, "TMAreaTag")?;
    if !area_tag_cols.is_empty() {
        dump.tm_area_tags = read_area_tags(&conn, &area_tag_cols)?;
    }

    Ok(dump)
}

/// Inspects available column names for a known Things 3 table via `PRAGMA table_info(...)`.
fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, CliError> {
    let sql = format!("PRAGMA table_info(\"{table}\")");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| CliError::Protocol(format!("PRAGMA table_info({table}) failed: {err}")))?;
    let mut cols = HashSet::new();
    let mut rows = stmt.query([]).map_err(|err| {
        CliError::Protocol(format!("PRAGMA table_info({table}) query failed: {err}"))
    })?;
    while let Some(row) = rows.next().map_err(|err| {
        CliError::Protocol(format!("PRAGMA table_info({table}) row failed: {err}"))
    })? {
        let name: String = row.get(1).map_err(|err| {
            CliError::Protocol(format!(
                "PRAGMA table_info({table}) column name error: {err}"
            ))
        })?;
        cols.insert(name);
    }
    Ok(cols)
}

fn col_or_null(cols: &HashSet<String>, candidates: &[&str]) -> String {
    for &name in candidates {
        if cols.contains(name) {
            return format!("\"{name}\"");
        }
    }
    "NULL".to_string()
}

fn read_areas(conn: &Connection, cols: &HashSet<String>) -> Result<Vec<TMAreaRow>, CliError> {
    if !cols.contains("uuid") || !cols.contains("title") {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT \"uuid\", \"title\", {}, {} FROM \"TMArea\"",
        col_or_null(cols, &["visible"]),
        col_or_null(cols, &["index"]),
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| CliError::Protocol(format!("failed to prepare TMArea query: {err}")))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TMAreaRow {
                uuid: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                title: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                visible: row.get::<_, Option<i64>>(2)?,
                index: row.get::<_, Option<i64>>(3)?,
            })
        })
        .map_err(|err| CliError::Protocol(format!("failed to query TMArea: {err}")))?;

    let mut out = Vec::new();
    for item in rows {
        let row = item.map_err(|err| CliError::Protocol(format!("TMArea row error: {err}")))?;
        if !row.uuid.is_empty() {
            out.push(row);
        }
    }
    Ok(out)
}

fn read_tags(conn: &Connection, cols: &HashSet<String>) -> Result<Vec<TMTagRow>, CliError> {
    if !cols.contains("uuid") || !cols.contains("title") {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT \"uuid\", \"title\", {}, {}, {} FROM \"TMTag\"",
        col_or_null(cols, &["parent"]),
        col_or_null(cols, &["shortcut"]),
        col_or_null(cols, &["index"]),
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| CliError::Protocol(format!("failed to prepare TMTag query: {err}")))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TMTagRow {
                uuid: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                title: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                parent: row.get::<_, Option<String>>(2)?,
                shortcut: row.get::<_, Option<String>>(3)?,
                index: row.get::<_, Option<i64>>(4)?,
            })
        })
        .map_err(|err| CliError::Protocol(format!("failed to query TMTag: {err}")))?;

    let mut out = Vec::new();
    for item in rows {
        let row = item.map_err(|err| CliError::Protocol(format!("TMTag row error: {err}")))?;
        if !row.uuid.is_empty() {
            out.push(row);
        }
    }
    Ok(out)
}

fn read_date_value(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<Things3DateValue>> {
    match row.get_ref(idx)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(n) => Ok(Some(Things3DateValue::Int(n))),
        ValueRef::Real(f) => Ok(Some(Things3DateValue::Float(f))),
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes).into_owned();
            if s.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(Things3DateValue::Iso(s)))
            }
        }
        ValueRef::Blob(_) => Ok(None),
    }
}

fn read_optional_f64(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<f64>> {
    match row.get_ref(idx)? {
        ValueRef::Null => Ok(None),
        ValueRef::Real(f) => Ok(Some(f)),
        ValueRef::Integer(i) => Ok(Some(i as f64)),
        _ => Ok(None),
    }
}

fn read_optional_string_or_blob_present(
    row: &rusqlite::Row<'_>,
    idx: usize,
) -> rusqlite::Result<Option<String>> {
    match row.get_ref(idx)? {
        ValueRef::Null => Ok(None),
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes).into_owned();
            if s.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(s))
            }
        }
        ValueRef::Blob(bytes) if !bytes.is_empty() => Ok(Some("binary_rule".to_string())),
        _ => Ok(None),
    }
}

fn read_tasks(conn: &Connection, cols: &HashSet<String>) -> Result<Vec<TMTaskRow>, CliError> {
    if !cols.contains("uuid") {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT \"uuid\", {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM \"TMTask\"",
        col_or_null(cols, &["type"]),
        col_or_null(cols, &["title"]),
        col_or_null(cols, &["notes"]),
        col_or_null(cols, &["status"]),
        col_or_null(cols, &["trashed"]),
        col_or_null(cols, &["start"]),
        col_or_null(cols, &["startDate"]),
        col_or_null(cols, &["startBucket"]),
        col_or_null(cols, &["deadline", "dueDate"]),
        col_or_null(cols, &["area"]),
        col_or_null(cols, &["project"]),
        col_or_null(cols, &["heading"]),
        col_or_null(cols, &["stopDate"]),
        col_or_null(cols, &["index"]),
        col_or_null(cols, &["todayIndex"]),
        col_or_null(cols, &["rt1_recurrenceRule"]),
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| CliError::Protocol(format!("failed to prepare TMTask query: {err}")))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TMTaskRow {
                uuid: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                task_type: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                title: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                notes: row.get::<_, Option<String>>(3)?,
                status: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                trashed: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                start: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                start_date: read_date_value(row, 7)?,
                start_bucket: row.get::<_, Option<i64>>(8)?,
                deadline: read_date_value(row, 9)?,
                area: row.get::<_, Option<String>>(10)?,
                project: row.get::<_, Option<String>>(11)?,
                heading: row.get::<_, Option<String>>(12)?,
                stop_date: read_optional_f64(row, 13)?,
                index: row.get::<_, Option<i64>>(14)?,
                today_index: row.get::<_, Option<i64>>(15)?,
                recurrence_rule: read_optional_string_or_blob_present(row, 16)?,
            })
        })
        .map_err(|err| CliError::Protocol(format!("failed to query TMTask: {err}")))?;

    let mut out = Vec::new();
    for item in rows {
        let row = item.map_err(|err| CliError::Protocol(format!("TMTask row error: {err}")))?;
        if !row.uuid.is_empty() {
            out.push(row);
        }
    }
    Ok(out)
}

fn read_checklist_items(
    conn: &Connection,
    cols: &HashSet<String>,
) -> Result<Vec<TMChecklistItemRow>, CliError> {
    if !cols.contains("uuid") || !cols.contains("task") || !cols.contains("title") {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT \"uuid\", \"task\", \"title\", {}, {} FROM \"TMChecklistItem\"",
        col_or_null(cols, &["status"]),
        col_or_null(cols, &["index"]),
    );
    let mut stmt = conn.prepare(&sql).map_err(|err| {
        CliError::Protocol(format!("failed to prepare TMChecklistItem query: {err}"))
    })?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TMChecklistItemRow {
                uuid: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                task: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                title: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                status: row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                index: row.get::<_, Option<i64>>(4)?,
            })
        })
        .map_err(|err| CliError::Protocol(format!("failed to query TMChecklistItem: {err}")))?;

    let mut out = Vec::new();
    for item in rows {
        let row =
            item.map_err(|err| CliError::Protocol(format!("TMChecklistItem row error: {err}")))?;
        if !row.uuid.is_empty() && !row.task.is_empty() {
            out.push(row);
        }
    }
    Ok(out)
}

fn read_task_tags(
    conn: &Connection,
    cols: &HashSet<String>,
) -> Result<Vec<TMTaskTagRow>, CliError> {
    let task_col = if cols.contains("tasks") {
        "tasks"
    } else if cols.contains("task") {
        "task"
    } else {
        return Ok(Vec::new());
    };
    let tag_col = if cols.contains("tags") {
        "tags"
    } else if cols.contains("tag") {
        "tag"
    } else {
        return Ok(Vec::new());
    };

    let sql = format!("SELECT \"{task_col}\", \"{tag_col}\" FROM \"TMTaskTag\"");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| CliError::Protocol(format!("failed to prepare TMTaskTag query: {err}")))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TMTaskTagRow {
                tasks: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                tags: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            })
        })
        .map_err(|err| CliError::Protocol(format!("failed to query TMTaskTag: {err}")))?;

    let mut out = Vec::new();
    for item in rows {
        let row = item.map_err(|err| CliError::Protocol(format!("TMTaskTag row error: {err}")))?;
        if !row.tasks.is_empty() && !row.tags.is_empty() {
            out.push(row);
        }
    }
    Ok(out)
}

fn read_area_tags(
    conn: &Connection,
    cols: &HashSet<String>,
) -> Result<Vec<TMAreaTagRow>, CliError> {
    let area_col = if cols.contains("areas") {
        "areas"
    } else if cols.contains("area") {
        "area"
    } else {
        return Ok(Vec::new());
    };
    let tag_col = if cols.contains("tags") {
        "tags"
    } else if cols.contains("tag") {
        "tag"
    } else {
        return Ok(Vec::new());
    };

    let sql = format!("SELECT \"{area_col}\", \"{tag_col}\" FROM \"TMAreaTag\"");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| CliError::Protocol(format!("failed to prepare TMAreaTag query: {err}")))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(TMAreaTagRow {
                areas: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                tags: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            })
        })
        .map_err(|err| CliError::Protocol(format!("failed to query TMAreaTag: {err}")))?;

    let mut out = Vec::new();
    for item in rows {
        let row = item.map_err(|err| CliError::Protocol(format!("TMAreaTag row error: {err}")))?;
        if !row.areas.is_empty() && !row.tags.is_empty() {
            out.push(row);
        }
    }
    Ok(out)
}

/// Materializes an [`ImportPlan`] into a lossless [`PortableBackupV1`] by replaying
/// its [`opending_core::DomainAction`] batch against a clean [`WorkspaceState`].
pub fn materialize_portable_backup(
    plan: &ImportPlan,
    ctx: &ImportContext,
) -> Result<PortableBackupV1, CliError> {
    let mut state = WorkspaceState::default();
    let actor_id = ActorId::from_uuid(ctx.user_id.as_uuid());
    let action_ctx = ActionContext {
        capabilities: ActorCapabilities {
            allow_permanent_purge: true,
        },
        today: None,
    };

    for (idx, action) in plan.actions.iter().enumerate() {
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(ctx.now.as_millis().saturating_add(idx as i64)),
        };
        apply_action_with_context(&mut state, action.clone(), meta, action_ctx).map_err(|err| {
            CliError::Protocol(format!(
                "failed to materialize Things 3 import action #{idx}: {err}"
            ))
        })?;
    }

    Ok(PortableBackupV1::from_snapshot(
        &state.to_snapshot(),
        ctx.now,
    ))
}

/// Executes `opending import-things3`.
pub fn run_import_things3(args: ImportThings3Args) -> Result<ImportThings3Outcome, CliError> {
    let dump = read_things3_sqlite_readonly(&args.db_path)?;

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let now = Timestamp::from_millis(now_ms);
    let today = utc_date_from_timestamp(now);
    let mode: ImportMode = args.mode.into();
    let ctx = ImportContext::new(UserId::new(), now, today, mode);

    let plan = import_things3_dump(&dump, &ctx)
        .map_err(|err| CliError::Protocol(format!("failed to map Things 3 rows: {err}")))?;

    if args.dry_run {
        return Ok(ImportThings3Outcome {
            preview: plan.preview,
            output_json: None,
            committed_ops: None,
            latest_seq: None,
            dry_run: true,
        });
    }

    let mut written_json = None;
    if let Some(ref output_path) = args.output_json {
        let backup = materialize_portable_backup(&plan, &ctx)?;
        let json_str = backup
            .to_json_pretty()
            .map_err(|err| CliError::Protocol(err.to_string()))?;
        fs::write(output_path, json_str)?;
        written_json = Some(output_path.clone());
    }

    let server_url = args.server.clone().or_else(|| {
        std::env::var(SERVER_URL_ENV)
            .ok()
            .filter(|s| !s.trim().is_empty())
    });
    let token = args.token.clone().or_else(|| {
        std::env::var(TOKEN_ENV)
            .ok()
            .filter(|s| !s.trim().is_empty())
    });

    let mut committed_ops = None;
    let mut latest_seq = None;

    if let Some(raw_server) = server_url {
        let base_url = validate_safe_url(&raw_server)?;
        let token_val = token.ok_or_else(|| {
            CliError::InvalidArgument(format!(
                "--server requires --token (or {TOKEN_ENV}) with a Personal Access Token"
            ))
        })?;
        let dump_json = serde_json::to_string(&dump).map_err(|err| {
            CliError::Protocol(format!("failed to serialize Things 3 dump: {err}"))
        })?;
        let endpoint = format!("{}/api/v1/import/commit", base_url.trim_end_matches('/'));

        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(HTTP_IMPORT_TIMEOUT)
            .build()
            .map_err(|err| CliError::HttpFallback(err.to_string()))?;

        let response = client
            .post(&endpoint)
            .bearer_auth(&token_val)
            .json(&json!({
                "format": ImportFormat::Things3Json,
                "mode": mode,
                "content": dump_json,
            }))
            .send()
            .map_err(|err| CliError::HttpFallback(format!("POST {endpoint} failed: {err}")))?;

        let status = response.status();
        let text = response.text().unwrap_or_default();
        if !status.is_success() {
            return Err(CliError::HttpFallback(format!(
                "POST {endpoint} returned {status}: {text}"
            )));
        }

        let parsed: ServerCommitResponse = serde_json::from_str(&text)
            .map_err(|err| CliError::Protocol(format!("invalid server commit response: {err}")))?;
        committed_ops = Some(parsed.applied_ops);
        latest_seq = Some(parsed.latest_seq);
    }

    Ok(ImportThings3Outcome {
        preview: plan.preview,
        output_json: written_json,
        committed_ops,
        latest_seq,
        dry_run: false,
    })
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use opending_core::{CalendarDate, LifecycleState, PlanningBucket, TaskParent};

    use super::*;

    fn temp_sqlite_path(label: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "opending-things3-{label}-{}.sqlite",
            opending_core::OpId::new()
        ));
        path
    }

    fn build_synthetic_things3_db(path: &Path) {
        let conn = Connection::open(path).expect("create synthetic sqlite");
        conn.execute_batch(
            r#"
            CREATE TABLE TMArea (
                uuid TEXT PRIMARY KEY,
                title TEXT,
                visible INTEGER,
                "index" INTEGER
            );
            CREATE TABLE TMTag (
                uuid TEXT PRIMARY KEY,
                title TEXT,
                parent TEXT,
                shortcut TEXT,
                "index" INTEGER
            );
            CREATE TABLE TMTask (
                uuid TEXT PRIMARY KEY,
                type INTEGER,
                title TEXT,
                notes TEXT,
                status INTEGER,
                trashed INTEGER,
                start INTEGER,
                startDate INTEGER,
                startBucket INTEGER,
                deadline INTEGER,
                area TEXT,
                project TEXT,
                heading TEXT,
                stopDate REAL,
                "index" INTEGER,
                todayIndex INTEGER
            );
            CREATE TABLE TMChecklistItem (
                uuid TEXT PRIMARY KEY,
                task TEXT,
                title TEXT,
                status INTEGER,
                "index" INTEGER
            );
            CREATE TABLE TMTaskTag (
                tasks TEXT,
                tags TEXT
            );
            "#,
        )
        .expect("schema");

        // Packed dates: 2026-11-27 & 2026-12-15
        let packed_start: i64 = (2026 << 16) | (11 << 12) | (27 << 7);
        let packed_deadline: i64 = (2026 << 16) | (12 << 12) | (15 << 7);

        conn.execute(
            "INSERT INTO TMArea (uuid, title, visible, \"index\") VALUES (?1, ?2, 1, 0)",
            ("area-work", "Engineering"),
        )
        .unwrap();

        conn.execute(
            "INSERT INTO TMTag (uuid, title, parent, shortcut, \"index\") VALUES (?1, ?2, ?3, ?4, ?5)",
            ("tag-root", "Priority", Option::<String>::None, Some("1"), 0),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO TMTag (uuid, title, parent, shortcut, \"index\") VALUES (?1, ?2, ?3, ?4, ?5)",
            ("tag-child", "DeepWork", Some("tag-root"), Some("2"), 1),
        )
        .unwrap();

        // Project
        conn.execute(
            "INSERT INTO TMTask (uuid, type, title, notes, status, trashed, start, startDate, startBucket, deadline, area, project, heading, stopDate, \"index\")
             VALUES (?1, 1, ?2, ?3, 0, 0, 1, NULL, 0, ?4, ?5, NULL, NULL, NULL, 0)",
            ("proj-1", "OpenDing M4", "Importers milestone", packed_deadline, "area-work"),
        )
        .unwrap();

        // Heading
        conn.execute(
            "INSERT INTO TMTask (uuid, type, title, status, trashed, start, project, \"index\")
             VALUES (?1, 2, ?2, 0, 0, 1, ?3, 1)",
            ("head-1", "SQLite Reader", "proj-1"),
        )
        .unwrap();

        // Active scheduled evening task under heading
        conn.execute(
            "INSERT INTO TMTask (uuid, type, title, notes, status, trashed, start, startDate, startBucket, deadline, heading, \"index\")
             VALUES (?1, 0, ?2, ?3, 0, 0, 1, ?4, 1, ?5, ?6, 2)",
            (
                "task-active",
                "Read Things 3 read-only",
                "Inspect PRAGMA table_info",
                packed_start,
                packed_deadline,
                "head-1",
            ),
        )
        .unwrap();

        // Logbook completed task
        conn.execute(
            "INSERT INTO TMTask (uuid, type, title, status, trashed, start, project, stopDate, \"index\")
             VALUES (?1, 0, ?2, 3, 0, 1, ?3, 817000000.0, 3)",
            ("task-done", "Design backup schema", "proj-1"),
        )
        .unwrap();

        // Trashed task (must be skipped)
        conn.execute(
            "INSERT INTO TMTask (uuid, type, title, status, trashed, start, \"index\")
             VALUES (?1, 0, ?2, 0, 1, 0, 4)",
            ("task-trash", "Do not import"),
        )
        .unwrap();

        // Checklist items
        conn.execute(
            "INSERT INTO TMChecklistItem (uuid, task, title, status, \"index\") VALUES (?1, ?2, ?3, 3, 0)",
            ("chk-1", "task-active", "Use SQLITE_OPEN_READ_ONLY"),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO TMChecklistItem (uuid, task, title, status, \"index\") VALUES (?1, ?2, ?3, 0, 1)",
            ("chk-2", "task-active", "Add unit tests"),
        )
        .unwrap();

        // Task tag
        conn.execute(
            "INSERT INTO TMTaskTag (tasks, tags) VALUES (?1, ?2)",
            ("task-active", "tag-child"),
        )
        .unwrap();
    }

    #[test]
    fn reads_synthetic_things3_sqlite_readonly_and_writes_portable_json() {
        let db_path = temp_sqlite_path("full");
        let out_json = temp_sqlite_path("out").with_extension("json");
        build_synthetic_things3_db(&db_path);

        // 1. Dry run verifies exact mapped counts without creating output file.
        let dry = run_import_things3(ImportThings3Args {
            db_path: db_path.clone(),
            dry_run: true,
            output_json: Some(out_json.clone()),
            server: None,
            token: None,
            mode: ImportModeArg::Merge,
        })
        .expect("dry run");
        assert!(dry.dry_run);
        assert!(!out_json.exists());
        assert_eq!(dry.preview.areas, 1);
        assert_eq!(dry.preview.projects, 1);
        assert_eq!(dry.preview.headings, 1);
        assert_eq!(dry.preview.tasks, 2);
        assert_eq!(dry.preview.checklist_items, 2);
        assert_eq!(dry.preview.tags, 2);
        assert_eq!(dry.preview.skipped, 1);

        // 2. Non-dry run writes validated PortableBackupV1 JSON.
        let outcome = run_import_things3(ImportThings3Args {
            db_path: db_path.clone(),
            dry_run: false,
            output_json: Some(out_json.clone()),
            server: None,
            token: None,
            mode: ImportModeArg::Merge,
        })
        .expect("export portable json");
        assert_eq!(outcome.output_json, Some(out_json.clone()));

        let raw_json = fs::read_to_string(&out_json).expect("read written backup");
        let backup = PortableBackupV1::from_json_str(&raw_json).expect("valid PortableBackupV1");
        assert_eq!(backup.areas[0].name, "Engineering");
        assert_eq!(backup.projects[0].title, "OpenDing M4");
        assert_eq!(backup.headings[0].title, "SQLite Reader");
        assert_eq!(backup.tasks.len(), 2);
        assert_eq!(backup.checklist_items.len(), 2);

        // Verify tag hierarchy preserved.
        let deep_work = backup.tags.iter().find(|t| t.name == "DeepWork").unwrap();
        let priority = backup.tags.iter().find(|t| t.name == "Priority").unwrap();
        assert_eq!(deep_work.parent_id, Some(priority.id));

        // Verify scheduled date, deadline, evening_intent, and heading parent.
        let active_task = backup
            .tasks
            .iter()
            .find(|t| t.title == "Read Things 3 read-only")
            .unwrap();
        assert_eq!(
            active_task.deadline,
            Some(CalendarDate::new(2026, 12, 15).unwrap())
        );
        assert!(matches!(
            active_task.parent,
            Some(TaskParent::Project {
                heading_id: Some(_),
                ..
            })
        ));
        let plan = backup
            .user_task_plans
            .iter()
            .find(|p| p.task_id == active_task.id)
            .unwrap();
        assert_eq!(
            plan.planning,
            PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 27).unwrap())
        );
        assert!(plan.evening_intent);

        // Verify completed logbook task.
        let done_task = backup
            .tasks
            .iter()
            .find(|t| t.title == "Design backup schema")
            .unwrap();
        assert!(matches!(
            done_task.lifecycle,
            LifecycleState::Completed { .. }
        ));
        assert!(done_task.is_logged());

        let _ = fs::remove_file(&db_path);
        let _ = fs::remove_file(&out_json);
    }

    #[test]
    fn pragma_table_info_tolerates_minimal_older_things3_schema() {
        let db_path = temp_sqlite_path("minimal");
        let conn = Connection::open(&db_path).unwrap();
        // Minimal schema missing startBucket, dueDate/deadline, rt1_recurrenceRule, TMAreaTag, etc.
        conn.execute_batch(
            r#"
            CREATE TABLE TMTask (
                uuid TEXT PRIMARY KEY,
                type INTEGER,
                title TEXT,
                status INTEGER,
                trashed INTEGER
            );
            INSERT INTO TMTask (uuid, type, title, status, trashed)
            VALUES ('t-min-1', 0, 'Survives missing columns', 0, 0);
            "#,
        )
        .unwrap();
        drop(conn);

        let dump = read_things3_sqlite_readonly(&db_path).expect("minimal schema should succeed");
        assert_eq!(dump.tm_tasks.len(), 1);
        assert_eq!(dump.tm_tasks[0].title, "Survives missing columns");

        let _ = fs::remove_file(&db_path);
    }

    #[test]
    fn commits_things3_sqlite_dump_to_server_endpoint() {
        let db_path = temp_sqlite_path("http");
        build_synthetic_things3_db(&db_path);

        let received_auth = Arc::new(Mutex::new(None::<String>));
        let received_format = Arc::new(Mutex::new(None::<String>));
        let auth_clone = Arc::clone(&received_auth);
        let fmt_clone = Arc::clone(&received_format);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (addr, shutdown_tx) = rt.block_on(async move {
            let app = Router::new().route(
                "/api/v1/import/commit",
                post(
                    move |headers: HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| {
                        let auth_slot = Arc::clone(&auth_clone);
                        let fmt_slot = Arc::clone(&fmt_clone);
                        async move {
                            *auth_slot.lock().unwrap() = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string);
                            *fmt_slot.lock().unwrap() = body
                                .get("format")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_string);
                            axum::Json(json!({
                                "format": "things3_json",
                                "mode": "merge",
                                "areas": 1,
                                "projects": 1,
                                "headings": 1,
                                "tasks": 2,
                                "checklist_items": 2,
                                "tags": 2,
                                "skipped": 1,
                                "warnings": [],
                                "applied_ops": 10,
                                "latest_seq": 10
                            }))
                        }
                    },
                ),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr: SocketAddr = listener.local_addr().unwrap();
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = rx.await;
                    })
                    .await;
            });
            (addr, tx)
        });

        let outcome = run_import_things3(ImportThings3Args {
            db_path: db_path.clone(),
            dry_run: false,
            output_json: None,
            server: Some(format!("http://{addr}")),
            token: Some("od_pat_test_secret".to_string()),
            mode: ImportModeArg::Merge,
        })
        .expect("server commit");

        assert_eq!(outcome.committed_ops, Some(10));
        assert_eq!(outcome.latest_seq, Some(10));
        assert_eq!(
            received_auth.lock().unwrap().as_deref(),
            Some("Bearer od_pat_test_secret")
        );
        assert_eq!(
            received_format.lock().unwrap().as_deref(),
            Some("things3_json")
        );

        let _ = shutdown_tx.send(());
        let _ = fs::remove_file(&db_path);
    }
}
