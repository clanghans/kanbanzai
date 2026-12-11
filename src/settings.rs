//! Remembered board team per org and project, in `$XDG_CONFIG_HOME/kanbanzai/teams.tsv`
//! (one `org<TAB>project<TAB>team` line each).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Teams(BTreeMap<(String, String), String>);

impl Teams {
    pub fn get(&self, org: &str, project: &str) -> Option<String> {
        self.0.get(&(org.to_string(), project.to_string())).cloned()
    }

    pub fn set(&mut self, org: &str, project: &str, team: &str) {
        self.0
            .insert((org.to_string(), project.to_string()), team.to_string());
    }

    fn parse(text: &str) -> Self {
        let entries = text.lines().filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let (org, project, team) = (fields.next()?, fields.next()?, fields.next()?);
            Some((
                (org.to_string(), project.to_string()),
                team.trim_end().to_string(),
            ))
        });
        Self(entries.collect())
    }

    fn render(&self) -> String {
        self.0
            .iter()
            .map(|((org, project), team)| format!("{org}\t{project}\t{team}\n"))
            .collect()
    }

    /// A missing or unreadable file means nothing is remembered yet.
    pub fn load() -> Self {
        path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = path().context("neither XDG_CONFIG_HOME nor HOME is set")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, self.render()).with_context(|| format!("writing {}", path.display()))
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("kanbanzai").join("teams.tsv"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_teams_with_spaces() {
        let mut teams = Teams::default();
        teams.set("org", "My Project", "Platform Team");
        teams.set("org", "Other", "X");
        let parsed = Teams::parse(&teams.render());
        assert_eq!(parsed, teams);
        assert_eq!(
            parsed.get("org", "My Project").as_deref(),
            Some("Platform Team")
        );
        assert_eq!(parsed.get("org", "missing"), None);
    }

    #[test]
    fn ignores_malformed_lines() {
        let teams = Teams::parse("only-org\norg\tP\tTeam\r\n\n");
        assert_eq!(teams.get("org", "P").as_deref(), Some("Team"));
        assert_eq!(teams.0.len(), 1);
    }

    #[test]
    fn set_replaces_previous_choice() {
        let mut teams = Teams::default();
        teams.set("org", "P", "A");
        teams.set("org", "P", "B");
        assert_eq!(teams.get("org", "P").as_deref(), Some("B"));
    }
}
