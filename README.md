# Rusty_AI

Building artificial intelligence systems in Rust — fast, safe, and memory-efficient ML/AI tooling, models, and experiments.

## Architecture Overview

- **Backend & AI Engine (`backend/`):** High-performance Rust server (`Axum`) with streaming free-tier LLM integration and a local Rust ML collect/train/test pipeline.
- **Interactive Frontend (`frontend/`):** Deep obsidian UI with dynamic RGB neon accents, scroll-triggered storytelling, streaming ChatGPT-style workspace, and real-time ML metrics dashboard.
- **Local Data & Storage (`data/`):** Local conversation logs, labeled training datasets, and evaluation metrics.
- **Containerization & Sharing:** Docker + Docker Compose setup with `localhost` access and a lightweight public tunnel URL.

## Project Structure

```text
Rusty_AI/
├── .gitignore
├── .env.example
├── LICENSE
├── README.md
├── backend/        # Rust backend + ML pipeline
├── frontend/       # Interactive RGB UI & ML dashboard
└── data/           # Local dataset & metrics store (gitignored)
```

## License

[MIT](LICENSE)
