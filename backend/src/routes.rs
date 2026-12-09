use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::BoxStream;
use serde::Serialize;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use crate::config::AppConfig;
use crate::error::AppError;
use crate::llm::{
    ChatCompletionResponse, ChatRequest, GroqClient, ModelInfo, SUPPORTED_MODELS,
};

/// Shared application state injected into every Axum route handler.
#[derive(Clone)]
pub struct AppState {
    pub config: AppConfig,
    pub llm: GroqClient,
}

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub service: &'static str,
    pub provider: String,
    pub default_model: String,
    pub api_key_configured: bool,
}

#[derive(Serialize)]
pub struct ModelsResponse {
    pub default_model: String,
    pub models: &'static [ModelInfo],
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let frontend_service = ServeDir::new(&state.config.frontend_dir).append_index_html_on_directories(true);

    Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/models", get(models_handler))
        .route("/api/chat", post(chat_complete_handler))
        .route("/api/chat/stream", post(chat_stream_handler))
        .fallback_service(frontend_service)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn health_handler(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "rusty_ai",
        provider: state.config.llm_provider.clone(),
        default_model: state.llm.default_model().to_string(),
        api_key_configured: state.llm.has_api_key(),
    })
}

async fn models_handler(State(state): State<Arc<AppState>>) -> Json<ModelsResponse> {
    Json(ModelsResponse {
        default_model: state.llm.default_model().to_string(),
        models: SUPPORTED_MODELS,
    })
}

async fn chat_complete_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ChatCompletionResponse>, AppError> {
    let response = state.llm.chat_complete(req).await?;
    Ok(Json(response))
}

async fn chat_stream_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ChatRequest>,
) -> Result<Sse<BoxStream<'static, Result<Event, Infallible>>>, AppError> {
    let stream = state.llm.chat_stream(req).await?;
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    fn test_state() -> Arc<AppState> {
        let config = AppConfig {
            host: "127.0.0.1".to_string(),
            port: 8080,
            llm_provider: "groq".to_string(),
            groq_api_key: None,
            default_model: "llama-3.3-70b-versatile".to_string(),
            groq_base_url: "https://api.groq.com/openai/v1/chat/completions".to_string(),
            data_dir: PathBuf::from("../data"),
            frontend_dir: PathBuf::from("../frontend"),
        };
        let llm = GroqClient::new(&config).expect("client");
        Arc::new(AppState { config, llm })
    }

    #[tokio::test]
    async fn health_endpoint_returns_ok_without_key() {
        let app = build_router(test_state());
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["status"], "ok");
        assert_eq!(parsed["api_key_configured"], false);
    }

    #[tokio::test]
    async fn chat_returns_503_when_api_key_missing() {
        let app = build_router(test_state());
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"messages":[{"role":"user","content":"hi"}]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
