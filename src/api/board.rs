//! Sprint / iteration endpoints. Owned by the board view.
use std::collections::HashSet;

use anyhow::{Result, bail};
use serde::Deserialize;

use super::{API_VERSION, BASE, Client, ListResponse, Scope, encode, org_api};

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Team {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Iteration {
    pub id: String,
    pub name: String,
    /// `Project\Release\Sprint`, backslash separated.
    pub path: String,
    pub attributes: IterationAttributes,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IterationAttributes {
    pub start_date: Option<String>,
    pub finish_date: Option<String>,
    /// past, current, future.
    pub time_frame: String,
}

/// Work items planned in one iteration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IterationItems {
    pub ids: Vec<u32>,
    /// Items that have children in the iteration (User Stories over Tasks).
    pub parents: HashSet<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IterationWorkItems {
    work_item_relations: Vec<Relation>,
}

/// `source` is `None` for top-level items, otherwise the parent of `target`.
#[derive(Deserialize)]
struct Relation {
    source: Option<Reference>,
    target: Reference,
}

#[derive(Deserialize)]
struct Reference {
    id: u32,
}

/// `{org}/{project}/{team}/_apis/{path}`, team-scoped endpoints.
fn team_api(scope: &Scope, team: &str, path: &str) -> String {
    format!(
        "{BASE}/{}/{}/{}/_apis/{path}?api-version={API_VERSION}",
        scope.org,
        encode(&scope.project),
        encode(team)
    )
}

/// Oldest first, undated iterations last.
fn sort_iterations(iterations: &mut [Iteration]) {
    iterations.sort_by_key(|iteration| {
        let start = iteration.attributes.start_date.clone();
        (start.is_none(), start)
    });
}

fn parse_items(response: IterationWorkItems) -> IterationItems {
    let mut items = IterationItems::default();
    for relation in response.work_item_relations {
        if !items.ids.contains(&relation.target.id) {
            items.ids.push(relation.target.id);
        }
        if let Some(source) = relation.source {
            items.parents.insert(source.id);
        }
    }
    items
}

impl Client {
    /// The teams the PAT user is a member of in this project.
    pub fn my_teams(&self, scope: &Scope) -> Result<Vec<Team>> {
        let path = format!("projects/{}/teams?$mine=true", encode(&scope.project));
        let list: ListResponse<Team> = self.get(&org_api(&scope.org, &path))?;
        Ok(list.value)
    }

    /// The team's iterations, oldest first.
    pub fn iterations(&self, scope: &Scope, team: &str) -> Result<Vec<Iteration>> {
        let list: ListResponse<Iteration> =
            self.get(&team_api(scope, team, "work/teamsettings/iterations"))?;
        let mut iterations = list.value;
        if iterations.is_empty() {
            bail!("team {team} has no iterations");
        }
        sort_iterations(&mut iterations);
        Ok(iterations)
    }

    pub fn iteration_items(
        &self,
        scope: &Scope,
        team: &str,
        iteration_id: &str,
    ) -> Result<IterationItems> {
        let path = format!("work/teamsettings/iterations/{iteration_id}/workitems");
        Ok(parse_items(self.get(&team_api(scope, team, &path))?))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const ITERATIONS: &str = r#"{"count":4,"value":[
        {"id":"b","name":"Sprint B","path":"Proj\\2026\\Sprint B",
         "attributes":{"startDate":"2026-12-01T00:00:00Z","finishDate":"2026-12-14T00:00:00Z","timeFrame":"current"},"url":"u"},
        {"id":"x","name":"Board","path":"Proj\\Board","attributes":{"startDate":null,"finishDate":null,"timeFrame":"future"},"url":"u"},
        {"id":"c","name":"Sprint C","path":"Proj\\2026\\Sprint C",
         "attributes":{"startDate":"2026-12-15T00:00:00Z","finishDate":"2027-01-11T00:00:00Z","timeFrame":"future"},"url":"u"},
        {"id":"a","name":"Sprint A","path":"Proj\\2026\\Sprint A",
         "attributes":{"startDate":"2026-11-17T00:00:00Z","finishDate":"2026-11-30T00:00:00Z","timeFrame":"past"},"url":"u"}]}"#;

    pub fn iterations() -> Vec<Iteration> {
        let mut list: ListResponse<Iteration> = serde_json::from_str(ITERATIONS).unwrap();
        sort_iterations(&mut list.value);
        list.value
    }

    #[test]
    fn parses_teams() {
        let json = r#"{"count":2,"value":[
            {"id":"1","name":"Platform Team","url":"u","description":"","identityUrl":"i","projectName":"P","projectId":"p"},
            {"id":"2","name":"INFRA","url":"u","description":"d","identityUrl":"i","projectName":"P","projectId":"p"}]}"#;
        let list: ListResponse<Team> = serde_json::from_str(json).unwrap();
        assert_eq!(list.value[0].name, "Platform Team");
    }

    #[test]
    fn parses_and_sorts_iterations_undated_last() {
        let names: Vec<_> = iterations().into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["Sprint A", "Sprint B", "Sprint C", "Board"]);
        assert_eq!(iterations()[1].attributes.time_frame, "current");
        assert_eq!(iterations()[3].attributes.start_date, None);
    }

    #[test]
    fn parses_iteration_items_with_parents() {
        let json = r#"{"workItemRelations":[
            {"rel":null,"source":null,"target":{"id":10,"url":"u"}},
            {"rel":"System.LinkTypes.Hierarchy-Forward","source":{"id":10,"url":"u"},"target":{"id":11,"url":"u"}},
            {"rel":"System.LinkTypes.Hierarchy-Forward","source":{"id":10,"url":"u"},"target":{"id":12,"url":"u"}},
            {"rel":null,"source":null,"target":{"id":20,"url":"u"}}],
            "url":"u","_links":{}}"#;
        let items = parse_items(serde_json::from_str(json).unwrap());
        assert_eq!(items.ids, [10, 11, 12, 20]);
        assert_eq!(items.parents, HashSet::from([10]));
    }

    #[test]
    fn team_urls_encode_project_and_team() {
        let scope = Scope {
            org: "acme".into(),
            project: "My Project".into(),
        };
        assert_eq!(
            team_api(&scope, "Platform Team", "work/teamsettings/iterations"),
            "https://dev.azure.com/acme/My%20Project/Platform%20Team/_apis/work/teamsettings/iterations?api-version=7.1"
        );
    }
}
