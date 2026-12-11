pub mod board;
pub mod pull_requests;
pub mod work_items;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// `https://dev.azure.com`, or `KZ_ADO_URL` for Azure DevOps Server or a local fake.
pub const BASE: Base = Base;

pub struct Base;

impl std::fmt::Display for Base {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let url = URL.get_or_init(|| {
            std::env::var("KZ_ADO_URL")
                .ok()
                .filter(|url| !url.is_empty())
                .map(|url| url.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://dev.azure.com".to_string())
        });
        formatter.write_str(url)
    }
}
pub const API_VERSION: &str = "7.1";

use crate::cache::{self, Cache};

#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    pat: String,
    cache: Arc<Cache>,
    mode: Mode,
    /// Shared by all clones: did the last live request reach ADO?
    online: Arc<AtomicBool>,
    /// Per `cache_only()` probe: reads that were not cached (and writes, which never are).
    misses: Arc<AtomicUsize>,
    /// Per probe: `fetched_at` of the oldest cached response served.
    oldest_hit: Arc<AtomicI64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Talk to ADO, store successful reads.
    Live,
    /// Serve reads from the cache only, never touch the network.
    CacheOnly,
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
        let cache = Cache::open(&Cache::default_path()?)?;
        Self::new(pat, cache)
    }

    pub fn new(pat: String, cache: Cache) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("kanbanzai/", env!("CARGO_PKG_VERSION")))
            // An invalid PAT gets a 302 to the sign-in page. Following it would
            // turn an auth error into a confusing JSON decode error.
            .redirect(reqwest::redirect::Policy::none())
            // Short connect timeout so going offline is noticed quickly.
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            pat,
            cache: Arc::new(cache),
            mode: Mode::Live,
            online: Arc::new(AtomicBool::new(true)),
            misses: Arc::new(AtomicUsize::new(0)),
            oldest_hit: Arc::new(AtomicI64::new(i64::MAX)),
        })
    }

    /// A probe that answers reads from the cache only. Check `misses()` afterwards:
    /// zero means the whole operation was served from the cache.
    pub fn cache_only(&self) -> Client {
        Client {
            mode: Mode::CacheOnly,
            misses: Arc::new(AtomicUsize::new(0)),
            oldest_hit: Arc::new(AtomicI64::new(i64::MAX)),
            ..self.clone()
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn misses(&self) -> usize {
        self.misses.load(Ordering::Relaxed)
    }

    /// `fetched_at` (unix seconds) of the oldest cached response this probe served.
    pub fn oldest_hit(&self) -> Option<i64> {
        Some(self.oldest_hit.load(Ordering::Relaxed)).filter(|at| *at != i64::MAX)
    }

    pub fn online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }

    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    pub fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.send(Method::GET, url, None, "application/json", Access::Read)
    }

    /// Read-only POST (WIQL, workitemsbatch). Cached like a GET.
    pub fn query<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(
            Method::POST,
            url,
            Some(body),
            "application/json",
            Access::Read,
        )
    }

    pub fn post<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(
            Method::POST,
            url,
            Some(body),
            "application/json",
            Access::Write,
        )
    }

    pub fn put<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(
            Method::PUT,
            url,
            Some(body),
            "application/json",
            Access::Write,
        )
    }

    /// JSON Patch, used by work item update.
    pub fn patch<T: DeserializeOwned>(&self, url: &str, body: &serde_json::Value) -> Result<T> {
        self.send(Method::PATCH, url, Some(body), JSON_PATCH, Access::Write)
    }

    /// JSON Patch sent with POST, used by work item create.
    pub fn post_patch<T: DeserializeOwned>(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<T> {
        self.send(Method::POST, url, Some(body), JSON_PATCH, Access::Write)
    }

    fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
        content_type: &str,
        access: Access,
    ) -> Result<T> {
        let key = cache_key(&method, url, body);
        if self.mode == Mode::CacheOnly {
            return self.read_cache(access, &key);
        }
        let mut request = self
            .http
            .request(method.clone(), url)
            .basic_auth("", Some(&self.pat));
        if let Some(body) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body.to_string());
        }
        let response = match request.send() {
            Ok(response) => response,
            Err(error) if error.is_connect() || error.is_timeout() => {
                self.online.store(false, Ordering::Relaxed);
                bail!("offline: {method} {url}: {error}");
            }
            Err(error) => return Err(error).with_context(|| format!("{method} {url}")),
        };
        self.online.store(true, Ordering::Relaxed);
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
        let text = response.text().with_context(|| format!("reading {url}"))?;
        let value = serde_json::from_str(&text).with_context(|| format!("decoding {url}"))?;
        if access == Access::Read {
            // A failing cache write must not fail a successful request.
            let _ = self.cache.put(&key, &text);
        }
        Ok(value)
    }

    fn read_cache<T: DeserializeOwned>(&self, access: Access, key: &str) -> Result<T> {
        let cached = match access {
            Access::Read => self.cache.get(key)?,
            Access::Write => None,
        };
        let Some(cached) = cached else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            bail!("not cached");
        };
        self.oldest_hit
            .fetch_min(cached.fetched_at, Ordering::Relaxed);
        serde_json::from_str(&cached.body).context("decoding cached response")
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

const JSON_PATCH: &str = "application/json-patch+json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// The org is part of the URL. The PAT is not part of the key: one cache per user.
pub fn cache_key(method: &Method, url: &str, body: Option<&serde_json::Value>) -> String {
    match body {
        Some(body) => format!("{method} {url}\n{body}"),
        None => format!("{method} {url}"),
    }
}

/// Seconds since `fetched_at`, for "cached 5m ago" labels.
pub fn age(fetched_at: i64) -> i64 {
    (cache::now() - fetched_at).max(0)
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

    fn offline_client() -> Client {
        Client::new("pat".into(), Cache::in_memory().unwrap()).unwrap()
    }

    #[test]
    fn cache_only_serves_cached_reads_and_counts_misses() {
        let client = offline_client();
        client
            .cache()
            .put("GET https://example.test/a", r#"{"value": 1}"#)
            .unwrap();
        let probe = client.cache_only();
        let hit: serde_json::Value = probe.get("https://example.test/a").unwrap();
        assert_eq!(hit["value"], 1);
        assert_eq!(probe.misses(), 0);
        assert!(probe.oldest_hit().is_some());

        assert!(
            probe
                .get::<serde_json::Value>("https://example.test/b")
                .is_err()
        );
        assert_eq!(probe.misses(), 1);
        // A fresh probe starts clean, the original client is still live.
        assert_eq!(client.cache_only().misses(), 0);
        assert_eq!(client.mode(), Mode::Live);
    }

    #[test]
    fn cache_only_never_serves_writes() {
        let client = offline_client();
        let body = serde_json::json!({"x": 1});
        let key = cache_key(&Method::POST, "https://example.test/w", Some(&body));
        client.cache().put(&key, "{}").unwrap();
        let probe = client.cache_only();
        assert!(
            probe
                .post::<serde_json::Value>("https://example.test/w", &body)
                .is_err()
        );
        assert_eq!(probe.misses(), 1);
        // The same request as a read-only query is served.
        assert!(
            probe
                .query::<serde_json::Value>("https://example.test/w", &body)
                .is_ok()
        );
    }

    #[test]
    fn cache_key_includes_body() {
        let body = serde_json::json!({"ids": [1]});
        assert_eq!(cache_key(&Method::GET, "u", None), "GET u");
        assert_eq!(
            cache_key(&Method::POST, "u", Some(&body)),
            "POST u\n{\"ids\":[1]}"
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
