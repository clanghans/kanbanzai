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

impl Iteration {
    /// True if `today` (`YYYY-MM-DD`) lies within the start and finish dates, both inclusive.
    /// ADO's `timeFrame` is not enough: a team without an iteration covering today
    /// still gets its last started one marked `current`.
    pub fn covers(&self, today: &str) -> bool {
        let day = |date: &Option<String>| {
            date.as_deref()
                .map(|date| date.get(..10).unwrap_or(date).to_string())
        };
        match (
            day(&self.attributes.start_date),
            day(&self.attributes.finish_date),
        ) {
            (Some(start), Some(finish)) => start.as_str() <= today && today <= finish.as_str(),
            _ => false,
        }
    }
}

/// Today's UTC date as `YYYY-MM-DD`.
pub fn today() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64);
    date_from_days(seconds.div_euclid(86_400))
}

/// Civil date for days since 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn date_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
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

    /// All teams of the project, for picking one you are not a member of.
    pub fn teams(&self, scope: &Scope) -> Result<Vec<Team>> {
        let path = format!("projects/{}/teams?$top=1000", encode(&scope.project));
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
    fn dates_from_days_since_epoch() {
        assert_eq!(date_from_days(0), "1970-01-01");
        assert_eq!(date_from_days(11_016), "2000-02-29");
        assert_eq!(date_from_days(20_819), "2027-01-01");
        assert_eq!(date_from_days(-1), "1969-12-31");
    }

    #[test]
    fn covers_includes_both_ends_and_skips_undated() {
        let list = iterations();
        let sprint = list
            .iter()
            .find(|iteration| iteration.attributes.time_frame == "current")
            .unwrap();
        assert!(sprint.covers("2026-12-01"));
        assert!(sprint.covers("2026-12-14"));
        assert!(!sprint.covers("2026-12-15"));
        let undated = list
            .iter()
            .find(|iteration| iteration.attributes.start_date.is_none())
            .unwrap();
        assert!(!undated.covers("2026-12-05"));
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
