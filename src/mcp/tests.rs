use reqwest::Method;
use serde_json::{Value, json};

use super::handle_line;
use super::tools::*;
use crate::api::pull_requests::{self, pull_request_path};
use crate::api::work_items::{WorkItem, WorkItemDetail};
use crate::api::{Client, Scope, cache_key};
use crate::cache::{Cache, fnv1a};

fn scope() -> Scope {
    Scope {
        org: "acme".into(),
        project: "My Project".into(),
    }
}

/// Offline server: every read is served from the in-memory cache.
fn server() -> Server {
    let client = Client::new("pat".into(), Cache::in_memory().unwrap()).unwrap();
    Server::new(
        client.cache_only(),
        Some("acme".into()),
        Some("My Project".into()),
    )
}

fn request(server: &Server, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
    handle_line(server, &line.to_string()).expect("a reply")
}

fn call(server: &Server, name: &str, arguments: Value) -> Result<Value, String> {
    server
        .call(name, &arguments)
        .expect("known tool")
        .map_err(|error| format!("{error:#}"))
}

fn cache_get(server_cache: &Cache, url: &str, body: &str) {
    server_cache
        .put(&cache_key(&Method::GET, url, None), body)
        .unwrap();
}

const CONNECTION_DATA: &str = r#"{"authenticatedUser":{"id":"me-1","providerDisplayName":"Jane Doe",
    "properties":{"Account":{"$type":"System.String","$value":"jd@example.com"}}}}"#;

fn item(id: u32, state: &str, kind: &str, title: &str, assignee: &str) -> WorkItem {
    serde_json::from_value(json!({"id": id, "rev": 3, "fields": {
        "System.Title": title, "System.State": state, "System.WorkItemType": kind,
        "System.AssignedTo": {"displayName": "Doe Jane (ACME-XY)", "id": assignee},
        "System.ChangedDate": "2026-12-11T08:35:54.48Z",
        "System.IterationPath": "P\\Sprint 1"}}))
    .unwrap()
}

// JSON-RPC framing

#[test]
fn initialize_echoes_supported_versions_and_falls_back() {
    let server = server();
    for (requested, expected) in [
        ("2025-03-26", "2025-03-26"),
        ("2024-11-05", "2024-11-05"),
        ("1999-01-01", "2025-06-18"),
    ] {
        let reply = request(&server, "initialize", json!({"protocolVersion": requested}));
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["result"]["protocolVersion"], expected);
        assert_eq!(reply["result"]["serverInfo"]["name"], "kanbanzai");
        assert!(reply["result"]["capabilities"]["tools"].is_object());
    }
}

#[test]
fn notifications_and_responses_get_no_reply() {
    let server = server();
    for line in [
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#,
        r#"{"jsonrpc":"2.0","method":"no/such/method"}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
        "   ",
    ] {
        assert_eq!(handle_line(&server, line), None, "{line}");
    }
}

#[test]
fn ping_unknown_method_and_parse_error() {
    let server = server();
    assert_eq!(request(&server, "ping", Value::Null)["result"], json!({}));
    let unknown = request(&server, "resources/list", Value::Null);
    assert_eq!(unknown["error"]["code"], -32601);
    let garbage = handle_line(&server, "{not json").unwrap();
    assert_eq!(garbage["error"]["code"], -32700);
    assert_eq!(garbage["id"], Value::Null);
    let no_method = handle_line(&server, r#"{"jsonrpc":"2.0","id":3}"#).unwrap();
    assert_eq!(no_method["error"]["code"], -32600);
}

#[test]
fn unknown_tool_and_bad_call_params_are_invalid_params() {
    let server = server();
    for params in [
        json!({"name": "drop_database"}),
        json!({}),
        json!({"name": "whoami", "arguments": [1]}),
    ] {
        let reply = request(&server, "tools/call", params);
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
}

#[test]
fn tool_failures_are_error_results_with_text_and_structured_content() {
    let server = server();
    let reply = request(
        &server,
        "tools/call",
        json!({"name": "get_work_item", "arguments": {"id": "seven"}}),
    );
    let result = &reply["result"];
    assert_eq!(result["isError"], true);
    assert!(
        result["structuredContent"]["error"]
            .as_str()
            .unwrap()
            .contains("`id` must be a non-negative integer")
    );
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);
    assert_eq!(result["content"][0]["type"], "text");
}

// tools/list

#[test]
fn every_tool_has_an_object_schema_annotations_and_a_handler() {
    let server = server();
    let reply = request(&server, "tools/list", Value::Null);
    let tools = reply["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 15);
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object", "{name}");
        let properties = schema["properties"].as_object().unwrap();
        for required in schema["required"].as_array().unwrap() {
            assert!(
                properties.contains_key(required.as_str().unwrap()),
                "{name}"
            );
        }
        assert!(!tool["description"].as_str().unwrap().is_empty());
        let annotations = &tool["annotations"];
        assert_eq!(annotations["openWorldHint"], true);
        assert_ne!(annotations["readOnlyHint"], annotations["destructiveHint"]);
        // Must not fall through to the "no handler" arm.
        if let Err(error) = call(&server, name, json!({})) {
            assert!(!error.contains("no handler"), "{name}: {error}");
        }
    }
    let write_tools = [
        "set_work_item_state",
        "assign_work_item",
        "update_work_item",
        "comment_work_item",
        "create_work_item",
        "vote_pull_request",
        "comment_pull_request",
    ];
    for tool in tools {
        let is_write = write_tools.contains(&tool["name"].as_str().unwrap());
        assert_eq!(tool["annotations"]["destructiveHint"], is_write);
        if is_write {
            let description = tool["description"].as_str().unwrap();
            assert!(description.contains("approval"), "{description}");
        }
    }
}

// Argument validation

#[test]
fn rejects_unknown_wrong_typed_and_missing_arguments() {
    let server = server();
    let error = call(&server, "get_work_item", json!({"id": 1, "comments": true})).unwrap_err();
    assert!(error.starts_with("unknown argument `comments`"), "{error}");
    let error = call(&server, "get_work_item", json!({"id": -1})).unwrap_err();
    assert!(error.contains("non-negative integer"), "{error}");
    let error = call(
        &server,
        "get_work_item",
        json!({"id": 1, "include_comments": "yes"}),
    )
    .unwrap_err();
    assert!(error.contains("true or false"), "{error}");
    let error = call(&server, "run_wiql", json!({"query": "  "})).unwrap_err();
    assert_eq!(error, "`query` is required");
    let error = call(&server, "list_pull_requests", json!({"section": "theirs"})).unwrap_err();
    assert!(error.contains("unknown section"), "{error}");
}

#[test]
fn missing_project_gives_a_hint() {
    let client = Client::new("pat".into(), Cache::in_memory().unwrap()).unwrap();
    let server = Server::new(client.cache_only(), Some("acme".into()), None);
    let error = call(&server, "search_work_items", json!({})).unwrap_err();
    assert!(error.contains("ADO_PROJECT"), "{error}");
}

#[test]
fn update_needs_something_to_change() {
    assert!(content_patch(None, None).is_err());
    assert_eq!(
        content_patch(Some("T"), None).unwrap(),
        json!([{"op": "add", "path": "/fields/System.Title", "value": "T"}])
    );
    assert_eq!(
        content_patch(None, Some("**D**")).unwrap(),
        json!([
            {"op": "add", "path": "/fields/System.Description", "value": "**D**"},
            {"op": "add", "path": "/multilineFieldsFormat/System.Description", "value": "Markdown"}
        ])
    );
}

#[test]
fn create_patch_links_the_parent() {
    let patch = create_patch(&scope(), "T", None, Some(42));
    assert_eq!(
        patch,
        json!([
            {"op": "add", "path": "/fields/System.Title", "value": "T"},
            {"op": "add", "path": "/relations/-", "value": {
                "rel": "System.LinkTypes.Hierarchy-Reverse",
                "url": "https://dev.azure.com/acme/_apis/wit/workItems/42"}}
        ])
    );
    assert_eq!(
        create_patch(&scope(), "T", None, None)
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

// WIQL

#[test]
fn search_wiql_combines_filters_and_escapes_quotes() {
    let filters = Filters {
        text: Some("O'Brien's fix"),
        state: Some("Active"),
        kind: Some("User Story"),
        assigned_to_me: true,
    };
    assert_eq!(
        search_wiql(&filters),
        "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = @project \
         AND [System.Title] CONTAINS 'O''Brien''s fix' AND [System.State] = 'Active' \
         AND [System.WorkItemType] = 'User Story' AND [System.AssignedTo] = @me \
         ORDER BY [System.ChangedDate] DESC"
    );
    let by_id = Filters {
        text: Some("#42"),
        state: None,
        kind: None,
        assigned_to_me: false,
    };
    assert!(search_wiql(&by_id).contains("([System.Title] CONTAINS '#42' OR [System.Id] = 42)"));
    assert_eq!(quote("'; DROP"), "'''; DROP'");
}

// Write preconditions

#[test]
fn maps_vote_names() {
    let values: Vec<i32> = [
        "approve",
        "approve_with_suggestions",
        "reset",
        "wait_for_author",
        "reject",
    ]
    .into_iter()
    .map(|name| vote_value(name).unwrap())
    .collect();
    assert_eq!(values, [10, 5, 0, -5, -10]);
    let error = vote_value("lgtm").unwrap_err().to_string();
    assert!(error.contains("approve_with_suggestions"), "{error}");
}

#[test]
fn stale_versions_and_revs_are_rejected_with_current_value() {
    assert!(check_version(1, " A5FC92F55F0D8E35 ", "a5fc92f55f0d8e35").is_ok());
    let error = check_version(1, "0000000000000000", "a5fc92f55f0d8e35")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("current version a5fc92f55f0d8e35"),
        "{error}"
    );
    assert!(check_rev(5, 17, 17).is_ok());
    let error = check_rev(5, 16, 17).unwrap_err().to_string();
    assert!(error.contains("current rev 17"), "{error}");
}

#[test]
fn state_names_are_validated_case_insensitively() {
    let states = ["New".to_string(), "Active".into(), "Closed".into()];
    assert_eq!(valid_state("active", "Task", &states).unwrap(), "Active");
    let error = valid_state("Done", "Task", &states)
        .unwrap_err()
        .to_string();
    assert_eq!(
        error,
        "\"Done\" is not a state of Task, valid states: New, Active, Closed"
    );
}

#[test]
fn writes_are_refused_offline() {
    let server = server();
    let writes = [
        (
            "set_work_item_state",
            json!({"id": 1, "state": "Active", "expected_rev": 3}),
        ),
        ("assign_work_item", json!({"id": 1, "expected_rev": 3})),
        (
            "update_work_item",
            json!({"id": 1, "title": "T", "expected_rev": 3}),
        ),
        ("comment_work_item", json!({"id": 1, "markdown": "hi"})),
        ("create_work_item", json!({"type": "Task", "title": "T"})),
        (
            "vote_pull_request",
            json!({"repository": "r", "id": 1, "vote": "approve", "expected_version": "x"}),
        ),
        (
            "comment_pull_request",
            json!({"repository": "r", "id": 1, "markdown": "hi"}),
        ),
    ];
    for (name, arguments) in writes {
        let error = call(&server, name, arguments).unwrap_err();
        assert!(
            error.starts_with("offline: writes are disabled"),
            "{name}: {error}"
        );
    }
}

// Cache-backed reads

#[test]
fn offline_search_uses_the_work_item_table_and_my_identity() {
    let client = Client::new("pat".into(), Cache::in_memory().unwrap()).unwrap();
    let cache = client.cache();
    cache
        .upsert_work_items(
            "acme",
            "My Project",
            &[
                item(1, "Active", "Bug", "Fix login", "me-1"),
                item(2, "Active", "Bug", "Fix logout", "someone-else"),
                item(3, "Closed", "Task", "Login docs", "me-1"),
            ],
        )
        .unwrap();
    cache_get(
        cache,
        "https://dev.azure.com/acme/_apis/connectionData",
        CONNECTION_DATA,
    );
    let server = Server::new(
        client.cache_only(),
        Some("acme".into()),
        Some("My Project".into()),
    );
    let result = call(
        &server,
        "search_work_items",
        json!({"text": "login", "state": "active", "assigned_to_me": true}),
    )
    .unwrap();
    assert_eq!(result["source"], "cache");
    assert!(result["fetched_at"].is_i64());
    let ids: Vec<&Value> = result["work_items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["id"])
        .collect();
    assert_eq!(ids, [&json!(1)]);

    let all = call(&server, "search_work_items", json!({"limit": 2})).unwrap();
    assert_eq!(all["total"], 3);
    assert_eq!(all["work_items"].as_array().unwrap().len(), 2);
}

#[test]
fn uncached_reads_explain_how_to_fill_the_cache() {
    let error = call(&server(), "get_work_item", json!({"id": 5})).unwrap_err();
    assert!(error.contains("kz sync"), "{error}");
}

#[test]
fn cached_pull_request_has_version_of_its_body() {
    let client = Client::new("pat".into(), Cache::in_memory().unwrap()).unwrap();
    let cache = client.cache();
    let path = pull_request_path("repo-1", 21527);
    let list: Value = serde_json::from_str(pull_requests::tests::LIST).unwrap();
    let body = list["value"][0].to_string();
    cache_get(cache, &scope().api(&path), &body);
    cache_get(
        cache,
        &scope().api(&format!("{path}/iterations")),
        r#"{"value":[{"id":2}]}"#,
    );
    cache_get(
        cache,
        &scope().api(&format!("{path}/iterations/2/changes?$top=2000")),
        r#"{"changeEntries":[{"item":{"path":"/a.md"},"changeType":"edit"}]}"#,
    );
    cache_get(
        cache,
        &scope().api(&format!("{path}/threads")),
        pull_requests::tests::THREADS,
    );
    let server = Server::new(
        client.cache_only(),
        Some("acme".into()),
        Some("My Project".into()),
    );

    let result = call(
        &server,
        "get_pull_request",
        json!({"repository": "repo-1", "id": 21527}),
    )
    .unwrap();
    assert_eq!(
        result["version"],
        format!("{:016x}", fnv1a(body.as_bytes()))
    );
    assert_eq!(result["source"], "cache");
    assert_eq!(
        result["changes"],
        json!([{"path": "/a.md", "change": "edit"}])
    );
    assert_eq!(result["threads"].as_array().unwrap().len(), 2);
    assert_eq!(result["threads"][1]["location"], "/docs/notes.md:79");
    assert_eq!(result["reviewers"][0]["vote"], "approved");

    let without = call(
        &server,
        "get_pull_request",
        json!({"repository": "repo-1", "id": 21527, "include_threads": false}),
    )
    .unwrap();
    assert!(without.get("threads").is_none());
}

// Result shaping

#[test]
fn shapes_work_item_detail_and_renders_html() {
    let detail: WorkItemDetail = serde_json::from_value(json!({
        "id": 11, "rev": 4,
        "fields": {"System.WorkItemType": "User Story", "System.State": "Active",
            "System.Title": "Remove plugin", "System.Description": "Remove the **legacy** plugin.",
            "Microsoft.VSTS.Common.AcceptanceCriteria": "<ul><li>done</li></ul>",
            "System.CreatedBy": {"displayName": "Roe Rick"}},
        "multilineFieldsFormat": {"System.Description": "markdown"},
        "relations": [
            {"rel": "System.LinkTypes.Hierarchy-Reverse", "url": "https://dev.azure.com/o/_apis/wit/workItems/20"},
            {"rel": "System.LinkTypes.Hierarchy-Forward", "url": "https://dev.azure.com/o/_apis/wit/workItems/30"}]
    }))
    .unwrap();
    let result = work_item_detail(&scope(), &detail);
    assert_eq!(result["rev"], 4);
    assert_eq!(result["description"], "Remove the **legacy** plugin.");
    assert_eq!(result["acceptance_criteria"], "* done");
    assert_eq!(result["parent"], 20);
    assert_eq!(result["children"], json!([30]));
    assert_eq!(result["created_by"], "Roe Rick");
    assert_eq!(result["assigned_to"], Value::Null);
    assert_eq!(
        result["url"],
        "https://dev.azure.com/acme/My%20Project/_workitems/edit/11"
    );
}

#[test]
fn shapes_list_items_and_pull_request_rows() {
    let summary = item_summary(&scope(), &item(1, "New", "Bug", "Crash", "me-1"));
    assert_eq!(
        summary,
        json!({"id": 1, "rev": 3, "type": "Bug", "state": "New", "title": "Crash",
            "assigned_to": "Doe Jane (ACME-XY)", "changed": "2026-12-11T08:35:54.48Z",
            "iteration": "P\\Sprint 1",
            "url": "https://dev.azure.com/acme/My%20Project/_workitems/edit/1"})
    );
    let list: crate::api::ListResponse<crate::api::pull_requests::PullRequest> =
        serde_json::from_str(pull_requests::tests::LIST).unwrap();
    let row = pull_request_row(&scope(), "to_review", &list.value[0], "me-1");
    assert_eq!(row["my_vote"], "approved");
    assert_eq!(row["approvals"], "1/2");
    assert_eq!(row["source_branch"], "feature/check");
    assert_eq!(
        row["url"],
        "https://dev.azure.com/acme/My%20Project/_git/release%20docs/pullrequest/21527"
    );
}
