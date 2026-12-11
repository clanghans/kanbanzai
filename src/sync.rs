//! `kz sync`: prefetch into the cache. Owned by the sync agent.
use anyhow::{Result, bail};

use crate::api::Client;

pub fn run(
    _client: &Client,
    _orgs: &[String],
    _project: Option<String>,
    _team: Option<String>,
) -> Result<()> {
    bail!("kz sync is not implemented yet")
}
