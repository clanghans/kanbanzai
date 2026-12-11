//! Remembered choices in `$XDG_CONFIG_HOME/kanbanzai/`, one tab separated line each:
//! `teams.tsv` (`org project team`) and `repos.tsv` (`area-path repo-dir`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

/// Main checkout to create ticket worktrees in, per work item area path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Repos(BTreeMap<String, PathBuf>);

impl Repos {
    pub fn get(&self, area: &str) -> Option<&PathBuf> {
        self.0.get(area)
    }

    pub fn set(&mut self, area: &str, repo: &Path) {
        self.0.insert(area.to_string(), repo.to_path_buf());
    }

    fn parse(text: &str) -> Self {
        let entries = text.lines().filter_map(|line| {
            let (area, repo) = line.split_once('\t')?;
            Some((area.to_string(), PathBuf::from(repo.trim_end())))
        });
        Self(entries.collect())
    }

    fn render(&self) -> String {
        self.0
            .iter()
            .map(|(area, repo)| format!("{area}\t{}\n", repo.display()))
            .collect()
    }

    pub fn load() -> Self {
        Self::parse(&read("repos.tsv"))
    }

    pub fn save(&self) -> Result<()> {
        write("repos.tsv", &self.render())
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
    fn repos_roundtrip_area_paths_with_backslashes() {
        let mut repos = Repos::default();
        repos.set("Project\\INFRA", Path::new("/ws/group/repo/main"));
        let parsed = Repos::parse(&repos.render());
        assert_eq!(parsed, repos);
        assert_eq!(
            parsed.get("Project\\INFRA"),
            Some(&PathBuf::from("/ws/group/repo/main"))
        );
    }
}
