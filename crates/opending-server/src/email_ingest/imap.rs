//! Async IMAP TLS poller / IDLE worker with testable [`ImapClient`] trait,
//! strict TLS-only [`TlsImapClient`] adapter, exponential reconnect backoff,
//! optional plus-address filtering, `Message-ID` dedup, `\Seen` marking, and Archive move.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use opending_core::{CalendarDate, UserId};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use uuid::Uuid;

use crate::db::{EmailInbox, Repository};
use crate::email_ingest::dedup::{StoredEmailSettings, StoredImapConfig};
use crate::email_ingest::error::EmailIngestError;
use crate::email_ingest::parse::{
    MAX_RAW_PAYLOAD_BYTES, matches_plus_address, matches_sender_allowlist, parse_rfc822,
};
use crate::email_ingest::{EmailIngestState, IngestEmailResult, current_utc_calendar_date};
use crate::sync::SyncService;

/// Default IMAP over TLS port (IMAPS).
pub const DEFAULT_IMAP_TLS_PORT: u16 = 993;

/// Default IMAP IDLE timeout before refreshing the IDLE command (RFC 2177 recommends <= 29m).
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Default network I/O timeout for individual IMAP commands.
const IMAP_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum single IMAP response line length (64 KiB) to prevent memory abuse.
const MAX_IMAP_LINE_BYTES: usize = 64 * 1024;

/// Exponential reconnect backoff policy for long-running IMAP IDLE / polling workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectBackoff {
    /// Initial retry delay after the first failure.
    pub initial: Duration,
    /// Upper bound on backoff delay.
    pub max: Duration,
    /// Current consecutive failure count.
    attempt: u32,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self::new(Duration::from_secs(2), Duration::from_secs(300))
    }
}

impl ReconnectBackoff {
    /// Creates a new exponential backoff tracker with `initial` and `max` durations.
    #[must_use]
    pub const fn new(initial: Duration, max: Duration) -> Self {
        Self {
            initial,
            max,
            attempt: 0,
        }
    }

    /// Computes the next backoff delay and increments the failure counter.
    #[must_use]
    pub fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(16);
        let mult = 1u32 << shift;
        self.attempt = self.attempt.saturating_add(1);
        self.initial.saturating_mul(mult).min(self.max)
    }

    /// Resets the failure counter after a healthy cycle.
    pub const fn reset(&mut self) {
        self.attempt = 0;
    }

    /// Returns the number of consecutive failed attempts.
    #[must_use]
    pub const fn attempts(&self) -> u32 {
        self.attempt
    }
}

/// Summary report returned after polling an IMAP mailbox once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImapPollReport {
    /// Total unseen UIDs returned by `UID SEARCH UNSEEN`.
    pub unseen_found: usize,
    /// Messages fetched and newly ingested into Inbox.
    pub ingested: usize,
    /// Messages already present in `Message-ID` dedup store (skipped task creation).
    pub deduplicated: usize,
    /// Messages skipped because `To:` did not match `plus_address_filter`.
    pub skipped_plus_address: usize,
    /// Messages skipped because `From:` did not match `sender_allowlist`.
    pub skipped_allowlist: usize,
    /// Messages marked `\Seen`.
    pub marked_seen: usize,
    /// Messages moved/copied to `archive_folder`.
    pub archived: usize,
    /// Non-fatal per-message processing errors.
    pub errors: Vec<String>,
}

/// Minimal async IMAP client abstraction enabling deterministic mock testing
/// alongside the TLS-required [`TlsImapClient`] implementation.
#[async_trait]
pub trait ImapClient: Send + Sync {
    /// Authenticates with `LOGIN <username> <password>`.
    async fn login(&mut self, username: &str, password: &str) -> Result<(), EmailIngestError>;

    /// Selects a mailbox folder (`SELECT <folder>`).
    async fn select(&mut self, folder: &str) -> Result<(), EmailIngestError>;

    /// Searches for unseen message UIDs (`UID SEARCH UNSEEN`).
    async fn uid_search_unseen(&mut self) -> Result<Vec<u32>, EmailIngestError>;

    /// Fetches the raw RFC 822 / `.eml` payload for `uid` (`UID FETCH <uid> (BODY.PEEK[])`).
    async fn uid_fetch_rfc822(&mut self, uid: u32) -> Result<Vec<u8>, EmailIngestError>;

    /// Marks `uid` as seen (`UID STORE <uid> +FLAGS (\Seen)`).
    async fn uid_mark_seen(&mut self, uid: u32) -> Result<(), EmailIngestError>;

    /// Moves `uid` to `dest_folder` via `UID MOVE` (or `UID COPY` + `\Deleted` + `EXPUNGE`).
    async fn uid_move_to_folder(
        &mut self,
        uid: u32,
        dest_folder: &str,
    ) -> Result<(), EmailIngestError>;

    /// Enters RFC 2177 `IDLE` waiting up to `wait_duration` for new mail (`* N EXISTS`).
    ///
    /// Returns `Ok(true)` if the server notified of mailbox updates, `Ok(false)` on timeout.
    async fn idle_wait(&mut self, wait_duration: Duration) -> Result<bool, EmailIngestError>;

    /// Cleanly terminates the IMAP session (`LOGOUT`).
    async fn logout(&mut self) -> Result<(), EmailIngestError>;
}

/// Real TLS-required IMAP4rev1 client using `tokio-rustls` + `webpki-roots`.
///
/// Plaintext (non-TLS) IMAP connections are intentionally unsupported.
pub struct TlsImapClient {
    reader: BufReader<tokio::io::ReadHalf<TlsStream<TcpStream>>>,
    writer: tokio::io::WriteHalf<TlsStream<TcpStream>>,
    tag_counter: u64,
}

impl fmt::Debug for TlsImapClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsImapClient")
            .field("tag_counter", &self.tag_counter)
            .finish_non_exhaustive()
    }
}

impl TlsImapClient {
    /// Connects over mandatory TLS (IMAPS) to `host:port` and validates the server greeting.
    pub async fn connect(host: &str, port: u16) -> Result<Self, EmailIngestError> {
        let trimmed_host = host.trim();
        if trimmed_host.is_empty() {
            return Err(EmailIngestError::Imap(
                "IMAP host must not be empty".to_string(),
            ));
        }
        if port == 0 {
            return Err(EmailIngestError::Imap(
                "IMAP port must be non-zero".to_string(),
            ));
        }

        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        let tls_config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|err| EmailIngestError::Imap(format!("TLS protocol init failed: {err}")))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(tls_config));

        let server_name = ServerName::try_from(trimmed_host.to_string()).map_err(|err| {
            EmailIngestError::Imap(format!("invalid TLS server name '{trimmed_host}': {err}"))
        })?;

        let tcp = timeout(
            IMAP_COMMAND_TIMEOUT,
            TcpStream::connect((trimmed_host, port)),
        )
        .await
        .map_err(|_| {
            EmailIngestError::Imap(format!("TCP connect timed out for {trimmed_host}:{port}"))
        })?
        .map_err(|err| EmailIngestError::Imap(format!("TCP connect failed: {err}")))?;

        let tls_stream = timeout(IMAP_COMMAND_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .map_err(|_| EmailIngestError::Imap("TLS handshake timed out".to_string()))?
            .map_err(|err| EmailIngestError::Imap(format!("TLS handshake failed: {err}")))?;

        let (read_half, write_half) = tokio::io::split(tls_stream);
        let mut client = Self {
            reader: BufReader::new(read_half),
            writer: write_half,
            tag_counter: 0,
        };

        // Read mandatory server greeting (`* OK ...`).
        let greeting = client.read_line_bounded().await?;
        if !greeting.starts_with("* OK") && !greeting.starts_with("* PREAUTH") {
            return Err(EmailIngestError::Imap(format!(
                "unexpected IMAP greeting: {}",
                greeting.trim()
            )));
        }

        Ok(client)
    }

    fn next_tag(&mut self) -> String {
        self.tag_counter = self.tag_counter.saturating_add(1);
        format!("A{:04}", self.tag_counter)
    }

    async fn write_command(&mut self, line: &str) -> Result<(), EmailIngestError> {
        timeout(IMAP_COMMAND_TIMEOUT, async {
            self.writer.write_all(line.as_bytes()).await?;
            self.writer.write_all(b"\r\n").await?;
            self.writer.flush().await
        })
        .await
        .map_err(|_| EmailIngestError::Imap("IMAP write timed out".to_string()))?
        .map_err(|err| EmailIngestError::Imap(format!("IMAP write failed: {err}")))
    }

    async fn read_line_bounded(&mut self) -> Result<String, EmailIngestError> {
        let mut buf = Vec::new();
        let bytes_read = timeout(
            IMAP_COMMAND_TIMEOUT,
            self.reader.read_until(b'\n', &mut buf),
        )
        .await
        .map_err(|_| EmailIngestError::Imap("IMAP read timed out".to_string()))?
        .map_err(|err| EmailIngestError::Imap(format!("IMAP read failed: {err}")))?;
        if bytes_read == 0 {
            return Err(EmailIngestError::Imap(
                "IMAP connection closed unexpectedly".to_string(),
            ));
        }
        if buf.len() > MAX_IMAP_LINE_BYTES {
            return Err(EmailIngestError::Imap(
                "IMAP response line exceeded limit".to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    async fn read_exact_bytes(&mut self, len: usize) -> Result<Vec<u8>, EmailIngestError> {
        if len > MAX_RAW_PAYLOAD_BYTES {
            return Err(EmailIngestError::PayloadTooLarge {
                code: "imap_message_too_large",
                message: format!(
                    "IMAP message literal ({len} bytes) exceeds maximum {MAX_RAW_PAYLOAD_BYTES} bytes"
                ),
            });
        }
        let mut buf = vec![0u8; len];
        timeout(IMAP_COMMAND_TIMEOUT, self.reader.read_exact(&mut buf))
            .await
            .map_err(|_| EmailIngestError::Imap("IMAP literal read timed out".to_string()))?
            .map_err(|err| EmailIngestError::Imap(format!("IMAP literal read failed: {err}")))?;
        Ok(buf)
    }

    /// Sends a tagged command and collects untagged lines and optional literal payloads
    /// until the matching `<tag> OK|NO|BAD` response arrives.
    async fn run_tagged(
        &mut self,
        command: &str,
    ) -> Result<(Vec<String>, Vec<Vec<u8>>), EmailIngestError> {
        let tag = self.next_tag();
        self.write_command(&format!("{tag} {command}")).await?;

        let mut lines = Vec::new();
        let mut literals = Vec::new();

        loop {
            let line = self.read_line_bounded().await?;
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);

            if let Some(rest) = trimmed.strip_prefix(&format!("{tag} ")) {
                if rest.starts_with("OK") {
                    return Ok((lines, literals));
                }
                return Err(EmailIngestError::Imap(format!(
                    "IMAP command rejected: {rest}"
                )));
            }

            if let Some(lit_len) = parse_imap_literal_size(trimmed) {
                let data = self.read_exact_bytes(lit_len).await?;
                literals.push(data);
            }
            lines.push(trimmed.to_string());
        }
    }
}

#[async_trait]
impl ImapClient for TlsImapClient {
    async fn login(&mut self, username: &str, password: &str) -> Result<(), EmailIngestError> {
        let u = imap_quote(username)?;
        let p = imap_quote(password)?;
        let _ = self.run_tagged(&format!("LOGIN {u} {p}")).await?;
        Ok(())
    }

    async fn select(&mut self, folder: &str) -> Result<(), EmailIngestError> {
        let f = imap_quote(folder)?;
        let _ = self.run_tagged(&format!("SELECT {f}")).await?;
        Ok(())
    }

    async fn uid_search_unseen(&mut self) -> Result<Vec<u32>, EmailIngestError> {
        let (lines, _) = self.run_tagged("UID SEARCH UNSEEN").await?;
        let mut uids = Vec::new();
        for line in lines {
            if let Some(rest) = line.strip_prefix("* SEARCH") {
                for tok in rest.split_whitespace() {
                    if let Ok(uid) = tok.parse::<u32>() {
                        uids.push(uid);
                    }
                }
            }
        }
        Ok(uids)
    }

    async fn uid_fetch_rfc822(&mut self, uid: u32) -> Result<Vec<u8>, EmailIngestError> {
        let (_, literals) = self
            .run_tagged(&format!("UID FETCH {uid} (BODY.PEEK[])"))
            .await?;
        literals.into_iter().next().ok_or_else(|| {
            EmailIngestError::Imap(format!(
                "IMAP server returned no RFC822 literal for UID {uid}"
            ))
        })
    }

    async fn uid_mark_seen(&mut self, uid: u32) -> Result<(), EmailIngestError> {
        let _ = self
            .run_tagged(&format!("UID STORE {uid} +FLAGS.SILENT (\\Seen)"))
            .await?;
        Ok(())
    }

    async fn uid_move_to_folder(
        &mut self,
        uid: u32,
        dest_folder: &str,
    ) -> Result<(), EmailIngestError> {
        let dest = imap_quote(dest_folder)?;
        // Prefer RFC 6851 UID MOVE; fall back to UID COPY + \Deleted + EXPUNGE when unsupported.
        if self
            .run_tagged(&format!("UID MOVE {uid} {dest}"))
            .await
            .is_ok()
        {
            return Ok(());
        }
        let _ = self.run_tagged(&format!("UID COPY {uid} {dest}")).await?;
        let _ = self
            .run_tagged(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"))
            .await?;
        let _ = self.run_tagged("EXPUNGE").await?;
        Ok(())
    }

    async fn idle_wait(&mut self, wait_duration: Duration) -> Result<bool, EmailIngestError> {
        let tag = self.next_tag();
        self.write_command(&format!("{tag} IDLE")).await?;

        let cont = self.read_line_bounded().await?;
        if !cont.starts_with('+') {
            return Err(EmailIngestError::Imap(format!(
                "IMAP server rejected IDLE: {}",
                cont.trim()
            )));
        }

        let mut got_update = false;
        let wait_res = timeout(wait_duration, async {
            loop {
                let mut buf = Vec::new();
                let n = self.reader.read_until(b'\n', &mut buf).await?;
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "IMAP IDLE stream closed",
                    ));
                }
                let line = String::from_utf8_lossy(&buf);
                if line.contains("EXISTS") || line.contains("RECENT") {
                    return Ok(true);
                }
            }
        })
        .await;

        match wait_res {
            Ok(Ok(updated)) => got_update = updated,
            Ok(Err(err)) => {
                return Err(EmailIngestError::Imap(format!(
                    "IMAP IDLE I/O error: {err}"
                )));
            }
            Err(_) => {
                // Normal IDLE timeout — send DONE and refresh.
            }
        }

        self.write_command("DONE").await?;
        loop {
            let line = self.read_line_bounded().await?;
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if let Some(rest) = trimmed.strip_prefix(&format!("{tag} ")) {
                if rest.starts_with("OK") {
                    break;
                }
                return Err(EmailIngestError::Imap(format!(
                    "IMAP IDLE termination rejected: {rest}"
                )));
            }
        }
        Ok(got_update)
    }

    async fn logout(&mut self) -> Result<(), EmailIngestError> {
        let _ = self.run_tagged("LOGOUT").await;
        Ok(())
    }
}

/// Quotes an IMAP string argument, rejecting control characters that could inject commands.
pub fn imap_quote(value: &str) -> Result<String, EmailIngestError> {
    if value.contains('\r') || value.contains('\n') || value.contains('\0') {
        return Err(EmailIngestError::BadRequest {
            code: "invalid_imap_argument",
            message: "IMAP argument contains disallowed control characters".to_string(),
        });
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{escaped}\""))
}

/// Parses an RFC 3501 literal size suffix `{1234}` from an IMAP response line.
#[must_use]
pub fn parse_imap_literal_size(line: &str) -> Option<usize> {
    let open = line.rfind('{')?;
    let close = line[open + 1..].find('}')?;
    if open + 1 + close + 1 != line.len() {
        return None;
    }
    line[open + 1..open + 1 + close].parse::<usize>().ok()
}

/// Shared runtime services required by IMAP polling and IDLE workers.
#[derive(Debug, Clone)]
pub struct ImapPollContext {
    /// Email ingestion state (AES-256-GCM cipher + Message-ID dedup store).
    pub ingest: EmailIngestState,
    /// Persistent repository handle.
    pub repo: Arc<dyn Repository>,
    /// Authoritative sync service for creating Inbox tasks & emitting WS deltas.
    pub sync: Arc<SyncService>,
}

/// Polls an IMAP mailbox once using an injected [`ImapClient`]:
/// decrypts the stored AES-256-GCM IMAP password, logs in, selects folder, fetches unseen UIDs,
/// applies optional plus-address & sender allowlist filters, ingests each message through
/// [`EmailIngestState::ingest_email_for_inbox`] (with `Message-ID` dedup + `SyncService::push`),
/// marks `\Seen`, and moves to `archive_folder` if configured.
pub async fn poll_imap_mailbox_once(
    ctx: &ImapPollContext,
    inbox: &EmailInbox,
    settings: &StoredEmailSettings,
    imap_cfg: &StoredImapConfig,
    client: &mut dyn ImapClient,
    local_today: CalendarDate,
) -> Result<ImapPollReport, EmailIngestError> {
    if !inbox.enabled || !imap_cfg.enabled {
        return Ok(ImapPollReport::default());
    }

    let encrypted_pw = imap_cfg
        .password_enc
        .as_deref()
        .ok_or_else(|| EmailIngestError::Imap("IMAP password is not configured".to_string()))?;
    let password = ctx.ingest.crypto.decrypt_secret(encrypted_pw)?;

    client.login(&imap_cfg.username, &password).await?;
    let folder = if imap_cfg.folder.trim().is_empty() {
        "INBOX"
    } else {
        imap_cfg.folder.trim()
    };
    client.select(folder).await?;

    let uids = client.uid_search_unseen().await?;
    let mut report = ImapPollReport {
        unseen_found: uids.len(),
        ..ImapPollReport::default()
    };

    for uid in uids {
        let raw = match client.uid_fetch_rfc822(uid).await {
            Ok(bytes) => bytes,
            Err(err) => {
                report.errors.push(format!("uid {uid} fetch failed: {err}"));
                continue;
            }
        };

        let email = match parse_rfc822(&raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                report.errors.push(format!("uid {uid} parse failed: {err}"));
                continue;
            }
        };

        if let Some(ref plus_filter) = imap_cfg.plus_address_filter
            && !plus_filter.trim().is_empty()
            && !matches_plus_address(&email.to, plus_filter)
        {
            report.skipped_plus_address += 1;
            continue;
        }

        if !matches_sender_allowlist(&email.from, &settings.sender_allowlist) {
            report.skipped_allowlist += 1;
            continue;
        }

        match ctx
            .ingest
            .ingest_email_for_inbox(&ctx.repo, &ctx.sync, inbox, settings, &email, local_today)
            .await
        {
            Ok(IngestEmailResult::Ingested { .. }) => {
                report.ingested += 1;
            }
            Ok(IngestEmailResult::Duplicate { .. }) => {
                report.deduplicated += 1;
            }
            Err(err) => {
                report
                    .errors
                    .push(format!("uid {uid} ingest failed: {err}"));
                continue;
            }
        }

        if let Err(err) = client.uid_mark_seen(uid).await {
            report
                .errors
                .push(format!("uid {uid} mark seen failed: {err}"));
            continue;
        }
        report.marked_seen += 1;

        if let Some(ref archive) = imap_cfg.archive_folder
            && !archive.trim().is_empty()
        {
            if let Err(err) = client.uid_move_to_folder(uid, archive.trim()).await {
                report
                    .errors
                    .push(format!("uid {uid} archive failed: {err}"));
            } else {
                report.archived += 1;
            }
        }
    }

    let _ = client.logout().await;
    Ok(report)
}

/// Long-running IMAP TLS IDLE/polling loop with exponential reconnect backoff and clean shutdown.
///
/// Uses `connect_client` factory so both production (`TlsImapClient::connect`) and tests can
/// drive the reconnect/IDLE lifecycle deterministically.
pub async fn run_imap_worker_loop<F, Fut>(
    ctx: ImapPollContext,
    user_id: UserId,
    inbox_id: Uuid,
    mut shutdown: watch::Receiver<bool>,
    mut backoff: ReconnectBackoff,
    mut connect_client: F,
) where
    F: FnMut(String, u16) -> Fut + Send,
    Fut: std::future::Future<Output = Result<Box<dyn ImapClient>, EmailIngestError>> + Send,
{
    loop {
        if *shutdown.borrow() {
            break;
        }

        let maybe_inbox = match ctx.repo.list_email_inboxes(user_id).await {
            Ok(list) => list.into_iter().find(|i| i.id == inbox_id),
            Err(err) => {
                tracing::warn!(error = %err, %inbox_id, "IMAP worker failed to load inbox");
                None
            }
        };

        let Some(inbox) = maybe_inbox.filter(|i| i.enabled) else {
            break;
        };

        let settings = match ctx.ingest.store.get_settings(inbox_id).await {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(error = %err, %inbox_id, "IMAP worker failed to load settings");
                let delay = backoff.next_delay();
                tokio::select! {
                    _ = sleep(delay) => continue,
                    _ = shutdown.changed() => break,
                }
            }
        };

        let Some(imap_cfg) = settings.imap.clone().filter(|c| c.enabled) else {
            break;
        };

        match connect_client(imap_cfg.host.clone(), imap_cfg.port).await {
            Ok(mut client) => {
                let today = current_utc_calendar_date();
                match poll_imap_mailbox_once(
                    &ctx,
                    &inbox,
                    &settings,
                    &imap_cfg,
                    client.as_mut(),
                    today,
                )
                .await
                {
                    Ok(report) => {
                        backoff.reset();
                        tracing::debug!(
                            %inbox_id,
                            ingested = report.ingested,
                            deduplicated = report.deduplicated,
                            archived = report.archived,
                            "IMAP poll cycle completed"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, %inbox_id, "IMAP poll cycle failed");
                        let delay = backoff.next_delay();
                        tokio::select! {
                            _ = sleep(delay) => continue,
                            _ = shutdown.changed() => break,
                        }
                    }
                }

                let wait_secs = imap_cfg.poll_interval_secs.clamp(5, 900);
                tokio::select! {
                    _ = sleep(Duration::from_secs(wait_secs)) => {}
                    _ = shutdown.changed() => break,
                }
            }
            Err(err) => {
                let delay = backoff.next_delay();
                tracing::warn!(
                    error = %err,
                    %inbox_id,
                    retry_in_secs = delay.as_secs(),
                    "IMAP TLS connect failed; backing off"
                );
                tokio::select! {
                    _ = sleep(delay) => {}
                    _ = shutdown.changed() => break,
                }
            }
        }
    }
}
