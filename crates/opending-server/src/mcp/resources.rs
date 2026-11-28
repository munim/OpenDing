//! Scope-filtered MCP resources (`opending://views/today`, `opending://views/inbox`,
//! `opending://projects`, `opending://tags`).

use opending_core::query::visibility::timestamp_to_calendar_date;
use opending_core::{CalendarDate, ViewKind, ViewQuery, evaluate_view_from_snapshot};
use serde_json::json;

use crate::app::AppState;
use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope, ScopeSet};
use crate::mcp::protocol::{McpError, McpResourceContent, McpResourceDefinition};

/// Canonical URI for the authenticated user's Today view resource.
pub const RESOURCE_VIEWS_TODAY: &str = "opending://views/today";

/// Canonical URI for the authenticated user's Inbox view resource.
pub const RESOURCE_VIEWS_INBOX: &str = "opending://views/inbox";

/// Canonical URI for the authenticated user's authorized Projects & Areas resource.
pub const RESOURCE_PROJECTS: &str = "opending://projects";

/// Canonical URI for the authenticated user's Tags resource.
pub const RESOURCE_TAGS: &str = "opending://tags";

/// Returns only the MCP resources authorized by `scopes`.
///
/// Requires [`Scope::Read`]; callers without `Scope::Read` receive an empty list.
#[must_use]
pub fn list_resources_for_scopes(scopes: &ScopeSet) -> Vec<McpResourceDefinition> {
    if !scopes.allows(Scope::Read) {
        return Vec::new();
    }

    vec![
        McpResourceDefinition {
            uri: RESOURCE_VIEWS_TODAY,
            name: "Today View",
            description: "Personal Today view (Daytime + This Evening) for the authenticated user.",
            mime_type: "application/json",
        },
        McpResourceDefinition {
            uri: RESOURCE_VIEWS_INBOX,
            name: "Inbox View",
            description: "Unprocessed Inbox tasks for the authenticated user.",
            mime_type: "application/json",
        },
        McpResourceDefinition {
            uri: RESOURCE_PROJECTS,
            name: "Projects & Areas",
            description: "Authorized projects, areas, and headings visible to the authenticated user.",
            mime_type: "application/json",
        },
        McpResourceDefinition {
            uri: RESOURCE_TAGS,
            name: "Tags",
            description: "Tags owned by or referenced in the authenticated user's authorized workspace.",
            mime_type: "application/json",
        },
    ]
}

/// Reads an OpenDing MCP resource by URI after strictly checking [`Scope::Read`] and ACL isolation.
pub async fn read_resource(
    state: &AppState,
    auth: &AuthContext,
    uri: &str,
) -> Result<Vec<McpResourceContent>, McpError> {
    if !auth.scopes.allows(Scope::Read) {
        return Err(McpError::forbidden(
            "insufficient_scope",
            "reading OpenDing resources requires the 'read' scope",
        ));
    }

    let snapshot = state.sync.snapshot(auth).await?;
    let today = timestamp_to_calendar_date(now_timestamp(), 0)
        .unwrap_or_else(|| CalendarDate::new(1970, 1, 1).expect("epoch date"));

    let payload = match uri {
        RESOURCE_VIEWS_TODAY => {
            let view = evaluate_view_from_snapshot(
                snapshot.to_core_snapshot(),
                auth.user_id,
                ViewQuery::new(ViewKind::Today),
                today,
            );
            json!({
                "uri": uri,
                "today": today,
                "latest_seq": snapshot.latest_seq,
                "result": view,
            })
        }
        RESOURCE_VIEWS_INBOX => {
            let view = evaluate_view_from_snapshot(
                snapshot.to_core_snapshot(),
                auth.user_id,
                ViewQuery::new(ViewKind::Inbox),
                today,
            );
            json!({
                "uri": uri,
                "latest_seq": snapshot.latest_seq,
                "result": view,
            })
        }
        RESOURCE_PROJECTS => {
            json!({
                "uri": uri,
                "latest_seq": snapshot.latest_seq,
                "areas": snapshot.entities.areas,
                "projects": snapshot.entities.projects,
                "headings": snapshot.entities.headings,
            })
        }
        RESOURCE_TAGS => {
            json!({
                "uri": uri,
                "latest_seq": snapshot.latest_seq,
                "tags": snapshot.entities.tags,
            })
        }
        other => {
            return Err(McpError::not_found(
                "resource_not_found",
                format!("unknown resource URI '{other}'"),
            ));
        }
    };

    let text = serde_json::to_string(&payload).map_err(|err| {
        McpError::internal(format!("failed to serialize resource payload: {err}"))
    })?;

    Ok(vec![McpResourceContent {
        uri: uri.to_string(),
        mime_type: "application/json",
        text,
    }])
}
