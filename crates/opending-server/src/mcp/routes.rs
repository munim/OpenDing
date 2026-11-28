//! MCP Streamable HTTP & SSE Axum 0.8 routes (`POST /mcp`, `GET /mcp`).

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::{ACCEPT, ALLOW, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::Stream;
use opending_core::ActorType;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::AppState;
use crate::auth::extractor::resolve_auth_context;
use crate::auth::{AuthContext, Error as AuthError, Scope};
use crate::mcp::protocol::{
    InitializeResult, JSONRPC_INVALID_REQUEST, JSONRPC_PARSE_ERROR, JsonRpcRequest,
    JsonRpcResponse, MCP_PROTOCOL_VERSION, MCP_SERVER_NAME, MCP_SERVER_VERSION, McpError,
    ResourcesCapability, ServerCapabilities, ServerInfo, ToolsCapability,
};
use crate::mcp::resources::{list_resources_for_scopes, read_resource};
use crate::mcp::tools::{call_tool, list_tools_for_scopes};

/// Builds the `/mcp` sub-router implementing MCP Streamable HTTP (`2025-03-26`).
pub fn mcp_router() -> Router<AppState> {
    Router::new().route("/mcp", post(mcp_post_handler).get(mcp_get_handler))
}

/// Strictly authenticates an MCP request via Bearer PAT carrying [`Scope::Mcp`].
///
/// - Missing/invalid credentials -> `401 Unauthorized`
/// - Non-PAT cookie auth or PAT lacking `Scope::Mcp` -> `403 Forbidden`
async fn authenticate_mcp(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
) -> Result<AuthContext, AuthError> {
    let mut auth = resolve_auth_context(&state.auth, method, headers).await?;
    if !auth.is_pat() {
        return Err(AuthError::forbidden(
            "bearer_pat_required",
            "MCP endpoint requires Bearer Personal Access Token authentication",
        ));
    }
    auth.require_scope(Scope::Mcp)?;

    // Defense-in-depth: lock agent attribution and Trash-only hard-delete guardrail.
    auth.actor_type = ActorType::Agent;
    auth.forbid_hard_delete = true;

    Ok(auth)
}

/// Handles `GET /mcp` per MCP Streamable HTTP (`2025-03-26`):
/// - Returns `200 OK` (`text/event-stream`) when `Accept` requests `text/event-stream`.
/// - Returns `405 Method Not Allowed` with `Allow: POST` otherwise.
async fn mcp_get_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AuthError> {
    let _auth = authenticate_mcp(&state, &Method::GET, &headers).await?;

    if accept_contains_sse(&headers) {
        let heartbeat_interval = state.realtime.heartbeat_interval();
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(8);
        let _ = tx.try_send(Ok(Event::default().comment("opending-mcp-ready")));

        // Keep sender alive in a lightweight background task until the client disconnects.
        tokio::spawn(async move {
            tx.closed().await;
        });

        let stream = MpscSseStream { rx };
        let sse = Sse::new(stream).keep_alive(
            KeepAlive::new()
                .interval(heartbeat_interval)
                .text("keepalive"),
        );
        return Ok(sse.into_response());
    }

    Ok((
        StatusCode::METHOD_NOT_ALLOWED,
        [(ALLOW, HeaderValue::from_static("POST"))],
        "GET /mcp requires 'Accept: text/event-stream'; send JSON-RPC requests via POST /mcp",
    )
        .into_response())
}

/// Handles `POST /mcp` JSON-RPC 2.0 requests and notifications.
async fn mcp_post_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AuthError> {
    let auth = authenticate_mcp(&state, &Method::POST, &headers).await?;
    let wants_sse = accept_prefers_sse_only(&headers);

    let req: JsonRpcRequest = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(err) => {
            let rpc = JsonRpcResponse::err(
                Value::Null,
                JSONRPC_PARSE_ERROR,
                format!("invalid JSON-RPC payload: {err}"),
                Some(json!({ "code": "parse_error" })),
            );
            return Ok(encode_rpc_response(
                StatusCode::BAD_REQUEST,
                &rpc,
                wants_sse,
            ));
        }
    };

    if req.jsonrpc != "2.0" {
        let rpc = JsonRpcResponse::err(
            req.id.unwrap_or(Value::Null),
            JSONRPC_INVALID_REQUEST,
            format!(
                "unsupported jsonrpc version '{}'; expected '2.0'",
                req.jsonrpc
            ),
            Some(json!({ "code": "invalid_request" })),
        );
        return Ok(encode_rpc_response(
            StatusCode::BAD_REQUEST,
            &rpc,
            wants_sse,
        ));
    }

    // Handle JSON-RPC notifications (no `id` -> `202 Accepted` with empty body).
    if req.id.is_none() {
        return match req.method.as_str() {
            "notifications/initialized" | "notifications/cancelled" => {
                Ok(StatusCode::ACCEPTED.into_response())
            }
            other if other.starts_with("notifications/") => {
                Ok(StatusCode::ACCEPTED.into_response())
            }
            other => {
                let rpc = JsonRpcResponse::err(
                    Value::Null,
                    JSONRPC_INVALID_REQUEST,
                    format!("request method '{other}' requires an 'id'"),
                    Some(json!({ "code": "missing_id" })),
                );
                Ok(encode_rpc_response(
                    StatusCode::BAD_REQUEST,
                    &rpc,
                    wants_sse,
                ))
            }
        };
    }

    let id = req.id.unwrap_or(Value::Null);
    let outcome = dispatch_rpc_method(&state, &auth, &req.method, req.params).await;

    let (status, rpc_resp) = match outcome {
        Ok(result) => (StatusCode::OK, JsonRpcResponse::ok(id, result)),
        Err(err) => err.into_rpc_response(id),
    };

    Ok(encode_rpc_response(status, &rpc_resp, wants_sse))
}

#[derive(Debug, Deserialize)]
struct ToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Deserialize)]
struct ResourceReadParams {
    uri: String,
}

async fn dispatch_rpc_method(
    state: &AppState,
    auth: &AuthContext,
    method: &str,
    params: Option<Value>,
) -> Result<Value, McpError> {
    match method {
        "initialize" => {
            let init = InitializeResult {
                protocol_version: MCP_PROTOCOL_VERSION,
                capabilities: ServerCapabilities {
                    tools: ToolsCapability {
                        list_changed: false,
                    },
                    resources: ResourcesCapability {
                        subscribe: false,
                        list_changed: false,
                    },
                },
                server_info: ServerInfo {
                    name: MCP_SERVER_NAME,
                    version: MCP_SERVER_VERSION,
                },
            };
            serde_json::to_value(init)
                .map_err(|err| McpError::internal(format!("failed to encode initialize: {err}")))
        }

        "notifications/initialized" | "ping" => Ok(json!({})),

        "tools/list" => {
            let tools = list_tools_for_scopes(&auth.scopes);
            Ok(json!({ "tools": tools }))
        }

        "tools/call" => {
            let raw_params = params.ok_or_else(|| {
                McpError::invalid_params("missing_params", "tools/call requires params object")
            })?;
            let call_params: ToolCallParams =
                serde_json::from_value(raw_params).map_err(|err| {
                    McpError::invalid_params(
                        "invalid_params",
                        format!("invalid tools/call params: {err}"),
                    )
                })?;
            let args = if call_params.arguments.is_null() {
                json!({})
            } else {
                call_params.arguments
            };
            let result = call_tool(state, auth, &call_params.name, args).await?;
            serde_json::to_value(result)
                .map_err(|err| McpError::internal(format!("failed to encode tool result: {err}")))
        }

        "resources/list" => {
            let resources = list_resources_for_scopes(&auth.scopes);
            Ok(json!({ "resources": resources }))
        }

        "resources/read" => {
            let raw_params = params.ok_or_else(|| {
                McpError::invalid_params("missing_params", "resources/read requires params object")
            })?;
            let read_params: ResourceReadParams =
                serde_json::from_value(raw_params).map_err(|err| {
                    McpError::invalid_params(
                        "invalid_params",
                        format!("invalid resources/read params: {err}"),
                    )
                })?;
            let contents = read_resource(state, auth, &read_params.uri).await?;
            Ok(json!({ "contents": contents }))
        }

        other => Err(McpError::method_not_found(other)),
    }
}

fn encode_rpc_response(status: StatusCode, rpc: &JsonRpcResponse, as_sse: bool) -> Response {
    let serialized = serde_json::to_string(rpc).unwrap_or_else(|_| {
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"serialization error"}}"#
            .to_string()
    });

    if as_sse {
        let sse_body = format!("event: message\ndata: {serialized}\n\n");
        (
            status,
            [
                (
                    CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream; charset=utf-8"),
                ),
                (CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            sse_body,
        )
            .into_response()
    } else {
        (
            status,
            [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            serialized,
        )
            .into_response()
    }
}

fn accept_contains_sse(headers: &HeaderMap) -> bool {
    headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|val| val.to_ascii_lowercase().contains("text/event-stream"))
}

fn accept_prefers_sse_only(headers: &HeaderMap) -> bool {
    let mut saw_sse = false;
    let mut saw_json_or_any = false;
    for val in headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
    {
        let lower = val.to_ascii_lowercase();
        if lower.contains("text/event-stream") {
            saw_sse = true;
        }
        if lower.contains("application/json") || lower.contains("*/*") {
            saw_json_or_any = true;
        }
    }
    saw_sse && !saw_json_or_any
}

struct MpscSseStream {
    rx: tokio::sync::mpsc::Receiver<Result<Event, Infallible>>,
}

impl Stream for MpscSseStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}
