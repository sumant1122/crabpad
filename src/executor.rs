use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::fs;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::timeout;

const DEFAULT_CARGO_TOML: &str = r#"[package]
name = "crabpad_cell"
version = "0.1.0"
edition = "2021"

[dependencies]
"#;

/// A Cargo dependency currently configured in `.crabpad_tmp/Cargo.toml`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DependencySpec {
    pub name: String,
    pub spec: String,
}

/// Output returned after compiling and running a Rust notebook cell.
#[derive(Debug, Clone, Serialize)]
pub struct ExecutionResult {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    pub duration_ms: u64,
}

/// Outcome of running a cell, including the accumulated stateful session code
/// so the Inspector Sidebar can analyze all live cross-cell bindings.
pub struct RunOutcome {
    pub result: ExecutionResult,
    pub session_code: String,
}

struct SessionState {
    /// Top-level items (`use`, `struct`, `enum`, `trait`, `impl`, `fn`, `const`, `type`, `mod`).
    items: Vec<String>,
    /// Statements executed in previous cells inside `fn main()`.
    stmts: Vec<String>,
}

/// Zero-install stateful Rust executor backed by a persistent `.crabpad_tmp/` Cargo workspace.
///
/// Variables, `use` imports, structs, enums, functions, and added Cargo dependencies persist
/// across cells until `reset()` is called. Only the current cell's stdout is returned to the UI.
pub struct RustExecutor {
    workspace_dir: PathBuf,
    timeout: Duration,
    lock: Mutex<()>,
    state: Mutex<SessionState>,
    seq: AtomicU64,
}

impl RustExecutor {
    pub fn new(workspace_dir: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            workspace_dir: workspace_dir.into(),
            timeout,
            lock: Mutex::new(()),
            state: Mutex::new(SessionState {
                items: Vec::new(),
                stmts: Vec::new(),
            }),
            seq: AtomicU64::new(1),
        }
    }

    /// Compiles and executes `code` with access to all bindings and items from previous cells.
    pub async fn execute(&self, code: &str) -> RunOutcome {
        let start = Instant::now();
        let _guard = self.lock.lock().await;

        if let Err(err) = self.ensure_workspace().await {
            return RunOutcome {
                result: ExecutionResult {
                    stdout: String::new(),
                    stderr: format!("Failed to prepare temporary workspace: {err}"),
                    success: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
                session_code: self.current_session_code().await,
            };
        }

        // If the cell declares its own `fn main()`, run it standalone so example notebooks work as-is.
        let standalone = has_fn_main(code);
        let marker = format!("__CRABPAD_CELL_START_{}__", self.seq.fetch_add(1, Ordering::Relaxed));
        let (new_items, new_stmts) = split_items_and_stmts(code);

        let source = if standalone {
            code.to_string()
        } else {
            let state = self.state.lock().await;
            build_session_source(&state.items, &state.stmts, &new_items, &new_stmts, &marker)
        };

        let main_rs = self.workspace_dir.join("src").join("main.rs");
        if let Err(err) = fs::write(&main_rs, source).await {
            return RunOutcome {
                result: ExecutionResult {
                    stdout: String::new(),
                    stderr: format!("Failed to write cell source: {err}"),
                    success: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
                session_code: self.current_session_code().await,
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
            Ok(Ok(output)) => {
                let raw_stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let success = output.status.success();

                let stdout = if standalone {
                    raw_stdout
                } else {
                    extract_after_marker(&raw_stdout, &marker)
                };

                if success && !standalone {
                    let mut state = self.state.lock().await;
                    if !new_items.is_empty() {
                        state.items.push(new_items);
                    }
                    if !new_stmts.trim().is_empty() {
                        state.stmts.push(new_stmts);
                    }
                }

                let session_code = if standalone {
                    code.to_string()
                } else {
                    self.current_session_code().await
                };

                RunOutcome {
                    result: ExecutionResult {
                        stdout,
                        stderr,
                        success,
                        duration_ms,
                    },
                    session_code,
                }
            }
            Ok(Err(err)) => RunOutcome {
                result: ExecutionResult {
                    stdout: String::new(),
                    stderr: format!("Failed to invoke cargo: {err}"),
                    success: false,
                    duration_ms,
                },
                session_code: self.current_session_code().await,
            },
            Err(_) => RunOutcome {
                result: ExecutionResult {
                    stdout: String::new(),
                    stderr: format!(
                        "Execution timed out after {} seconds.",
                        self.timeout.as_secs()
                    ),
                    success: false,
                    duration_ms,
                },
                session_code: self.current_session_code().await,
            },
        }
    }

    /// Lists dependencies currently declared in `.crabpad_tmp/Cargo.toml`.
    pub async fn list_deps(&self) -> Vec<DependencySpec> {
        let _guard = self.lock.lock().await;
        let cargo_toml_path = self.workspace_dir.join("Cargo.toml");
        let Ok(content) = fs::read_to_string(&cargo_toml_path).await else {
            return Vec::new();
        };
        parse_dependencies_from_toml(&content)
    }

    /// Adds (or updates) a Cargo dependency in `.crabpad_tmp/Cargo.toml` and precompiles it.
    ///
    /// Accepts `rand = "0.8"`, `:dep rand = "0.8"`,
    /// `serde = { version = "1", features = ["derive"] }`, or bare `rand`.
    pub async fn add_dep(&self, raw_spec: &str) -> ExecutionResult {
        let start = Instant::now();
        let (name, value) = match parse_dep_input(raw_spec) {
            Ok(p) => p,
            Err(msg) => {
                return ExecutionResult {
                    stdout: String::new(),
                    stderr: msg,
                    success: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                };
            }
        };

        let _guard = self.lock.lock().await;
        if let Err(err) = self.ensure_workspace().await {
            return ExecutionResult {
                stdout: String::new(),
                stderr: format!("Failed to prepare temporary workspace: {err}"),
                success: false,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }

        let cargo_toml_path = self.workspace_dir.join("Cargo.toml");
        let original_toml = match fs::read_to_string(&cargo_toml_path).await {
            Ok(text) => text,
            Err(err) => {
                return ExecutionResult {
                    stdout: String::new(),
                    stderr: format!("Failed to read Cargo.toml: {err}"),
                    success: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                };
            }
        };

        let main_rs = self.workspace_dir.join("src").join("main.rs");
        if !fs::try_exists(&main_rs).await.unwrap_or(false) {
            let _ = fs::write(&main_rs, "fn main() {}\n").await;
        }

        let dep_timeout = self.timeout.max(Duration::from_secs(120));

        if value.is_none() {
            let mut add_cmd = Command::new("cargo");
            add_cmd
                .arg("add")
                .arg(&name)
                .arg("--color")
                .arg("never")
                .current_dir(&self.workspace_dir)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            match timeout(dep_timeout, add_cmd.output()).await {
                Ok(Ok(output)) if output.status.success() => {}
                Ok(Ok(output)) => {
                    let _ = fs::write(&cargo_toml_path, &original_toml).await;
                    return ExecutionResult {
                        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                        success: false,
                        duration_ms: start.elapsed().as_millis() as u64,
                    };
                }
                Ok(Err(err)) => {
                    let _ = fs::write(&cargo_toml_path, &original_toml).await;
                    return ExecutionResult {
                        stdout: String::new(),
                        stderr: format!("Failed to invoke cargo add: {err}"),
                        success: false,
                        duration_ms: start.elapsed().as_millis() as u64,
                    };
                }
                Err(_) => {
                    let _ = fs::write(&cargo_toml_path, &original_toml).await;
                    return ExecutionResult {
                        stdout: String::new(),
                        stderr: format!(
                            "Adding dependency '{name}' timed out after {} seconds.",
                            dep_timeout.as_secs()
                        ),
                        success: false,
                        duration_ms: start.elapsed().as_millis() as u64,
                    };
                }
            }
        } else {
            let updated = upsert_dependency_toml(&original_toml, &name, value.as_deref().unwrap());
            if let Err(err) = fs::write(&cargo_toml_path, updated).await {
                return ExecutionResult {
                    stdout: String::new(),
                    stderr: format!("Failed to update Cargo.toml: {err}"),
                    success: false,
                    duration_ms: start.elapsed().as_millis() as u64,
                };
            }
        }

        let mut check_cmd = Command::new("cargo");
        check_cmd
            .arg("check")
            .arg("--quiet")
            .arg("--color")
            .arg("never")
            .current_dir(&self.workspace_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let output_result = timeout(dep_timeout, check_cmd.output()).await;
        let duration_ms = start.elapsed().as_millis() as u64;

        match output_result {
            Ok(Ok(output)) if output.status.success() => ExecutionResult {
                stdout: format!("Added and compiled '{name}'."),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                success: true,
                duration_ms,
            },
            Ok(Ok(output)) => {
                let _ = fs::write(&cargo_toml_path, &original_toml).await;
                ExecutionResult {
                    stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                    success: false,
                    duration_ms,
                }
            }
            Ok(Err(err)) => {
                let _ = fs::write(&cargo_toml_path, &original_toml).await;
                ExecutionResult {
                    stdout: String::new(),
                    stderr: format!("Failed to invoke cargo check: {err}"),
                    success: false,
                    duration_ms,
                }
            }
            Err(_) => {
                let _ = fs::write(&cargo_toml_path, &original_toml).await;
                ExecutionResult {
                    stdout: String::new(),
                    stderr: format!(
                        "Compiling dependency '{name}' timed out after {} seconds.",
                        dep_timeout.as_secs()
                    ),
                    success: false,
                    duration_ms,
                }
            }
        }
    }

    /// Removes a dependency by crate name from `.crabpad_tmp/Cargo.toml`.
    pub async fn remove_dep(&self, name: &str) -> Result<(), String> {
        let trimmed = name.trim();
        if !is_valid_crate_name(trimmed) {
            return Err("Invalid crate name.".to_string());
        }

        let _guard = self.lock.lock().await;
        let cargo_toml_path = self.workspace_dir.join("Cargo.toml");
        if !fs::try_exists(&cargo_toml_path).await.unwrap_or(false) {
            return Ok(());
        }

        let original = fs::read_to_string(&cargo_toml_path)
            .await
            .map_err(|err| format!("Failed to read Cargo.toml: {err}"))?;

        let updated = remove_dependency_toml(&original, trimmed);
        fs::write(&cargo_toml_path, updated)
            .await
            .map_err(|err| format!("Failed to update Cargo.toml: {err}"))?;
        Ok(())
    }

    /// Clears all cross-cell session state and removes `.crabpad_tmp/`.
    pub async fn reset(&self) -> io::Result<()> {
        let _guard = self.lock.lock().await;
        {
            let mut state = self.state.lock().await;
            state.items.clear();
            state.stmts.clear();
        }
        if fs::try_exists(&self.workspace_dir).await? {
            fs::remove_dir_all(&self.workspace_dir).await?;
        }
        Ok(())
    }

    async fn current_session_code(&self) -> String {
        let state = self.state.lock().await;
        let mut combined = state.items.join("\n\n");
        if !state.stmts.is_empty() {
            if !combined.is_empty() {
                combined.push_str("\n\n");
            }
            combined.push_str(&state.stmts.join("\n"));
        }
        combined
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

fn build_session_source(
    prev_items: &[String],
    prev_stmts: &[String],
    new_items: &str,
    new_stmts: &str,
    marker: &str,
) -> String {
    let mut out = String::from("#![allow(unused_variables, unused_mut, dead_code, unused_imports)]\n");
    for item in prev_items {
        out.push_str(item);
        out.push('\n');
    }
    if !new_items.is_empty() {
        out.push_str(new_items);
        out.push('\n');
    }
    out.push_str("fn main() {\n");
    for stmt in prev_stmts {
        out.push_str(stmt);
        out.push('\n');
    }
    out.push_str(&format!("println!(\"{marker}\");\n"));
    if !new_stmts.trim().is_empty() {
        out.push_str(new_stmts);
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

fn extract_after_marker(raw_stdout: &str, marker: &str) -> String {
    if let Some(pos) = raw_stdout.find(marker) {
        let after = &raw_stdout[pos + marker.len()..];
        after.strip_prefix('\n').unwrap_or(after).to_string()
    } else {
        raw_stdout.to_string()
    }
}

/// Splits a cell's source into top-level items (which belong outside `fn main()`)
/// and executable statements (which belong inside `fn main()`).
fn split_items_and_stmts(code: &str) -> (String, String) {
    let mut items = Vec::new();
    let mut stmts = Vec::new();
    let mut pending_attr: Vec<&str> = Vec::new();
    let mut in_item = false;
    let mut brace_depth: i32 = 0;

    for line in code.lines() {
        let trimmed = line.trim();

        if in_item {
            items.push(line);
            brace_depth += brace_delta(line);
            if brace_depth <= 0 && (trimmed.ends_with('}') || trimmed.ends_with(';')) {
                in_item = false;
                brace_depth = 0;
            }
            continue;
        }

        if trimmed.starts_with("#[") {
            pending_attr.push(line);
            continue;
        }

        if is_item_start(trimmed) {
            items.append(&mut pending_attr);
            items.push(line);
            let delta = brace_delta(line);
            if delta > 0 || (!trimmed.ends_with(';') && !trimmed.ends_with('}')) {
                in_item = true;
                brace_depth = delta;
            }
            continue;
        }

        if !pending_attr.is_empty() {
            stmts.append(&mut pending_attr);
        }
        stmts.push(line);
    }

    if !pending_attr.is_empty() {
        stmts.append(&mut pending_attr);
    }

    (items.join("\n"), stmts.join("\n"))
}

fn is_item_start(trimmed: &str) -> bool {
    let after_vis = trimmed
        .strip_prefix("pub ")
        .or_else(|| trimmed.strip_prefix("pub(crate) "))
        .unwrap_or(trimmed);
    let after_async = after_vis.strip_prefix("async ").unwrap_or(after_vis);

    after_vis.starts_with("use ")
        || after_vis.starts_with("struct ")
        || after_vis.starts_with("enum ")
        || after_vis.starts_with("trait ")
        || after_vis.starts_with("impl ")
        || after_vis.starts_with("impl<")
        || after_vis.starts_with("type ")
        || after_vis.starts_with("const ")
        || after_vis.starts_with("static ")
        || after_vis.starts_with("mod ")
        || after_async.starts_with("fn ")
}

fn brace_delta(line: &str) -> i32 {
    let mut delta = 0;
    let mut in_str = false;
    let mut prev = '\0';
    for ch in line.chars() {
        if !in_str && ch == '/' && prev == '/' {
            break;
        }
        if ch == '"' && prev != '\\' {
            in_str = !in_str;
        } else if !in_str {
            if ch == '{' {
                delta += 1;
            } else if ch == '}' {
                delta -= 1;
            }
        }
        prev = ch;
    }
    delta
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

fn is_valid_crate_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

fn parse_dep_input(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Please enter a crate name, e.g. rand = \"0.8\".".to_string());
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err("Dependency specification must be a single line.".to_string());
    }

    let without_cmd = trimmed
        .strip_prefix(":dep ")
        .or_else(|| trimmed.strip_prefix(":dep\t"))
        .unwrap_or(trimmed)
        .trim();

    if let Some((left, right)) = without_cmd.split_once('=') {
        let name = left.trim();
        let value = right.trim();
        if !is_valid_crate_name(name) {
            return Err(format!("Invalid crate name: '{name}'."));
        }
        if value.is_empty() {
            return Err(format!("Missing version or spec after '=' for '{name}'."));
        }
        let normalized =
            if value.starts_with('"') || value.starts_with('\'') || value.starts_with('{') {
                value.to_string()
            } else {
                format!("\"{value}\"")
            };
        Ok((name.to_string(), Some(normalized)))
    } else {
        if !is_valid_crate_name(without_cmd) {
            return Err(format!(
                "Invalid crate spec '{without_cmd}'. Try e.g. rand = \"0.8\" or serde."
            ));
        }
        Ok((without_cmd.to_string(), None))
    }
}

fn parse_dependencies_from_toml(toml: &str) -> Vec<DependencySpec> {
    let mut deps = Vec::new();
    let mut in_deps = false;

    for line in toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_deps = trimmed == "[dependencies]";
            continue;
        }
        if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((name, value)) = trimmed.split_once('=') {
            let clean_name = name.trim();
            let clean_value = value.trim();
            if is_valid_crate_name(clean_name) && !clean_value.is_empty() {
                deps.push(DependencySpec {
                    name: clean_name.to_string(),
                    spec: format!("{clean_name} = {clean_value}"),
                });
            }
        }
    }

    deps
}

fn upsert_dependency_toml(toml: &str, name: &str, value: &str) -> String {
    let entry = format!("{name} = {value}");
    let mut out = Vec::new();
    let mut in_deps = false;
    let mut saw_deps_section = false;
    let mut replaced = false;

    for line in toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_deps && !replaced {
                out.push(entry.clone());
                replaced = true;
            }
            in_deps = trimmed == "[dependencies]";
            if in_deps {
                saw_deps_section = true;
            }
            out.push(line.to_string());
            continue;
        }

        if in_deps {
            if let Some((lhs, _)) = trimmed.split_once('=') {
                if lhs.trim() == name {
                    out.push(entry.clone());
                    replaced = true;
                    continue;
                }
            }
        }

        out.push(line.to_string());
    }

    if !saw_deps_section {
        if !out.last().is_some_and(|l| l.is_empty()) {
            out.push(String::new());
        }
        out.push("[dependencies]".to_string());
        out.push(entry);
    } else if in_deps && !replaced {
        out.push(entry);
    }

    let mut result = out.join("\n");
    result.push('\n');
    result
}

fn remove_dependency_toml(toml: &str, name: &str) -> String {
    let mut out = Vec::new();
    let mut in_deps = false;

    for line in toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_deps = trimmed == "[dependencies]";
            out.push(line.to_string());
            continue;
        }

        if in_deps {
            if let Some((lhs, _)) = trimmed.split_once('=') {
                if lhs.trim() == name {
                    continue;
                }
            }
        }

        out.push(line.to_string());
    }

    let mut result = out.join("\n");
    result.push('\n');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_items_and_stmts_with_attrs() {
        let code = r#"use std::collections::HashMap;
#[derive(Debug)]
struct Point {
    x: i32,
    y: i32,
}
fn add(a: i32, b: i32) -> i32 {
    a + b
}
let p = Point { x: 1, y: 2 };
println!("{p:?}");"#;

        let (items, stmts) = split_items_and_stmts(code);
        assert!(items.contains("use std::collections::HashMap;"));
        assert!(items.contains("#[derive(Debug)]"));
        assert!(items.contains("struct Point"));
        assert!(items.contains("fn add(a: i32, b: i32) -> i32"));
        assert!(!items.contains("let p = Point"));
        assert!(stmts.contains("let p = Point { x: 1, y: 2 };"));
        assert!(stmts.contains("println!(\"{p:?}\");"));
    }

    #[test]
    fn extracts_stdout_after_marker() {
        let raw = "old output\n__CRABPAD_CELL_START_2__\nnew output\n";
        assert_eq!(
            extract_after_marker(raw, "__CRABPAD_CELL_START_2__"),
            "new output\n"
        );
        assert_eq!(
            extract_after_marker("no marker here\n", "__MISSING__"),
            "no marker here\n"
        );
        assert_eq!(
            extract_after_marker("before\n__M__\n", "__M__"),
            ""
        );
    }

    #[test]
    fn builds_session_source_with_items_and_marker() {
        let src = build_session_source(
            &["struct A;".to_string()],
            &["let x = 1;".to_string()],
            "struct B;",
            "println!(\"{x}\");",
            "__MARK__",
        );
        assert!(src.contains("struct A;"));
        assert!(src.contains("struct B;"));
        assert!(src.contains("let x = 1;\nprintln!(\"__MARK__\");\nprintln!(\"{x}\");"));
    }

    #[test]
    fn detects_fn_main() {
        assert!(!has_fn_main("let x = 1;\n// fn main() {}"));
        assert!(has_fn_main("fn main() {\n    println!(\"hi\");\n}"));
        assert!(has_fn_main("pub fn main() {}"));
        assert!(has_fn_main("async fn main() {}"));
    }

    #[test]
    fn parses_dep_input_variants() {
        assert_eq!(
            parse_dep_input(r#"rand = "0.8""#).unwrap(),
            ("rand".to_string(), Some("\"0.8\"".to_string()))
        );
        assert_eq!(
            parse_dep_input(":dep rand = 0.8").unwrap(),
            ("rand".to_string(), Some("\"0.8\"".to_string()))
        );
        assert_eq!(
            parse_dep_input(r#"serde = { version = "1", features = ["derive"] }"#).unwrap(),
            (
                "serde".to_string(),
                Some(r#"{ version = "1", features = ["derive"] }"#.to_string())
            )
        );
        assert_eq!(parse_dep_input("tokio").unwrap(), ("tokio".to_string(), None));

        assert!(parse_dep_input("").is_err());
        assert!(parse_dep_input("rand = \"0.8\"\n[profile]").is_err());
        assert!(parse_dep_input("bad/crate = \"1.0\"").is_err());
    }

    #[test]
    fn upserts_parses_and_removes_dependencies_toml() {
        let added = upsert_dependency_toml(DEFAULT_CARGO_TOML, "rand", "\"0.8\"");
        assert!(added.contains("rand = \"0.8\""));

        let updated = upsert_dependency_toml(&added, "rand", "\"0.9\"");
        assert!(updated.contains("rand = \"0.9\""));
        assert!(!updated.contains("rand = \"0.8\""));

        let parsed = parse_dependencies_from_toml(&updated);
        assert_eq!(
            parsed,
            vec![DependencySpec {
                name: "rand".to_string(),
                spec: "rand = \"0.9\"".to_string(),
            }]
        );

        let removed = remove_dependency_toml(&updated, "rand");
        assert!(parse_dependencies_from_toml(&removed).is_empty());
    }

    #[tokio::test]
    async fn stateful_session_persists_and_rolls_back_errors() {
        let tmp_dir = PathBuf::from(format!("target/crabpad_exec_test_{}", std::process::id()));
        let exec = RustExecutor::new(&tmp_dir, Duration::from_secs(30));

        let c1 = exec.execute("let x = 10 + 32;\nprintln!(\"x={x}\");").await;
        assert!(c1.result.success, "cell 1 failed: {}", c1.result.stderr);
        assert_eq!(c1.result.stdout, "x=42\n");

        let c2 = exec.execute("println!(\"from2={x}\");").await;
        assert!(c2.result.success, "cell 2 failed: {}", c2.result.stderr);
        assert_eq!(c2.result.stdout, "from2=42\n");

        let bad = exec.execute("let broken =").await;
        assert!(!bad.result.success);

        let c3 = exec.execute("println!(\"still={x}\");").await;
        assert!(c3.result.success, "cell 3 failed: {}", c3.result.stderr);
        assert_eq!(c3.result.stdout, "still=42\n");

        exec.reset().await.unwrap();
        assert!(exec.execute("println!(\"{x}\");").await.result.success == false);
        let _ = fs::remove_dir_all(&tmp_dir).await;
    }
}
