<div align="center">

# CrabPad

**A local-first, interactive notebook for learning Rust with a live type inspector and Stack/Heap ownership visualizer.**

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2021_Edition-orange.svg)](https://www.rust-lang.org/)
[![Axum](https://img.shields.io/badge/Backend-Axum_0.8_%2B_Tokio-informational.svg)](https://github.com/tokio-rs/axum)
[![Zero Extra Installs](https://img.shields.io/badge/Setup-cargo_run-success.svg)](#quick-start)

</div>

---

CrabPad gives you a clean, dark-mode Jupyter/Colab-style notebook right on `http://localhost:3000` — with **no separate kernel install**. Clone the repo, run `cargo run`, and start experimenting with Rust immediately.

## Demo

<p align="center">
  <a href="assets/crabpad_demo.mov">
    <video src="assets/crabpad_demo.mov" controls muted playsinline width="100%"></video>
  </a>
</p>

## Highlights

- **Stateful cross-cell execution** — variables, `use` imports, structs, enums, functions, and Cargo crates stay alive across cells until you click **Reset**. Only the current cell's stdout is shown, and failed cells never poison earlier state.
- **External crates bar** — add dependencies directly from the collapsible **Dependencies** bar (e.g., `rand = "0.8"`, `:dep serde = { version = "1", features = ["derive"] }`, or bare `tokio`). Crates are precompiled with `cargo check` and automatically rolled back on error.
- **Live Variable & Type Inspector** — toggle the right-hand **Inspector** sidebar to view active bindings with inferred types and color-coded **Stack**, **Heap**, and **Borrow** badges.
- **Stack vs. Heap / Move Visualizer** — switch to **Memory View** for an interactive SVG diagram showing Stack `ptr | len | cap` boxes, Heap allocations, ownership moves (`Moved → new_owner`), and dashed immutable/mutable borrow arrows.
- **Polished notebook UX** — CodeMirror 5 with Rust syntax highlighting (plus offline `<textarea>` fallback), safe Markdown rendering (`marked.js` + `Element.setHTML()` / `DOMPurify` fallback), inline `stdout` / `stderr`, and `.crabpad.json` Save, Load, Export, and Import.
- **Zero-install design** — built with just `axum`, `tokio`, `serde`, and `serde_json`. Compiles in under a second after the first dependency build.

## Quick Start

```sh
git clone https://github.com/sumant1122/crabpad.git
cd crabpad
cargo run
```

Open [http://localhost:3000](http://localhost:3000) in your browser.

> **Tip:** Click **Inspector → Try Ownership Demo** to immediately run a cell with a `String` move, a `Vec<i32>` borrow, and a `Copy` integer and see them visualized in **Memory View**.

## Adding External Crates

Open the **Dependencies** bar above the notebook and enter any Cargo spec:

```toml
rand = "0.8"
serde = { version = "1", features = ["derive"] }
:dep chrono = "0.4"
tokio
```

Loaded crates appear as removable chips. CrabPad validates crate names, updates `.crabpad_tmp/Cargo.toml`, precompiles with `cargo check`, and rolls back automatically if a crate fails to resolve or compile.

## Example Notebooks

Ready-to-import notebooks live in [`examples/`](examples/). Click **Import** in the toolbar to open any of them:

| Notebook | Topics |
| --- | --- |
| [`examples/01-hello-rust.crabpad.json`](examples/01-hello-rust.crabpad.json) | Printing, variables, mutability, loops, and functions |
| [`examples/02-iterators-and-closures.crabpad.json`](examples/02-iterators-and-closures.crabpad.json) | `filter`/`map`/`collect`, `fold`, and closures |
| [`examples/03-structs-enums-and-matching.crabpad.json`](examples/03-structs-enums-and-matching.crabpad.json) | Structs, `impl` blocks, enums, and exhaustive `match` |
| [`examples/04-error-handling.crabpad.json`](examples/04-error-handling.crabpad.json) | `Option`, `Result`, custom error enums, and `?` |

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Shift + Enter` | Run the current cell (or render Markdown) and advance |
| `Ctrl/Cmd + S` | Save notebook to `<name>.crabpad.json` |
| Double-click Markdown | Switch a rendered Markdown cell back to edit mode |

## API Reference

| Method | Endpoint | Description |
| --- | --- | --- |
| `GET` | `/` | Serves the single-page frontend (`static/index.html`) |
| `POST` | `/api/run` | Runs `{ "code": "..." }` in the stateful session; returns `stdout`, `stderr`, `success`, `duration_ms`, `vars`, and `events` |
| `GET` | `/api/vars` | Returns the latest inspected `vars` and ownership `events` |
| `GET` | `/api/deps` | Lists Cargo dependencies configured in `.crabpad_tmp/Cargo.toml` |
| `POST` | `/api/deps` | Adds and precompiles `{ "spec": "..." }`; rolls back on error |
| `DELETE` | `/api/deps/{name}` | Removes a crate from `.crabpad_tmp/Cargo.toml` |
| `POST` | `/api/reset` | Clears session state, inspector bindings, and `.crabpad_tmp/` |
| `POST` | `/api/save` | Saves `{ "name"?, "notebook" }` to `<name>.crabpad.json` |
| `GET` | `/api/load` | Loads `<name>.crabpad.json` (optional `?name=...`) |

## Project Structure

```text
crabpad/
├── Cargo.toml
├── src/
│   ├── main.rs        # Axum server, routes, and notebook persistence
│   ├── executor.rs    # Stateful .crabpad_tmp/ Cargo runner & crate manager
│   └── inspector.rs   # Type classifier, binding analyzer, & move/borrow events
├── static/
│   └── index.html     # Dark-mode notebook UI, Inspector Sidebar, & Memory View
└── examples/          # Importable .crabpad.json starter notebooks
```

## Development & Tests

Run the unit and integration test suite:

```sh
cargo test
```

Edits to `static/index.html` are picked up on browser refresh without recompiling.

## Contributing

Contributions, bug reports, and new example notebooks are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

## License

Licensed under the [MIT License](LICENSE).
