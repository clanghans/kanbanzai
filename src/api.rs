use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const BASE: &str = "https://dev.azure.com";

#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    pat: String,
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

#[derive(Deserialize)]
struct ListResponse<T> {
    value: Vec<T>,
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

    fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        let response = self
            .http
            .get(url)
            .basic_auth("", Some(&self.pat))
            .send()
            .with_context(|| format!("GET {url}"))?;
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
            bail!("{status}: {}", body.chars().take(300).collect::<String>());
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
        let list: ListResponse<Project> = self.get(&format!(
            "{BASE}/{org}/_apis/projects?$top=1000&api-version=7.1"
        ))?;
        let mut projects = list.value;
        projects.sort_by_key(|project| project.name.to_lowercase());
        Ok(projects)
    }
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
}
