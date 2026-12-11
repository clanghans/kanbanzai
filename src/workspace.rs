//! Ticket worktrees in a `<root>/<group>/<repo>/main` workspace. Each branch lives
//! next to the main checkout: `<root>/<group>/<repo>/<branch>`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Longest slug taken from the title, so paths and branch names stay readable.
const SLUG_LENGTH: usize = 40;

/// `KZ_WORKSPACE`, default `~/ws`.
pub fn root() -> Option<PathBuf> {
    match std::env::var_os("KZ_WORKSPACE").filter(|value| !value.is_empty()) {
        Some(root) => Some(PathBuf::from(root)),
        None => std::env::var_os("HOME").map(|home| PathBuf::from(home).join("ws")),
    }
}

/// Main checkouts (`<root>/<group>/<repo>/main` with a `.git`), sorted.
pub fn main_checkouts(root: &Path) -> Vec<PathBuf> {
    let directories = |path: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect()
    };
    let mut checkouts: Vec<PathBuf> = directories(root)
        .iter()
        .flat_map(|group| directories(group))
        .map(|repo| repo.join("main"))
        .filter(|main| main.join(".git").exists())
        .collect();
    checkouts.sort();
    checkouts
}

/// `/ws/group/repo/main` shown as `group/repo`.
pub fn display(main_checkout: &Path) -> String {
    let repo = main_checkout.parent();
    let name = |path: Option<&Path>| {
        path.and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    format!("{}/{}", name(repo.and_then(Path::parent)), name(repo))
}

/// `feature/<id>-<slug>`, the slug made of the title's ASCII letters and digits.
pub fn branch_name(id: u32, title: &str) -> String {
    let mut slug = String::new();
    for word in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        if !slug.is_empty() && slug.len() + 1 + word.len() > SLUG_LENGTH {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word.to_ascii_lowercase());
    }
    slug.truncate(SLUG_LENGTH);
    match slug.is_empty() {
        true => format!("feature/{id}"),
        false => format!("feature/{id}-{slug}"),
    }
}

/// Where the worktree for `branch` of this main checkout lives.
pub fn worktree_path(main_checkout: &Path, branch: &str) -> Result<PathBuf> {
    let repo = main_checkout
        .parent()
        .with_context(|| format!("{} has no parent", main_checkout.display()))?;
    Ok(repo.join(branch))
}

/// Creates the worktree (and the branch, if new) from the main checkout's HEAD, or
/// reuses an existing one. Returns its path.
pub fn ensure_worktree(main_checkout: &Path, branch: &str) -> Result<PathBuf> {
    let path = worktree_path(main_checkout, branch)?;
    if path.exists() {
        return Ok(path);
    }
    let branch_exists = git(main_checkout)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .output()?
        .status
        .success();
    let mut add = git(main_checkout);
    add.args(["worktree", "add"]).arg(&path);
    if branch_exists {
        add.arg(branch);
    } else {
        add.args(["-b", branch]);
    }
    // Captured, not inherited: git's progress output would scramble the TUI.
    let output = add.output().context("running git worktree add")?;
    if !output.status.success() {
        bail!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(path)
}

fn git(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(directory);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_names_are_short_ascii_slugs() {
        assert_eq!(
            branch_name(106062, "[INFRA] [ITF] OCTO Module Migration"),
            "feature/106062-infra-itf-octo-module-migration"
        );
        assert_eq!(branch_name(7, "Größe ändern!"), "feature/7-gr-e-ndern");
        assert_eq!(branch_name(7, "???"), "feature/7");
        let long = branch_name(1, "one two three four five six seven eight nine ten eleven");
        assert_eq!(long, "feature/1-one-two-three-four-five-six-seven-eight");
        assert!(long.len() <= "feature/1-".len() + SLUG_LENGTH);
    }

    #[test]
    fn display_shows_group_and_repo() {
        assert_eq!(
            display(Path::new("/ws/eclipse-score/itf/main")),
            "eclipse-score/itf"
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("kz-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn finds_only_main_checkouts() {
        let root = scratch("scan");
        std::fs::create_dir_all(root.join("group/repo/main/.git")).unwrap();
        std::fs::create_dir_all(root.join("group/other/main")).unwrap();
        std::fs::create_dir_all(root.join("group/repo/feature/x/.git")).unwrap();
        assert_eq!(main_checkouts(&root), [root.join("group/repo/main")]);
        assert!(main_checkouts(&root.join("missing")).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn creates_then_reuses_the_ticket_worktree() {
        let root = scratch("worktree");
        let main = root.join("group/repo/main");
        std::fs::create_dir_all(&main).unwrap();
        let run = |args: &[&str]| {
            let status = git(&main)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "git {args:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["commit", "-q", "--allow-empty", "-m", "init"]);

        let created = ensure_worktree(&main, "feature/1-fix").unwrap();
        assert_eq!(created, root.join("group/repo/feature/1-fix"));
        assert!(created.join(".git").exists());
        // Second call reuses the directory instead of failing.
        assert_eq!(ensure_worktree(&main, "feature/1-fix").unwrap(), created);

        // An existing branch without a directory is checked out, not recreated.
        run(&["worktree", "remove", created.to_str().unwrap()]);
        assert_eq!(ensure_worktree(&main, "feature/1-fix").unwrap(), created);
        std::fs::remove_dir_all(root).unwrap();
    }
}
