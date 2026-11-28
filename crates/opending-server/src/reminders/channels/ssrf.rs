//! SSRF validation policy for outbound Web Push and self-hosted notification channels
//! (`ntfy`, `Gotify`, `Apprise`).
//!
//! Blocks loopback, RFC 1918 private, link-local / cloud metadata, and IPv6 ULA/link-local
//! addresses by default. Self-hosted homelab deployments may explicitly opt in to private LAN
//! targets via `OPENDING_ALLOW_PRIVATE_WEBHOOKS=true` (`allow_private_lan: true`), while still
//! blocking cloud metadata / link-local endpoints (`169.254.0.0/16`, `fe80::/10`).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use thiserror::Error;
use url::Url;

/// Environment variable allowing outbound notification requests to private LAN / loopback hosts.
pub const ALLOW_PRIVATE_WEBHOOKS_ENV: &str = "OPENDING_ALLOW_PRIVATE_WEBHOOKS";

/// Outbound URL SSRF policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SsrfPolicy {
    /// When `true`, allows loopback and RFC 1918 / IPv6 ULA private LAN hosts (e.g. homelab ntfy/Gotify).
    /// Cloud metadata (`169.254.0.0/16`, `fe80::/10`) and non-HTTP(S) schemes remain blocked.
    pub allow_private_lan: bool,
}

/// Errors produced when validating outbound notification URLs.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SsrfError {
    /// URL could not be parsed.
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    /// Scheme is not `http` or `https`.
    #[error("unsupported URL scheme '{0}'; only http and https are allowed")]
    DisallowedScheme(String),
    /// URL lacks a host component.
    #[error("URL is missing a host")]
    MissingHost,
    /// Hostname or resolved IP is blocked by SSRF policy.
    #[error("outbound target '{target}' is blocked by SSRF policy ({reason})")]
    BlockedTarget {
        /// Original host or IP string.
        target: String,
        /// Machine-readable/human reason.
        reason: String,
    },
    /// DNS resolution failed for the target hostname.
    #[error("failed to resolve host '{host}': {reason}")]
    DnsResolutionFailed {
        /// Target hostname.
        host: String,
        /// Underlying error text.
        reason: String,
    },
}

impl SsrfPolicy {
    /// Loads [`SsrfPolicy`] from `OPENDING_ALLOW_PRIVATE_WEBHOOKS` (defaults to `false`).
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Loads [`SsrfPolicy`] from a custom environment lookup closure.
    #[must_use]
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let allow_private_lan = lookup(ALLOW_PRIVATE_WEBHOOKS_ENV).is_some_and(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        });
        Self { allow_private_lan }
    }

    /// Synchronously validates URL syntax, scheme, host literal, and literal IP rules
    /// (without performing DNS resolution).
    pub fn validate_url_syntax(&self, raw_url: &str) -> Result<Url, SsrfError> {
        let trimmed = raw_url.trim();
        let parsed = Url::parse(trimmed).map_err(|err| SsrfError::InvalidUrl(err.to_string()))?;

        match parsed.scheme() {
            "http" | "https" => {}
            other => return Err(SsrfError::DisallowedScheme(other.to_string())),
        }

        let Some(host) = parsed.host_str() else {
            return Err(SsrfError::MissingHost);
        };
        let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
        if host_lower.is_empty() {
            return Err(SsrfError::MissingHost);
        }

        // Always block well-known cloud metadata hostnames even if private LAN is enabled.
        if host_lower == "metadata.google.internal"
            || host_lower == "metadata.goog"
            || host_lower == "instance-data"
        {
            return Err(SsrfError::BlockedTarget {
                target: host.to_string(),
                reason: "cloud metadata hostname is forbidden".to_string(),
            });
        }

        if !self.allow_private_lan
            && (host_lower == "localhost"
                || host_lower.ends_with(".localhost")
                || host_lower.ends_with(".local")
                || host_lower.ends_with(".internal"))
        {
            return Err(SsrfError::BlockedTarget {
                target: host.to_string(),
                reason: "localhost/private hostname blocked by default".to_string(),
            });
        }

        // Check IP literal directly (strip IPv6 brackets if present).
        let unbracketed = host_lower
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&host_lower);
        if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            self.validate_ip(ip)?;
        }

        Ok(parsed)
    }

    /// Validates URL syntax AND resolves DNS to verify every resolved IP address satisfies the policy.
    pub async fn validate_url(&self, raw_url: &str) -> Result<Url, SsrfError> {
        let parsed = self.validate_url_syntax(raw_url)?;
        let host = parsed.host_str().ok_or(SsrfError::MissingHost)?;
        let unbracketed = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);

        if let Ok(ip) = unbracketed.parse::<IpAddr>() {
            self.validate_ip(ip)?;
            return Ok(parsed);
        }

        let port = parsed.port_or_known_default().unwrap_or(443);
        let addrs = tokio::net::lookup_host((unbracketed, port))
            .await
            .map_err(|err| SsrfError::DnsResolutionFailed {
                host: host.to_string(),
                reason: err.to_string(),
            })?;

        let mut resolved_any = false;
        for addr in addrs {
            resolved_any = true;
            self.validate_ip(addr.ip())?;
        }
        if !resolved_any {
            return Err(SsrfError::DnsResolutionFailed {
                host: host.to_string(),
                reason: "DNS returned no addresses".to_string(),
            });
        }

        Ok(parsed)
    }

    /// Validates a single [`IpAddr`] against this SSRF policy.
    pub fn validate_ip(&self, ip: IpAddr) -> Result<(), SsrfError> {
        match ip {
            IpAddr::V4(v4) => self.validate_ipv4(v4),
            IpAddr::V6(v6) => self.validate_ipv6(v6),
        }
    }

    fn validate_ipv4(&self, ip: Ipv4Addr) -> Result<(), SsrfError> {
        let octets = ip.octets();

        // Always blocked (even with allow_private_lan):
        // - 0.0.0.0/8 (unspecified / this network)
        // - 169.254.0.0/16 (link-local & AWS/GCP/Azure metadata 169.254.169.254)
        // - 224.0.0.0/4 (multicast) & 240.0.0.0/4 (reserved/broadcast)
        if octets[0] == 0 {
            return Err(SsrfError::BlockedTarget {
                target: ip.to_string(),
                reason: "0.0.0.0/8 unspecified network is forbidden".to_string(),
            });
        }
        if octets[0] == 169 && octets[1] == 254 {
            return Err(SsrfError::BlockedTarget {
                target: ip.to_string(),
                reason: "169.254.0.0/16 link-local / metadata IP is forbidden".to_string(),
            });
        }
        if octets[0] >= 224 {
            return Err(SsrfError::BlockedTarget {
                target: ip.to_string(),
                reason: "multicast/reserved IPv4 range is forbidden".to_string(),
            });
        }

        if !self.allow_private_lan {
            // 127.0.0.0/8 loopback
            if octets[0] == 127 {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "127.0.0.0/8 loopback blocked (set OPENDING_ALLOW_PRIVATE_WEBHOOKS=true to allow LAN)".to_string(),
                });
            }
            // 10.0.0.0/8 private
            if octets[0] == 10 {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "10.0.0.0/8 private LAN blocked".to_string(),
                });
            }
            // 172.16.0.0/12 private
            if octets[0] == 172 && (16..=31).contains(&octets[1]) {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "172.16.0.0/12 private LAN blocked".to_string(),
                });
            }
            // 192.168.0.0/16 private
            if octets[0] == 192 && octets[1] == 168 {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "192.168.0.0/16 private LAN blocked".to_string(),
                });
            }
            // 100.64.0.0/10 carrier-grade NAT / shared space
            if octets[0] == 100 && (64..=127).contains(&octets[1]) {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "100.64.0.0/10 shared/CGNAT address space blocked".to_string(),
                });
            }
        }

        Ok(())
    }

    fn validate_ipv6(&self, ip: Ipv6Addr) -> Result<(), SsrfError> {
        let segments = ip.segments();

        // Check :: (unspecified) and ::1 (loopback) BEFORE `to_ipv4()` so `::1` is treated
        // strictly as IPv6 loopback (not IPv4-compatible `0.0.0.1`).
        if ip.is_unspecified() {
            return Err(SsrfError::BlockedTarget {
                target: ip.to_string(),
                reason: ":: unspecified IPv6 address is forbidden".to_string(),
            });
        }
        if ip.is_loopback() {
            if !self.allow_private_lan {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "::1 loopback blocked".to_string(),
                });
            }
            return Ok(());
        }

        // Cover BOTH IPv4-mapped (`::ffff:a.b.c.d`) AND IPv4-compatible (`::a.b.c.d`).
        if let Some(embedded_v4) = ip.to_ipv4() {
            return self.validate_ipv4(embedded_v4);
        }

        // Well-known NAT64 prefix (`64:ff9b::/96`) embeds IPv4 in the final 32 bits.
        if segments[0] == 0x0064
            && segments[1] == 0xff9b
            && segments[2] == 0
            && segments[3] == 0
            && segments[4] == 0
            && segments[5] == 0
        {
            let embedded = Ipv4Addr::from((u32::from(segments[6]) << 16) | u32::from(segments[7]));
            return self.validate_ipv4(embedded);
        }

        // Local-use NAT64 prefix (`64:ff9b:1::/48`): private translation space + embedded IPv4 check.
        if segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001 {
            let embedded = Ipv4Addr::from((u32::from(segments[6]) << 16) | u32::from(segments[7]));
            self.validate_ipv4(embedded)?;
            if !self.allow_private_lan {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "64:ff9b:1::/48 local NAT64 prefix blocked".to_string(),
                });
            }
            return Ok(());
        }

        // Always blocked: fe80::/10 (link-local), ff00::/8 (multicast).
        if (segments[0] & 0xffc0) == 0xfe80 {
            return Err(SsrfError::BlockedTarget {
                target: ip.to_string(),
                reason: "fe80::/10 IPv6 link-local is forbidden".to_string(),
            });
        }
        if (segments[0] & 0xff00) == 0xff00 {
            return Err(SsrfError::BlockedTarget {
                target: ip.to_string(),
                reason: "ff00::/8 IPv6 multicast is forbidden".to_string(),
            });
        }

        if !self.allow_private_lan {
            // fc00::/7 unique local address (ULA)
            if (segments[0] & 0xfe00) == 0xfc00 {
                return Err(SsrfError::BlockedTarget {
                    target: ip.to_string(),
                    reason: "fc00::/7 IPv6 unique local address blocked".to_string(),
                });
            }
        }

        Ok(())
    }
}

/// Custom [`reqwest::dns::Resolve`] implementation that enforces [`SsrfPolicy`] directly at
/// connection-time DNS resolution, eliminating DNS rebinding TOCTOU windows.
#[derive(Debug, Clone, Copy)]
pub struct SsrfSafeResolver {
    policy: SsrfPolicy,
}

impl SsrfSafeResolver {
    /// Creates a new [`SsrfSafeResolver`] enforcing `policy`.
    #[must_use]
    pub const fn new(policy: SsrfPolicy) -> Self {
        Self { policy }
    }
}

impl Resolve for SsrfSafeResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.policy;
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { Box::new(err) })?;
            let mut validated: Vec<SocketAddr> = Vec::new();
            for addr in addrs {
                policy.validate_ip(addr.ip()).map_err(
                    |err| -> Box<dyn std::error::Error + Send + Sync> {
                        Box::new(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            err.to_string(),
                        ))
                    },
                )?;
                validated.push(addr);
            }
            if validated.is_empty() {
                let err: Box<dyn std::error::Error + Send + Sync> = Box::new(io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    format!("DNS returned no addresses for '{host}'"),
                ));
                return Err(err);
            }
            let iter: Addrs = Box::new(validated.into_iter());
            Ok(iter)
        })
    }
}
