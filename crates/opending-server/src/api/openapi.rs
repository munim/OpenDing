//! Authoritative OpenAPI 3.1.0 JSON document generator (aligned with `contracts/openapi.yaml`)
//! and optional interactive Scalar API documentation HTML handler (`/api/v1/docs`).

use std::sync::OnceLock;

use serde_json::{Value, json};

/// Environment variable toggling `GET /api/v1/docs` HTML API reference (default: `true`).
pub const ENABLE_API_DOCS_ENV: &str = "OPENDING_ENABLE_API_DOCS";

/// Parses `OPENDING_ENABLE_API_DOCS` (`true` by default; `false`/`0`/`no`/`off` disables).
#[must_use]
pub fn api_docs_enabled_from_env() -> bool {
    api_docs_enabled_from_lookup(|k| std::env::var(k).ok())
}

/// Parses `OPENDING_ENABLE_API_DOCS` using a custom lookup closure.
#[must_use]
pub fn api_docs_enabled_from_lookup<F>(lookup: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    match lookup(ENABLE_API_DOCS_ENV)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .as_deref()
    {
        Some("0" | "false" | "no" | "off" | "disabled") => false,
        Some(_) | None => true,
    }
}

/// Returns the cached OpenAPI 3.1.0 JSON specification covering `contracts/openapi.yaml`
/// plus M4-2 REST endpoints (`/api/v1/inbox/capture`, `/api/v1/views/{view}`, `/api/v1/search`,
/// and task workflow actions).
#[must_use]
pub fn openapi_spec() -> &'static Value {
    static SPEC: OnceLock<Value> = OnceLock::new();
    SPEC.get_or_init(build_openapi_spec)
}

/// Returns the interactive Scalar/Swagger HTML page served by `GET /api/v1/docs`.
#[must_use]
pub fn api_docs_html() -> &'static str {
    r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>OpenDing v1 API Reference</title>
    <style>
      body { margin: 0; font-family: system-ui, -apple-system, sans-serif; }
      noscript { display: block; padding: 2rem; }
    </style>
  </head>
  <body>
    <script id="api-reference" data-url="/api/v1/openapi.json"></script>
    <script src="https://cdn.jsdelivr.net/npm/@scalar/api-reference"></script>
    <noscript>
      <h1>OpenDing v1 API</h1>
      <p>Download the OpenAPI 3.1 specification at <a href="/api/v1/openapi.json">/api/v1/openapi.json</a>.</p>
    </noscript>
  </body>
</html>
"#
}

fn build_openapi_spec() -> Value {
    let mut paths = serde_json::Map::new();
    insert_core_paths(&mut paths);
    insert_domain_paths(&mut paths);
    insert_extended_paths(&mut paths);
    insert_integration_paths(&mut paths);

    let mut schemas = serde_json::Map::new();
    insert_core_schemas(&mut schemas);
    insert_domain_schemas(&mut schemas);
    insert_integration_schemas(&mut schemas);

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "OpenDing v1 API",
            "version": "1.0.0",
            "summary": "Self-hosted REST, Offline-First Sync, and Integration API for OpenDing.",
            "description": "Versioned HTTP, Sync, and Integration contract for OpenDing (`protocol_version = 1`). Supports session cookie + scoped Personal Access Token (PAT) authentication, idempotent op-log sync (`/api/v1/sync/*`), domain CRUD, inbox quick-capture, smart views, two-stage search, container sharing, ICS calendar feeds, webhooks, inbound email capture, and ExternalRef upserts.",
            "license": {
                "name": "MIT OR Apache-2.0",
                "identifier": "MIT"
            }
        },
        "servers": [
            {
                "url": "https://{host}",
                "description": "Self-hosted OpenDing server instance",
                "variables": {
                    "host": {
                        "default": "opending.internal",
                        "description": "Hostname (and optional port) of your self-hosted OpenDing server."
                    }
                }
            }
        ],
        "tags": [
            { "name": "Health", "description": "Liveness and readiness probes." },
            { "name": "Auth", "description": "Session login, logout, OIDC callback, and current user identity." },
            { "name": "Tokens", "description": "Scoped Personal Access Token (PAT) management." },
            { "name": "Sync", "description": "Idempotent op-log push, cursor-paginated pull, and WS/SSE live delta stream." },
            { "name": "Inbox", "description": "Fast natural-language inbox capture with idempotency." },
            { "name": "Tasks", "description": "Actionable task resources." },
            { "name": "Projects", "description": "Finite project containers." },
            { "name": "Areas", "description": "Ongoing areas of responsibility." },
            { "name": "Headings", "description": "Section headings within projects." },
            { "name": "Tags", "description": "Hierarchical tag taxonomy." },
            { "name": "Views", "description": "Smart list evaluation (Inbox, Today, Upcoming, Anytime, Someday, Logbook, Trash)." },
            { "name": "Search", "description": "Two-stage Quick Find and Deep Search across workspace entities." },
            { "name": "Shares", "description": "Container-level Owner/Editor/Viewer collaboration grants." },
            { "name": "Calendar", "description": "Outbound ICS feeds and external read-only calendar sources." },
            { "name": "Webhooks", "description": "Outbound event webhook subscriptions." },
            { "name": "Integrations", "description": "Inbound email capture and typed ExternalRef task synchronization." }
        ],
        "security": [
            { "BearerPat": [] },
            { "SessionCookie": [] }
        ],
        "paths": Value::Object(paths),
        "components": {
            "securitySchemes": {
                "BearerPat": {
                    "type": "http",
                    "scheme": "bearer",
                    "bearerFormat": "OpenDing PAT",
                    "description": "Scoped Personal Access Token (`Authorization: Bearer od_pat_...`)."
                },
                "SessionCookie": {
                    "type": "apiKey",
                    "in": "cookie",
                    "name": "opending_session",
                    "description": "HTTP-only session cookie issued by `/api/v1/auth/login` or OIDC callback."
                },
                "WebhookSignature": {
                    "type": "apiKey",
                    "in": "header",
                    "name": "X-OpenDing-Signature",
                    "description": "HMAC-SHA256 signature header for inbound email webhook verification."
                }
            },
            "parameters": {
                "ResourceId": {
                    "name": "id",
                    "in": "path",
                    "required": true,
                    "description": "Target resource UUID.",
                    "schema": { "$ref": "#/components/schemas/Uuid" }
                },
                "IdempotencyKey": {
                    "name": "Idempotency-Key",
                    "in": "header",
                    "required": false,
                    "description": "Optional client-generated idempotency key scoped per user, method, and path.",
                    "schema": { "type": "string", "maxLength": 256 }
                }
            },
            "responses": {
                "BadRequest": {
                    "description": "Invalid request payload or domain validation error.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } }
                },
                "Unauthorized": {
                    "description": "Missing, expired, or invalid authentication credentials.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } }
                },
                "Forbidden": {
                    "description": "Caller lacks required container role or token scope.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } }
                },
                "NotFound": {
                    "description": "Requested resource was not found.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } }
                },
                "TooManyRequests": {
                    "description": "Per-PAT or per-IP token bucket rate limit exceeded.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } }
                },
                "ServiceUnavailable": {
                    "description": "Server dependency is not ready.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } }
                }
            },
            "schemas": Value::Object(schemas)
        }
    })
}

fn insert_core_paths(paths: &mut serde_json::Map<String, Value>) {
    paths.insert(
        "/healthz".into(),
        json!({
            "get": {
                "tags": ["Health"],
                "operationId": "getHealthz",
                "summary": "Liveness probe",
                "security": [],
                "responses": {
                    "200": { "description": "Service is alive.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/HealthStatus" } } } },
                    "503": { "$ref": "#/components/responses/ServiceUnavailable" },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/readyz".into(),
        json!({
            "get": {
                "tags": ["Health"],
                "operationId": "getReadyz",
                "summary": "Readiness probe",
                "security": [],
                "responses": {
                    "200": { "description": "Service is ready.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/HealthStatus" } } } },
                    "503": { "$ref": "#/components/responses/ServiceUnavailable" },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/auth/login".into(),
        json!({
            "post": {
                "tags": ["Auth"],
                "operationId": "loginUser",
                "summary": "Authenticate with local credentials",
                "security": [],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/LoginRequest" } } } },
                "responses": {
                    "200": { "description": "Authenticated session established.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AuthSessionResponse" } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/auth/logout".into(),
        json!({
            "post": {
                "tags": ["Auth"],
                "operationId": "logoutUser",
                "summary": "Terminate active session",
                "responses": {
                    "204": { "description": "Session terminated." },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/auth/oidc/callback".into(),
        json!({
            "get": {
                "tags": ["Auth"],
                "operationId": "handleOidcCallback",
                "summary": "Complete OIDC authorization code flow",
                "security": [],
                "parameters": [
                    { "name": "code", "in": "query", "required": true, "schema": { "type": "string" } },
                    { "name": "state", "in": "query", "required": true, "schema": { "type": "string" } }
                ],
                "responses": {
                    "200": { "description": "OIDC login completed.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AuthSessionResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/auth/me".into(),
        json!({
            "get": {
                "tags": ["Auth"],
                "operationId": "getCurrentUser",
                "summary": "Get current authenticated identity",
                "responses": {
                    "200": { "description": "Authenticated user details.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/UserProfile" } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tokens".into(),
        json!({
            "get": {
                "tags": ["Tokens"],
                "operationId": "listPersonalTokens",
                "summary": "List scoped Personal Access Tokens",
                "responses": {
                    "200": { "description": "List of PAT metadata records.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/PersonalTokenSummary" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Tokens"],
                "operationId": "createPersonalToken",
                "summary": "Create a scoped Personal Access Token",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreateTokenRequest" } } } },
                "responses": {
                    "201": { "description": "PAT created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreatedTokenResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tokens/{id}".into(),
        json!({
            "delete": {
                "tags": ["Tokens"],
                "operationId": "revokePersonalToken",
                "summary": "Revoke a Personal Access Token",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "204": { "description": "Token revoked." },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/sync/snapshot".into(),
        json!({
            "get": {
                "tags": ["Sync"],
                "operationId": "syncSnapshot",
                "summary": "Get the authorized workspace at a sync cursor",
                "responses": {
                    "200": { "description": "Workspace and optional tag merge state at latest_seq.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SyncSnapshotResponse" } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "403": { "$ref": "#/components/responses/Forbidden" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/sync/push".into(),
        json!({
            "post": {
                "tags": ["Sync"],
                "operationId": "syncPushOps",
                "summary": "Push local operation envelopes",
                "description": "Applies idempotent operations keyed by op_id. The delete_tag action permanently deletes an owned tag by tag_id. It requires write_tasks and authorization for every affected reference. Affected replicas receive the change via a snapshot refresh, not a pull or live delta. Only submit delete_tag after an authenticated snapshot contains the tag_sync object.",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SyncPushRequest" } } } },
                "responses": {
                    "200": { "description": "Batch processed with per-op acks.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SyncPushResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/sync/pull".into(),
        json!({
            "get": {
                "tags": ["Sync"],
                "operationId": "syncPullOpsGet",
                "summary": "Pull paginated operation deltas (GET)",
                "parameters": [
                    { "name": "since", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 0 } },
                    { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 1, "maximum": 500 } }
                ],
                "responses": {
                    "200": { "description": "Page of sequenced operation records.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SyncPullResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Sync"],
                "operationId": "syncPullOps",
                "summary": "Pull paginated operation deltas",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SyncPullRequest" } } } },
                "responses": {
                    "200": { "description": "Page of sequenced operation records.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SyncPullResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/sync/events".into(),
        json!({
            "get": {
                "tags": ["Sync"],
                "operationId": "subscribeSyncEvents",
                "summary": "Subscribe to live delta events (SSE / WebSocket)",
                "parameters": [
                    { "name": "cursor", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 0 } },
                    { "name": "protocol_version", "in": "query", "required": false, "schema": { "$ref": "#/components/schemas/ProtocolVersion" } }
                ],
                "responses": {
                    "200": { "description": "Server-Sent Events stream.", "content": { "text/event-stream": { "schema": { "$ref": "#/components/schemas/LiveDeltaEvent" } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/realtime/presence".into(),
        json!({
            "post": {
                "tags": ["Sync"],
                "operationId": "updateRealtimePresence",
                "summary": "Publish or clear ephemeral soft editing presence",
                "description": "HTTP fallback endpoint (primarily for SSE clients or `keepalive` tab teardown) to heartbeat or clear in-memory editing presence for a Task or Project. Requires Owner or Editor role on the target entity; never locks writes.",
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": {
                            "schema": { "$ref": "#/components/schemas/RealtimePresenceRequest" }
                        }
                    }
                },
                "responses": {
                    "204": { "description": "Ephemeral presence updated or cleared." },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
}

fn insert_domain_paths(paths: &mut serde_json::Map<String, Value>) {
    paths.insert(
        "/api/v1/tasks".into(),
        json!({
            "get": {
                "tags": ["Tasks"],
                "operationId": "listTasks",
                "summary": "List tasks",
                "parameters": [
                    { "name": "view", "in": "query", "required": false, "schema": { "type": "string", "enum": ["inbox", "today", "anytime", "upcoming", "someday", "logbook", "trash"] } }
                ],
                "responses": {
                    "200": { "description": "List of tasks.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/Task" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "403": { "$ref": "#/components/responses/Forbidden" }
                }
            },
            "post": {
                "tags": ["Tasks"],
                "operationId": "createTask",
                "summary": "Create a task",
                "parameters": [{ "$ref": "#/components/parameters/IdempotencyKey" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TaskWriteRequest" } } } },
                "responses": {
                    "201": { "description": "Task created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Task" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "429": { "$ref": "#/components/responses/TooManyRequests" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tasks/{id}".into(),
        json!({
            "get": {
                "tags": ["Tasks"],
                "operationId": "getTask",
                "summary": "Get a task by ID",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "200": { "description": "Task record.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Task" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "patch": {
                "tags": ["Tasks"],
                "operationId": "updateTask",
                "summary": "Update a task",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TaskPatchRequest" } } } },
                "responses": {
                    "200": { "description": "Task updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Task" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "delete": {
                "tags": ["Tasks"],
                "operationId": "trashTask",
                "summary": "Soft-trash a task",
                "description": "Moves the task to recoverable Trash (`trashed_at` set). Never hard-deletes.",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "204": { "description": "Task moved to Trash." },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/projects".into(),
        json!({
            "get": {
                "tags": ["Projects"],
                "operationId": "listProjects",
                "summary": "List projects",
                "responses": {
                    "200": { "description": "List of projects.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/Project" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Projects"],
                "operationId": "createProject",
                "summary": "Create a project",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ProjectWriteRequest" } } } },
                "responses": {
                    "201": { "description": "Project created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Project" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/projects/{id}".into(),
        json!({
            "get": {
                "tags": ["Projects"],
                "operationId": "getProject",
                "summary": "Get a project by ID",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "200": { "description": "Project record.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Project" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "patch": {
                "tags": ["Projects"],
                "operationId": "updateProject",
                "summary": "Update a project",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ProjectPatchRequest" } } } },
                "responses": {
                    "200": { "description": "Project updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Project" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "delete": {
                "tags": ["Projects"],
                "operationId": "trashProject",
                "summary": "Soft-trash a project",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "204": { "description": "Project moved to Trash." },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/areas".into(),
        json!({
            "get": {
                "tags": ["Areas"],
                "operationId": "listAreas",
                "summary": "List areas",
                "responses": {
                    "200": { "description": "List of areas.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/Area" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Areas"],
                "operationId": "createArea",
                "summary": "Create an area",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AreaWriteRequest" } } } },
                "responses": {
                    "201": { "description": "Area created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Area" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/areas/{id}".into(),
        json!({
            "get": {
                "tags": ["Areas"],
                "operationId": "getArea",
                "summary": "Get an area by ID",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "200": { "description": "Area record.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Area" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "patch": {
                "tags": ["Areas"],
                "operationId": "updateArea",
                "summary": "Update an area",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/AreaPatchRequest" } } } },
                "responses": {
                    "200": { "description": "Area updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Area" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "delete": {
                "tags": ["Areas"],
                "operationId": "deleteArea",
                "summary": "Delete an area",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "204": { "description": "Area deleted." },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/headings".into(),
        json!({
            "get": {
                "tags": ["Headings"],
                "operationId": "listHeadings",
                "summary": "List project headings",
                "parameters": [{ "name": "project_id", "in": "query", "required": false, "schema": { "$ref": "#/components/schemas/Uuid" } }],
                "responses": {
                    "200": { "description": "List of headings.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/Heading" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Headings"],
                "operationId": "createHeading",
                "summary": "Create a heading",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/HeadingWriteRequest" } } } },
                "responses": {
                    "201": { "description": "Heading created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Heading" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/headings/{id}".into(),
        json!({
            "patch": {
                "tags": ["Headings"],
                "operationId": "updateHeading",
                "summary": "Rename or archive a heading",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/HeadingPatchRequest" } } } },
                "responses": {
                    "200": { "description": "Heading updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Heading" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "delete": {
                "tags": ["Headings"],
                "operationId": "archiveHeading",
                "summary": "Archive a heading",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "204": { "description": "Heading archived." },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tags".into(),
        json!({
            "get": {
                "tags": ["Tags"],
                "operationId": "listTags",
                "summary": "List tags",
                "responses": {
                    "200": { "description": "List of tags.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/Tag" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Tags"],
                "operationId": "createTag",
                "summary": "Create a tag",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TagWriteRequest" } } } },
                "responses": {
                    "201": { "description": "Tag created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Tag" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tags/{id}".into(),
        json!({
            "patch": {
                "tags": ["Tags"],
                "operationId": "updateTag",
                "summary": "Update a tag",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TagPatchRequest" } } } },
                "responses": {
                    "200": { "description": "Tag updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Tag" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            },
            "delete": {
                "tags": ["Tags"],
                "operationId": "deleteTag",
                "summary": "Delete a tag",
                "description": "Atomically deletes an owned tag, removes its direct associations, and reparents its children. The caller must be allowed to edit every affected association and child tag.",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "204": { "description": "Tag deleted." },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "404": { "$ref": "#/components/responses/NotFound" },
                    "409": { "description": "Tag references or ownership changed before deletion." }
                }
            }
        }),
    );
}

fn insert_extended_paths(paths: &mut serde_json::Map<String, Value>) {
    paths.insert(
        "/api/v1/inbox/capture".into(),
        json!({
            "post": {
                "tags": ["Inbox"],
                "operationId": "captureInboxTask",
                "summary": "Capture a task into Inbox with optional shorthand parsing",
                "description": "Requires `capture_inbox` or `write_tasks` PAT scope. Parses shorthand tokens when `parse_tokens` is true (default), creates optional checklist items and ExternalRef, and broadcasts live deltas.",
                "parameters": [{ "$ref": "#/components/parameters/IdempotencyKey" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/InboxCaptureRequest" } } } },
                "responses": {
                    "201": { "description": "Task captured.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/InboxCaptureResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "429": { "$ref": "#/components/responses/TooManyRequests" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tasks/{id}/complete".into(),
        json!({
            "post": {
                "tags": ["Tasks"],
                "operationId": "completeTask",
                "summary": "Mark a task completed",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "200": { "description": "Task completed.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Task" } } } },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tasks/{id}/reopen".into(),
        json!({
            "post": {
                "tags": ["Tasks"],
                "operationId": "reopenTask",
                "summary": "Reopen a completed or canceled task",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "responses": {
                    "200": { "description": "Task reopened.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Task" } } } },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tasks/{id}/move".into(),
        json!({
            "post": {
                "tags": ["Tasks"],
                "operationId": "moveTask",
                "summary": "Move a task to a project, heading, area, or loose parent",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TaskMoveRequest" } } } },
                "responses": {
                    "200": { "description": "Task moved.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Task" } } } },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/tasks/{id}/plan".into(),
        json!({
            "put": {
                "tags": ["Tasks"],
                "operationId": "putTaskPlan",
                "summary": "Set personal Today/Evening planning overlay for a task",
                "description": "Allowed for Viewers on shared tasks because UserTaskPlan overlays are strictly per-user.",
                "parameters": [{ "$ref": "#/components/parameters/ResourceId" }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/TaskPlanRequest" } } } },
                "responses": {
                    "200": { "description": "Personal task plan updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/UserTaskPlan" } } } },
                    "403": { "$ref": "#/components/responses/Forbidden" },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/views/{view}".into(),
        json!({
            "get": {
                "tags": ["Views"],
                "operationId": "evaluateView",
                "summary": "Evaluate a smart view",
                "parameters": [
                    { "name": "view", "in": "path", "required": true, "schema": { "type": "string", "enum": ["inbox", "today", "upcoming", "anytime", "someday", "logbook", "trash"] } },
                    { "name": "date", "in": "query", "required": false, "schema": { "$ref": "#/components/schemas/CalendarDate" } },
                    { "name": "utc_offset_minutes", "in": "query", "required": false, "schema": { "type": "integer" } }
                ],
                "responses": {
                    "200": { "description": "Evaluated view payload.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ViewResult" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "403": { "$ref": "#/components/responses/Forbidden" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/search".into(),
        json!({
            "get": {
                "tags": ["Search"],
                "operationId": "searchWorkspace",
                "summary": "Search tasks, projects, areas, headings, tags, notes, and logbook",
                "parameters": [
                    { "name": "q", "in": "query", "required": false, "schema": { "type": "string" } },
                    { "name": "deep", "in": "query", "required": false, "schema": { "type": "boolean", "default": false } },
                    { "name": "include_logbook", "in": "query", "required": false, "schema": { "type": "boolean" } },
                    { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 1 } }
                ],
                "responses": {
                    "200": { "description": "Ranked search results.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/SearchResults" } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" },
                    "403": { "$ref": "#/components/responses/Forbidden" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/openapi.json".into(),
        json!({
            "get": {
                "tags": ["Health"],
                "operationId": "getOpenApiJson",
                "summary": "Retrieve OpenAPI 3.1 JSON specification",
                "security": [],
                "responses": {
                    "200": { "description": "OpenAPI 3.1 JSON schema document.", "content": { "application/json": { "schema": { "type": "object" } } } }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/docs".into(),
        json!({
            "get": {
                "tags": ["Health"],
                "operationId": "getApiDocs",
                "summary": "Interactive API documentation page",
                "security": [],
                "responses": {
                    "200": { "description": "HTML documentation page.", "content": { "text/html": { "schema": { "type": "string" } } } },
                    "404": { "$ref": "#/components/responses/NotFound" }
                }
            }
        }),
    );
}

fn insert_integration_paths(paths: &mut serde_json::Map<String, Value>) {
    paths.insert(
        "/api/v1/shares".into(),
        json!({
            "get": {
                "tags": ["Shares"],
                "operationId": "listShares",
                "summary": "List container share grants",
                "responses": {
                    "200": { "description": "List of share grants.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/ShareGrant" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Shares"],
                "operationId": "createShare",
                "summary": "Grant container access",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ShareGrantRequest" } } } },
                "responses": {
                    "201": { "description": "Share grant created or updated.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ShareGrant" } } } },
                    "403": { "$ref": "#/components/responses/Forbidden" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/calendar/feed.ics".into(),
        json!({
            "get": {
                "tags": ["Calendar"],
                "operationId": "getCalendarFeedIcs",
                "summary": "Export personal iCalendar feed",
                "responses": {
                    "200": { "description": "RFC 5545 iCalendar feed.", "content": { "text/calendar": { "schema": { "type": "string" } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/calendar/sources".into(),
        json!({
            "get": {
                "tags": ["Calendar"],
                "operationId": "listCalendarSources",
                "summary": "List subscribed external calendar sources",
                "responses": {
                    "200": { "description": "List of external calendar sources.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/CalendarSource" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Calendar"],
                "operationId": "createCalendarSource",
                "summary": "Subscribe to an external calendar source",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreateCalendarSourceRequest" } } } },
                "responses": {
                    "201": { "description": "Calendar source registered.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CalendarSource" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/webhooks".into(),
        json!({
            "get": {
                "tags": ["Webhooks"],
                "operationId": "listWebhooks",
                "summary": "List outbound webhooks",
                "responses": {
                    "200": { "description": "List of outbound webhooks.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/WebhookSubscription" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Webhooks"],
                "operationId": "createWebhook",
                "summary": "Create an outbound webhook subscription",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/CreateWebhookRequest" } } } },
                "responses": {
                    "201": { "description": "Webhook subscription created.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/WebhookSubscription" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/integrations/email/inbound".into(),
        json!({
            "post": {
                "tags": ["Integrations"],
                "operationId": "ingestInboundEmail",
                "summary": "Ingest inbound email into Inbox",
                "security": [{ "WebhookSignature": [] }],
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/InboundEmailPayload" } } } },
                "responses": {
                    "201": { "description": "Task created from inbound email.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ExternalRefUpsertResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/external-refs".into(),
        json!({
            "get": {
                "tags": ["Integrations"],
                "operationId": "listExternalRefs",
                "summary": "List external references",
                "parameters": [{ "name": "provider", "in": "query", "required": false, "schema": { "type": "string" } }],
                "responses": {
                    "200": { "description": "List of external references.", "content": { "application/json": { "schema": { "type": "object", "required": ["items"], "properties": { "items": { "type": "array", "items": { "$ref": "#/components/schemas/ExternalRef" } } } } } } },
                    "401": { "$ref": "#/components/responses/Unauthorized" }
                }
            },
            "post": {
                "tags": ["Integrations"],
                "operationId": "createExternalRef",
                "summary": "Attach an ExternalRef to an existing task",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ExternalRefWriteRequest" } } } },
                "responses": {
                    "201": { "description": "External reference stored.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ExternalRef" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
    paths.insert(
        "/api/v1/external-refs/upsert-task".into(),
        json!({
            "post": {
                "tags": ["Integrations"],
                "operationId": "upsertTaskByExternalRef",
                "summary": "Idempotently upsert a task by (provider, external_id)",
                "requestBody": { "required": true, "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ExternalRefUpsertTaskRequest" } } } },
                "responses": {
                    "200": { "description": "Linked task upserted.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ExternalRefUpsertResponse" } } } },
                    "400": { "$ref": "#/components/responses/BadRequest" }
                }
            }
        }),
    );
}

fn insert_core_schemas(schemas: &mut serde_json::Map<String, Value>) {
    schemas.insert(
        "ProtocolVersion".into(),
        json!({ "type": "integer", "const": 1, "description": "Explicit OpenDing wire protocol version." }),
    );
    schemas.insert("Uuid".into(), json!({ "type": "string", "format": "uuid" }));
    schemas.insert(
        "CalendarDate".into(),
        json!({ "type": "string", "format": "date", "pattern": "^\\d{4}-\\d{2}-\\d{2}$" }),
    );
    schemas.insert(
        "TimestampMs".into(),
        json!({ "type": "integer", "format": "int64" }),
    );
    schemas.insert(
        "HealthStatus".into(),
        json!({
            "type": "object",
            "required": ["status", "protocol_version"],
            "properties": {
                "status": { "type": "string", "enum": ["ok", "degraded"] },
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" }
            }
        }),
    );
    schemas.insert(
        "ApiError".into(),
        json!({
            "type": "object",
            "required": ["code", "message"],
            "properties": {
                "code": { "type": "string" },
                "message": { "type": "string" },
                "details": {}
            }
        }),
    );
    schemas.insert(
        "LoginRequest".into(),
        json!({
            "type": "object",
            "required": ["email", "password"],
            "properties": {
                "email": { "type": "string", "format": "email" },
                "password": { "type": "string", "format": "password" }
            }
        }),
    );
    schemas.insert(
        "UserProfile".into(),
        json!({
            "type": "object",
            "required": ["id", "email", "display_name"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "email": { "type": "string", "format": "email" },
                "display_name": { "type": "string" },
                "scopes": { "type": "array", "items": { "type": "string" } }
            }
        }),
    );
    schemas.insert(
        "AuthSessionResponse".into(),
        json!({
            "type": "object",
            "required": ["user", "expires_at_ms"],
            "properties": {
                "user": { "$ref": "#/components/schemas/UserProfile" },
                "expires_at_ms": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "PersonalTokenSummary".into(),
        json!({
            "type": "object",
            "required": ["id", "name", "scopes", "created_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "name": { "type": "string" },
                "scopes": { "type": "array", "items": { "type": "string" } },
                "expires_at": { "type": ["integer", "null"], "format": "int64" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "CreateTokenRequest".into(),
        json!({
            "type": "object",
            "required": ["name", "scopes"],
            "properties": {
                "name": { "type": "string" },
                "scopes": { "type": "array", "items": { "type": "string" } },
                "expires_at": { "type": ["integer", "null"], "format": "int64" }
            }
        }),
    );
    schemas.insert(
        "CreatedTokenResponse".into(),
        json!({
            "type": "object",
            "required": ["token", "summary"],
            "properties": {
                "token": { "type": "string" },
                "summary": { "$ref": "#/components/schemas/PersonalTokenSummary" }
            }
        }),
    );
    schemas.insert(
        "ActorType".into(),
        json!({ "type": "string", "enum": ["human", "agent", "integration"] }),
    );
    schemas.insert(
        "PushOpStatus".into(),
        json!({ "type": "string", "enum": ["applied", "duplicate", "rejected"] }),
    );
    schemas.insert(
        "DomainAction".into(),
        json!({
            "type": "object",
            "required": ["type"],
            "properties": {
                "type": {
                    "type": "string",
                    "enum": [
                        "create_task", "update_task_content", "assign_personal_plan",
                        "assign_deadline", "set_effort", "move_task", "complete_task",
                        "cancel_task", "reopen_task", "log_completed", "trash_task",
                        "restore_task", "purge_trashed", "convert_task_to_project",
                        "create_project", "update_project", "complete_project",
                        "create_area", "update_area", "create_heading", "rename_heading",
                        "archive_heading", "unarchive_heading", "upsert_checklist_item", "toggle_checklist_item",
                        "delete_checklist_item", "upsert_tag", "delete_tag", "set_item_tags",
                        "reorder_item", "upsert_reminder", "dismiss_reminder",
                        "snooze_reminder", "upsert_repeat_template", "pause_repeat_template",
                        "stop_repeat_template", "upsert_external_ref"
                    ]
                }
            }
        }),
    );
    schemas.insert(
        "OpEnvelope".into(),
        json!({
            "type": "object",
            "required": ["protocol_version", "op_id", "actor_id", "actor_type", "timestamp_ms", "client_seq", "action"],
            "properties": {
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" },
                "op_id": { "$ref": "#/components/schemas/Uuid" },
                "actor_id": { "$ref": "#/components/schemas/Uuid" },
                "actor_type": { "$ref": "#/components/schemas/ActorType" },
                "timestamp_ms": { "$ref": "#/components/schemas/TimestampMs" },
                "client_seq": { "type": "integer", "minimum": 0 },
                "action": { "$ref": "#/components/schemas/DomainAction" }
            }
        }),
    );
    schemas.insert(
        "ServerOpRecord".into(),
        json!({
            "type": "object",
            "required": ["server_seq", "received_at_ms", "envelope"],
            "properties": {
                "server_seq": { "type": "integer", "minimum": 1 },
                "received_at_ms": { "$ref": "#/components/schemas/TimestampMs" },
                "envelope": { "$ref": "#/components/schemas/OpEnvelope" }
            }
        }),
    );
    schemas.insert(
        "SyncPushRequest".into(),
        json!({
            "type": "object",
            "required": ["protocol_version", "device_id", "ops"],
            "properties": {
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" },
                "device_id": { "type": "string" },
                "ops": { "type": "array", "items": { "$ref": "#/components/schemas/OpEnvelope" } }
            }
        }),
    );
    schemas.insert(
        "SyncPushAck".into(),
        json!({
            "type": "object",
            "required": ["op_id", "server_seq", "status"],
            "properties": {
                "op_id": { "$ref": "#/components/schemas/Uuid" },
                "server_seq": { "type": "integer", "minimum": 0 },
                "status": { "$ref": "#/components/schemas/PushOpStatus" },
                "error": { "oneOf": [{ "$ref": "#/components/schemas/ApiError" }, { "type": "null" }] }
            }
        }),
    );
    schemas.insert(
        "SyncPushResponse".into(),
        json!({
            "type": "object",
            "required": ["protocol_version", "acks", "server_cursor", "server_time_ms"],
            "properties": {
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" },
                "acks": { "type": "array", "items": { "$ref": "#/components/schemas/SyncPushAck" } },
                "server_cursor": { "type": "integer", "minimum": 0 },
                "server_time_ms": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "SyncPullRequest".into(),
        json!({
            "type": "object",
            "required": ["protocol_version", "cursor", "limit"],
            "properties": {
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" },
                "cursor": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 1000 }
            }
        }),
    );
    schemas.insert(
        "SyncPullResponse".into(),
        json!({
            "type": "object",
            "required": ["protocol_version", "ops", "next_cursor", "has_more", "server_time_ms"],
            "properties": {
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" },
                "ops": { "type": "array", "items": { "$ref": "#/components/schemas/ServerOpRecord" } },
                "next_cursor": { "type": "integer", "minimum": 0 },
                "has_more": { "type": "boolean" },
                "server_time_ms": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "SyncSnapshotResponse".into(),
        json!({
            "type": "object",
            "required": ["protocol_version", "entities", "user_task_plans", "order_entries", "shares", "latest_seq", "compaction_watermark", "server_time_ms"],
            "properties": {
                "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" },
                "entities": { "$ref": "#/components/schemas/SnapshotEntities" },
                "user_task_plans": { "type": "array", "items": { "type": "object" } },
                "order_entries": { "type": "array", "items": { "type": "object" } },
                "shares": { "type": "array", "items": { "$ref": "#/components/schemas/ShareGrant" } },
                "heading_trash_links": { "type": "object", "propertyNames": { "$ref": "#/components/schemas/Uuid" }, "additionalProperties": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } } },
                "tag_sync": { "$ref": "#/components/schemas/TagSyncMetadata" },
                "latest_seq": { "type": "integer", "minimum": 0 },
                "compaction_watermark": { "type": "integer", "minimum": 0 },
                "server_time_ms": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "SnapshotEntities".into(),
        json!({
            "type": "object",
            "required": ["tasks", "projects", "areas", "headings", "checklist_items", "tags", "reminders", "repeat_templates", "external_refs"],
            "properties": {
                "tasks": { "type": "array", "items": { "$ref": "#/components/schemas/Task" } },
                "projects": { "type": "array", "items": { "$ref": "#/components/schemas/Project" } },
                "areas": { "type": "array", "items": { "$ref": "#/components/schemas/Area" } },
                "headings": { "type": "array", "items": { "$ref": "#/components/schemas/Heading" } },
                "checklist_items": { "type": "array", "items": { "type": "object" } },
                "tags": { "type": "array", "items": { "$ref": "#/components/schemas/Tag" } },
                "reminders": { "type": "array", "items": { "type": "object" } },
                "repeat_templates": { "type": "array", "items": { "type": "object" } },
                "external_refs": { "type": "array", "items": { "$ref": "#/components/schemas/ExternalRef" } }
            }
        }),
    );
    schemas.insert(
        "TagSyncMetadata".into(),
        json!({
            "type": "object",
            "description": "Presence, even with empty maps, advertises delete_tag push support; absence means no positive capability. Keys are tags owned by the authenticated user, never foreign tags visible via shared items. This state matches latest_seq and is not part of portable exports.",
            "required": ["owner_id", "deletion_clocks", "parent_clocks", "parent_sources"],
            "properties": {
                "owner_id": { "$ref": "#/components/schemas/Uuid" },
                "deletion_clocks": { "type": "object", "description": "Persisted Deleted stamps by tag ID. Each yields a permanent tombstone with purged_at = timestamp_ms and the stamp's HLC.", "propertyNames": { "$ref": "#/components/schemas/Uuid" }, "additionalProperties": { "$ref": "#/components/schemas/TagFieldStamp" } },
                "parent_clocks": { "type": "object", "description": "Persisted ParentId stamps by tag ID, for live and deleted tags.", "propertyNames": { "$ref": "#/components/schemas/Uuid" }, "additionalProperties": { "$ref": "#/components/schemas/TagFieldStamp" } },
                "parent_sources": { "type": "object", "description": "Sparse declared parents for deleted and projected live tags. A null value declares a root; a missing key has no override.", "propertyNames": { "$ref": "#/components/schemas/Uuid" }, "additionalProperties": { "oneOf": [{ "$ref": "#/components/schemas/Uuid" }, { "type": "null" }] } }
            }
        }),
    );
    schemas.insert(
        "TagFieldStamp".into(),
        json!({
            "type": "object",
            "required": ["timestamp_ms", "logical", "node_id", "actor_id", "op_id"],
            "properties": {
                "timestamp_ms": { "$ref": "#/components/schemas/TimestampMs" },
                "logical": { "type": "integer", "minimum": 0, "maximum": 65535 },
                "node_id": { "type": "integer", "minimum": 0, "maximum": 4294967295u64 },
                "actor_id": { "$ref": "#/components/schemas/Uuid" },
                "op_id": { "$ref": "#/components/schemas/Uuid" }
            }
        }),
    );
    schemas.insert(
        "LiveDeltaEvent".into(),
        json!({
            "oneOf": [
                { "type": "object", "required": ["type", "protocol_version", "server_cursor"], "properties": { "type": { "const": "hello" }, "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" }, "server_cursor": { "type": "integer", "minimum": 0 } } },
                { "type": "object", "required": ["type", "protocol_version", "ops", "cursor"], "properties": { "type": { "const": "op_batch" }, "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" }, "ops": { "type": "array", "items": { "$ref": "#/components/schemas/ServerOpRecord" } }, "cursor": { "type": "integer", "minimum": 0 } } },
                { "type": "object", "required": ["type", "protocol_version", "server_time_ms"], "properties": { "type": { "const": "heartbeat" }, "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" }, "server_time_ms": { "$ref": "#/components/schemas/TimestampMs" } } },
                { "type": "object", "required": ["type", "protocol_version", "reason"], "properties": { "type": { "const": "resync_required" }, "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" }, "reason": { "type": "string" } } },
                { "type": "object", "required": ["type", "protocol_version", "error"], "properties": { "type": { "const": "error" }, "protocol_version": { "$ref": "#/components/schemas/ProtocolVersion" }, "error": { "$ref": "#/components/schemas/ApiError" } } },
                { "type": "object", "required": ["type", "entity_kind", "entity_id", "editors", "revision", "server_time_ms"], "properties": { "type": { "const": "presence_update" }, "entity_kind": { "$ref": "#/components/schemas/PresenceEntityKind" }, "entity_id": { "$ref": "#/components/schemas/Uuid" }, "editors": { "type": "array", "items": { "$ref": "#/components/schemas/EditingPresenceRecord" } }, "revision": { "type": "integer", "minimum": 0 }, "server_time_ms": { "$ref": "#/components/schemas/TimestampMs" } } },
                { "type": "object", "required": ["type", "entries", "revision", "server_time_ms"], "properties": { "type": { "const": "presence_snapshot" }, "entries": { "type": "array", "items": { "$ref": "#/components/schemas/EditingPresenceRecord" } }, "revision": { "type": "integer", "minimum": 0 }, "server_time_ms": { "$ref": "#/components/schemas/TimestampMs" } } }
            ]
        }),
    );
    schemas.insert(
        "PresenceEntityKind".into(),
        json!({
            "type": "string",
            "enum": ["task", "project"]
        }),
    );
    schemas.insert(
        "EditingPresenceRecord".into(),
        json!({
            "type": "object",
            "required": ["entity_kind", "entity_id", "user_id", "display_name", "client_id", "expires_at_ms"],
            "properties": {
                "entity_kind": { "$ref": "#/components/schemas/PresenceEntityKind" },
                "entity_id": { "$ref": "#/components/schemas/Uuid" },
                "user_id": { "$ref": "#/components/schemas/Uuid" },
                "display_name": { "type": "string" },
                "client_id": { "type": "string", "maxLength": 128 },
                "field": { "type": "string", "maxLength": 64 },
                "expires_at_ms": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "RealtimePresenceRequest".into(),
        json!({
            "type": "object",
            "required": ["action", "entity_kind", "entity_id", "client_id"],
            "properties": {
                "action": { "type": "string", "enum": ["heartbeat", "clear"] },
                "entity_kind": { "$ref": "#/components/schemas/PresenceEntityKind" },
                "entity_id": { "$ref": "#/components/schemas/Uuid" },
                "client_id": { "type": "string", "minLength": 1, "maxLength": 128 },
                "field": { "type": "string", "maxLength": 64 },
                "client_seq": { "type": "integer", "minimum": 0 }
            }
        }),
    );
}

fn insert_domain_schemas(schemas: &mut serde_json::Map<String, Value>) {
    schemas.insert(
        "LifecycleState".into(),
        json!({
            "oneOf": [
                { "type": "object", "required": ["status"], "properties": { "status": { "const": "open" } } },
                { "type": "object", "required": ["status", "at"], "properties": { "status": { "const": "completed" }, "at": { "$ref": "#/components/schemas/TimestampMs" } } },
                { "type": "object", "required": ["status", "at"], "properties": { "status": { "const": "canceled" }, "at": { "$ref": "#/components/schemas/TimestampMs" } } }
            ]
        }),
    );
    schemas.insert(
        "PlanningBucket".into(),
        json!({
            "oneOf": [
                { "type": "string", "enum": ["active", "someday"] },
                { "type": "object", "required": ["scheduled"], "properties": { "scheduled": { "$ref": "#/components/schemas/CalendarDate" } } }
            ]
        }),
    );
    schemas.insert(
        "TaskParent".into(),
        json!({
            "oneOf": [
                { "type": "object", "required": ["area"], "properties": { "area": { "$ref": "#/components/schemas/Uuid" } } },
                { "type": "object", "required": ["project"], "properties": { "project": { "type": "object", "required": ["project_id"], "properties": { "project_id": { "$ref": "#/components/schemas/Uuid" }, "heading_id": { "type": ["string", "null"], "format": "uuid" } } } } }
            ]
        }),
    );
    schemas.insert(
        "OccurrenceMeta".into(),
        json!({
            "type": "object",
            "required": ["template_id", "occurrence_date"],
            "properties": {
                "template_id": { "$ref": "#/components/schemas/Uuid" },
                "occurrence_date": { "$ref": "#/components/schemas/CalendarDate" }
            }
        }),
    );
    schemas.insert(
        "Task".into(),
        json!({
            "type": "object",
            "required": ["id", "title", "notes", "processing", "lifecycle", "created_by", "updated_by", "tag_ids", "created_at", "updated_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "processing": { "type": "string", "enum": ["inbox", "processed"] },
                "parent": { "oneOf": [{ "$ref": "#/components/schemas/TaskParent" }, { "type": "null" }] },
                "deadline": { "oneOf": [{ "$ref": "#/components/schemas/CalendarDate" }, { "type": "null" }] },
                "effort_minutes": { "type": ["integer", "null"], "minimum": 0 },
                "lifecycle": { "$ref": "#/components/schemas/LifecycleState" },
                "logged_at": { "type": ["integer", "null"], "format": "int64" },
                "trashed_at": { "type": ["integer", "null"], "format": "int64" },
                "assignee_id": { "type": ["string", "null"], "format": "uuid" },
                "created_by": { "$ref": "#/components/schemas/Uuid" },
                "updated_by": { "$ref": "#/components/schemas/Uuid" },
                "completed_by": { "type": ["string", "null"], "format": "uuid" },
                "repeat_occurrence": { "oneOf": [{ "$ref": "#/components/schemas/OccurrenceMeta" }, { "type": "null" }] },
                "source_url": { "type": ["string", "null"], "format": "uri" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "TaskWriteRequest".into(),
        json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "processing": { "type": "string", "enum": ["inbox", "processed"] },
                "parent": { "oneOf": [{ "$ref": "#/components/schemas/TaskParent" }, { "type": "null" }] },
                "deadline": { "oneOf": [{ "$ref": "#/components/schemas/CalendarDate" }, { "type": "null" }] },
                "effort_minutes": { "type": ["integer", "null"], "minimum": 0 },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } }
            }
        }),
    );
    schemas.insert(
        "TaskPatchRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "processing": { "type": "string", "enum": ["inbox", "processed"] },
                "parent": { "oneOf": [{ "$ref": "#/components/schemas/TaskParent" }, { "type": "null" }] },
                "deadline": { "oneOf": [{ "$ref": "#/components/schemas/CalendarDate" }, { "type": "null" }] },
                "effort_minutes": { "type": ["integer", "null"], "minimum": 0 },
                "assignee_id": { "type": ["string", "null"], "format": "uuid" },
                "source_url": { "type": ["string", "null"], "format": "uri" },
                "lifecycle": { "$ref": "#/components/schemas/LifecycleState" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } }
            }
        }),
    );
    schemas.insert(
        "TaskMoveRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "parent": { "oneOf": [{ "$ref": "#/components/schemas/TaskParent" }, { "type": "null" }] },
                "processing": { "type": "string", "enum": ["inbox", "processed"] }
            }
        }),
    );
    schemas.insert(
        "TaskPlanRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "planning": { "$ref": "#/components/schemas/PlanningBucket" },
                "when": { "type": "string" },
                "evening_intent": { "type": "boolean" },
                "today_order": { "type": ["string", "null"] }
            }
        }),
    );
    schemas.insert(
        "UserTaskPlan".into(),
        json!({
            "type": "object",
            "required": ["user_id", "task_id", "planning", "evening_intent", "updated_at"],
            "properties": {
                "user_id": { "$ref": "#/components/schemas/Uuid" },
                "task_id": { "$ref": "#/components/schemas/Uuid" },
                "planning": { "$ref": "#/components/schemas/PlanningBucket" },
                "evening_intent": { "type": "boolean" },
                "today_order": { "type": ["string", "null"] },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "InboxCaptureRequest".into(),
        json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "parse_tokens": { "type": "boolean", "default": true },
                "checklist": { "type": "array", "items": { "type": "string" } },
                "source_url": { "type": ["string", "null"], "format": "uri" },
                "external_ref": { "type": "object" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "when": { "type": "string" },
                "deadline": { "type": "string" },
                "effort_minutes": { "type": ["integer", "null"], "minimum": 0 },
                "project_id": { "type": ["string", "null"], "format": "uuid" }
            }
        }),
    );
    schemas.insert(
        "InboxCaptureResponse".into(),
        json!({
            "type": "object",
            "required": ["task_id", "task", "op_ids", "server_seq"],
            "properties": {
                "task_id": { "$ref": "#/components/schemas/Uuid" },
                "task": { "$ref": "#/components/schemas/Task" },
                "op_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } },
                "server_seq": { "type": "integer", "minimum": 0 }
            }
        }),
    );
    schemas.insert(
        "ViewResult".into(),
        json!({
            "type": "object",
            "required": ["view"],
            "properties": {
                "view": { "type": "string", "enum": ["inbox", "today", "upcoming", "anytime", "someday", "logbook", "trash"] }
            }
        }),
    );
    schemas.insert(
        "SearchResults".into(),
        json!({
            "type": "object",
            "required": ["mode", "tab", "hits", "can_continue_search"],
            "properties": {
                "mode": { "type": "string", "enum": ["quick_find", "deep_search"] },
                "tab": { "type": "string" },
                "hits": { "type": "array", "items": { "type": "object" } },
                "can_continue_search": { "type": "boolean" }
            }
        }),
    );
    schemas.insert(
        "Project".into(),
        json!({
            "type": "object",
            "required": ["id", "title", "notes", "planning", "evening_intent", "lifecycle", "tag_ids", "created_by", "updated_by", "created_at", "updated_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "area_id": { "type": ["string", "null"], "format": "uuid" },
                "planning": { "$ref": "#/components/schemas/PlanningBucket" },
                "deadline": { "oneOf": [{ "$ref": "#/components/schemas/CalendarDate" }, { "type": "null" }] },
                "evening_intent": { "type": "boolean" },
                "lifecycle": { "$ref": "#/components/schemas/LifecycleState" },
                "logged_at": { "type": ["integer", "null"], "format": "int64" },
                "trashed_at": { "type": ["integer", "null"], "format": "int64" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } },
                "created_by": { "$ref": "#/components/schemas/Uuid" },
                "updated_by": { "$ref": "#/components/schemas/Uuid" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "ProjectWriteRequest".into(),
        json!({
            "type": "object",
            "required": ["title"],
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "area_id": { "type": ["string", "null"], "format": "uuid" },
                "planning": { "$ref": "#/components/schemas/PlanningBucket" },
                "deadline": { "oneOf": [{ "$ref": "#/components/schemas/CalendarDate" }, { "type": "null" }] },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } }
            }
        }),
    );
    schemas.insert(
        "ProjectPatchRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "area_id": { "type": ["string", "null"], "format": "uuid" },
                "planning": { "$ref": "#/components/schemas/PlanningBucket" },
                "deadline": { "oneOf": [{ "$ref": "#/components/schemas/CalendarDate" }, { "type": "null" }] },
                "evening_intent": { "type": "boolean" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } }
            }
        }),
    );
    schemas.insert(
        "Area".into(),
        json!({
            "type": "object",
            "required": ["id", "name", "tag_ids", "created_by", "updated_by", "created_at", "updated_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "name": { "type": "string" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } },
                "created_by": { "$ref": "#/components/schemas/Uuid" },
                "updated_by": { "$ref": "#/components/schemas/Uuid" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "AreaWriteRequest".into(),
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } }
            }
        }),
    );
    schemas.insert(
        "AreaPatchRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "tag_ids": { "type": "array", "items": { "$ref": "#/components/schemas/Uuid" } }
            }
        }),
    );
    schemas.insert(
        "Heading".into(),
        json!({
            "type": "object",
            "required": ["id", "project_id", "title", "created_at", "updated_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "project_id": { "$ref": "#/components/schemas/Uuid" },
                "title": { "type": "string" },
                "archived_at": { "type": ["integer", "null"], "format": "int64" },
                "trashed_at": { "type": ["integer", "null"], "format": "int64" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "HeadingWriteRequest".into(),
        json!({
            "type": "object",
            "required": ["project_id", "title"],
            "properties": {
                "project_id": { "$ref": "#/components/schemas/Uuid" },
                "title": { "type": "string" }
            }
        }),
    );
    schemas.insert(
        "HeadingPatchRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "archived_at": { "type": ["integer", "null"], "format": "int64" }
            }
        }),
    );
    schemas.insert(
        "Tag".into(),
        json!({
            "type": "object",
            "required": ["id", "name", "created_at", "updated_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "name": { "type": "string" },
                "parent_id": { "type": ["string", "null"], "format": "uuid" },
                "shortcut_slot": { "type": ["integer", "null"], "minimum": 1, "maximum": 9 },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "TagWriteRequest".into(),
        json!({
            "type": "object",
            "required": ["name"],
            "properties": {
                "name": { "type": "string" },
                "parent_id": { "type": ["string", "null"], "format": "uuid" },
                "shortcut_slot": { "type": ["integer", "null"], "minimum": 1, "maximum": 9 }
            }
        }),
    );
    schemas.insert(
        "TagPatchRequest".into(),
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "parent_id": { "type": ["string", "null"], "format": "uuid" },
                "shortcut_slot": { "type": ["integer", "null"], "minimum": 1, "maximum": 9 }
            }
        }),
    );
}

fn insert_integration_schemas(schemas: &mut serde_json::Map<String, Value>) {
    schemas.insert(
        "ShareScope".into(),
        json!({
            "oneOf": [
                { "type": "object", "required": ["area"], "properties": { "area": { "$ref": "#/components/schemas/Uuid" } } },
                { "type": "object", "required": ["project"], "properties": { "project": { "$ref": "#/components/schemas/Uuid" } } }
            ]
        }),
    );
    schemas.insert(
        "ShareRole".into(),
        json!({ "type": "string", "enum": ["owner", "editor", "viewer"] }),
    );
    schemas.insert(
        "ShareGrant".into(),
        json!({
            "type": "object",
            "required": ["scope", "user_id", "role", "granted_by", "created_at", "updated_at"],
            "properties": {
                "scope": { "$ref": "#/components/schemas/ShareScope" },
                "user_id": { "$ref": "#/components/schemas/Uuid" },
                "role": { "$ref": "#/components/schemas/ShareRole" },
                "granted_by": { "$ref": "#/components/schemas/Uuid" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" },
                "updated_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "ShareGrantRequest".into(),
        json!({
            "type": "object",
            "required": ["scope", "user_id", "role"],
            "properties": {
                "scope": { "$ref": "#/components/schemas/ShareScope" },
                "user_id": { "$ref": "#/components/schemas/Uuid" },
                "role": { "$ref": "#/components/schemas/ShareRole" }
            }
        }),
    );
    schemas.insert(
        "CalendarSource".into(),
        json!({
            "type": "object",
            "required": ["id", "name", "feed_url", "enabled", "created_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "name": { "type": "string" },
                "feed_url": { "type": "string", "format": "uri" },
                "enabled": { "type": "boolean" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "CreateCalendarSourceRequest".into(),
        json!({
            "type": "object",
            "required": ["name", "feed_url"],
            "properties": {
                "name": { "type": "string" },
                "feed_url": { "type": "string", "format": "uri" }
            }
        }),
    );
    schemas.insert(
        "WebhookSubscription".into(),
        json!({
            "type": "object",
            "required": ["id", "target_url", "events", "enabled", "created_at"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "target_url": { "type": "string", "format": "uri" },
                "events": { "type": "array", "items": { "type": "string" } },
                "enabled": { "type": "boolean" },
                "created_at": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "CreateWebhookRequest".into(),
        json!({
            "type": "object",
            "required": ["target_url", "events"],
            "properties": {
                "target_url": { "type": "string", "format": "uri" },
                "events": { "type": "array", "items": { "type": "string" } },
                "secret": { "type": "string" }
            }
        }),
    );
    schemas.insert(
        "InboundEmailPayload".into(),
        json!({
            "type": "object",
            "required": ["message_id", "from", "to", "subject", "text_body"],
            "properties": {
                "message_id": { "type": "string" },
                "from": { "type": "string" },
                "to": { "type": "string" },
                "subject": { "type": "string" },
                "text_body": { "type": "string" },
                "received_at_ms": { "$ref": "#/components/schemas/TimestampMs" }
            }
        }),
    );
    schemas.insert(
        "ExternalSyncMode".into(),
        json!({ "type": "string", "enum": ["link_only", "two_way_complete"] }),
    );
    schemas.insert(
        "ExternalRef".into(),
        json!({
            "type": "object",
            "required": ["id", "task_id", "provider", "external_id", "external_url", "sync_mode"],
            "properties": {
                "id": { "$ref": "#/components/schemas/Uuid" },
                "task_id": { "$ref": "#/components/schemas/Uuid" },
                "provider": { "type": "string" },
                "external_id": { "type": "string" },
                "external_url": { "type": "string", "format": "uri" },
                "remote_status": { "type": ["string", "null"] },
                "sync_mode": { "$ref": "#/components/schemas/ExternalSyncMode" },
                "last_synced_at": { "type": ["integer", "null"], "format": "int64" }
            }
        }),
    );
    schemas.insert(
        "ExternalRefWriteRequest".into(),
        json!({
            "type": "object",
            "required": ["task_id", "provider", "external_id", "external_url", "sync_mode"],
            "properties": {
                "task_id": { "$ref": "#/components/schemas/Uuid" },
                "provider": { "type": "string" },
                "external_id": { "type": "string" },
                "external_url": { "type": "string", "format": "uri" },
                "remote_status": { "type": ["string", "null"] },
                "sync_mode": { "$ref": "#/components/schemas/ExternalSyncMode" }
            }
        }),
    );
    schemas.insert(
        "ExternalRefUpsertTaskRequest".into(),
        json!({
            "type": "object",
            "required": ["provider", "external_id", "external_url", "title", "sync_mode"],
            "properties": {
                "provider": { "type": "string" },
                "external_id": { "type": "string" },
                "external_url": { "type": "string", "format": "uri" },
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "remote_status": { "type": ["string", "null"] },
                "sync_mode": { "$ref": "#/components/schemas/ExternalSyncMode" }
            }
        }),
    );
    schemas.insert(
        "ExternalRefUpsertResponse".into(),
        json!({
            "type": "object",
            "required": ["task", "external_ref", "created"],
            "properties": {
                "task": { "$ref": "#/components/schemas/Task" },
                "external_ref": { "$ref": "#/components/schemas/ExternalRef" },
                "created": { "type": "boolean" }
            }
        }),
    );
}
