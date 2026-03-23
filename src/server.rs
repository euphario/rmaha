//! MCP server exposing Aha! operations as read-only tools.

use std::future::Future;
use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::Parameters;
use rmcp::model::{CallToolResult, Content, ErrorCode, ServerCapabilities, ServerInfo};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use schemars::JsonSchema;
use serde::Deserialize;

use std::sync::Mutex;

use crate::cache::CachedAha;
use crate::datastore::DataStore;
use crate::error::AhaError;
use crate::format;

// ---------------------------------------------------------------------------
// Helper: deserialize u32 from either a number or a string
// ---------------------------------------------------------------------------

fn deserialize_u32_lenient<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de;

    struct U32Visitor;
    impl<'de> de::Visitor<'de> for U32Visitor {
        type Value = Option<u32>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a u32 or a string containing a u32")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> { Ok(Some(v as u32)) }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> { Ok(Some(v as u32)) }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            v.parse::<u32>().map(Some).map_err(de::Error::custom)
        }
        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            d.deserialize_any(U32Visitor)
        }
    }

    deserializer.deserialize_any(U32Visitor)
}

// ---------------------------------------------------------------------------
// Request parameter structs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListIdeasRequest {
    /// Page number (default: 1).
    #[serde(default, deserialize_with = "deserialize_u32_lenient")]
    pub page: Option<u32>,
    /// Results per page (default: 30, max: 200).
    #[serde(default, deserialize_with = "deserialize_u32_lenient")]
    pub per_page: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadIdeaRequest {
    /// Idea reference number (e.g. "PROD-I-123").
    pub reference: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchIdeasRequest {
    /// Search query string.
    pub query: String,
    /// Page number (default: 1).
    #[serde(default, deserialize_with = "deserialize_u32_lenient")]
    pub page: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListFeaturesRequest {
    /// Page number (default: 1).
    #[serde(default, deserialize_with = "deserialize_u32_lenient")]
    pub page: Option<u32>,
    /// Results per page (default: 30, max: 200).
    #[serde(default, deserialize_with = "deserialize_u32_lenient")]
    pub per_page: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadFeatureRequest {
    /// Feature reference number (e.g. "PROD-1").
    pub reference: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadReleaseRequest {
    /// Release reference number.
    pub reference: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CacheRefreshRequest {
    /// Pattern to match for invalidation (e.g. "PROD-I-123"). If omitted, clears entire cache.
    pub pattern: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct QueryIdeasRequest {
    /// Filter by workflow status (e.g. "Needs review"). If omitted, returns all ideas.
    pub status: Option<String>,
    /// Filter by Aha! category (e.g. "APM", "AFM", "BaseOS"). If omitted, returns all categories.
    pub category: Option<String>,
    /// Maximum number of results (default: 50).
    #[serde(default, deserialize_with = "deserialize_u32_lenient")]
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RawQueryRequest {
    /// SQL query to run against the datastore. Tables: 'ideas' (reference TEXT, data TEXT JSON, first_seen TEXT, last_updated TEXT), 'idea_history' (reference TEXT, snapshot_date TEXT, data TEXT JSON). Use json_extract(data, '$.field') to query JSON fields. Available JSON fields: name, workflow_status.name, votes, endorsements_count, comments_count, categories (array of {name}), tags, created_at, updated_at, created_by_idea_user.name, custom_fields, visibility, score.
    pub sql: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IdeaChangelogRequest {
    /// Start date (YYYY-MM-DD). Returns changes from this date onwards.
    pub since: String,
    /// End date (YYYY-MM-DD). If omitted, returns through today.
    pub until: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IdeaHistoryRequest {
    /// Idea reference number (e.g. "PROD-I-123").
    pub reference: String,
}

// ---------------------------------------------------------------------------
// MCP Server
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct RmahaServer {
    aha: Arc<CachedAha>,
    ds: Arc<Mutex<DataStore>>,
    default_product: Option<String>,
    tool_router: ToolRouter<Self>,
}

impl RmahaServer {
    pub fn new(aha: CachedAha, ds: DataStore, default_product: Option<String>) -> Self {
        Self {
            aha: Arc::new(aha),
            ds: Arc::new(Mutex::new(ds)),
            default_product,
            tool_router: Self::tool_router(),
        }
    }

    fn product(&self) -> Result<String, McpError> {
        self.default_product.clone().ok_or_else(|| McpError {
            code: ErrorCode(-32001),
            message: "AHA_PRODUCT not set — specify a default product".into(),
            data: None,
        })
    }
}

impl std::fmt::Debug for RmahaServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RmahaServer").finish()
    }
}

#[tool_router]
impl RmahaServer {
    #[tool(description = "List all Aha! products/workspaces visible to your account.")]
    async fn list_products(&self) -> Result<CallToolResult, McpError> {
        let data = self.aha.list_products().await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_products(&data),
        )]))
    }

    #[tool(description = "List ideas in the default Aha! product. Paginated.")]
    async fn list_ideas(
        &self,
        Parameters(req): Parameters<ListIdeasRequest>,
    ) -> Result<CallToolResult, McpError> {
        let product = self.product()?;
        let page = req.page.unwrap_or(1);
        let per_page = req.per_page.unwrap_or(30).min(200);
        let data = self.aha.list_ideas(&product, page, per_page).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_ideas(&data),
        )]))
    }

    #[tool(description = "Read full details of an Aha! idea by its reference number (e.g. PROD-I-123).")]
    async fn read_idea(
        &self,
        Parameters(req): Parameters<ReadIdeaRequest>,
    ) -> Result<CallToolResult, McpError> {
        let data = self.aha.get_idea(&req.reference).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_idea(&data),
        )]))
    }

    #[tool(description = "Search ideas in the default Aha! product by text query.")]
    async fn search_ideas(
        &self,
        Parameters(req): Parameters<SearchIdeasRequest>,
    ) -> Result<CallToolResult, McpError> {
        let product = self.product()?;
        let page = req.page.unwrap_or(1);
        let data = self.aha.search_ideas(&product, &req.query, page, 30).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_ideas(&data),
        )]))
    }

    #[tool(description = "List features in the default Aha! product. Paginated.")]
    async fn list_features(
        &self,
        Parameters(req): Parameters<ListFeaturesRequest>,
    ) -> Result<CallToolResult, McpError> {
        let product = self.product()?;
        let page = req.page.unwrap_or(1);
        let per_page = req.per_page.unwrap_or(30).min(200);
        let data = self.aha.list_features(&product, page, per_page).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_features(&data),
        )]))
    }

    #[tool(description = "Read full details of an Aha! feature by its reference number (e.g. PROD-1).")]
    async fn read_feature(
        &self,
        Parameters(req): Parameters<ReadFeatureRequest>,
    ) -> Result<CallToolResult, McpError> {
        let data = self.aha.get_feature(&req.reference).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_feature(&data),
        )]))
    }

    #[tool(description = "List releases for the default Aha! product.")]
    async fn list_releases(&self) -> Result<CallToolResult, McpError> {
        let product = self.product()?;
        let data = self.aha.list_releases(&product).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_releases(&data),
        )]))
    }

    #[tool(description = "Read full details of an Aha! release by its reference number.")]
    async fn read_release(
        &self,
        Parameters(req): Parameters<ReadReleaseRequest>,
    ) -> Result<CallToolResult, McpError> {
        let data = self.aha.get_release(&req.reference).await.map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_release(&data),
        )]))
    }

    // -----------------------------------------------------------------------
    // Datastore tools (query local data, no API calls)
    // -----------------------------------------------------------------------

    #[tool(description = "Count ideas by workflow status from the local datastore. Requires prior sync. Zero API calls.")]
    async fn idea_status_counts(&self) -> Result<CallToolResult, McpError> {
        let ds = self.ds.lock().unwrap();
        let counts = ds.count_by_status().map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_status_counts(&counts),
        )]))
    }

    #[tool(description = "Query ideas from local datastore, optionally filtered by workflow status and/or category. Zero API calls. Requires prior sync.")]
    async fn query_ideas(
        &self,
        Parameters(req): Parameters<QueryIdeasRequest>,
    ) -> Result<CallToolResult, McpError> {
        let ds = self.ds.lock().unwrap();
        let limit = req.limit.unwrap_or(50);
        let ideas = ds
            .query_ideas(req.status.as_deref(), req.category.as_deref(), limit)
            .map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_idea_rows(&ideas),
        )]))
    }

    #[tool(description = "Show what ideas changed since a given date (YYYY-MM-DD). Reads from local history, zero API calls.")]
    async fn idea_changelog(
        &self,
        Parameters(req): Parameters<IdeaChangelogRequest>,
    ) -> Result<CallToolResult, McpError> {
        let ds = self.ds.lock().unwrap();
        let entries = ds.changelog(&req.since, req.until.as_deref()).map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_changelog(&entries),
        )]))
    }

    #[tool(description = "Show all historical snapshots for a specific idea. Tracks status changes over time.")]
    async fn idea_history(
        &self,
        Parameters(req): Parameters<IdeaHistoryRequest>,
    ) -> Result<CallToolResult, McpError> {
        let ds = self.ds.lock().unwrap();
        let entries = ds.idea_history(&req.reference).map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_idea_history(&req.reference, &entries),
        )]))
    }

    #[tool(description = "Show datastore sync status: total ideas, history entries, last sync date.")]
    async fn sync_status(&self) -> Result<CallToolResult, McpError> {
        let ds = self.ds.lock().unwrap();
        let status = ds.sync_status().map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_sync_status(&status),
        )]))
    }

    #[tool(description = "Run a raw SQL query against the local ideas datastore. Read-only (SELECT only). Tables: 'ideas' and 'idea_history'. Use json_extract(data, '$.field') for JSON fields. Zero API calls.")]
    async fn raw_query(
        &self,
        Parameters(req): Parameters<RawQueryRequest>,
    ) -> Result<CallToolResult, McpError> {
        let ds = self.ds.lock().unwrap();
        let result = ds.raw_query(&req.sql).map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(result)]))
    }

    // -----------------------------------------------------------------------
    // Cache tools
    // -----------------------------------------------------------------------

    #[tool(description = "Show Aha! cache statistics.")]
    async fn cache_status(&self) -> Result<CallToolResult, McpError> {
        let stats = self.aha.cache_stats().map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(
            format::format_cache_stats(&stats),
        )]))
    }

    #[tool(description = "Invalidate Aha! cached data. Provide a pattern to match, or omit to clear everything.")]
    async fn cache_refresh(
        &self,
        Parameters(req): Parameters<CacheRefreshRequest>,
    ) -> Result<CallToolResult, McpError> {
        let msg = self.aha.cache_invalidate(req.pattern.as_deref()).map_err(aha_err)?;
        Ok(CallToolResult::success(vec![Content::text(msg)]))
    }
}

#[tool_handler]
impl ServerHandler for RmahaServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            ..Default::default()
        }
    }
}

fn aha_err(e: AhaError) -> McpError {
    McpError {
        code: match &e {
            AhaError::Config(_) => ErrorCode(-32001),
            AhaError::ApiError { .. } => ErrorCode(-32002),
            AhaError::RateLimited { .. } => ErrorCode(-32003),
            AhaError::Http(_) => ErrorCode(-32004),
            AhaError::Parse(_) => ErrorCode(-32005),
            AhaError::Cache(_) => ErrorCode(-32006),
        },
        message: e.to_string().into(),
        data: None,
    }
}
