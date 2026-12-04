//! The bot's MCP server, on loopback only. A per-turn bearer token decides whose data the tools see.

pub mod tools;

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};

use crate::{
    App,
    domain::{Ctx, users},
};

#[derive(Clone)]
struct Server {
    app: Arc<App>,
}

fn turn_of(app: &App, headers: &axum::http::HeaderMap) -> Option<(i64, String)> {
    let token = headers.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ")?;
    app.turns.lock().unwrap().get(token).cloned()
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::definitions()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let unauthorized = || ErrorData::invalid_request("unknown or expired token", None);
        let parts = context
            .extensions
            .get::<axum::http::request::Parts>()
            .ok_or_else(unauthorized)?;
        let (user_id, turn) = turn_of(&self.app, &parts.headers).ok_or_else(unauthorized)?;
        let user = users::by_id(&self.app, user_id)
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
            .ok_or_else(unauthorized)?;
        let ctx = Ctx {
            app: &self.app,
            user: &user,
            turn: &turn,
        };
        let arguments = serde_json::Value::Object(request.arguments.unwrap_or_default());
        let result = match tools::call(ctx, &request.name, arguments).await {
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(e) => {
                tracing::warn!(tool = %request.name, "tool failed: {e:#}");
                CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])
            }
        };
        Ok(result.into())
    }
}

async fn require_token(State(app): State<Arc<App>>, request: Request, next: Next) -> Result<Response, StatusCode> {
    if turn_of(&app, request.headers()).is_none() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(request).await)
}

pub fn router(app: Arc<App>) -> axum::Router {
    let state = app.clone();
    let service = StreamableHttpService::new(
        move || Ok(Server { app: state.clone() }),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_json_response(true)
            .with_legacy_session_mode(false),
    );
    axum::Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(app, require_token))
}
