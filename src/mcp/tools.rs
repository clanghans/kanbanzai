//! Tool definitions and handlers. Reads go live first and fall back to the cache
//! when ADO is unreachable. Writes need a live connection and a version precondition.
use anyhow::{Context, Result, anyhow, bail};
use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::api::board::Iteration;
use crate::api::pull_requests::{
    Detail, PullRequest, Thread, pull_request_path, thread_body, thread_url,
};
use crate::api::work_items::{
    ACCEPTANCE_CRITERIA, Comment, LIST_FIELDS, WorkItem, WorkItemDetail, field_patch, wiql,
};
use crate::api::{BASE, Client, Mode, Scope, age, cache_key, encode};
use crate::cache::Cache;
use crate::views::pull_requests::vote_label;

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
const MAX_CHANGES: usize = 100;
const OFFLINE_SEARCH_LIMIT: usize = 10_000;
const TEXT_WIDTH: usize = 100;
const DESCRIPTION: &str = "System.Description";
const PARENT: &str = "System.LinkTypes.Hierarchy-Reverse";
const CHILD: &str = "System.LinkTypes.Hierarchy-Forward";
const OFFLINE_WRITE: &str = "offline: writes are disabled until Azure DevOps is reachable again";

/// Tool input name to ADO vote value.
pub const VOTES: &[(&str, i32)] = &[
    ("approve", 10),
    ("approve_with_suggestions", 5),
    ("reset", 0),
    ("wait_for_author", -5),
    ("reject", -10),
];

/// What a tool does to ADO, mapped to MCP annotations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Read,
    /// Overwrites fields, repeating it changes nothing more.
    Update,
    /// Adds a comment or item each time.
    Create,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Live,
    Cache { fetched_at: Option<i64> },
}

pub struct Server {
    client: Client,
    pub org: Option<String>,
    pub project: Option<String>,
    pub tools: Vec<Value>,
}

impl Server {
    pub fn new(client: Client, org: Option<String>, project: Option<String>) -> Self {
        Self {
            client,
            org,
            project,
            tools: definitions(),
        }
    }

    /// `None` for an unknown tool.
    pub fn call(&self, name: &str, arguments: &Value) -> Option<Result<Value>> {
        let tool = self.tools.iter().find(|tool| tool["name"] == name)?;
        Some(check_arguments(tool, arguments).and_then(|arguments| self.dispatch(name, arguments)))
    }

    fn dispatch(&self, name: &str, arguments: Arguments) -> Result<Value> {
        match name {
            "whoami" => self.whoami(arguments),
            "cache_status" => self.cache_status(),
            "search_work_items" => self.search_work_items(arguments),
            "run_wiql" => self.run_wiql(arguments),
            "get_work_item" => self.get_work_item(arguments),
            "sprint_board" => self.sprint_board(arguments),
            "list_pull_requests" => self.list_pull_requests(arguments),
            "get_pull_request" => self.get_pull_request(arguments),
            "set_work_item_state" => self.set_work_item_state(arguments),
            "assign_work_item" => self.assign_work_item(arguments),
            "update_work_item" => self.update_work_item(arguments),
            "comment_work_item" => self.comment_work_item(arguments),
            "create_work_item" => self.create_work_item(arguments),
            "vote_pull_request" => self.vote_pull_request(arguments),
            "comment_pull_request" => self.comment_pull_request(arguments),
            _ => bail!("tool {name} has no handler"),
        }
    }

    fn scope(&self, arguments: Arguments) -> Result<Scope> {
        let org = arguments
            .text("org")?
            .or(self.org.as_deref())
            .context("no organization: pass `org` or set AZURE_DEVOPS_ORGS")?;
        let project = arguments
            .text("project")?
            .or(self.project.as_deref())
            .context("no project: pass `project`, set ADO_PROJECT or pick one in kz")?;
        Ok(Scope {
            org: org.to_string(),
            project: project.to_string(),
        })
    }

    /// Live first. If ADO is unreachable, the same fetch runs against the cache.
    fn read<T>(&self, fetch: impl Fn(&Client) -> Result<T>) -> Result<(T, Source)> {
        let mut live_error = None;
        if self.client.mode() == Mode::Live {
            match fetch(&self.client) {
                Ok(value) => return Ok((value, Source::Live)),
                Err(error) if !is_offline(&error) && self.client.online() => return Err(error),
                Err(error) => live_error = Some(error),
            }
        }
        let probe = self.client.cache_only();
        match fetch(&probe) {
            Ok(value) => Ok((
                value,
                Source::Cache {
                    fetched_at: probe.oldest_hit(),
                },
            )),
            Err(error) => Err(match live_error {
                Some(live) => anyhow!(
                    "offline and not cached, run `kz sync` while online ({live:#}; cache: {error:#})"
                ),
                None => anyhow!("not cached, run `kz sync` while online ({error:#})"),
            }),
        }
    }

    /// Refuses in cache-only mode and turns connection failures into a clear refusal.
    fn write<T>(&self, action: impl FnOnce(&Client) -> Result<T>) -> Result<T> {
        if self.client.mode() == Mode::CacheOnly {
            bail!(OFFLINE_WRITE);
        }
        action(&self.client).map_err(|error| {
            if is_offline(&error) {
                anyhow!("{OFFLINE_WRITE} ({error:#})")
            } else {
                error
            }
        })
    }

    fn whoami(&self, arguments: Arguments) -> Result<Value> {
        let org = arguments.text("org")?.or(self.org.as_deref());
        let project = arguments.text("project")?.or(self.project.as_deref());
        let mut result = json!({
            "org": org,
            "project": project,
            "cache": cache_status(self.client.cache()),
        });
        if let Some(org) = org {
            match self.read(|client| client.me(org)) {
                Ok((me, source)) => {
                    result["user"] = json!({"name": me.name, "id": me.id});
                    result = stamp(result, source);
                }
                Err(error) => result["user_error"] = json!(format!("{error:#}")),
            }
        }
        result["online"] = json!(self.client.mode() == Mode::Live && self.client.online());
        Ok(result)
    }

    fn cache_status(&self) -> Result<Value> {
        let mut result = cache_status(self.client.cache());
        result["online"] = json!(self.client.mode() == Mode::Live && self.client.online());
        Ok(result)
    }

    fn search_work_items(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let filters = Filters {
            text: arguments.text("text")?,
            state: arguments.text("state")?,
            kind: arguments.text("type")?,
            assigned_to_me: arguments.flag("assigned_to_me")?.unwrap_or(false),
        };
        let limit = arguments.limit()?;
        let ((items, oldest), mut source) = self.read(|client| match client.mode() {
            Mode::Live => Ok((
                client.query_work_items(&scope, &search_wiql(&filters))?,
                None,
            )),
            Mode::CacheOnly => search_cache(client, &scope, &filters),
        })?;
        if let (Source::Cache { fetched_at }, Some(oldest)) = (&mut source, oldest) {
            *fetched_at = Some(fetched_at.map_or(oldest, |at| at.min(oldest)));
        }
        Ok(stamp(item_list(&scope, &items, limit), source))
    }

    fn run_wiql(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let query = wiql(arguments.required_text("query")?);
        let limit = arguments.limit()?;
        let (items, source) = self.read(|client| client.query_work_items(&scope, &query))?;
        Ok(stamp(item_list(&scope, &items, limit), source))
    }

    fn get_work_item(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let id = arguments.required_number("id")?;
        let include_comments = arguments.flag("include_comments")?.unwrap_or(true);
        let ((detail, comments), source) = self.read(|client| {
            let detail = client.work_item_detail(&scope, id)?;
            let comments = match include_comments {
                true => client.comments(&scope, id)?,
                false => Vec::new(),
            };
            Ok((detail, comments))
        })?;
        if source == Source::Live {
            // Feeds offline search. Losing it only costs search results.
            let _ = self.client.cache().upsert_work_items(
                &scope.org,
                &scope.project,
                std::slice::from_ref(&detail.item),
            );
        }
        let mut result = work_item_detail(&scope, &detail);
        if include_comments {
            result["comments"] = comments.iter().map(comment).collect();
        }
        Ok(stamp(result, source))
    }

    /// `ADO_TEAM`, else the team the user picked in the TUI board. Never guessed from
    /// membership, which says nothing about the team someone works in.
    fn default_team(&self, scope: &Scope) -> Result<String> {
        if let Some(team) = std::env::var("ADO_TEAM")
            .ok()
            .filter(|team| !team.is_empty())
        {
            return Ok(team);
        }
        if let Some(team) = crate::settings::Teams::load().get(&scope.org, &scope.project) {
            return Ok(team);
        }
        let mine: Vec<String> = self
            .read(|client| client.my_teams(scope))
            .map(|(teams, _)| teams.into_iter().map(|team| team.name).collect())
            .unwrap_or_default();
        bail!(
            "no team chosen for {}: pass `team` (ask the user). Their teams: {}",
            scope.project,
            if mine.is_empty() {
                "unknown".to_string()
            } else {
                mine.join(", ")
            }
        )
    }

    fn sprint_board(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let team = arguments.text("team")?;
        let wanted = arguments.text("iteration")?;
        let team = match team {
            Some(team) => team.to_string(),
            None => self.default_team(&scope)?,
        };
        let ((team, iteration, items), source) = self.read(|client| {
            let iterations = client.iterations(&scope, &team)?;
            let team = team.clone();
            let iteration = pick_iteration(&iterations, wanted)?.clone();
            let planned = client.iteration_items(&scope, &team, &iteration.id)?;
            let items = match planned.ids.is_empty() {
                true => Vec::new(),
                false => client.work_items(&scope, &planned.ids, LIST_FIELDS)?,
            };
            Ok((team, iteration, items))
        })?;
        let result = json!({
            "team": team,
            "iteration": {
                "name": iteration.name,
                "path": iteration.path,
                "start": iteration.attributes.start_date,
                "finish": iteration.attributes.finish_date,
                "time_frame": iteration.attributes.time_frame,
            },
            "count": items.len(),
            "columns": group_by_state(&scope, &items),
        });
        Ok(stamp(result, source))
    }

    fn list_pull_requests(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let section = arguments.required_text("section")?;
        let sections: &[&str] = match section {
            "to_review" => &["to_review"],
            "mine" => &["mine"],
            "all" => &["to_review", "mine"],
            other => bail!("unknown section {other:?}, use to_review, mine or all"),
        };
        let limit = arguments.limit()? as usize;
        let ((me, rows), source) = self.read(|client| {
            let me = client.me(&scope.org)?;
            let mut rows = Vec::new();
            for section in sections {
                let criteria = match *section {
                    "to_review" => format!("reviewerId={}", me.id),
                    _ => format!("creatorId={}", me.id),
                };
                let pull_requests = client.pull_requests(&scope, &criteria)?;
                rows.extend(pull_requests.into_iter().map(|pr| (*section, pr)));
            }
            Ok((me, rows))
        })?;
        let shaped: Vec<Value> = rows
            .iter()
            .take(limit)
            .map(|(section, pr)| pull_request_row(&scope, section, pr, &me.id))
            .collect();
        let result = json!({"total": rows.len(), "pull_requests": shaped});
        Ok(stamp(result, source))
    }

    fn get_pull_request(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let repository = encode(arguments.required_text("repository")?);
        let id = arguments.required_number("id")?;
        let include_threads = arguments.flag("include_threads")?.unwrap_or(true);
        let (detail, source) =
            self.read(|client| client.pull_request_detail(&scope, &repository, id))?;
        let mut result = pull_request_detail(&scope, &detail, include_threads);
        result["version"] = json!(version(
            self.client.cache(),
            &pull_request_url(&scope, &repository, id)
        )?);
        Ok(stamp(result, source))
    }

    fn set_work_item_state(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let id = arguments.required_number("id")?;
        let state = arguments.required_text("state")?;
        let expected_rev = arguments.required_number("expected_rev")?;
        self.write(|client| {
            let detail = client.work_item_detail(&scope, id)?;
            check_rev(id, expected_rev, detail.item.rev)?;
            let kind = detail.item.kind();
            let states: Vec<String> = client
                .work_item_states(&scope, kind)?
                .into_iter()
                .map(|state| state.name)
                .collect();
            let state = valid_state(state, kind, &states)?;
            let patch = field_patch(&[("System.State", json!(state))]);
            let item = client.update_work_item(&scope, id, Some(expected_rev), &patch)?;
            Ok(self.written(&scope, &item))
        })
    }

    fn assign_work_item(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let id = arguments.required_number("id")?;
        let assignee = arguments.text("assignee")?;
        let expected_rev = arguments.required_number("expected_rev")?;
        self.write(|client| {
            let assignee = match assignee {
                Some(assignee) => assignee.to_string(),
                None => client.unique_name(&scope.org)?,
            };
            let patch = field_patch(&[("System.AssignedTo", json!(assignee))]);
            let item = client.update_work_item(&scope, id, Some(expected_rev), &patch)?;
            Ok(self.written(&scope, &item))
        })
    }

    fn update_work_item(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let id = arguments.required_number("id")?;
        let patch = content_patch(
            arguments.text("title")?,
            arguments.text("description_markdown")?,
        )?;
        let expected_rev = arguments.required_number("expected_rev")?;
        self.write(|client| {
            let item = client.update_work_item(&scope, id, Some(expected_rev), &patch)?;
            Ok(self.written(&scope, &item))
        })
    }

    fn comment_work_item(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let id = arguments.required_number("id")?;
        let markdown = arguments.required_text("markdown")?;
        self.write(|client| {
            let comment = client.add_comment(&scope, id, markdown)?;
            Ok(json!({"id": id, "commented_at": comment.created_date}))
        })
    }

    fn create_work_item(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let kind = arguments.required_text("type")?;
        let patch = create_patch(
            &scope,
            arguments.required_text("title")?,
            arguments.text("description_markdown")?,
            arguments.number("parent_id")?,
        );
        self.write(|client| {
            let item = client.create_work_item(&scope, kind, &patch)?;
            Ok(self.written(&scope, &item))
        })
    }

    fn vote_pull_request(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let repository = encode(arguments.required_text("repository")?);
        let id = arguments.required_number("id")?;
        let vote = vote_value(arguments.required_text("vote")?)?;
        let expected_version = arguments.required_text("expected_version")?;
        let url = pull_request_url(&scope, &repository, id);
        self.write(|client| {
            let me = client.me(&scope.org)?;
            let _: PullRequest = client.get(&url)?;
            check_version(id, expected_version, &version(client.cache(), &url)?)?;
            client.vote(&scope, &repository, id, &me.id, vote)?;
            Ok(json!({
                "id": id,
                "vote": vote_label(vote),
                "version": refreshed_version(client, &url),
            }))
        })
    }

    fn comment_pull_request(&self, arguments: Arguments) -> Result<Value> {
        let scope = self.scope(arguments)?;
        let repository = encode(arguments.required_text("repository")?);
        let id = arguments.required_number("id")?;
        let markdown = arguments.required_text("markdown")?;
        let thread_id = arguments.number("thread_id")?;
        let url = pull_request_url(&scope, &repository, id);
        self.write(|client| {
            let (thread_id, comment_id) = match thread_id {
                Some(thread) => {
                    let comment: Value = client.post(
                        &reply_url(&scope, &repository, id, thread),
                        &reply_body(markdown),
                    )?;
                    (json!(thread), comment["id"].clone())
                }
                None => {
                    let thread: Value = client
                        .post(&thread_url(&scope, &repository, id), &thread_body(markdown))?;
                    (thread["id"].clone(), thread["comments"][0]["id"].clone())
                }
            };
            Ok(json!({
                "id": id,
                "thread_id": thread_id,
                "comment_id": comment_id,
                "version": refreshed_version(client, &url),
            }))
        })
    }

    /// Shapes a written item and keeps the offline search table current.
    fn written(&self, scope: &Scope, item: &WorkItem) -> Value {
        let _ = self.client.cache().upsert_work_items(
            &scope.org,
            &scope.project,
            std::slice::from_ref(item),
        );
        item_summary(scope, item)
    }
}

/// Tool arguments, already checked against the tool's schema properties.
#[derive(Clone, Copy)]
struct Arguments<'a>(&'a Map<String, Value>);

impl<'a> Arguments<'a> {
    /// Trimmed, blank counts as absent.
    fn text(self, name: &str) -> Result<Option<&'a str>> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.trim()).filter(|text| !text.is_empty())),
            Some(_) => bail!("`{name}` must be a string"),
        }
    }

    fn required_text(self, name: &str) -> Result<&'a str> {
        self.text(name)?
            .with_context(|| format!("`{name}` is required"))
    }

    fn number(self, name: &str) -> Result<Option<u32>> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .map(Some)
                .with_context(|| format!("`{name}` must be a non-negative integer")),
        }
    }

    fn required_number(self, name: &str) -> Result<u32> {
        self.number(name)?
            .with_context(|| format!("`{name}` is required"))
    }

    fn flag(self, name: &str) -> Result<Option<bool>> {
        match self.0.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(_) => bail!("`{name}` must be true or false"),
        }
    }

    fn limit(self) -> Result<u32> {
        Ok(self
            .number("limit")?
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, MAX_LIMIT))
    }
}

/// Rejects arguments the tool does not declare, which catches misspelled names.
fn check_arguments<'a>(tool: &Value, arguments: &'a Value) -> Result<Arguments<'a>> {
    let arguments = arguments
        .as_object()
        .context("arguments must be an object")?;
    let properties = tool["inputSchema"]["properties"]
        .as_object()
        .context("tool without properties")?;
    if let Some(unknown) = arguments.keys().find(|key| !properties.contains_key(*key)) {
        let known: Vec<&str> = properties.keys().map(String::as_str).collect();
        bail!(
            "unknown argument `{unknown}`, expected one of: {}",
            known.join(", ")
        );
    }
    Ok(Arguments(arguments))
}

fn is_offline(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.to_string().starts_with("offline:"))
}

/// Adds `source` (and `fetched_at`/`age_seconds` for cached data) to a result object.
fn stamp(mut result: Value, source: Source) -> Value {
    match source {
        Source::Live => result["source"] = json!("live"),
        Source::Cache { fetched_at } => {
            result["source"] = json!("cache");
            if let Some(fetched_at) = fetched_at {
                result["fetched_at"] = json!(fetched_at);
                result["age_seconds"] = json!(age(fetched_at));
            }
        }
    }
    result
}

fn cache_status(cache: &Cache) -> Value {
    let path = Cache::default_path().unwrap_or_default();
    match cache.status(path) {
        Ok(status) => json!({
            "path": status.path,
            "responses": status.responses,
            "work_items": status.work_items,
            "oldest_fetched_at": status.oldest,
            "newest_fetched_at": status.newest,
            "newest_age_seconds": status.newest.map(age),
        }),
        Err(error) => json!({"error": format!("{error:#}")}),
    }
}

pub struct Filters<'a> {
    pub text: Option<&'a str>,
    pub state: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub assigned_to_me: bool,
}

/// WIQL string literal.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub fn search_wiql(filters: &Filters) -> String {
    let mut conditions = vec!["[System.TeamProject] = @project".to_string()];
    if let Some(text) = filters.text {
        let title = format!("[System.Title] CONTAINS {}", quote(text));
        conditions.push(match text.trim_start_matches('#').parse::<u32>() {
            Ok(id) => format!("({title} OR [System.Id] = {id})"),
            Err(_) => title,
        });
    }
    if let Some(state) = filters.state {
        conditions.push(format!("[System.State] = {}", quote(state)));
    }
    if let Some(kind) = filters.kind {
        conditions.push(format!("[System.WorkItemType] = {}", quote(kind)));
    }
    if filters.assigned_to_me {
        conditions.push("[System.AssignedTo] = @me".into());
    }
    format!(
        "SELECT [System.Id] FROM WorkItems WHERE {} ORDER BY [System.ChangedDate] DESC",
        conditions.join(" AND ")
    )
}

/// Offline search over the `work_items` table. Also returns the oldest `fetched_at`.
fn search_cache(
    client: &Client,
    scope: &Scope,
    filters: &Filters,
) -> Result<(Vec<WorkItem>, Option<i64>)> {
    let me = match filters.assigned_to_me {
        true => Some(client.me(&scope.org)?.id),
        false => None,
    };
    let text = filters.text.unwrap_or_default().trim_start_matches('#');
    let matches = |expected: Option<&str>, actual: &str| {
        expected.is_none_or(|expected| expected.eq_ignore_ascii_case(actual))
    };
    let cached: Vec<_> = client
        .cache()
        .search_work_items(&scope.org, &scope.project, text, OFFLINE_SEARCH_LIMIT)?
        .into_iter()
        .filter(|cached| {
            let item = &cached.item;
            matches(filters.state, item.state())
                && matches(filters.kind, item.kind())
                && me.as_ref().is_none_or(|me| assignee_id(item) == Some(me))
        })
        .collect();
    let oldest = cached.iter().map(|cached| cached.fetched_at).min();
    Ok((
        cached.into_iter().map(|cached| cached.item).collect(),
        oldest,
    ))
}

/// The identity GUID. Display names differ between `connectionData` and identity fields.
fn assignee_id(item: &WorkItem) -> Option<&str> {
    item.fields.get("System.AssignedTo")?["id"].as_str()
}

/// The named iteration, by default the one the TUI board opens.
fn pick_iteration<'a>(iterations: &'a [Iteration], wanted: Option<&str>) -> Result<&'a Iteration> {
    let picked = match wanted {
        Some(wanted) => iterations.iter().find(|iteration| {
            iteration.name.eq_ignore_ascii_case(wanted)
                || iteration.path.eq_ignore_ascii_case(wanted)
        }),
        None => iterations.get(crate::views::board::pick_iteration(
            iterations,
            &crate::api::board::today(),
        )),
    };
    picked.with_context(|| {
        let names: Vec<&str> = iterations.iter().map(|i| i.name.as_str()).collect();
        format!(
            "no iteration {:?}, available: {}",
            wanted.unwrap_or_default(),
            names.join(", ")
        )
    })
}

fn non_empty(text: &str) -> Value {
    match text {
        "" => Value::Null,
        text => json!(text),
    }
}

pub fn item_summary(scope: &Scope, item: &WorkItem) -> Value {
    json!({
        "id": item.id,
        "rev": item.rev,
        "type": item.kind(),
        "state": item.state(),
        "title": item.title(),
        "assigned_to": non_empty(item.assigned_to()),
        "changed": non_empty(item.text("System.ChangedDate")),
        "iteration": non_empty(item.text("System.IterationPath")),
        "url": scope.web(&format!("_workitems/edit/{}", item.id)),
    })
}

fn item_list(scope: &Scope, items: &[WorkItem], limit: u32) -> Value {
    let shaped: Vec<Value> = items
        .iter()
        .take(limit as usize)
        .map(|item| item_summary(scope, item))
        .collect();
    json!({"total": items.len(), "work_items": shaped})
}

/// Columns in order of first appearance, items keep their board order.
fn group_by_state(scope: &Scope, items: &[WorkItem]) -> Vec<Value> {
    let mut states: Vec<&str> = Vec::new();
    for item in items {
        if !states.contains(&item.state()) {
            states.push(item.state());
        }
    }
    states
        .into_iter()
        .map(|state| {
            let column: Vec<Value> = items
                .iter()
                .filter(|item| item.state() == state)
                .map(|item| item_summary(scope, item))
                .collect();
            json!({"state": state, "count": column.len(), "items": column})
        })
        .collect()
}

/// Markdown stays as written, HTML becomes plain text.
pub fn render(text: &str, markdown: bool) -> String {
    if markdown {
        return text.to_string();
    }
    html2text::from_read(text.as_bytes(), TEXT_WIDTH)
        .map(|text| text.trim_end().to_string())
        .unwrap_or_else(|_| text.to_string())
}

/// ADO stores Markdown comments with HTML entities escaped.
fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

pub fn work_item_detail(scope: &Scope, detail: &WorkItemDetail) -> Value {
    let item = &detail.item;
    let field = |name: &str| non_empty(&render(item.text(name), detail.is_markdown(name)));
    let mut result = item_summary(scope, item);
    result["area"] = non_empty(item.text("System.AreaPath"));
    result["tags"] = non_empty(item.text("System.Tags"));
    result["created_by"] = non_empty(item.person("System.CreatedBy"));
    result["parent"] = json!(detail.linked(PARENT).first());
    result["children"] = json!(detail.linked(CHILD));
    result["description"] = field(DESCRIPTION);
    result["acceptance_criteria"] = field(ACCEPTANCE_CRITERIA);
    result
}

fn comment(comment: &Comment) -> Value {
    let text = match comment.format.eq_ignore_ascii_case("markdown") {
        true => unescape(&comment.text),
        false => render(&comment.text, false),
    };
    json!({
        "author": comment.created_by.display_name,
        "date": comment.created_date,
        "text": text,
    })
}

fn branch(reference: &str) -> &str {
    reference.trim_start_matches("refs/heads/")
}

fn pull_request_web_url(scope: &Scope, pull_request: &PullRequest) -> String {
    scope.web(&format!(
        "_git/{}/pullrequest/{}",
        encode(&pull_request.repository.name),
        pull_request.pull_request_id
    ))
}

pub fn pull_request_row(scope: &Scope, section: &str, pr: &PullRequest, me: &str) -> Value {
    let approvals = pr.reviewers.iter().filter(|reviewer| reviewer.vote > 0);
    json!({
        "id": pr.pull_request_id,
        "section": section,
        "repository": pr.repository.name,
        "repository_id": pr.repository.id,
        "title": pr.title,
        "author": pr.created_by.display_name,
        "created": pr.creation_date,
        "source_branch": branch(&pr.source_ref_name),
        "target_branch": branch(&pr.target_ref_name),
        "draft": pr.is_draft,
        "my_vote": pr.vote_of(me).map(vote_label),
        "approvals": format!("{}/{}", approvals.count(), pr.reviewers.len()),
        "url": pull_request_web_url(scope, pr),
    })
}

pub fn pull_request_detail(scope: &Scope, detail: &Detail, include_threads: bool) -> Value {
    let pr = &detail.pull_request;
    let reviewers: Vec<Value> = pr
        .reviewers
        .iter()
        .map(|reviewer| {
            json!({
                "name": reviewer.display_name,
                "vote": vote_label(reviewer.vote),
                "required": reviewer.is_required,
            })
        })
        .collect();
    let changes: Vec<Value> = detail
        .changes
        .iter()
        .take(MAX_CHANGES)
        .map(|change| json!({"path": change.item.path, "change": change.change_type}))
        .collect();
    let mut result = json!({
        "id": pr.pull_request_id,
        "repository": pr.repository.name,
        "repository_id": pr.repository.id,
        "title": pr.title,
        "description": non_empty(&pr.description),
        "author": pr.created_by.display_name,
        "created": pr.creation_date,
        "source_branch": branch(&pr.source_ref_name),
        "target_branch": branch(&pr.target_ref_name),
        "draft": pr.is_draft,
        "reviewers": reviewers,
        "changes_total": detail.changes.len(),
        "changes": changes,
        "url": pull_request_web_url(scope, pr),
    });
    if include_threads {
        result["threads"] = detail.threads.iter().map(thread).collect();
    }
    result
}

fn thread(thread: &Thread) -> Value {
    let comments: Vec<Value> = thread
        .human_comments()
        .map(|comment| json!({"author": comment.author.display_name, "text": comment.content}))
        .collect();
    json!({
        "id": thread.id,
        "status": thread.status,
        "location": thread.location(),
        "comments": comments,
    })
}

fn pull_request_url(scope: &Scope, repository: &str, id: u32) -> String {
    scope.api(&pull_request_path(repository, id))
}

fn reply_url(scope: &Scope, repository: &str, id: u32, thread: u32) -> String {
    scope.api(&format!(
        "{}/threads/{thread}/comments",
        pull_request_path(repository, id)
    ))
}

/// Replies to the thread's first comment.
fn reply_body(text: &str) -> Value {
    json!({"content": text, "parentCommentId": 1, "commentType": 1})
}

/// FNV-1a of the cached PR body, written by the GET that just ran.
fn version(cache: &Cache, url: &str) -> Result<String> {
    let cached = cache
        .get(&cache_key(&Method::GET, url, None))?
        .context("pull request version unknown: its response is not cached")?;
    Ok(format!("{:016x}", cached.hash))
}

/// After a successful write. A failed refresh must not report the write as failed.
fn refreshed_version(client: &Client, url: &str) -> Option<String> {
    let _: PullRequest = client.get(url).ok()?;
    version(client.cache(), url).ok()
}

pub fn check_version(id: u32, expected: &str, current: &str) -> Result<()> {
    if expected.trim().eq_ignore_ascii_case(current) {
        return Ok(());
    }
    bail!(
        "pull request !{id} changed since it was read (expected_version {expected}, current \
         version {current}). Read it again with get_pull_request and confirm with the user."
    )
}

pub fn check_rev(id: u32, expected: u32, current: u32) -> Result<()> {
    if expected == current {
        return Ok(());
    }
    bail!(
        "work item #{id} changed since it was read (expected_rev {expected}, current rev \
         {current}). Read it again with get_work_item and confirm with the user."
    )
}

pub fn vote_value(name: &str) -> Result<i32> {
    VOTES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, value)| *value)
        .with_context(|| {
            let names: Vec<&str> = VOTES.iter().map(|(name, _)| *name).collect();
            format!("unknown vote {name:?}, use one of: {}", names.join(", "))
        })
}

/// The canonical spelling of `requested` among the type's states.
pub fn valid_state<'a>(requested: &str, kind: &str, states: &'a [String]) -> Result<&'a str> {
    states
        .iter()
        .find(|state| state.eq_ignore_ascii_case(requested))
        .map(String::as_str)
        .with_context(|| {
            format!(
                "{requested:?} is not a state of {kind}, valid states: {}",
                states.join(", ")
            )
        })
}

/// Title and/or Markdown description. Setting the description also switches the
/// field to Markdown, without that ADO stores the text as HTML.
pub fn content_patch(title: Option<&str>, description: Option<&str>) -> Result<Value> {
    let mut operations = Vec::new();
    if let Some(title) = title {
        operations.push(json!({"op": "add", "path": "/fields/System.Title", "value": title}));
    }
    if let Some(description) = description {
        operations.push(
            json!({"op": "add", "path": format!("/fields/{DESCRIPTION}"), "value": description}),
        );
        operations.push(json!({"op": "add", "path": format!("/multilineFieldsFormat/{DESCRIPTION}"), "value": "Markdown"}));
    }
    if operations.is_empty() {
        bail!("nothing to change: pass `title` and/or `description_markdown`");
    }
    Ok(Value::Array(operations))
}

pub fn create_patch(
    scope: &Scope,
    title: &str,
    description: Option<&str>,
    parent_id: Option<u32>,
) -> Value {
    let mut patch = content_patch(Some(title), description).unwrap_or_else(|_| json!([]));
    if let (Some(parent), Value::Array(operations)) = (parent_id, &mut patch) {
        operations.push(json!({
            "op": "add",
            "path": "/relations/-",
            "value": {
                "rel": PARENT,
                "url": format!("{BASE}/{}/_apis/wit/workItems/{parent}", scope.org),
            },
        }));
    }
    patch
}

const READ_FIRST: &str = "Read first: pass the `rev` from get_work_item (or a list) as \
    `expected_rev`. ADO rejects the write if the item changed since. Changes Azure DevOps, \
    so show the user exactly what will be written and get their approval before calling.";
const READ_PR_FIRST: &str = "Read first: pass the `version` from get_pull_request as \
    `expected_version`. The write is refused if the pull request changed since. Changes \
    Azure DevOps, so show the user exactly what will be written and get their approval before \
    calling.";
const APPROVAL: &str = "Changes Azure DevOps, so show the user exactly what will be written \
    and get their approval before calling.";
const READ_NOTE: &str = "Live if Azure DevOps is reachable, else from the local cache \
    (`source` is \"cache\" with `fetched_at`).";

fn tool(
    name: &str,
    effect: Effect,
    description: String,
    properties: Value,
    required: &[&str],
) -> Value {
    let mut properties = properties;
    if name != "cache_status" {
        properties["org"] = json!({"type": "string", "description": "Azure DevOps organization, defaults to the first of AZURE_DEVOPS_ORGS"});
        properties["project"] = json!({"type": "string", "description": "Project name, defaults to ADO_PROJECT or the project chosen last in kz"});
    }
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": {
            "readOnlyHint": effect == Effect::Read,
            "destructiveHint": effect != Effect::Read,
            "idempotentHint": effect != Effect::Create,
            "openWorldHint": true,
        },
    })
}

fn definitions() -> Vec<Value> {
    let id = json!({"type": "integer", "minimum": 1, "description": "Work item id"});
    let pr_id = json!({"type": "integer", "minimum": 1, "description": "Pull request id"});
    let repository = json!({"type": "string", "description": "Repository name or id (`repository_id` from list_pull_requests)"});
    let expected_rev = json!({"type": "integer", "minimum": 1, "description": "`rev` of the work item as last read"});
    let limit = json!({"type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": format!("Most items returned, default {DEFAULT_LIMIT}")});
    let markdown =
        |what: &str| json!({"type": "string", "description": format!("{what}, Markdown")});
    let votes: Vec<&str> = VOTES.iter().map(|(name, _)| *name).collect();
    vec![
        tool("whoami", Effect::Read,
            "The current Azure DevOps user, default org and project, online state and cache status.".into(),
            json!({}), &[]),
        tool("cache_status", Effect::Read,
            "Local cache size and age, and whether Azure DevOps is reachable.".into(),
            json!({}), &[]),
        tool("search_work_items", Effect::Read,
            format!("Find work items by title text or id, state, type and assignee, newest changed first. Each item has its `rev`. {READ_NOTE} Offline only items seen before are searched."),
            json!({
                "text": {"type": "string", "description": "Substring of the title, or an id"},
                "state": {"type": "string", "description": "Exact state, e.g. Active"},
                "type": {"type": "string", "description": "Work item type, e.g. Bug, Task, User Story"},
                "assigned_to_me": {"type": "boolean"},
                "limit": limit,
            }), &[]),
        tool("run_wiql", Effect::Read,
            format!("Run a WIQL query. A bare where clause is scoped to the project and sorted by changed date. {READ_NOTE}"),
            json!({
                "query": {"type": "string", "description": "Full `SELECT [System.Id] FROM WorkItems ...` or a where clause like `[System.State] = 'Active'`"},
                "limit": limit,
            }), &["query"]),
        tool("get_work_item", Effect::Read,
            format!("One work item with description, acceptance criteria, parent/children ids, comments and its `rev` (needed for writes). {READ_NOTE}"),
            json!({"id": id, "include_comments": {"type": "boolean", "description": "Default true"}}), &["id"]),
        tool("sprint_board", Effect::Read,
            format!("Work items of a team's iteration grouped by state. {READ_NOTE}"),
            json!({
                "team": {"type": "string", "description": "Default: ADO_TEAM, else the team chosen in the kz board. Without either, the error lists my teams: ask the user which one"},
                "iteration": {"type": "string", "description": "Iteration name or path, default: current"},
            }), &[]),
        tool("list_pull_requests", Effect::Read,
            format!("Active pull requests: `to_review` (I am a reviewer), `mine` (I created them) or `all` (both). {READ_NOTE}"),
            json!({
                "section": {"type": "string", "enum": ["to_review", "mine", "all"]},
                "limit": limit,
            }), &["section"]),
        tool("get_pull_request", Effect::Read,
            format!("One pull request with reviewers, changed files, comment threads and its `version` (needed for votes). {READ_NOTE}"),
            json!({
                "repository": repository,
                "id": pr_id,
                "include_threads": {"type": "boolean", "description": "Default true"},
            }), &["repository", "id"]),
        tool("set_work_item_state", Effect::Update,
            format!("Move a work item to another state (validated against its type's workflow). {READ_FIRST}"),
            json!({"id": id, "state": {"type": "string"}, "expected_rev": expected_rev}),
            &["id", "state", "expected_rev"]),
        tool("assign_work_item", Effect::Update,
            format!("Assign a work item, to me by default. {READ_FIRST}"),
            json!({
                "id": id,
                "assignee": {"type": "string", "description": "Email or display name, default: me"},
                "expected_rev": expected_rev,
            }), &["id", "expected_rev"]),
        tool("update_work_item", Effect::Update,
            format!("Change the title and/or description of a work item. The description becomes Markdown. {READ_FIRST}"),
            json!({
                "id": id,
                "title": {"type": "string"},
                "description_markdown": markdown("Replaces the whole description"),
                "expected_rev": expected_rev,
            }), &["id", "expected_rev"]),
        tool("comment_work_item", Effect::Create,
            format!("Add a comment to a work item. {APPROVAL}"),
            json!({"id": id, "markdown": markdown("Comment text")}), &["id", "markdown"]),
        tool("create_work_item", Effect::Create,
            format!("Create a work item, optionally as child of `parent_id`. {APPROVAL}"),
            json!({
                "type": {"type": "string", "description": "Work item type, e.g. Task, Bug, User Story"},
                "title": {"type": "string"},
                "description_markdown": markdown("Description"),
                "parent_id": {"type": "integer", "minimum": 1},
            }), &["type", "title"]),
        tool("vote_pull_request", Effect::Update,
            format!("Vote on a pull request as me. {READ_PR_FIRST}"),
            json!({
                "repository": repository,
                "id": pr_id,
                "vote": {"type": "string", "enum": votes},
                "expected_version": {"type": "string", "description": "`version` from get_pull_request"},
            }), &["repository", "id", "vote", "expected_version"]),
        tool("comment_pull_request", Effect::Create,
            format!("Comment on a pull request: a new PR-wide thread, or a reply in `thread_id`. Read it with get_pull_request first. {APPROVAL}"),
            json!({
                "repository": repository,
                "id": pr_id,
                "markdown": markdown("Comment text"),
                "thread_id": {"type": "integer", "minimum": 1, "description": "Reply to this thread instead of opening a new one"},
            }), &["repository", "id", "markdown"]),
    ]
}
