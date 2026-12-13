//! Local MCP server over `vpkmerge-core`: Deadlock modding as intent-shaped
//! tools plus a searchable knowledge base. Design: `docs/mcp-server-design.md`.

pub mod config;
pub mod docs;
pub mod grimoire;
pub mod heroes;
mod sdk_guard;
pub mod server;
pub mod tools;
