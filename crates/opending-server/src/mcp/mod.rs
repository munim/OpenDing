//! Built-in scoped Model Context Protocol (MCP `2025-03-26`) server with
//! Streamable HTTP / SSE transport, dynamic scope-filtered tools and resources,
//! `ActorType::Agent` attribution, and absolute hard-delete / admin safety guardrails.

pub mod protocol;
pub mod resources;
pub mod routes;
pub mod tools;

#[cfg(test)]
mod tests;

pub use protocol::{
    InitializeResult, JSONRPC_FORBIDDEN, JSONRPC_INTERNAL_ERROR, JSONRPC_INVALID_PARAMS,
    JSONRPC_INVALID_REQUEST, JSONRPC_METHOD_NOT_FOUND, JSONRPC_NOT_FOUND, JSONRPC_PARSE_ERROR,
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, MCP_PROTOCOL_VERSION, MCP_SERVER_NAME,
    MCP_SERVER_VERSION, McpContent, McpError, McpResourceContent, McpResourceDefinition,
    McpToolCallResult, McpToolDefinition,
};
pub use resources::{
    RESOURCE_PROJECTS, RESOURCE_TAGS, RESOURCE_VIEWS_INBOX, RESOURCE_VIEWS_TODAY,
    list_resources_for_scopes, read_resource,
};
pub use routes::mcp_router;
pub use tools::{assert_agent_safe_action, call_tool, list_tools_for_scopes};
