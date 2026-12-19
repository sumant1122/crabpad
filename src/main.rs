mod executor;
mod inspector;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{delete, get, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::fs;
use tokio::sync::RwLock;

use crate::executor::RustExecutor;
use crate::inspector::InspectionSnapshot;

const EMBEDDED_INDEX_HTML: &str = include_str!("../static/index.html");
const DEFAULT_NOTEBOOK_NAME: &str = "notebook";
const TMP_WORKSPACE_DIR: &str = ".crabpad_tmp";
const EXECUTION_TIMEOUT_SECS: u64 = 60;

struct AppState {
    executor: RustExecutor,
    last_inspection: RwLock<InspectionSnapshot>,
}

#[derive(Deserialize)]
struct RunRequest {
    code: String,
}

#[derive(Deserialize)]
struct LoadQuery {
    name: Option<String>,
}

#[derive(Deserialize)]
struct SaveRequest {
    name: Option<String>,
    notebook: Value,
}

#[derive(Deserialize)]
struct AddDepRequest {
    spec: String,
}

#[derive(Serialize)]
struct StatusResponse {
    ok: bool,
    message: String,
}

#[tokio::main]
async fn main() {
    let state = Arc::new(AppState {
        executor: RustExecutor::new(TMP_WORKSPACE_DIR, Duration::from_secs(EXECUTION_TIMEOUT_SECS)),
        last_inspection: RwLock::new(InspectionSnapshot::default()),
    });

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/api/run", post(run_code))
        .route("/api/vars", get(get_vars))
        .route("/api/deps", get(list_deps).post(add_dep))
        .route("/api/deps/{name}", delete(remove_dep))
        .route("/api/reset", post(reset_workspace))
        .route("/api/save", post(save_notebook))
        .route("/api/load", get(load_notebook))
        .with_state(state);

    let addr = "127.0.0.1:3000";
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("failed to bind to 127.0.0.1:3000");

    println!("CrabPad server running at http://localhost:3000");
    axum::serve(listener, app)
        .await
        .expect("server exited unexpectedly");
}

async fn serve_index() -> Html<String> {
    let html = fs::read_to_string("static/index.html")
        .await
        .unwrap_or_else(|_| EMBEDDED_INDEX_HTML.to_string());
    Html(html)
}

async fn run_code(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<RunRequest>,
) -> Json<Value> {
    let outcome = state.executor.execute(&payload.code).await;
    let result = outcome.result;
    let snapshot = if result.success {
        let snap = inspector::analyze_code(&outcome.session_code);
        *state.last_inspection.write().await = snap.clone();
        snap
    } else {
        state.last_inspection.read().await.clone()
    };

    Json(json!({
        "stdout": result.stdout,
        "stderr": result.stderr,
        "success": result.success,
        "duration_ms": result.duration_ms,
        "vars": snapshot.vars,
        "events": snapshot.events,
    }))
}

async fn get_vars(State(state): State<Arc<AppState>>) -> Json<Value> {
    let snapshot = state.last_inspection.read().await.clone();
    Json(json!({
        "ok": true,
        "vars": snapshot.vars,
        "events": snapshot.events,
    }))
}

async fn list_deps(State(state): State<Arc<AppState>>) -> Json<Value> {
    let deps = state.executor.list_deps().await;
    Json(json!({ "ok": true, "deps": deps }))
}

async fn add_dep(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<AddDepRequest>,
) -> Response {
    let result = state.executor.add_dep(&payload.spec).await;
    let deps = state.executor.list_deps().await;
    let status = if result.success {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    (
        status,
        Json(json!({
            "ok": result.success,
            "stdout": result.stdout,
            "stderr": result.stderr,
            "duration_ms": result.duration_ms,
            "deps": deps,
        })),
    )
        .into_response()
}

async fn remove_dep(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> Response {
    match state.executor.remove_dep(&name).await {
        Ok(()) => {
            let deps = state.executor.list_deps().await;
            (StatusCode::OK, Json(json!({ "ok": true, "deps": deps }))).into_response()
        }
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "message": msg })),
        )
            .into_response(),
    }
}

async fn reset_workspace(State(state): State<Arc<AppState>>) -> Response {
    match state.executor.reset().await {
        Ok(()) => {
            *state.last_inspection.write().await = InspectionSnapshot::default();
            (
                StatusCode::OK,
                Json(StatusResponse {
                    ok: true,
                    message: "Temporary workspace cleared.".to_string(),
                }),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(StatusResponse {
                ok: false,
                message: format!("Failed to clear workspace: {err}"),
            }),
        )
            .into_response(),
    }
}

async fn save_notebook(Json(payload): Json<SaveRequest>) -> Response {
    let path = notebook_file_path(payload.name.as_deref());
    let serialized = match serde_json::to_string_pretty(&payload.notebook) {
        Ok(text) => text,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "message": format!("Invalid notebook JSON: {err}") })),
            )
                .into_response();
        }
    };

    match fs::write(&path, serialized).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "path": path.to_string_lossy(),
                "message": format!("Saved to {}", path.to_string_lossy()),
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "message": format!("Failed to save notebook: {err}"),
            })),
        )
            .into_response(),
    }
}

async fn load_notebook(Query(query): Query<LoadQuery>) -> Response {
    let path = notebook_file_path(query.name.as_deref());
    let content = match fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "ok": false,
                    "message": format!("No saved notebook found at {}", path.to_string_lossy()),
                })),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "ok": false,
                    "message": format!("Failed to read notebook: {err}"),
                })),
            )
                .into_response();
        }
    };

    match serde_json::from_str::<Value>(&content) {
        Ok(notebook) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "path": path.to_string_lossy(),
                "notebook": notebook,
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "message": format!("Saved notebook contains invalid JSON: {err}"),
            })),
        )
            .into_response(),
    }
}

/// Sanitizes a notebook name so it can only write `<name>.crabpad.json` in the current directory.
fn notebook_file_path(name: Option<&str>) -> PathBuf {
    let raw = name.unwrap_or(DEFAULT_NOTEBOOK_NAME).trim();
    let stripped = raw.strip_suffix(".crabpad.json").unwrap_or(raw);
    let sanitized: String = stripped
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let base = if sanitized.is_empty() {
        DEFAULT_NOTEBOOK_NAME
    } else {
        sanitized.as_str()
    };
    PathBuf::from(format!("{base}.crabpad.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_notebook_file_path() {
        assert_eq!(notebook_file_path(None), PathBuf::from("notebook.crabpad.json"));
        assert_eq!(
            notebook_file_path(Some("demo.crabpad.json")),
            PathBuf::from("demo.crabpad.json")
        );
        assert_eq!(
            notebook_file_path(Some("../../etc/passwd")),
            PathBuf::from("etcpasswd.crabpad.json")
        );
        assert_eq!(
            notebook_file_path(Some("///...")),
            PathBuf::from("notebook.crabpad.json")
        );
    }
}
