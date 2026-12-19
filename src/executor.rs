use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::fs;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::timeout;

const DEFAULT_CARGO_TOML: &str = r#"[package]
name = "rustbook_cell"
version = "0.1.0"
edition = "2021"

[dependencies]
"#;

/// Output returned after compiling and running a Rust notebook cell.
#[derive(Debug, Clone, Serialize)]
pub struct ExecutionResult {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    pub duration_ms: u64,
}

/// Executes Rust code snippets inside a persistent temporary Cargo workspace.
///
/// Keeping execution isolated in this module makes it straightforward to swap
/// the implementation to `evcxr` (or another stateful engine) in a future version.
pub struct RustExecutor {
    workspace_dir: PathBuf,
    timeout: Duration,
    lock: Mutex<()>,
}

impl RustExecutor {
    pub fn new(workspace_dir: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            workspace_dir: workspace_dir.into(),
            timeout,
            lock: Mutex::new(()),
        }
    }

    /// Compiles and executes the given Rust source with a timeout.
    pub async fn execute(&self, code: &str) -> ExecutionResult {
        let start = Instant::now();
        let _guard = self.lock.lock().await;

        if let Err(err) = self.ensure_workspace().await {
            return ExecutionResult {
                stdout: String::new(),
                stderr: format!("Failed to prepare temporary workspace: {err}"),
                success: false,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }

        let source = prepare_source(code);
        let main_rs = self.workspace_dir.join("src").join("main.rs");

        if let Err(err) = fs::write(&main_rs, source).await {
            return ExecutionResult {
                stdout: String::new(),
                stderr: format!("Failed to write cell source: {err}"),
                success: false,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }

        let mut cmd = Command::new("cargo");
        cmd.arg("run")
            .arg("--quiet")
            .arg("--color")
            .arg("never")
            .current_dir(&self.workspace_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output_result = timeout(self.timeout, cmd.output()).await;
        let duration_ms = start.elapsed().as_millis() as u64;

        match output_result {
            Ok(Ok(output)) => ExecutionResult {
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                success: output.status.success(),
                duration_ms,
            },
            Ok(Err(err)) => ExecutionResult {
                stdout: String::new(),
                stderr: format!("Failed to invoke cargo: {err}"),
                success: false,
                duration_ms,
            },
            Err(_) => ExecutionResult {
                stdout: String::new(),
                stderr: format!(
                    "Execution timed out after {} seconds.",
                    self.timeout.as_secs()
                ),
                success: false,
                duration_ms,
            },
        }
    }

    /// Removes the temporary Cargo workspace so the next run starts fresh.
    pub async fn reset(&self) -> io::Result<()> {
        let _guard = self.lock.lock().await;
        if fs::try_exists(&self.workspace_dir).await? {
            fs::remove_dir_all(&self.workspace_dir).await?;
        }
        Ok(())
    }

    async fn ensure_workspace(&self) -> io::Result<()> {
        let src_dir = self.workspace_dir.join("src");
        fs::create_dir_all(&src_dir).await?;

        let cargo_toml = self.workspace_dir.join("Cargo.toml");
        if !fs::try_exists(&cargo_toml).await? {
            fs::write(&cargo_toml, DEFAULT_CARGO_TOML).await?;
        }
        Ok(())
    }
}

/// Wraps bare snippet code in `fn main() { ... }` when no `main` function is declared.
fn prepare_source(code: &str) -> String {
    if has_fn_main(code) {
        code.to_string()
    } else {
        format!("fn main() {{\n{code}\n}}\n")
    }
}

fn has_fn_main(code: &str) -> bool {
    code.lines().any(|line| {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            return false;
        }
        let after_vis = trimmed
            .strip_prefix("pub ")
            .unwrap_or(trimmed)
            .strip_prefix("async ")
            .unwrap_or_else(|| trimmed.strip_prefix("pub ").unwrap_or(trimmed));
        after_vis.starts_with("fn main(") || after_vis.starts_with("fn main (")
    })
}
