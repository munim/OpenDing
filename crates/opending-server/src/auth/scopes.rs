//! Fine-grained permission scopes and `ScopeSet` authorization helpers.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use opending_core::ActorType;
use serde::{Deserialize, Serialize};

use crate::auth::error::AuthError;

/// Fine-grained authorization scope granted to sessions and Personal Access Tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Read workspace tasks, projects, areas, tags, and search.
    Read,
    /// Quick-capture new items into Inbox only.
    CaptureInbox,
    /// Create, update, complete, and trash tasks/projects/areas.
    WriteTasks,
    /// Push and pull op-log sync deltas.
    Sync,
    /// MCP / AI agent access (always enforces `forbid_hard_delete = true`).
    Mcp,
    /// Manage or trigger webhook/calendar/email integrations.
    Webhooks,
    /// Instance administration and full privilege management.
    Admin,
}

impl Scope {
    /// Canonical wire/database representation of the scope.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::CaptureInbox => "capture_inbox",
            Self::WriteTasks => "write_tasks",
            Self::Sync => "sync",
            Self::Mcp => "mcp",
            Self::Webhooks => "webhooks",
            Self::Admin => "admin",
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Scope {
    type Err = AuthError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read" | "tasks:read" => Ok(Self::Read),
            "capture_inbox" | "capture:inbox" | "inbox:write" => Ok(Self::CaptureInbox),
            "write_tasks" | "tasks:write" | "write" => Ok(Self::WriteTasks),
            "sync" => Ok(Self::Sync),
            "mcp" | "agent" => Ok(Self::Mcp),
            "webhooks" | "integrations" => Ok(Self::Webhooks),
            "admin" => Ok(Self::Admin),
            other => Err(AuthError::bad_request(
                "invalid_scope",
                format!("unknown scope '{other}'"),
            )),
        }
    }
}

/// Deterministic set of granted [`Scope`] values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScopeSet(BTreeSet<Scope>);

impl ScopeSet {
    /// Creates an empty scope set.
    #[must_use]
    pub fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// Creates a scope set from any iterable of [`Scope`]s.
    #[must_use]
    pub fn from_scopes<I>(scopes: I) -> Self
    where
        I: IntoIterator<Item = Scope>,
    {
        Self(scopes.into_iter().collect())
    }

    /// Parses a slice of wire scope strings into a validated [`ScopeSet`].
    pub fn parse_strings(raw: &[String]) -> Result<Self, AuthError> {
        let mut set = BTreeSet::new();
        for item in raw {
            set.insert(Scope::from_str(item)?);
        }
        Ok(Self(set))
    }

    /// Returns the full scope set granted to an authenticated interactive human session.
    #[must_use]
    pub fn full_session(is_admin: bool) -> Self {
        let mut set = BTreeSet::from([
            Scope::Read,
            Scope::CaptureInbox,
            Scope::WriteTasks,
            Scope::Sync,
            Scope::Webhooks,
        ]);
        if is_admin {
            set.insert(Scope::Admin);
        }
        Self(set)
    }

    /// Inserts a scope into the set.
    pub fn insert(&mut self, scope: Scope) -> bool {
        self.0.insert(scope)
    }

    /// Returns `true` if the set has no scopes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the number of granted scopes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` if `scope` is explicitly present in the set.
    #[must_use]
    pub fn contains(&self, scope: Scope) -> bool {
        self.0.contains(&scope)
    }

    /// Returns `true` if this scope set authorizes `required`.
    ///
    /// `Scope::Admin` authorizes all standard scopes (while `Scope::Mcp` must be explicit).
    #[must_use]
    pub fn allows(&self, required: Scope) -> bool {
        self.0.contains(&required) || (required != Scope::Mcp && self.0.contains(&Scope::Admin))
    }

    /// Returns `true` if this scope set is a subset of `superset` under [`Self::allows`].
    #[must_use]
    pub fn is_covered_by(&self, superset: &Self) -> bool {
        self.0.iter().all(|s| superset.allows(*s))
    }

    /// Determines whether hard-delete / permanent purge must be forbidden for this token/actor.
    ///
    /// Enforced whenever `Scope::Mcp` is present or `actor_type == ActorType::Agent`.
    #[must_use]
    pub fn forbids_hard_delete(&self, actor_type: ActorType) -> bool {
        self.contains(Scope::Mcp) || actor_type == ActorType::Agent
    }

    /// Derives the default [`ActorType`] for a Personal Access Token from its scopes.
    #[must_use]
    pub fn infer_pat_actor_type(&self) -> ActorType {
        if self.contains(Scope::Mcp) {
            ActorType::Agent
        } else if self.contains(Scope::Webhooks)
            && !self.contains(Scope::WriteTasks)
            && !self.contains(Scope::Sync)
            && !self.contains(Scope::Admin)
        {
            ActorType::Integration
        } else {
            ActorType::Human
        }
    }

    /// Serializes scopes to canonical wire strings in deterministic order.
    #[must_use]
    pub fn to_strings(&self) -> Vec<String> {
        self.0.iter().map(|s| s.as_str().to_string()).collect()
    }

    /// Iterates over granted scopes in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = Scope> + '_ {
        self.0.iter().copied()
    }
}
