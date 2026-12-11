use anyhow::Result;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Client, ListResponse, Scope, encode};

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
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct State {
    pub name: String,
    /// Proposed, InProgress, Resolved, Completed, Removed.
    pub category: String,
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
            let list: ListResponse<WorkItem> = self.post(
                &scope.api("wit/workitemsbatch"),
                &json!({"ids": chunk, "fields": fields}),
            )?;
            items.extend(list.value);
        }
        Ok(items)
    }

    pub fn update_work_item(&self, scope: &Scope, id: u32, patch: &Value) -> Result<WorkItem> {
        self.patch(&scope.api(&format!("wit/workitems/{id}")), patch)
    }

    pub fn work_item_states(&self, scope: &Scope, kind: &str) -> Result<Vec<State>> {
        let list: ListResponse<State> =
            self.get(&scope.api(&format!("wit/workitemtypes/{}/states", encode(kind))))?;
        Ok(list.value)
    }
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

    #[test]
    fn builds_field_patch() {
        let patch = field_patch(&[("System.State", json!("Active"))]);
        assert_eq!(
            patch,
            json!([{"op": "add", "path": "/fields/System.State", "value": "Active"}])
        );
    }
}
