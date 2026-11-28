//! JSON-RPC 2.0 and Model Context Protocol (MCP `2025-03-26`) wire types and error helpers.

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::Error as AuthError;
use crate::db::DbError;
use crate::sharing::ShareError;
use crate::sync::SyncError;

/// MCP protocol version advertised during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// MCP server name advertised in `serverInfo`.
pub const MCP_SERVER_NAME: &str = "opending-server";

/// MCP server version advertised in `serverInfo`.
pub const MCP_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// JSON-RPC 2.0: Invalid JSON received by the server.
pub const JSONRPC_PARSE_ERROR: i32 = -32700;

/// JSON-RPC 2.0: The JSON sent is not a valid Request object.
pub const JSONRPC_INVALID_REQUEST: i32 = -32600;

/// JSON-RPC 2.0: The method does not exist / is not available.
pub const JSONRPC_METHOD_NOT_FOUND: i32 = -32601;

/// JSON-RPC 2.0: Invalid method parameter(s).
pub const JSONRPC_INVALID_PARAMS: i32 = -32602;

/// JSON-RPC 2.0: Internal JSON-RPC error.
pub const JSONRPC_INTERNAL_ERROR: i32 = -32603;

/// Custom JSON-RPC server error: caller lacks required scope or violated safety guardrail.
pub const JSONRPC_FORBIDDEN: i32 = -32003;

/// Custom JSON-RPC server error: target entity or resource was not found.
pub const JSONRPC_NOT_FOUND: i32 = -32004;

/// Inbound JSON-RPC 2.0 request or notification envelope.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcRequest {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Optional request identifier (`None` for notifications).
    #[serde(default)]
    pub id: Option<Value>,
    /// JSON-RPC method name (e.g. `"initialize"`, `"tools/list"`, `"tools/call"`).
    pub method: String,
    /// Optional method parameter payload.
    #[serde(default)]
    pub params: Option<Value>,
}

/// Outbound JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    /// Numeric JSON-RPC 2.0 error code.
    pub code: i32,
    /// Short diagnostic message.
    pub message: String,
    /// Optional structured metadata (e.g. `{ "code": "insufficient_scope" }`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outbound JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    /// Always `"2.0"`.
    pub jsonrpc: &'static str,
    /// Echoed request identifier (or `null` when parsing failed before reading `id`).
    pub id: Value,
    /// Successful result payload (mutually exclusive with `error`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error payload (mutually exclusive with `result`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    /// Constructs a successful JSON-RPC 2.0 response.
    #[must_use]
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Constructs a JSON-RPC 2.0 error response.
    #[must_use]
    pub fn err(id: Value, code: i32, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

/// Result returned by MCP `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Negotiated MCP protocol version (`"2025-03-26"`).
    pub protocol_version: &'static str,
    /// Server capability flags.
    pub capabilities: ServerCapabilities,
    /// Server identification metadata.
    pub server_info: ServerInfo,
}

/// Server capability descriptor returned by `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    /// Tool listing and invocation capability.
    pub tools: ToolsCapability,
    /// Resource listing and reading capability.
    pub resources: ResourcesCapability,
}

/// Tools capability sub-object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsCapability {
    /// Whether the server emits dynamic `notifications/tools/list_changed` notices.
    pub list_changed: bool,
}

/// Resources capability sub-object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesCapability {
    /// Whether clients can subscribe to individual resources.
    pub subscribe: bool,
    /// Whether the server emits dynamic `notifications/resources/list_changed` notices.
    pub list_changed: bool,
}

/// Server identity metadata returned in `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Canonical server name (`"opending-server"`).
    pub name: &'static str,
    /// Crate version string.
    pub version: &'static str,
}

/// Tool schema entry returned by `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDefinition {
    /// Canonical tool identifier.
    pub name: &'static str,
    /// Human- and agent-readable description.
    pub description: &'static str,
    /// JSON Schema describing accepted `arguments`.
    pub input_schema: Value,
}

/// Content item returned inside an MCP `tools/call` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpContent {
    /// Plain text or serialized JSON payload.
    Text {
        /// Text content.
        text: String,
    },
}

/// Result payload returned by MCP `tools/call`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolCallResult {
    /// Tool output blocks.
    pub content: Vec<McpContent>,
    /// Optional structured JSON mirror for clients that inspect structured results.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    /// Set to `true` when the tool itself reports an execution error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl McpToolCallResult {
    /// Wraps a JSON value as an MCP `text` + `structuredContent` tool result.
    pub fn json(value: Value) -> Result<Self, McpError> {
        let text = serde_json::to_string(&value)
            .map_err(|err| McpError::internal(format!("failed to serialize tool result: {err}")))?;
        Ok(Self {
            content: vec![McpContent::Text { text }],
            structured_content: Some(value),
            is_error: None,
        })
    }
}

/// Resource descriptor returned by `resources/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceDefinition {
    /// Resource URI (e.g. `"opending://views/today"`).
    pub uri: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Short description of the resource payload.
    pub description: &'static str,
    /// MIME type of the returned text payload.
    pub mime_type: &'static str,
}

/// Resource content entry returned inside `resources/read`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceContent {
    /// Resource URI that was read.
    pub uri: String,
    /// MIME type of `text`.
    pub mime_type: &'static str,
    /// Serialized resource contents.
    pub text: String,
}

/// Internal MCP handler error carrying both HTTP status and JSON-RPC error semantics.
#[derive(Debug, Clone)]
pub struct McpError {
    /// HTTP status code paired with the JSON-RPC error response.
    pub http_status: StatusCode,
    /// JSON-RPC 2.0 error code.
    pub rpc_code: i32,
    /// Machine-readable error slug attached under `error.data.code`.
    pub error_code: &'static str,
    /// Human-readable error explanation.
    pub message: String,
}

impl McpError {
    /// Constructs a `403 Forbidden` authorization or safety-guardrail error.
    pub fn forbidden(error_code: &'static str, message: impl Into<String>) -> Self {
        Self {
            http_status: StatusCode::FORBIDDEN,
            rpc_code: JSONRPC_FORBIDDEN,
            error_code,
            message: message.into(),
        }
    }

    /// Constructs a `400 Bad Request` invalid-params JSON-RPC error.
    pub fn invalid_params(error_code: &'static str, message: impl Into<String>) -> Self {
        Self {
            http_status: StatusCode::OK,
            rpc_code: JSONRPC_INVALID_PARAMS,
            error_code,
            message: message.into(),
        }
    }

    /// Constructs a JSON-RPC `METHOD_NOT_FOUND` error.
    pub fn method_not_found(method: &str) -> Self {
        Self {
            http_status: StatusCode::OK,
            rpc_code: JSONRPC_METHOD_NOT_FOUND,
            error_code: "method_not_found",
            message: format!("unknown MCP method '{method}'"),
        }
    }

    /// Constructs a JSON-RPC not-found error.
    pub fn not_found(error_code: &'static str, message: impl Into<String>) -> Self {
        Self {
            http_status: StatusCode::OK,
            rpc_code: JSONRPC_NOT_FOUND,
            error_code,
            message: message.into(),
        }
    }

    /// Constructs an internal server error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            http_status: StatusCode::INTERNAL_SERVER_ERROR,
            rpc_code: JSONRPC_INTERNAL_ERROR,
            error_code: "internal_error",
            message: message.into(),
        }
    }

    /// Converts this error into a [`JsonRpcResponse`] for `id`.
    #[must_use]
    pub fn into_rpc_response(self, id: Value) -> (StatusCode, JsonRpcResponse) {
        (
            self.http_status,
            JsonRpcResponse::err(
                id,
                self.rpc_code,
                self.message,
                Some(json!({ "code": self.error_code })),
            ),
        )
    }
}

impl From<AuthError> for McpError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::Forbidden { code, message } => Self::forbidden(code, message),
            AuthError::BadRequest { code, message } => Self::invalid_params(code, message),
            AuthError::NotFound { code, message } => Self::not_found(code, message),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<DbError> for McpError {
    fn from(err: DbError) -> Self {
        Self::internal(format!("database error: {err}"))
    }
}

impl From<ShareError> for McpError {
    fn from(err: ShareError) -> Self {
        match err {
            ShareError::Forbidden(msg) => Self::forbidden("permission_denied", msg),
            ShareError::NotFound(msg) => Self::not_found("not_found", msg),
            ShareError::BadRequest(msg) | ShareError::InviteInvalid(msg) => {
                Self::invalid_params("bad_request", msg)
            }
            ShareError::InvalidAssignee { .. } => {
                Self::invalid_params("invalid_assignee", err.to_string())
            }
            ShareError::Conflict(msg) => Self::invalid_params("conflict", msg),
            ShareError::LastOwnerViolation => {
                Self::forbidden("last_owner_violation", err.to_string())
            }
            ShareError::Unauthenticated => {
                Self::forbidden("authentication_required", err.to_string())
            }
            ShareError::Database(msg) => Self::internal(format!("database error: {msg}")),
        }
    }
}

impl From<SyncError> for McpError {
    fn from(err: SyncError) -> Self {
        match err {
            SyncError::Auth(auth_err) => Self::from(auth_err),
            SyncError::Share(share_err) => Self::from(share_err),
            SyncError::BadRequest { code, message } => Self::invalid_params(code, message),
            SyncError::PayloadTooLarge { code, message } => Self::invalid_params(code, message),
            SyncError::Gone { message, .. } => Self::invalid_params("cursor_compacted", message),
            SyncError::Db(db) => Self::from(db),
            SyncError::Internal(msg) => Self::internal(msg),
        }
    }
}
