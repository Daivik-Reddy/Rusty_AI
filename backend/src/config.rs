use std::env;
use std::path::PathBuf;

/// Runtime configuration loaded from environment variables and `.env`.
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub llm_provider: String,
    pub groq_api_key: Option<String>,
    pub default_model: String,
    pub groq_base_url: String,
    pub data_dir: PathBuf,
    pub frontend_dir: PathBuf,
}

impl AppConfig {
    /// Load configuration from `.env` (if present) and process environment.
    pub fn from_env() -> Self {
        let _ = dotenvy::dotenv();

        let host = env_or("APP_HOST", "0.0.0.0");
        let port = env::var("APP_PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(8080);

        let llm_provider = env_or("LLM_PROVIDER", "groq");

        // Prefer GROQ_API_KEY, falling back to generic LLM_API_KEY.
        let groq_api_key = non_empty_env("GROQ_API_KEY").or_else(|| non_empty_env("LLM_API_KEY"));

        let default_model = env_or("LLM_MODEL", "llama-3.3-70b-versatile");
        let groq_base_url = env_or(
            "GROQ_BASE_URL",
            "https://api.groq.com/openai/v1/chat/completions",
        );

        let data_dir = PathBuf::from(env_or("DATA_DIR", "../data"));
        let frontend_dir = PathBuf::from(env_or("FRONTEND_DIR", "../frontend"));

        Self {
            host,
            port,
            llm_provider,
            groq_api_key,
            default_model,
            groq_base_url,
            data_dir,
            frontend_dir,
        }
    }

    pub fn has_api_key(&self) -> bool {
        self.groq_api_key.as_deref().is_some_and(|k| !k.is_empty())
    }

    pub fn socket_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

fn env_or(key: &str, default: &str) -> String {
    non_empty_env(key).unwrap_or_else(|| default.to_string())
}

fn non_empty_env(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let cfg = AppConfig {
            host: "0.0.0.0".to_string(),
            port: 8080,
            llm_provider: "groq".to_string(),
            groq_api_key: None,
            default_model: "llama-3.3-70b-versatile".to_string(),
            groq_base_url: "https://api.groq.com/openai/v1/chat/completions".to_string(),
            data_dir: PathBuf::from("../data"),
            frontend_dir: PathBuf::from("../frontend"),
        };
        assert_eq!(cfg.socket_addr(), "0.0.0.0:8080");
        assert!(!cfg.has_api_key());
    }
}
