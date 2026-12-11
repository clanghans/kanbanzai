pub mod board;
pub mod pull_requests;
pub mod work_items;

use anyhow::{Context, Result, bail};
use reqwest::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;

pub const BASE: &str = "https://dev.azure.com";
pub const API_VERSION: &str = "7.1";

#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    pat: String,
}

/// Organization + project every project-level endpoint lives under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub org: String,
    pub project: String,
}

impl Scope {
    /// `path` is relative to `_apis/`, may contain a query string. `api-version` is appended.
    pub fn api(&self, path: &str) -> String {
        with_version(format!(
            "{BASE}/{}/{}/_apis/{path}",
            self.org,
            encode(&self.project)
        ))
    }

    /// Browser URL below the project, e.g. `_workitems/edit/42`.
    pub fn web(&self, path: &str) -> String {
        format!("{BASE}/{}/{}/{path}", self.org, encode(&self.project))
    }
}

pub fn org_api(org: &str, path: &str) -> String {
    with_version(format!("{BASE}/{org}/_apis/{path}"))
}

fn with_version(url: String) -> String {
    if url.contains("api-version=") {
        return url;
    }
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}api-version={API_VERSION}")
}

/// Percent-encodes a single path segment (project, team, repo names contain spaces).
pub fn encode(segment: &str) -> String {
    segment
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Me {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
}

/// ADO wraps collections as `{"count": n, "value": [...]}`.
#[derive(Deserialize)]
pub struct ListResponse<T> {
    pub value: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionData {
    authenticated_user: AuthenticatedUser,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthenticatedUser {
    id: String,
    provider_display_name: String,
}

impl Client {
    pub fn from_env() -> Result<Self> {
        let pat = std::env::var("AZURE_DEVOPS_EXT_PAT").context(
            "AZURE_DEVOPS_EXT_PAT is not set (needs a PAT with work item + code scopes)",
        )?;
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("kanbanzai/", env!("CARGO_PKG_VERSION")))
            // An invalid PAT gets a 302 to the sign-in page. Following it would
            // turn an auth error into a confusing JSON decode error.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http, pat })
    }

    pub fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.send(Method::GET, url, None, "application/json")
    }

    pub fn post<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(Method::POST, url, Some(body), "application/json")
    }

    pub fn put<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(Method::PUT, url, Some(body), "application/json")
    }

    /// JSON Patch, used by work item create/update.
    pub fn patch<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(
            Method::PATCH,
            url,
            Some(body),
            "application/json-patch+json",
        )
    }

    fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
        content_type: &str,
    ) -> Result<T> {
        let mut request = self
            .http
            .request(method.clone(), url)
            .basic_auth("", Some(&self.pat));
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body.to_string());
        }
        let response = request.send().with_context(|| format!("{method} {url}"))?;
        let status = response.status();
        // ADO signals a rejected PAT with 302, 203 (HTML sign-in page) or 401.
        if status.is_redirection()
            || status == reqwest::StatusCode::NON_AUTHORITATIVE_INFORMATION
            || status == reqwest::StatusCode::UNAUTHORIZED
        {
            bail!("PAT rejected ({status}): expired, or not valid for this org");
        }
        if !status.is_success() {
            let body = response.text().unwrap_or_default();
            bail!("{status}: {}", error_message(&body));
        }
        response.json().with_context(|| format!("decoding {url}"))
    }

    pub fn me(&self, org: &str) -> Result<Me> {
        let data: ConnectionData = self.get(&format!("{BASE}/{org}/_apis/connectionData"))?;
        Ok(Me {
            id: data.authenticated_user.id,
            name: data.authenticated_user.provider_display_name,
        })
    }

    pub fn projects(&self, org: &str) -> Result<Vec<Project>> {
        let list: ListResponse<Project> = self.get(&org_api(org, "projects?$top=1000"))?;
        let mut projects = list.value;
        projects.sort_by_key(|project| project.name.to_lowercase());
        Ok(projects)
    }
}

/// ADO errors are `{"message": "...", ...}`; fall back to the raw body.
fn error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| json["message"].as_str().map(String::from))
        .unwrap_or_else(|| body.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connection_data() {
        let json = r#"{"authenticatedUser":{"id":"abc-123","descriptor":"x",
            "providerDisplayName":"Jane Doe","isActive":true,"properties":{}},
            "instanceId":"i","locationServiceData":{}}"#;
        let data: ConnectionData = serde_json::from_str(json).unwrap();
        assert_eq!(data.authenticated_user.id, "abc-123");
        assert_eq!(data.authenticated_user.provider_display_name, "Jane Doe");
    }

    #[test]
    fn parses_project_list() {
        let json = r#"{"count":2,"value":[
            {"id":"p1","name":"Alpha","state":"wellFormed","revision":1,"visibility":"private"},
            {"id":"p2","name":"beta","url":"u"}]}"#;
        let list: ListResponse<Project> = serde_json::from_str(json).unwrap();
        assert_eq!(list.value.len(), 2);
        assert_eq!(list.value[1].name, "beta");
    }

    #[test]
    fn scope_builds_encoded_versioned_urls() {
        let scope = Scope {
            org: "acme".into(),
            project: "My Project".into(),
        };
        assert_eq!(
            scope.api("wit/wiql"),
            "https://dev.azure.com/acme/My%20Project/_apis/wit/wiql?api-version=7.1"
        );
        assert_eq!(
            scope.api("git/pullrequests?searchCriteria.status=active"),
            "https://dev.azure.com/acme/My%20Project/_apis/git/pullrequests?searchCriteria.status=active&api-version=7.1"
        );
        assert_eq!(
            scope.api("wit/workItems/1/comments?api-version=7.1-preview.4"),
            "https://dev.azure.com/acme/My%20Project/_apis/wit/workItems/1/comments?api-version=7.1-preview.4"
        );
        assert_eq!(
            scope.web("_workitems/edit/1"),
            "https://dev.azure.com/acme/My%20Project/_workitems/edit/1"
        );
    }

    #[test]
    fn extracts_ado_error_message() {
        assert_eq!(
            error_message(r#"{"$id":"1","message":"TF401232: nope","typeKey":"X"}"#),
            "TF401232: nope"
        );
        assert_eq!(error_message("plain"), "plain");
    }
}
