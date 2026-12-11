//! Git pull request endpoints. Owned by the pull requests view.
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Client, ListResponse, Scope};

/// ADO's default page is 100 PRs, plenty for one person's active reviews.
const LIST_LIMIT: u32 = 200;
const CHANGES_LIMIT: u32 = 2000;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub pull_request_id: u32,
    pub title: String,
    /// The list endpoint truncates this to 400 characters, the single PR GET does not.
    #[serde(default)]
    pub description: String,
    pub repository: Repository,
    pub created_by: Identity,
    pub creation_date: String,
    pub source_ref_name: String,
    pub target_ref_name: String,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub reviewers: Vec<Reviewer>,
}

impl PullRequest {
    pub fn vote_of(&self, reviewer: &str) -> Option<i32> {
        self.reviewers
            .iter()
            .find(|candidate| candidate.id == reviewer)
            .map(|candidate| candidate.vote)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Repository {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reviewer {
    pub id: String,
    pub display_name: String,
    pub vote: i32,
    #[serde(default)]
    pub is_required: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    #[serde(default)]
    pub item: ChangeItem,
    pub change_type: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ChangeItem {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: u32,
    /// `None` on system threads.
    pub status: Option<String>,
    /// Set on threads anchored to a file, `None` on PR-wide threads.
    pub thread_context: Option<ThreadContext>,
    pub comments: Vec<Comment>,
    pub is_deleted: Option<bool>,
}

impl Thread {
    /// Human-written, not deleted comments. System threads (votes, pushes, policy
    /// updates) only contain `commentType: "system"` and yield nothing.
    pub fn human_comments(&self) -> impl Iterator<Item = &Comment> {
        let deleted = self.is_deleted == Some(true);
        self.comments.iter().filter(move |comment| {
            !deleted && comment.comment_type == "text" && comment.is_deleted != Some(true)
        })
    }

    pub fn is_human(&self) -> bool {
        self.human_comments().next().is_some()
    }

    /// `path:line` for file threads.
    pub fn location(&self) -> Option<String> {
        let context = self.thread_context.as_ref()?;
        let line = context
            .right_file_start
            .as_ref()
            .or(context.left_file_start.as_ref())
            .map(|position| format!(":{}", position.line))
            .unwrap_or_default();
        Some(format!("{}{line}", context.file_path))
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadContext {
    pub file_path: String,
    pub right_file_start: Option<Position>,
    pub left_file_start: Option<Position>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Position {
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub author: Identity,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub comment_type: String,
    pub is_deleted: Option<bool>,
}

#[derive(Deserialize)]
struct Iteration {
    id: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Changes {
    change_entries: Vec<Change>,
}

/// Everything the detail pane shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    pub pull_request: PullRequest,
    pub changes: Vec<Change>,
    /// Human threads only.
    pub threads: Vec<Thread>,
}

pub fn pull_request_path(repository: &str, id: u32) -> String {
    format!("git/repositories/{repository}/pullRequests/{id}")
}

/// `criteria` is e.g. `reviewerId=<guid>` or `creatorId=<guid>`.
pub fn list_url(scope: &Scope, criteria: &str) -> String {
    scope.api(&format!(
        "git/pullrequests?searchCriteria.status=active&searchCriteria.{criteria}&$top={LIST_LIMIT}"
    ))
}

pub fn vote_url(scope: &Scope, repository: &str, id: u32, reviewer: &str) -> String {
    scope.api(&format!(
        "{}/reviewers/{reviewer}",
        pull_request_path(repository, id)
    ))
}

pub fn vote_body(vote: i32) -> Value {
    json!({ "vote": vote })
}

pub fn thread_url(scope: &Scope, repository: &str, id: u32) -> String {
    scope.api(&format!("{}/threads", pull_request_path(repository, id)))
}

/// A new PR-wide thread with one text comment, status active.
pub fn thread_body(text: &str) -> Value {
    json!({
        "comments": [{"parentCommentId": 0, "content": text, "commentType": 1}],
        "status": 1,
    })
}

impl Client {
    pub fn pull_requests(&self, scope: &Scope, criteria: &str) -> Result<Vec<PullRequest>> {
        let list: ListResponse<PullRequest> = self.get(&list_url(scope, criteria))?;
        Ok(list.value)
    }

    pub fn pull_request_detail(&self, scope: &Scope, repository: &str, id: u32) -> Result<Detail> {
        let path = pull_request_path(repository, id);
        let pull_request = self.get(&scope.api(&path))?;
        let iterations: ListResponse<Iteration> =
            self.get(&scope.api(&format!("{path}/iterations")))?;
        let changes = match iterations.value.iter().map(|iteration| iteration.id).max() {
            Some(latest) => {
                let changes: Changes = self.get(&scope.api(&format!(
                    "{path}/iterations/{latest}/changes?$top={CHANGES_LIMIT}"
                )))?;
                changes.change_entries
            }
            None => Vec::new(),
        };
        let threads: ListResponse<Thread> = self.get(&scope.api(&format!("{path}/threads")))?;
        Ok(Detail {
            pull_request,
            changes,
            threads: threads.value.into_iter().filter(Thread::is_human).collect(),
        })
    }

    pub fn vote(
        &self,
        scope: &Scope,
        repository: &str,
        id: u32,
        reviewer: &str,
        vote: i32,
    ) -> Result<()> {
        let _: Value = self.put(&vote_url(scope, repository, id, reviewer), &vote_body(vote))?;
        Ok(())
    }

    pub fn create_thread(
        &self,
        scope: &Scope,
        repository: &str,
        id: u32,
        text: &str,
    ) -> Result<()> {
        let _: Value = self.post(&thread_url(scope, repository, id), &thread_body(text))?;
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Shape of `GET git/pullrequests`, names and ids faked.
    pub const LIST: &str = r#"{"value":[{
        "repository":{"id":"repo-1","name":"release docs","url":"u","project":{"id":"p","name":"P"}},
        "pullRequestId":21527,"codeReviewId":21527,"status":"active",
        "createdBy":{"displayName":"Doe Jane","id":"author-1","uniqueName":"jd@example.com"},
        "creationDate":"2026-12-08T14:42:52.0398148Z","title":"Add check script",
        "description":"Template\n## Scope","sourceRefName":"refs/heads/feature/check",
        "targetRefName":"refs/heads/develop","mergeStatus":"succeeded","isDraft":true,
        "reviewers":[
            {"reviewerUrl":"u","vote":10,"hasDeclined":false,"isFlagged":false,
             "displayName":"Roe Rick","id":"me-1","uniqueName":"rr@example.com"},
            {"vote":-5,"isRequired":true,"isContainer":true,"displayName":"[P]\\Leads","id":"group-1"}],
        "supportsIterations":true}],"count":1}"#;

    /// Shape of `GET .../threads`: a vote thread, a PR-wide thread and a file thread.
    pub const THREADS: &str = r#"{"value":[
        {"pullRequestThreadContext":null,"id":1,"publishedDate":"d","status":null,"threadContext":null,
         "properties":{"CodeReviewThreadType":{"$type":"System.String","$value":"VoteUpdate"}},
         "comments":[{"id":1,"parentCommentId":0,"author":{"displayName":"Roe Rick","id":"me-1"},
           "content":"Roe Rick voted 10","commentType":"system"}],"isDeleted":false},
        {"id":2,"status":"fixed","threadContext":null,"properties":{},
         "comments":[
           {"id":1,"parentCommentId":0,"author":{"displayName":"Doe Jane","id":"author-1"},
            "content":"Please add a README.","commentType":"text"},
           {"id":2,"parentCommentId":1,"author":{"displayName":"Roe Rick","id":"me-1"},
            "content":"done","commentType":"text"},
           {"id":3,"parentCommentId":1,"author":{"displayName":"Roe Rick","id":"me-1"},
            "commentType":"text","isDeleted":true}],"isDeleted":false},
        {"id":3,"status":"active",
         "threadContext":{"filePath":"/docs/notes.md","rightFileStart":{"line":79,"offset":14},
           "rightFileEnd":{"line":79,"offset":28}},
         "pullRequestThreadContext":{"iterationContext":{"firstComparingIteration":5,
           "secondComparingIteration":5},"changeTrackingId":3},
         "comments":[{"id":1,"parentCommentId":0,"author":{"displayName":"Doe Jane","id":"author-1"},
           "content":"typo","commentType":"text"}],"isDeleted":false}]}"#;

    fn scope() -> Scope {
        Scope {
            org: "acme".into(),
            project: "My Project".into(),
        }
    }

    #[test]
    fn parses_pull_request_list() {
        let list: ListResponse<PullRequest> = serde_json::from_str(LIST).unwrap();
        let pull_request = &list.value[0];
        assert_eq!(pull_request.pull_request_id, 21527);
        assert_eq!(pull_request.repository.name, "release docs");
        assert_eq!(pull_request.created_by.display_name, "Doe Jane");
        assert!(pull_request.is_draft);
        assert_eq!(pull_request.reviewers.len(), 2);
        assert!(!pull_request.reviewers[0].is_required);
        assert!(pull_request.reviewers[1].is_required);
        assert_eq!(pull_request.vote_of("me-1"), Some(10));
        assert_eq!(pull_request.vote_of("nobody"), None);
    }

    #[test]
    fn parses_iterations_and_changes() {
        let iterations: ListResponse<Iteration> = serde_json::from_str(
            r#"{"value":[{"id":1,"description":"x","createdDate":"d"},{"id":3}],"count":2}"#,
        )
        .unwrap();
        assert_eq!(iterations.value.iter().map(|i| i.id).max(), Some(3));

        let changes: Changes = serde_json::from_str(
            r#"{"changeEntries":[
                {"changeTrackingId":1,"changeId":1,"item":{"objectId":"A","originalObjectId":"B",
                 "path":"/docs/a.rst"},"changeType":"edit"},
                {"changeTrackingId":2,"changeId":2,"item":{},"changeType":"delete, sourceRename"}]}"#,
        )
        .unwrap();
        assert_eq!(changes.change_entries[0].item.path, "/docs/a.rst");
        assert_eq!(
            changes.change_entries[1].change_type,
            "delete, sourceRename"
        );
    }

    #[test]
    fn keeps_only_human_threads_and_comments() {
        let list: ListResponse<Thread> = serde_json::from_str(THREADS).unwrap();
        let human: Vec<&Thread> = list.value.iter().filter(|t| t.is_human()).collect();
        assert_eq!(human.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(human[0].human_comments().count(), 2);
        assert_eq!(human[0].location(), None);
        assert_eq!(human[1].location().as_deref(), Some("/docs/notes.md:79"));
        assert_eq!(human[1].status.as_deref(), Some("active"));
    }

    #[test]
    fn deleted_thread_is_not_human() {
        let mut list: ListResponse<Thread> = serde_json::from_str(THREADS).unwrap();
        list.value[2].is_deleted = Some(true);
        assert!(!list.value[2].is_human());
    }

    #[test]
    fn builds_list_urls() {
        assert_eq!(
            list_url(&scope(), "reviewerId=me-1"),
            "https://dev.azure.com/acme/My%20Project/_apis/git/pullrequests?searchCriteria.status=active&searchCriteria.reviewerId=me-1&$top=200&api-version=7.1"
        );
    }

    #[test]
    fn builds_vote_request() {
        assert_eq!(
            vote_url(&scope(), "repo-1", 7, "me-1"),
            "https://dev.azure.com/acme/My%20Project/_apis/git/repositories/repo-1/pullRequests/7/reviewers/me-1?api-version=7.1"
        );
        assert_eq!(vote_body(-5), json!({"vote": -5}));
    }

    #[test]
    fn builds_thread_request() {
        assert_eq!(
            thread_url(&scope(), "repo-1", 7),
            "https://dev.azure.com/acme/My%20Project/_apis/git/repositories/repo-1/pullRequests/7/threads?api-version=7.1"
        );
        assert_eq!(
            thread_body("looks good"),
            json!({
                "comments": [{"parentCommentId": 0, "content": "looks good", "commentType": 1}],
                "status": 1
            })
        );
    }
}
