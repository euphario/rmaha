//! HTTP client for Aha! REST API v1.

use reqwest::Client;
use serde_json::Value;

use crate::error::AhaError;

pub struct AhaClient {
    client: Client,
    base_url: String,
}

impl AhaClient {
    pub fn new(base_url: &str, pat: &str) -> Result<Self, AhaError> {
        use reqwest::header::{self, HeaderMap, HeaderValue};

        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {pat}"))
                .map_err(|e| AhaError::Config(format!("invalid PAT: {e}")))?,
        );
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));

        let client = Client::builder()
            .default_headers(headers)
            .timeout(std::time::Duration::from_secs(30))
            .build()?;

        let base_url = base_url.trim_end_matches('/').to_string();

        Ok(Self { client, base_url })
    }

    async fn get(&self, path: &str) -> Result<Value, AhaError> {
        let url = format!("{}{}", self.base_url, path);
        tracing::debug!(url = %url, "GET");

        let resp = self.client.get(&url).send().await?;
        let status = resp.status();

        if status.as_u16() == 429 {
            let retry = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());
            return Err(AhaError::RateLimited { retry_after: retry });
        }

        if !status.is_success() {
            let code = status.as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(AhaError::ApiError {
                status: code,
                message: body,
            });
        }

        Ok(resp.json().await?)
    }

    /// List all products visible to the user.
    pub async fn list_products(&self) -> Result<Value, AhaError> {
        self.get("/api/v1/products").await
    }

    /// List ideas for a product. Paginated. Includes categories, tags, themes.
    pub async fn list_ideas(
        &self,
        product: &str,
        page: u32,
        per_page: u32,
    ) -> Result<Value, AhaError> {
        self.get(&format!(
            "/api/v1/products/{product}/ideas?page={page}&per_page={per_page}&fields=reference_num,name,created_at,updated_at,workflow_status,description,url,resource,categories,tags,themes,assigned_to_user,custom_fields,votes,endorsements_count,comments_count,created_by_idea_user,integration_fields,workflow_status_times,score,visibility"
        ))
        .await
    }

    /// Get a single idea by reference number (e.g. "PROD-I-123").
    pub async fn get_idea(&self, reference: &str) -> Result<Value, AhaError> {
        self.get(&format!("/api/v1/ideas/{reference}")).await
    }

    /// List features for a product. Paginated.
    pub async fn list_features(
        &self,
        product: &str,
        page: u32,
        per_page: u32,
    ) -> Result<Value, AhaError> {
        self.get(&format!(
            "/api/v1/products/{product}/features?page={page}&per_page={per_page}"
        ))
        .await
    }

    /// Get a single feature by reference number (e.g. "PROD-1").
    pub async fn get_feature(&self, reference: &str) -> Result<Value, AhaError> {
        self.get(&format!("/api/v1/features/{reference}")).await
    }

    /// List releases for a product.
    pub async fn list_releases(&self, product: &str) -> Result<Value, AhaError> {
        self.get(&format!("/api/v1/products/{product}/releases")).await
    }

    /// Get a single release by reference.
    pub async fn get_release(&self, reference: &str) -> Result<Value, AhaError> {
        self.get(&format!("/api/v1/releases/{reference}")).await
    }

    /// List ideas updated since a given date. For incremental sync.
    pub async fn list_ideas_since(
        &self,
        product: &str,
        updated_since: &str,
        page: u32,
        per_page: u32,
    ) -> Result<Value, AhaError> {
        self.get(&format!(
            "/api/v1/products/{product}/ideas?updated_since={updated_since}&page={page}&per_page={per_page}&fields=reference_num,name,created_at,updated_at,workflow_status,description,url,resource,categories,tags,themes,assigned_to_user,custom_fields,votes,endorsements_count,comments_count,created_by_idea_user,integration_fields,workflow_status_times,score,visibility"
        ))
        .await
    }

    /// Search ideas across a product.
    pub async fn search_ideas(
        &self,
        product: &str,
        query: &str,
        page: u32,
        per_page: u32,
    ) -> Result<Value, AhaError> {
        let encoded: String = query
            .bytes()
            .flat_map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    vec![b as char]
                }
                b' ' => vec!['+'],
                _ => format!("%{:02X}", b).chars().collect(),
            })
            .collect();
        self.get(&format!(
            "/api/v1/products/{product}/ideas?q={encoded}&page={page}&per_page={per_page}"
        ))
        .await
    }
}
