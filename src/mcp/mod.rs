//! `kz mcp`: MCP server on stdio. Owned by the MCP agent.
use anyhow::{Result, bail};

use crate::api::Client;

pub fn run(_client: &Client, _orgs: &[String], _project: Option<String>) -> Result<()> {
    bail!("kz mcp is not implemented yet")
}
