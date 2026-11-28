//! Pure-Rust AWS Signature Version 4 (`HMAC-SHA256` + `SHA-256` payload hash) S3-compatible
//! backup sink supporting AWS S3, Cloudflare R2, Backblaze B2, and MinIO.

use std::collections::HashSet;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use hmac::{Hmac, Mac};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use reqwest::Client;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest, Sha256};
use url::Url;

use crate::backup::config::S3BackupConfig;
use crate::backup::{
    BackupError, BackupObject, BackupResult, BackupSink, is_backup_filename,
    parse_backup_filename_timestamp, validate_backup_key,
};

type HmacSha256 = Hmac<Sha256>;

/// AWS SigV4 service name for S3-compatible APIs.
const AWS_S3_SERVICE: &str = "s3";

/// HTTP request timeout for S3 object operations.
const S3_HTTP_TIMEOUT: Duration = Duration::from_secs(120);

/// Hard upper bound on `ListObjectsV2` pagination iterations to guard against runaway servers.
pub(crate) const MAX_LIST_PAGES: usize = 1000;

/// Signed AWS Signature Version 4 header bundle for an S3 HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedS3Headers {
    /// `Authorization: AWS4-HMAC-SHA256 Credential=..., SignedHeaders=..., Signature=...`
    pub authorization: String,
    /// `x-amz-date` in `YYYYMMDDTHHMMSSZ` UTC format.
    pub amz_date: String,
    /// `x-amz-content-sha256` lowercase hex SHA-256 of the request body.
    pub payload_sha256: String,
    /// Canonical `Host` header value (including non-default `:port`).
    pub host: String,
}

/// Pure-Rust S3-compatible backup sink using AWS Signature Version 4.
#[derive(Debug, Clone)]
pub struct S3BackupSink {
    config: S3BackupConfig,
    client: Client,
}

impl S3BackupSink {
    /// Creates a new [`S3BackupSink`] with a configured `reqwest::Client`.
    pub fn new(config: S3BackupConfig) -> BackupResult<Self> {
        let client = Client::builder()
            .timeout(S3_HTTP_TIMEOUT)
            .build()
            .map_err(|err| BackupError::S3(format!("failed to build HTTP client: {err}")))?;
        Ok(Self { config, client })
    }

    /// Creates a new [`S3BackupSink`] with an explicit `reqwest::Client` (useful in tests).
    #[must_use]
    pub fn with_client(config: S3BackupConfig, client: Client) -> Self {
        Self { config, client }
    }

    /// Returns the underlying [`S3BackupConfig`].
    #[must_use]
    pub fn config(&self) -> &S3BackupConfig {
        &self.config
    }

    /// Computes the full S3 object key including any configured prefix.
    #[must_use]
    pub fn full_key(&self, filename: &str) -> String {
        if self.config.prefix.is_empty() {
            filename.to_string()
        } else {
            format!("{}/{filename}", self.config.prefix)
        }
    }

    /// Strips the configured prefix from a full S3 object key, returning the bare backup filename.
    fn strip_prefix<'a>(&self, full_key: &'a str) -> Option<&'a str> {
        if self.config.prefix.is_empty() {
            Some(full_key)
        } else {
            full_key
                .strip_prefix(&self.config.prefix)
                .and_then(|rest| rest.strip_prefix('/'))
        }
    }

    /// Constructs the base URL (bucket root) and canonical path prefix for either path-style
    /// (custom endpoints: MinIO, R2, B2, local mock) or virtual-hosted AWS S3 endpoints.
    fn build_url(
        &self,
        object_key: Option<&str>,
        query_pairs: &[(&str, &str)],
    ) -> BackupResult<Url> {
        let base = match &self.config.endpoint {
            Some(ep) => {
                // Custom endpoint: path-style `{endpoint}/{bucket}[/{key}]`
                let encoded_bucket = aws_uri_encode(&self.config.bucket, true);
                match object_key {
                    Some(key) => {
                        let encoded_key = aws_uri_encode(key, false);
                        format!("{ep}/{encoded_bucket}/{encoded_key}")
                    }
                    None => format!("{ep}/{encoded_bucket}"),
                }
            }
            None => {
                // Default AWS S3: virtual-hosted style `https://{bucket}.s3.{region}.amazonaws.com/[{key}]`
                match object_key {
                    Some(key) => {
                        let encoded_key = aws_uri_encode(key, false);
                        format!(
                            "https://{}.s3.{}.amazonaws.com/{encoded_key}",
                            self.config.bucket, self.config.region
                        )
                    }
                    None => format!(
                        "https://{}.s3.{}.amazonaws.com/",
                        self.config.bucket, self.config.region
                    ),
                }
            }
        };

        let full_url = if query_pairs.is_empty() {
            base
        } else {
            let qs = build_canonical_query_string(query_pairs);
            format!("{base}?{qs}")
        };

        Url::parse(&full_url)
            .map_err(|err| BackupError::S3(format!("invalid S3 request URL '{full_url}': {err}")))
    }

    fn build_signed_headers(
        &self,
        method: &str,
        url: &Url,
        query_pairs: &[(&str, &str)],
        payload: &[u8],
        content_type: Option<&str>,
    ) -> BackupResult<HeaderMap> {
        let signed = sign_s3_request(
            method,
            url,
            query_pairs,
            payload,
            content_type,
            &self.config.region,
            &self.config.access_key,
            self.config.secret_key(),
            Timestamp::now(),
        )?;

        let mut headers = HeaderMap::new();
        headers.insert(
            HOST,
            HeaderValue::from_str(&signed.host)
                .map_err(|err| BackupError::S3(format!("invalid Host header: {err}")))?,
        );
        headers.insert(
            HeaderName::from_static("x-amz-date"),
            HeaderValue::from_str(&signed.amz_date)
                .map_err(|err| BackupError::S3(format!("invalid x-amz-date header: {err}")))?,
        );
        headers.insert(
            HeaderName::from_static("x-amz-content-sha256"),
            HeaderValue::from_str(&signed.payload_sha256).map_err(|err| {
                BackupError::S3(format!("invalid x-amz-content-sha256 header: {err}"))
            })?,
        );
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&signed.authorization)
                .map_err(|err| BackupError::S3(format!("invalid Authorization header: {err}")))?,
        );
        if let Some(ct) = content_type {
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_str(ct).map_err(|err| {
                    BackupError::S3(format!("invalid Content-Type header: {err}"))
                })?,
            );
        }
        Ok(headers)
    }

    /// Uploads raw backup bytes via `PUT /{bucket}/{key}` with AWS SigV4 authentication.
    pub async fn put_object(&self, filename: &str, data: &[u8]) -> BackupResult<BackupObject> {
        validate_backup_key(filename)?;
        let full_key = self.full_key(filename);
        let url = self.build_url(Some(&full_key), &[])?;
        let content_type = "application/octet-stream";
        let headers = self.build_signed_headers("PUT", &url, &[], data, Some(content_type))?;

        let response = self
            .client
            .put(url)
            .headers(headers)
            .body(data.to_vec())
            .send()
            .await
            .map_err(|err| BackupError::S3(format!("PUT object '{full_key}' failed: {err}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(BackupError::S3(format!(
                "PUT object '{full_key}' returned HTTP {status}: {body}"
            )));
        }

        let created_at = parse_backup_filename_timestamp(filename).unwrap_or_else(Timestamp::now);
        Ok(BackupObject {
            key: filename.to_string(),
            size_bytes: data.len() as u64,
            created_at,
        })
    }

    /// Lists stored backup objects via `GET ?list-type=2&prefix=...` (handling pagination).
    pub async fn list_objects(&self) -> BackupResult<Vec<BackupObject>> {
        let list_prefix = if self.config.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.config.prefix)
        };

        let mut backups = Vec::new();
        let mut continuation_token: Option<String> = None;
        let mut seen_tokens: HashSet<String> = HashSet::new();
        let mut pages_fetched: usize = 0;

        loop {
            pages_fetched += 1;
            if pages_fetched > MAX_LIST_PAGES {
                return Err(BackupError::S3(format!(
                    "S3 ListObjectsV2 exceeded maximum page limit ({MAX_LIST_PAGES})"
                )));
            }

            let mut query_pairs: Vec<(&str, &str)> = vec![("list-type", "2")];
            if !list_prefix.is_empty() {
                query_pairs.push(("prefix", &list_prefix));
            }
            if let Some(ref token) = continuation_token {
                query_pairs.push(("continuation-token", token.as_str()));
            }

            let url = self.build_url(None, &query_pairs)?;
            let headers = self.build_signed_headers("GET", &url, &query_pairs, b"", None)?;

            let response = self
                .client
                .get(url)
                .headers(headers)
                .send()
                .await
                .map_err(|err| BackupError::S3(format!("GET ListObjectsV2 failed: {err}")))?;

            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                return Err(BackupError::S3(format!(
                    "GET ListObjectsV2 returned HTTP {status}: {body}"
                )));
            }

            let xml = response.text().await.map_err(|err| {
                BackupError::S3(format!("failed reading ListObjectsV2 body: {err}"))
            })?;

            let page = parse_list_objects_v2_xml(&xml)?;
            for item in page.objects {
                let Some(relative_key) = self.strip_prefix(&item.key) else {
                    continue;
                };
                if relative_key.contains('/') || !is_backup_filename(relative_key) {
                    continue;
                }
                let created_at = parse_backup_filename_timestamp(relative_key)
                    .or(item.last_modified)
                    .unwrap_or(Timestamp::UNIX_EPOCH);
                backups.push(BackupObject {
                    key: relative_key.to_string(),
                    size_bytes: item.size_bytes,
                    created_at,
                });
            }

            if page.is_truncated
                && let Some(next_token) = page.next_continuation_token
            {
                if !seen_tokens.insert(next_token.clone()) {
                    return Err(BackupError::S3(format!(
                        "S3 ListObjectsV2 returned repeated NextContinuationToken '{next_token}'"
                    )));
                }
                continuation_token = Some(next_token);
                continue;
            }
            break;
        }

        backups.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.key.cmp(&a.key))
        });
        Ok(backups)
    }

    /// Deletes a stored backup object via `DELETE /{bucket}/{key}`.
    pub async fn delete_object(&self, filename: &str) -> BackupResult<()> {
        validate_backup_key(filename)?;
        let full_key = self.full_key(filename);
        let url = self.build_url(Some(&full_key), &[])?;
        let headers = self.build_signed_headers("DELETE", &url, &[], b"", None)?;

        let response = self
            .client
            .delete(url)
            .headers(headers)
            .send()
            .await
            .map_err(|err| BackupError::S3(format!("DELETE object '{full_key}' failed: {err}")))?;

        let status = response.status();
        if status.is_success() || status.as_u16() == 404 {
            Ok(())
        } else {
            let body = response.text().await.unwrap_or_default();
            Err(BackupError::S3(format!(
                "DELETE object '{full_key}' returned HTTP {status}: {body}"
            )))
        }
    }
}

#[async_trait]
impl BackupSink for S3BackupSink {
    fn label(&self) -> String {
        if self.config.prefix.is_empty() {
            format!("s3://{}", self.config.bucket)
        } else {
            format!("s3://{}/{}", self.config.bucket, self.config.prefix)
        }
    }

    async fn put(&self, filename: &str, data: &[u8]) -> BackupResult<BackupObject> {
        self.put_object(filename, data).await
    }

    async fn list(&self) -> BackupResult<Vec<BackupObject>> {
        self.list_objects().await
    }

    async fn delete(&self, key: &str) -> BackupResult<()> {
        self.delete_object(key).await
    }
}

/// Computes AWS Signature Version 4 headers for an S3 HTTP request.
#[allow(clippy::too_many_arguments)]
pub fn sign_s3_request(
    method: &str,
    url: &Url,
    query_pairs: &[(&str, &str)],
    payload: &[u8],
    content_type: Option<&str>,
    region: &str,
    access_key: &str,
    secret_key: &str,
    now: Timestamp,
) -> BackupResult<SignedS3Headers> {
    let dt = TimeZone::UTC.to_datetime(now);
    let date_stamp = format!("{:04}{:02}{:02}", dt.year(), dt.month(), dt.day());
    let amz_date = format!(
        "{date_stamp}T{:02}{:02}{:02}Z",
        dt.hour(),
        dt.minute(),
        dt.second()
    );

    let host = match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        (None, _) => {
            return Err(BackupError::S3(format!(
                "S3 URL '{url}' is missing a host component"
            )));
        }
    };

    let payload_sha256 = sha256_hex_bytes(payload);

    let canonical_uri = if url.path().is_empty() {
        "/".to_string()
    } else {
        url.path().to_string()
    };
    let canonical_query = build_canonical_query_string(query_pairs);

    // Canonical headers MUST be sorted lexicographically by lowercase header name.
    let mut header_entries: Vec<(&str, String)> = vec![
        ("host", host.clone()),
        ("x-amz-content-sha256", payload_sha256.clone()),
        ("x-amz-date", amz_date.clone()),
    ];
    if let Some(ct) = content_type {
        header_entries.push(("content-type", ct.trim().to_string()));
    }
    header_entries.sort_by(|a, b| a.0.cmp(b.0));

    let mut canonical_headers = String::new();
    let mut signed_headers_list = Vec::with_capacity(header_entries.len());
    for (name, value) in &header_entries {
        canonical_headers.push_str(name);
        canonical_headers.push(':');
        canonical_headers.push_str(value);
        canonical_headers.push('\n');
        signed_headers_list.push(*name);
    }
    let signed_headers = signed_headers_list.join(";");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
    );
    let canonical_request_hash = sha256_hex_bytes(canonical_request.as_bytes());

    let credential_scope = format!("{date_stamp}/{region}/{AWS_S3_SERVICE}/aws4_request");
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_request_hash}");

    let k_secret = format!("AWS4{secret_key}");
    let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes())?;
    let k_region = hmac_sha256(&k_date, region.as_bytes())?;
    let k_service = hmac_sha256(&k_region, AWS_S3_SERVICE.as_bytes())?;
    let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    Ok(SignedS3Headers {
        authorization,
        amz_date,
        payload_sha256,
        host,
    })
}

/// AWS SigV4 percent-encoding (RFC 3986 unreserved characters preserved; `/` preserved only when `!encode_slash`).
#[must_use]
pub fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b'/' if !encode_slash => out.push('/'),
            b => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Builds a canonical AWS SigV4 sorted query string from raw key-value pairs.
#[must_use]
pub fn build_canonical_query_string(pairs: &[(&str, &str)]) -> String {
    let mut encoded: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| (aws_uri_encode(k, true), aws_uri_encode(v, true)))
        .collect();
    encoded.sort();
    encoded
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn sha256_hex_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> BackupResult<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|err| BackupError::S3(format!("HMAC-SHA256 init error: {err}")))?;
    mac.update(msg);
    Ok(mac.finalize().into_bytes().to_vec())
}

/// Parsed single `<Contents>` item from an S3 `ListBucketResult` XML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawS3ListItem {
    pub(crate) key: String,
    pub(crate) size_bytes: u64,
    pub(crate) last_modified: Option<Timestamp>,
}

/// Parsed page from an S3 `ListObjectsV2` XML response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawS3ListPage {
    pub(crate) objects: Vec<RawS3ListItem>,
    pub(crate) is_truncated: bool,
    pub(crate) next_continuation_token: Option<String>,
}

/// Parses an S3 `ListBucketResult` XML document without external XML crate dependencies.
///
/// Supports opening tags both with and without XML attributes (e.g. `<Contents>` or `<Contents xmlns="...">`).
pub(crate) fn parse_list_objects_v2_xml(xml: &str) -> BackupResult<RawS3ListPage> {
    let mut objects = Vec::new();
    let mut rest = xml;

    while let Some((_, content_start, self_closing)) = find_open_tag(rest, "Contents") {
        let after_start = &rest[content_start..];
        if self_closing {
            rest = after_start;
            continue;
        }
        let Some(end_idx) = after_start.find("</Contents>") else {
            return Err(BackupError::S3(
                "malformed ListObjectsV2 XML: unclosed <Contents> element".to_string(),
            ));
        };
        let block = &after_start[..end_idx];

        if let Some(raw_key) = extract_xml_tag(block, "Key") {
            let key = unescape_xml(&raw_key);
            let size_bytes = extract_xml_tag(block, "Size")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let last_modified = extract_xml_tag(block, "LastModified")
                .and_then(|s| Timestamp::from_str(s.trim()).ok());
            objects.push(RawS3ListItem {
                key,
                size_bytes,
                last_modified,
            });
        }

        rest = &after_start[end_idx + "</Contents>".len()..];
    }

    let is_truncated =
        extract_xml_tag(xml, "IsTruncated").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let next_continuation_token = extract_xml_tag(xml, "NextContinuationToken")
        .map(|s| unescape_xml(s.trim()))
        .filter(|s| !s.is_empty());

    Ok(RawS3ListPage {
        objects,
        is_truncated,
        next_continuation_token,
    })
}

/// Finds `<tag>` or `<tag ...>` in `xml`, returning `(tag_start, byte_offset_after_gt, is_self_closing)`.
fn find_open_tag(xml: &str, tag: &str) -> Option<(usize, usize, bool)> {
    let needle = format!("<{tag}");
    let bytes = xml.as_bytes();
    let mut search_from = 0;

    while let Some(rel) = xml[search_from..].find(&needle) {
        let start = search_from + rel;
        let after_name = start + needle.len();
        let &next_byte = bytes.get(after_name)?;

        if next_byte == b'>' {
            return Some((start, after_name + 1, false));
        }
        if next_byte == b'/' && bytes.get(after_name + 1) == Some(&b'>') {
            return Some((start, after_name + 2, true));
        }
        if next_byte.is_ascii_whitespace() {
            let gt_rel = xml[after_name..].find('>')?;
            let gt_pos = after_name + gt_rel;
            let self_closing = xml[after_name..gt_pos].trim_end().ends_with('/');
            return Some((start, gt_pos + 1, self_closing));
        }

        search_from = after_name;
    }

    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let (_, content_start, self_closing) = find_open_tag(xml, tag)?;
    if self_closing {
        return Some(String::new());
    }
    let close = format!("</{tag}>");
    let tail = &xml[content_start..];
    let end = tail.find(&close)?;
    Some(tail[..end].to_string())
}

/// Single-pass XML entity unescaper (prevents double-unescaping `&amp;lt;` into `<`).
pub(crate) fn unescape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;

    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx..];
        if let Some(tail) = after_amp.strip_prefix("&amp;") {
            out.push('&');
            rest = tail;
        } else if let Some(tail) = after_amp.strip_prefix("&lt;") {
            out.push('<');
            rest = tail;
        } else if let Some(tail) = after_amp.strip_prefix("&gt;") {
            out.push('>');
            rest = tail;
        } else if let Some(tail) = after_amp.strip_prefix("&quot;") {
            out.push('"');
            rest = tail;
        } else if let Some(tail) = after_amp.strip_prefix("&apos;") {
            out.push('\'');
            rest = tail;
        } else {
            out.push('&');
            rest = &after_amp[1..];
        }
    }
    out.push_str(rest);
    out
}
