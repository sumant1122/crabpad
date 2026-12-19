# CrabPad

A lightweight, local-first Jupyter/Colab-style notebook web app for writing and running **Rust** code in your browser.

Powered by an `axum` + `tokio` backend and a single-page dark-mode frontend served at `http://localhost:3000`.

## Features

- **Code & Markdown cells** — add, edit, reorder, and delete cells in a clean dark-mode notebook UI.
- **Rust syntax highlighting** — CodeMirror 5 editor (with graceful offline `<textarea>` fallback).
- **Safe Markdown preview** — rendered with `marked.js` and sanitized via native `Element.setHTML()` / `DOMPurify` fallback.
- **Fast local execution** — compiles and runs cells inside a persistent `.crabpad_tmp/` Cargo workspace with a 30-second timeout and inline `stdout`, `stderr`, and compiler errors.
- **Snippet-friendly** — write a full `fn main()` or a quick snippet; bare snippets are automatically wrapped in `fn main() { ... }`.
- **Save, Load, Export & Import** — persist notebooks as `.crabpad.json` both on the server and via browser file download/upload.
- **Swappable execution engine** — isolated in `src/executor.rs` so it can later be swapped for stateful cross-cell execution (e.g. `evcxr`).

## Quick Start

```sh
git clone https://github.com/sumant1122/crabpad.git
cd crabpad
cargo run
```

Then open [http://localhost:3000](http://localhost:3000) in your browser.

> First cell execution warms `.crabpad_tmp/target`; subsequent runs are much faster.

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Shift + Enter` | Run the current cell (or render Markdown) and move to the next cell |
| `Ctrl/Cmd + S` | Save the notebook to `<name>.crabpad.json` |
| Double-click Markdown | Switch a rendered Markdown cell back to edit mode |

## Example Notebooks

Ready-to-import starter notebooks live in [`examples/`](examples/). Click **Import** in the CrabPad toolbar to try any of them:

| Notebook | Covers |
| --- | --- |
| `examples/01-hello-rust.crabpad.json` | Printing, variables, mutability, loops, and functions |
| `examples/02-iterators-and-closures.crabpad.json` | `filter`/`map`/`collect`, `fold`, and closures |
| `examples/03-structs-enums-and-matching.crabpad.json` | Structs, `impl` blocks, enums, and exhaustive `match` |
| `examples/04-error-handling.crabpad.json` | `Option`, `Result`, custom error enums, and `?` |

## API Endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/` | Serves the single-page frontend (`static/index.html`) |
| `POST` | `/api/run` | Accepts `{ "code": "..." }`, returns `{ "stdout", "stderr", "success", "duration_ms" }` |
| `POST` | `/api/reset` | Clears the temporary `.crabpad_tmp/` workspace |
| `POST` | `/api/save` | Saves `{ "name"?, "notebook" }` to `<name>.crabpad.json` |
| `GET` | `/api/load` | Loads `<name>.crabpad.json` (optional `?name=...` query parameter) |

## Project Structure

```text
crabpad/
├── Cargo.toml
├── src/
│   ├── main.rs        # Axum server, static serving, and API routes
│   └── executor.rs    # Isolated Rust code executor (.crabpad_tmp/)
├── static/
│   └── index.html     # Dark-mode notebook frontend
└── examples/          # Importable .crabpad.json example notebooks
```

## Contributing

Contributions are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md) for how to get started.

## License

Licensed under the [MIT License](LICENSE).
