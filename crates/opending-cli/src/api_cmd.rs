//! Remote REST API & Unix pipe commands for `opending`:
//! - `opending login --server <URL> --token <PAT>`
//! - `opending inbox [--single] [--json] [--server <URL>] [--token <PAT>]`
//! - `opending ls <inbox|today|upcoming|anytime|someday|logbook|trash> [--json]`
//! - `opending done <task_id> [--json]`

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Args, ValueEnum};
use opending_core::query::{TaskViewItem, ViewResult};
use opending_core::{LifecycleState, OpId, Task, TaskId, UserId};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::capture::{CliError, SERVER_URL_ENV, TOKEN_ENV, validate_safe_url};

/// Optional environment variable overriding the stored CLI config file path
/// (defaults to `~/.config/opending/cli.json`).
pub const CLI_CONFIG_ENV: &str = "OPENDING_CLI_CONFIG";

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Stored OpenDing CLI server credentials (`~/.config/opending/cli.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliCredentials {
    /// Normalized server base URL (without trailing slash).
    pub server: String,
    /// Scoped Personal Access Token (`od_pat_...`).
    pub token: String,
}

/// Arguments for `opending login`.
#[derive(Debug, Clone, Args)]
pub struct LoginArgs {
    /// OpenDing server base URL (`http://` or `https://`).
    #[arg(long, value_name = "URL")]
    pub server: String,

    /// Scoped Personal Access Token (PAT).
    #[arg(long, value_name = "PAT")]
    pub token: String,

    /// Output JSON instead of human-readable status.
    #[arg(long, default_value_t = false)]
    pub json: bool,
}

/// Arguments for `opending inbox`.
#[derive(Debug, Clone, Default, Args)]
pub struct InboxArgs {
    /// Treat entire input as a single task (line 1 = title, remaining lines = notes).
    #[arg(long, default_value_t = false)]
    pub single: bool,

    /// Output machine-readable JSON.
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Override server base URL (default: `OPENDING_SERVER_URL` or `~/.config/opending/cli.json`).
    #[arg(long, value_name = "URL")]
    pub server: Option<String>,

    /// Override Personal Access Token (default: `OPENDING_TOKEN` or `~/.config/opending/cli.json`).
    #[arg(long, value_name = "PAT")]
    pub token: Option<String>,

    /// Optional task lines passed as positional arguments (if omitted, reads from stdin).
    #[arg(value_name = "TEXT")]
    pub items: Vec<String>,
}

/// Supported smart views for `opending ls <view>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ViewArg {
    /// Unprocessed Inbox tasks.
    Inbox,
    /// Personal Today view (Daytime + This Evening).
    Today,
    /// Future scheduled tasks.
    Upcoming,
    /// Active Anytime tasks.
    Anytime,
    /// Deferred Someday tasks.
    Someday,
    /// Archived Logbook history.
    Logbook,
    /// Soft-trashed recoverable items.
    Trash,
}

impl ViewArg {
    /// Canonical lowercase path segment for `/api/v1/views/{view}`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Today => "today",
            Self::Upcoming => "upcoming",
            Self::Anytime => "anytime",
            Self::Someday => "someday",
            Self::Logbook => "logbook",
            Self::Trash => "trash",
        }
    }
}

/// Arguments for `opending ls <view>`.
#[derive(Debug, Clone, Args)]
pub struct LsArgs {
    /// Smart view to list (`inbox`, `today`, `upcoming`, `anytime`, `someday`, `logbook`, `trash`).
    #[arg(value_enum)]
    pub view: ViewArg,

    /// Output raw `ViewResult` JSON.
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Override server base URL.
    #[arg(long, value_name = "URL")]
    pub server: Option<String>,

    /// Override Personal Access Token.
    #[arg(long, value_name = "PAT")]
    pub token: Option<String>,
}

/// Arguments for `opending done <task_id>`.
#[derive(Debug, Clone, Args)]
pub struct DoneArgs {
    /// UUID of the task to mark completed.
    #[arg(value_name = "TASK_ID")]
    pub task_id: String,

    /// Output completed `Task` JSON.
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Override server base URL.
    #[arg(long, value_name = "URL")]
    pub server: Option<String>,

    /// Override Personal Access Token.
    #[arg(long, value_name = "PAT")]
    pub token: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct AuthMeProfile {
    id: UserId,
    email: String,
    #[serde(default)]
    username: String,
    display_name: String,
    #[serde(default)]
    scopes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct InboxCapturePayload {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    parse_tokens: bool,
}

/// Response returned by `POST /api/v1/inbox/capture`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxCaptureResult {
    /// Captured task ID.
    pub task_id: TaskId,
    /// Captured task record.
    pub task: Task,
    /// Accepted sync operation IDs.
    pub op_ids: Vec<OpId>,
    /// Server sequence number after persisting.
    pub server_seq: u64,
}

/// Resolves the credential storage path (`OPENDING_CLI_CONFIG` or `~/.config/opending/cli.json`).
pub fn resolve_cli_config_path() -> Result<PathBuf, CliError> {
    if let Some(explicit) = std::env::var_os(CLI_CONFIG_ENV)
        && !explicit.is_empty()
    {
        return Ok(PathBuf::from(explicit));
    }

    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home)
            .join(".config")
            .join("opending")
            .join("cli.json"));
    }

    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA")
        && !appdata.is_empty()
    {
        return Ok(PathBuf::from(appdata).join("opending").join("cli.json"));
    }

    Err(CliError::InvalidArgument(
        "could not determine home directory for ~/.config/opending/cli.json; set HOME or OPENDING_CLI_CONFIG"
            .to_string(),
    ))
}

/// Writes CLI credentials atomically to `path` via a `0600` sibling temporary file and `rename`,
/// enforcing `0700` directory and `0600` file permissions on Unix before any credential bytes are written.
pub fn save_credentials(path: &Path, creds: &CliCredentials) -> Result<(), CliError> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if parent != Path::new(".") {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let bytes = serde_json::to_vec_pretty(creds)
        .map_err(|err| CliError::Protocol(format!("failed to serialize credentials: {err}")))?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cli.json");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp.{}.{nanos}.{seq}",
        std::process::id()
    ));

    let write_res: io::Result<()> = (|| {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;

        file.write_all(&bytes)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    Ok(())
}

/// Loads stored CLI credentials from `path`, returning `Ok(None)` if the file does not exist.
pub fn load_credentials(path: &Path) -> Result<Option<CliCredentials>, CliError> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path)?;
    let creds: CliCredentials = serde_json::from_str(&raw).map_err(|err| {
        CliError::Protocol(format!(
            "invalid credentials JSON at {}: {err}",
            path.display()
        ))
    })?;
    Ok(Some(creds))
}

/// Resolves `(server_url, token)` from explicit flags -> environment variables -> saved `cli.json`.
pub fn resolve_credentials(
    server_flag: Option<&str>,
    token_flag: Option<&str>,
) -> Result<CliCredentials, CliError> {
    let stored = resolve_cli_config_path()
        .ok()
        .and_then(|p| load_credentials(&p).ok().flatten());

    let raw_server = server_flag
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var(SERVER_URL_ENV)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| stored.as_ref().map(|c| c.server.clone()))
        .ok_or_else(|| {
            CliError::InvalidArgument(format!(
                "missing server URL: run `opending login --server <URL> --token <PAT>`, pass --server, or set {SERVER_URL_ENV}"
            ))
        })?;

    let token = token_flag
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var(TOKEN_ENV)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| stored.as_ref().map(|c| c.token.clone()))
        .ok_or_else(|| {
            CliError::InvalidArgument(format!(
                "missing API token: run `opending login --server <URL> --token <PAT>`, pass --token, or set {TOKEN_ENV}"
            ))
        })?;

    let server = normalize_server_base(&raw_server)?;
    Ok(CliCredentials { server, token })
}

fn normalize_server_base(raw: &str) -> Result<String, CliError> {
    let validated = validate_safe_url(raw)?;
    Ok(validated.trim_end_matches('/').to_string())
}

fn build_http_client(server_base: &str) -> Result<reqwest::blocking::Client, CliError> {
    let mut builder = reqwest::blocking::Client::builder().timeout(HTTP_TIMEOUT);
    if let Ok(parsed) = Url::parse(server_base)
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
    {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|err| CliError::HttpFallback(format!("failed to create HTTP client: {err}")))
}

fn extract_http_error(url: &str, resp: reqwest::blocking::Response) -> CliError {
    let status = resp.status();
    let detail = resp
        .text()
        .ok()
        .and_then(|txt| {
            serde_json::from_str::<serde_json::Value>(&txt)
                .ok()
                .and_then(|v| {
                    v.get("message")
                        .and_then(|m| m.as_str())
                        .map(ToOwned::to_owned)
                })
                .or_else(|| {
                    let t = txt.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                })
        })
        .unwrap_or_default();
    if detail.is_empty() {
        CliError::HttpFallback(format!("{url} returned HTTP {status}"))
    } else {
        CliError::HttpFallback(format!("{url} returned HTTP {status}: {detail}"))
    }
}

// ============================================================================
// Command: `opending login`
// ============================================================================

/// Validates credentials against `GET /api/v1/auth/me` and saves them to `~/.config/opending/cli.json`.
pub fn run_login(args: LoginArgs) -> Result<String, CliError> {
    let server = normalize_server_base(&args.server)?;
    let token = args.token.trim().to_string();
    if token.is_empty() {
        return Err(CliError::InvalidArgument(
            "token must not be empty".to_string(),
        ));
    }

    let client = build_http_client(&server)?;
    let me_url = format!("{server}/api/v1/auth/me");
    let resp = client
        .get(&me_url)
        .bearer_auth(&token)
        .send()
        .map_err(|err| CliError::HttpFallback(format!("GET {me_url} failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(extract_http_error(&me_url, resp));
    }

    let profile: AuthMeProfile = resp
        .json()
        .map_err(|err| CliError::Protocol(format!("invalid /api/v1/auth/me response: {err}")))?;

    let config_path = resolve_cli_config_path()?;
    save_credentials(
        &config_path,
        &CliCredentials {
            server: server.clone(),
            token,
        },
    )?;

    if args.json {
        let out = serde_json::json!({
            "server": server,
            "config_path": config_path.display().to_string(),
            "user": profile,
        });
        serde_json::to_string_pretty(&out)
            .map_err(|err| CliError::Protocol(format!("failed to format JSON: {err}")))
    } else {
        Ok(format!(
            "Logged in as {} <{}> on {} (saved to {})",
            profile.display_name,
            profile.email,
            server,
            config_path.display()
        ))
    }
}

// ============================================================================
// Command: `opending inbox`
// ============================================================================

/// Parses raw text lines into `(title, Option<notes>)` capture items.
#[must_use]
pub fn parse_inbox_items(input: &str, single: bool) -> Vec<(String, Option<String>)> {
    if single {
        let mut lines = input.lines();
        let mut title = String::new();
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                title = trimmed.to_string();
                break;
            }
        }
        if title.is_empty() {
            return Vec::new();
        }
        let rest: Vec<&str> = lines.collect();
        let joined = rest.join("\n");
        let notes = if joined.trim().is_empty() {
            None
        } else {
            Some(joined.trim_end().to_string())
        };
        return vec![(title, notes)];
    }

    input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| (line.to_string(), None))
        .collect()
}

/// Executes `opending inbox` reading from positional args or stdin (`io::stdin()`).
pub fn run_inbox(args: InboxArgs) -> Result<String, CliError> {
    let mut stdin_lock = io::stdin().lock();
    run_inbox_with_reader(args, &mut stdin_lock)
}

/// Executes `opending inbox` with an explicit reader (enabling deterministic unit tests).
pub fn run_inbox_with_reader<R: Read>(args: InboxArgs, reader: &mut R) -> Result<String, CliError> {
    let creds = resolve_credentials(args.server.as_deref(), args.token.as_deref())?;

    let raw_input = if !args.items.is_empty() {
        args.items.join("\n")
    } else {
        let mut buf = String::new();
        reader.read_to_string(&mut buf)?;
        buf
    };

    let entries = parse_inbox_items(&raw_input, args.single);
    if entries.is_empty() {
        return Err(CliError::InvalidArgument(
            "no task lines provided on stdin or positional arguments".to_string(),
        ));
    }

    let client = build_http_client(&creds.server)?;
    let url = format!("{}/api/v1/inbox/capture", creds.server);
    let mut results = Vec::with_capacity(entries.len());

    for (title, notes) in entries {
        let payload = InboxCapturePayload {
            title,
            notes,
            parse_tokens: true,
        };
        let resp = client
            .post(&url)
            .bearer_auth(&creds.token)
            .json(&payload)
            .send()
            .map_err(|err| CliError::HttpFallback(format!("POST {url} failed: {err}")))?;
        if !resp.status().is_success() {
            return Err(extract_http_error(&url, resp));
        }
        let captured: InboxCaptureResult = resp
            .json()
            .map_err(|err| CliError::Protocol(format!("invalid capture response JSON: {err}")))?;
        results.push(captured);
    }

    if args.json {
        serde_json::to_string_pretty(&results)
            .map_err(|err| CliError::Protocol(format!("failed to format JSON: {err}")))
    } else {
        let lines: Vec<String> = results
            .iter()
            .map(|r| format!("Captured: {} ({})", r.task.title, r.task.id))
            .collect();
        Ok(lines.join("\n"))
    }
}

// ============================================================================
// Command: `opending ls <view>`
// ============================================================================

/// Lists tasks in a smart view via `GET /api/v1/views/{view}`.
pub fn run_ls(args: LsArgs) -> Result<String, CliError> {
    let creds = resolve_credentials(args.server.as_deref(), args.token.as_deref())?;
    let client = build_http_client(&creds.server)?;
    let url = format!("{}/api/v1/views/{}", creds.server, args.view.as_str());

    let resp = client
        .get(&url)
        .bearer_auth(&creds.token)
        .send()
        .map_err(|err| CliError::HttpFallback(format!("GET {url} failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(extract_http_error(&url, resp));
    }

    let view: ViewResult = resp
        .json()
        .map_err(|err| CliError::Protocol(format!("invalid view response JSON: {err}")))?;

    if args.json {
        serde_json::to_string_pretty(&view)
            .map_err(|err| CliError::Protocol(format!("failed to format JSON: {err}")))
    } else {
        Ok(format_view_table(&view))
    }
}

fn flatten_view_items(view: &ViewResult) -> Vec<&TaskViewItem> {
    match view {
        ViewResult::Inbox(v) => v.tasks.iter().collect(),
        ViewResult::Today(v) => v.daytime.iter().chain(v.evening.iter()).collect(),
        ViewResult::Upcoming(v) => v
            .days
            .iter()
            .flat_map(|d| d.tasks.iter())
            .chain(v.months.iter().flat_map(|m| m.tasks.iter()))
            .collect(),
        ViewResult::Anytime(v) => v
            .loose_tasks
            .iter()
            .chain(v.groups.iter().flat_map(|g| g.tasks.iter()))
            .collect(),
        ViewResult::Someday(v) => v.tasks.iter().collect(),
        ViewResult::Logbook(v) => v.tasks.iter().collect(),
        ViewResult::Trash(v) => v.tasks.iter().collect(),
        _ => Vec::new(),
    }
}

/// Renders a [`ViewResult`] as an aligned human-readable ASCII table.
#[must_use]
pub fn format_view_table(view: &ViewResult) -> String {
    let items = flatten_view_items(view);
    if items.is_empty() {
        return "(no tasks)".to_string();
    }

    let mut out = String::new();
    out.push_str(&format!(
        "{:<36}  {:<6}  {:<10}  {:<6}  {}\n",
        "ID", "STATUS", "DEADLINE", "EFFORT", "TITLE"
    ));
    out.push_str(&format!(
        "{:-<36}  {:-<6}  {:-<10}  {:-<6}  {:-<24}\n",
        "", "", "", "", ""
    ));
    for item in items {
        let status = match item.lifecycle {
            LifecycleState::Open => "[ ]",
            LifecycleState::Completed { .. } => "[x]",
            LifecycleState::Canceled { .. } => "[-]",
        };
        let deadline = item
            .deadline
            .map(|d| d.to_string())
            .unwrap_or_else(|| "-".to_string());
        let effort = item
            .effort_minutes
            .map(|m| format!("{m}m"))
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{:<36}  {:<6}  {:<10}  {:<6}  {}\n",
            item.task_id, status, deadline, effort, item.title
        ));
    }
    out.trim_end().to_string()
}

// ============================================================================
// Command: `opending done <task_id>`
// ============================================================================

/// Marks a task completed via `POST /api/v1/tasks/{id}/complete`.
pub fn run_done(args: DoneArgs) -> Result<String, CliError> {
    let task_id = TaskId::from_str(args.task_id.trim()).map_err(|err| {
        CliError::InvalidArgument(format!("invalid task_id '{}': {err}", args.task_id))
    })?;
    let creds = resolve_credentials(args.server.as_deref(), args.token.as_deref())?;
    let client = build_http_client(&creds.server)?;
    let url = format!("{}/api/v1/tasks/{}/complete", creds.server, task_id);

    let resp = client
        .post(&url)
        .bearer_auth(&creds.token)
        .send()
        .map_err(|err| CliError::HttpFallback(format!("POST {url} failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(extract_http_error(&url, resp));
    }

    let task: Task = resp
        .json()
        .map_err(|err| CliError::Protocol(format!("invalid task response JSON: {err}")))?;

    if args.json {
        serde_json::to_string_pretty(&task)
            .map_err(|err| CliError::Protocol(format!("failed to format JSON: {err}")))
    } else {
        Ok(format!("Completed: {} ({})", task.title, task.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_inbox_items_handles_multiline_and_single_modes() {
        let multi = parse_inbox_items(
            "\nBuy milk #home\n  \nRenew passport tomorrow #life\n",
            false,
        );
        assert_eq!(
            multi,
            vec![
                ("Buy milk #home".to_string(), None),
                ("Renew passport tomorrow #life".to_string(), None),
            ]
        );

        let single = parse_inbox_items("Primary title\nLine 1 note\nLine 2 note\n", true);
        assert_eq!(
            single,
            vec![(
                "Primary title".to_string(),
                Some("Line 1 note\nLine 2 note".to_string())
            )]
        );

        let single_no_notes = parse_inbox_items("Just a title\n   \n", true);
        assert_eq!(single_no_notes, vec![("Just a title".to_string(), None)]);
    }
}
