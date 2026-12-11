//! Remembered choices in `$XDG_CONFIG_HOME/kanbanzai/`, one tab separated line each:
//! `teams.tsv` (`org project team`), `projects.tsv` (`org project`) and `repos.tsv`
//! (`area-path repo-dir`).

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

    pub fn load() -> Self {
        Self::parse(&read("teams.tsv"))
    }

    pub fn save(&self) -> Result<()> {
        write("teams.tsv", &self.render())
    }
}

/// A remembered `key<TAB>value` choice per line, e.g. the last project per org
/// (`projects.tsv`) or the repo for ticket worktrees per area path (`repos.tsv`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices(BTreeMap<String, String>);

pub const PROJECTS: &str = "projects.tsv";
pub const REPOS: &str = "repos.tsv";

impl Choices {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// `false` if `value` was already remembered (nothing to save).
    pub fn set(&mut self, key: &str, value: &str) -> bool {
        self.0.insert(key.to_string(), value.to_string()).as_deref() != Some(value)
    }

    fn parse(text: &str) -> Self {
        let map = text
            .lines()
            .filter_map(|line| {
                let (key, value) = line.split_once('\t')?;
                Some((key.to_string(), value.trim_end().to_string()))
            })
            .collect();
        Self(map)
    }

    fn render(&self) -> String {
        self.0
            .iter()
            .map(|(key, value)| format!("{key}\t{value}\n"))
            .collect()
    }

    pub fn load(file: &str) -> Self {
        Self::parse(&read(file))
    }

    pub fn save(&self, file: &str) -> Result<()> {
        write(file, &self.render())
    }
}

/// A missing or unreadable file means nothing is remembered yet.
fn read(file: &str) -> String {
    path(file)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
}

fn write(file: &str, text: &str) -> Result<()> {
    let path = path(file).context("neither XDG_CONFIG_HOME nor HOME is set")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

fn path(file: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("kanbanzai").join(file))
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

    #[test]
    fn choices_roundtrip_area_paths_with_backslashes() {
        let mut repos = Choices::default();
        assert!(repos.set("Project\\INFRA", "/ws/group/repo/main"));
        assert!(!repos.set("Project\\INFRA", "/ws/group/repo/main"));
        let parsed = Choices::parse(&repos.render());
        assert_eq!(parsed, repos);
        assert_eq!(parsed.get("Project\\INFRA"), Some("/ws/group/repo/main"));
    }
}
