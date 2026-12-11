use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{BASE, Client, ListResponse, Mode, Scope, encode};

/// Fields shown in lists and on the board.
pub const LIST_FIELDS: &[&str] = &[
    "System.Id",
    "System.WorkItemType",
    "System.State",
    "System.Title",
    "System.AssignedTo",
    "System.ChangedDate",
    "System.IterationPath",
];

/// ADO rejects batch requests above 200 ids.
const BATCH_LIMIT: usize = 200;

/// Most rows a WIQL query returns.
pub const QUERY_LIMIT: usize = 200;

const COMMENTS_VERSION: &str = "api-version=7.1-preview.4";
const DESCRIPTION: &str = "System.Description";
pub const ACCEPTANCE_CRITERIA: &str = "Microsoft.VSTS.Common.AcceptanceCriteria";

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WorkItem {
    pub id: u32,
    #[serde(default)]
    pub rev: u32,
    /// Raw field map keyed by reference name (`System.Title`, ...).
    pub fields: Map<String, Value>,
}

impl WorkItem {
    pub fn text(&self, field: &str) -> &str {
        self.fields.get(field).and_then(Value::as_str).unwrap_or("")
    }

    pub fn title(&self) -> &str {
        self.text("System.Title")
    }

    pub fn state(&self) -> &str {
        self.text("System.State")
    }

    pub fn kind(&self) -> &str {
        self.text("System.WorkItemType")
    }

    /// Identity fields are objects; return the display name.
    pub fn person(&self, field: &str) -> &str {
        self.fields
            .get(field)
            .and_then(|value| value["displayName"].as_str())
            .unwrap_or("")
    }

    pub fn assigned_to(&self) -> &str {
        self.person("System.AssignedTo")
    }

    /// Identity id of the assignee. Compare people by id: ADO spells the same person
    /// differently in identities ("Jane Doe") and work items ("Doe Jane (ACME-XY)").
    pub fn assigned_to_id(&self) -> &str {
        self.fields
            .get("System.AssignedTo")
            .and_then(|value| value["id"].as_str())
            .unwrap_or("")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct State {
    pub name: String,
    /// Proposed, InProgress, Resolved, Completed, Removed.
    pub category: String,
}

/// A work item fetched with `$expand=all`: relations and the multiline field formats.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemDetail {
    #[serde(flatten)]
    pub item: WorkItem,
    #[serde(default)]
    pub relations: Vec<Relation>,
    /// Field reference name to `"markdown"` or `"html"`. Missing means HTML.
    #[serde(default)]
    pub multiline_fields_format: Map<String, Value>,
}

impl WorkItemDetail {
    pub fn is_markdown(&self, field: &str) -> bool {
        self.multiline_fields_format
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|format| format.eq_ignore_ascii_case("markdown"))
    }

    /// Ids of linked items with relation type `rel`, e.g. `System.LinkTypes.Hierarchy-Forward`.
    pub fn linked(&self, rel: &str) -> Vec<u32> {
        self.relations
            .iter()
            .filter(|relation| relation.rel == rel)
            .filter_map(|relation| relation.url.rsplit('/').next()?.parse().ok())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Relation {
    pub rel: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub text: String,
    /// `"markdown"` or `"html"`.
    #[serde(default)]
    pub format: String,
    pub created_by: Identity,
    pub created_date: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub display_name: String,
    #[serde(default)]
    pub id: String,
}

#[derive(Deserialize)]
struct Comments {
    comments: Vec<Comment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WiqlResult {
    /// Absent for link queries, which this view does not support.
    #[serde(default)]
    work_items: Vec<WiqlReference>,
}

#[derive(Deserialize)]
struct WiqlReference {
    id: u32,
}

/// Turns a `:wiql` argument into a full query. A bare where clause is scoped to the
/// current project and sorted newest changed first.
pub fn wiql(input: &str) -> String {
    let input = input.trim();
    if input.to_lowercase().starts_with("select") {
        return input.to_string();
    }
    format!(
        "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
         AND ({input}) ORDER BY [System.ChangedDate] DESC"
    )
}

pub fn wiql_url(scope: &Scope) -> String {
    scope.api(&format!("wit/wiql?$top={QUERY_LIMIT}"))
}

pub fn detail_url(scope: &Scope, id: u32) -> String {
    scope.api(&format!("wit/workitems/{id}?$expand=all"))
}

pub fn comments_url(scope: &Scope, id: u32) -> String {
    scope.api(&format!("wit/workItems/{id}/comments?{COMMENTS_VERSION}"))
}

/// Comments are always posted as Markdown, the editor buffer is plain text.
pub fn add_comment_url(scope: &Scope, id: u32) -> String {
    scope.api(&format!(
        "wit/workItems/{id}/comments?format=markdown&{COMMENTS_VERSION}"
    ))
}

/// The docs spell the type segment as a literal `$` followed by the type name.
pub fn create_url(scope: &Scope, kind: &str) -> String {
    scope.api(&format!("wit/workitems/${}", encode(kind)))
}

/// Title plus description. `markdown` also sets the field format, without it ADO
/// stores the text as HTML.
pub fn content_patch(title: &str, description: &str, markdown: bool) -> Value {
    let mut patch = field_patch(&[
        ("System.Title", json!(title)),
        (DESCRIPTION, json!(description)),
    ]);
    if markdown && let Value::Array(operations) = &mut patch {
        operations.push(json!({
            "op": "add",
            "path": format!("/multilineFieldsFormat/{DESCRIPTION}"),
            "value": "Markdown",
        }));
    }
    patch
}

/// Prepends `{"op": "test", "path": "/rev", "value": rev}` to a JSON Patch array.
pub fn with_rev_check(expected_rev: Option<u32>, patch: &Value) -> Value {
    let Some(rev) = expected_rev else {
        return patch.clone();
    };
    let mut operations = vec![json!({"op": "test", "path": "/rev", "value": rev})];
    operations.extend(patch.as_array().into_iter().flatten().cloned());
    Value::Array(operations)
}

/// ADO answers a failed `test /rev` with 412 or a "TF401319"/"test operation" message.
fn stale_rev_error(error: anyhow::Error, id: u32) -> anyhow::Error {
    let message = format!("{error:#}");
    let stale = message.contains("412")
        || message.contains("TF401319")
        || message.to_lowercase().contains("test operation");
    if stale {
        anyhow::anyhow!("#{id} changed since it was loaded, refresh and retry ({message})")
    } else {
        error
    }
}

/// One JSON Patch `add` operation per field (add also replaces).
pub fn field_patch(changes: &[(&str, Value)]) -> Value {
    Value::Array(
        changes
            .iter()
            .map(|(field, value)| json!({"op": "add", "path": format!("/fields/{field}"), "value": value}))
            .collect(),
    )
}

impl Client {
    /// Fetches items in chunks of 200, keeping the order of `ids`.
    pub fn work_items(&self, scope: &Scope, ids: &[u32], fields: &[&str]) -> Result<Vec<WorkItem>> {
        let mut items = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(BATCH_LIMIT) {
            let list: ListResponse<WorkItem> = self.query(
                &scope.api("wit/workitemsbatch"),
                &json!({"ids": chunk, "fields": fields}),
            )?;
            items.extend(list.value);
        }
        sort_like(&mut items, ids);
        if self.mode() == Mode::Live {
            // Feeds offline search (`kz mcp`). Losing it only costs search results.
            let _ = self
                .cache()
                .upsert_work_items(&scope.org, &scope.project, &items);
        }
        Ok(items)
    }

    /// With `expected_rev`, ADO rejects the update if the item changed since that
    /// revision (JSON Patch `test` op), so writes based on stale data fail.
    pub fn update_work_item(
        &self,
        scope: &Scope,
        id: u32,
        expected_rev: Option<u32>,
        patch: &Value,
    ) -> Result<WorkItem> {
        let patch = with_rev_check(expected_rev, patch);
        self.patch(&scope.api(&format!("wit/workitems/{id}")), &patch)
            .map_err(|error| stale_rev_error(error, id))
    }

    pub fn work_item_states(&self, scope: &Scope, kind: &str) -> Result<Vec<State>> {
        let list: ListResponse<State> =
            self.get(&scope.api(&format!("wit/workitemtypes/{}/states", encode(kind))))?;
        Ok(list.value)
    }

    /// Runs a flat WIQL query and fetches the list fields of the result, in query order.
    pub fn query_work_items(&self, scope: &Scope, query: &str) -> Result<Vec<WorkItem>> {
        let result: WiqlResult = self.query(&wiql_url(scope), &json!({"query": query}))?;
        let ids: Vec<u32> = result.work_items.iter().map(|item| item.id).collect();
        self.work_items(scope, &ids, LIST_FIELDS)
    }

    pub fn work_item_detail(&self, scope: &Scope, id: u32) -> Result<WorkItemDetail> {
        self.get(&detail_url(scope, id))
    }

    /// Newest first, as ADO returns them.
    pub fn comments(&self, scope: &Scope, id: u32) -> Result<Vec<Comment>> {
        let comments: Comments = self.get(&comments_url(scope, id))?;
        Ok(comments.comments)
    }

    pub fn add_comment(&self, scope: &Scope, id: u32, text: &str) -> Result<Comment> {
        self.post(&add_comment_url(scope, id), &json!({"text": text}))
    }

    pub fn create_work_item(&self, scope: &Scope, kind: &str, patch: &Value) -> Result<WorkItem> {
        self.post_patch(&create_url(scope, kind), patch)
    }

    /// The sign-in name (email) of the PAT owner. `System.AssignedTo` resolves it
    /// unambiguously, unlike the display name.
    pub fn unique_name(&self, org: &str) -> Result<String> {
        let data: Value = self.get(&format!("{BASE}/{org}/_apis/connectionData"))?;
        account(&data)
    }
}

/// The batch endpoint returns items sorted by id, not in request order.
fn sort_like(items: &mut [WorkItem], ids: &[u32]) {
    items.sort_by_key(|item| ids.iter().position(|id| *id == item.id));
}

fn account(connection_data: &Value) -> Result<String> {
    connection_data["authenticatedUser"]["properties"]["Account"]["$value"]
        .as_str()
        .map(String::from)
        .context("connectionData has no account name")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = r#"{"id":105149,"rev":17,"fields":{
        "System.Id":105149,"System.WorkItemType":"Feature","System.State":"Approved",
        "System.Title":"Do the thing",
        "System.AssignedTo":{"displayName":"Doe Jane","id":"742","uniqueName":"jd@example.com"},
        "System.ChangedDate":"2026-12-11T08:35:54.48Z"},"url":"u"}"#;

    #[test]
    fn reads_fields_from_batch_item() {
        let item: WorkItem = serde_json::from_str(ITEM).unwrap();
        assert_eq!(item.id, 105149);
        assert_eq!(item.title(), "Do the thing");
        assert_eq!(item.state(), "Approved");
        assert_eq!(item.kind(), "Feature");
        assert_eq!(item.assigned_to(), "Doe Jane");
        assert_eq!(item.text("Missing.Field"), "");
    }

    #[test]
    fn parses_states() {
        let json = r#"{"count":2,"value":[{"name":"New","color":"b2b2b2","category":"Proposed"},
            {"name":"Closed","color":"339933","category":"Completed"}]}"#;
        let list: ListResponse<State> = serde_json::from_str(json).unwrap();
        assert_eq!(list.value[1].category, "Completed");
    }

    /// Shapes captured from the live API, names, ids and GUIDs replaced.
    const WIQL: &str = r#"{"queryType":"flat","queryResultType":"workItem","asOf":"2026-12-11T10:02:45.343Z",
        "columns":[{"referenceName":"System.Id","name":"ID","url":"u"}],
        "sortColumns":[{"field":{"referenceName":"System.ChangedDate","name":"Changed Date","url":"u"},"descending":true}],
        "workItems":[{"id":11,"url":"u/11"},{"id":7,"url":"u/7"}]}"#;

    const DETAIL: &str = r#"{"id":11,"rev":3,"fields":{"System.Id":11,"System.WorkItemType":"User Story",
        "System.State":"Active","System.Title":"Remove plugin","System.Description":"Remove the **legacy** plugin.",
        "Microsoft.VSTS.Common.AcceptanceCriteria":"<div>done</div>","System.Parent":20},
        "multilineFieldsFormat":{"System.Description":"markdown","Microsoft.VSTS.Common.AcceptanceCriteria":"html"},
        "relations":[
          {"rel":"System.LinkTypes.Dependency-Reverse","url":"https://dev.azure.com/o/g/_apis/wit/workItems/10","attributes":{"isLocked":false,"name":"Predecessor"}},
          {"rel":"System.LinkTypes.Hierarchy-Reverse","url":"https://dev.azure.com/o/g/_apis/wit/workItems/20","attributes":{"isLocked":false,"name":"Parent"}},
          {"rel":"System.LinkTypes.Hierarchy-Forward","url":"https://dev.azure.com/o/g/_apis/wit/workItems/30","attributes":{"name":"Child"}},
          {"rel":"ArtifactLink","url":"vstfs:///Git/PullRequestId/abc%2F1","attributes":{"name":"Pull Request"}}],
        "_links":{},"url":"u"}"#;

    const COMMENTS: &str = r#"{"totalCount":2,"count":2,"comments":[
        {"mentions":[{"artifactId":"G1","artifactType":"Person","commentId":2,"targetId":"G1"}],
         "workItemId":11,"id":2,"version":1,"text":"@<G1> agreed","renderedText":"",
         "createdBy":{"displayName":"Doe Jane","url":"u","id":"g2","uniqueName":"jd@example.com","imageUrl":"i","descriptor":"d"},
         "createdDate":"2026-07-14T08:24:27.057Z","modifiedBy":{"displayName":"Doe Jane"},"modifiedDate":"2026-07-14T08:24:27.057Z",
         "format":"markdown","url":"u"},
        {"workItemId":11,"id":1,"version":1,"text":"<div>first</div>","renderedText":"",
         "createdBy":{"displayName":"Roe Rick"},"createdDate":"2026-05-21T19:14:28.797Z","format":"html","url":"u"}]}"#;

    fn scope() -> Scope {
        Scope {
            org: "acme".into(),
            project: "My Project".into(),
        }
    }

    #[test]
    fn parses_wiql_ids_and_link_queries() {
        let result: WiqlResult = serde_json::from_str(WIQL).unwrap();
        let ids: Vec<u32> = result.work_items.iter().map(|item| item.id).collect();
        assert_eq!(ids, vec![11, 7]);
        let links: WiqlResult =
            serde_json::from_str(r#"{"queryType":"oneHop","workItemRelations":[]}"#).unwrap();
        assert!(links.work_items.is_empty());
    }

    #[test]
    fn parses_detail_with_formats_and_relations() {
        let detail: WorkItemDetail = serde_json::from_str(DETAIL).unwrap();
        assert_eq!(detail.item.id, 11);
        assert_eq!(detail.item.title(), "Remove plugin");
        assert!(detail.is_markdown(DESCRIPTION));
        assert!(!detail.is_markdown(ACCEPTANCE_CRITERIA));
        assert_eq!(
            detail.linked("System.LinkTypes.Hierarchy-Reverse"),
            vec![20]
        );
        assert_eq!(
            detail.linked("System.LinkTypes.Hierarchy-Forward"),
            vec![30]
        );
        let plain: WorkItemDetail = serde_json::from_str(ITEM).unwrap();
        assert!(!plain.is_markdown(DESCRIPTION));
        assert!(plain.relations.is_empty());
    }

    #[test]
    fn parses_comments() {
        let comments: Comments = serde_json::from_str(COMMENTS).unwrap();
        let [newest, oldest] = comments.comments.as_slice() else {
            panic!("expected two comments")
        };
        assert_eq!(newest.created_by.display_name, "Doe Jane");
        assert_eq!(newest.format, "markdown");
        assert_eq!(oldest.text, "<div>first</div>");
        assert_eq!(oldest.format, "html");
    }

    #[test]
    fn reads_account_from_connection_data() {
        let data = json!({"authenticatedUser": {"id": "g", "providerDisplayName": "Doe Jane",
            "properties": {"Account": {"$type": "System.String", "$value": "jd@example.com"}}}});
        assert_eq!(account(&data).unwrap(), "jd@example.com");
        assert!(account(&json!({})).is_err());
    }

    #[test]
    fn wraps_where_clause_and_keeps_full_query() {
        assert_eq!(
            wiql("[System.State] = 'Active'"),
            "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
             AND ([System.State] = 'Active') ORDER BY [System.ChangedDate] DESC"
        );
        let full = "select [System.Id] from WorkItems";
        assert_eq!(wiql(&format!("  {full} ")), full);
    }

    #[test]
    fn builds_urls() {
        let base = "https://dev.azure.com/acme/My%20Project/_apis/wit";
        assert_eq!(
            wiql_url(&scope()),
            format!("{base}/wiql?$top=200&api-version=7.1")
        );
        assert_eq!(
            detail_url(&scope(), 5),
            format!("{base}/workitems/5?$expand=all&api-version=7.1")
        );
        assert_eq!(
            comments_url(&scope(), 5),
            format!("{base}/workItems/5/comments?api-version=7.1-preview.4")
        );
        assert_eq!(
            add_comment_url(&scope(), 5),
            format!("{base}/workItems/5/comments?format=markdown&api-version=7.1-preview.4")
        );
        assert_eq!(
            create_url(&scope(), "User Story"),
            format!("{base}/workitems/$User%20Story?api-version=7.1")
        );
    }

    #[test]
    fn content_patch_sets_markdown_format_only_when_asked() {
        let title = json!({"op": "add", "path": "/fields/System.Title", "value": "T"});
        let description = json!({"op": "add", "path": "/fields/System.Description", "value": "D"});
        assert_eq!(
            content_patch("T", "D", true),
            json!([title, description, {"op": "add",
                "path": "/multilineFieldsFormat/System.Description", "value": "Markdown"}])
        );
        assert_eq!(content_patch("T", "D", false), json!([title, description]));
    }

    #[test]
    fn restores_request_order() {
        let mut items: Vec<WorkItem> = [1, 2, 3]
            .into_iter()
            .map(|id| serde_json::from_value(json!({"id": id, "fields": {}})).unwrap())
            .collect();
        sort_like(&mut items, &[3, 1, 2]);
        let ids: Vec<u32> = items.iter().map(|item| item.id).collect();
        assert_eq!(ids, vec![3, 1, 2]);
    }

    #[test]
    fn builds_field_patch() {
        let patch = field_patch(&[("System.State", json!("Active"))]);
        assert_eq!(
            patch,
            json!([{"op": "add", "path": "/fields/System.State", "value": "Active"}])
        );
    }

    #[test]
    fn rev_check_is_prepended_to_patch() {
        let patch = field_patch(&[("System.State", json!("Active"))]);
        assert_eq!(with_rev_check(None, &patch), patch);
        assert_eq!(
            with_rev_check(Some(7), &patch),
            json!([
                {"op": "test", "path": "/rev", "value": 7},
                {"op": "add", "path": "/fields/System.State", "value": "Active"}
            ])
        );
    }

    #[test]
    fn stale_rev_errors_get_a_clear_message() {
        let error = stale_rev_error(anyhow::anyhow!("412 Precondition Failed: TF401319"), 5);
        assert!(
            error
                .to_string()
                .starts_with("#5 changed since it was loaded")
        );
        let other = stale_rev_error(anyhow::anyhow!("500: boom"), 5);
        assert_eq!(other.to_string(), "500: boom");
    }
}
