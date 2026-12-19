# Contributing to CrabPad

Thanks for considering contributing to CrabPad!

## Local Development

1. Fork the repository and create a branch for your change.
2. Run the app locally:
   ```sh
   cargo run
   ```
   Changes to `static/index.html` are picked up on browser refresh without recompiling.
3. Verify your changes compile cleanly:
   ```sh
   cargo check
   ```
4. Open a pull request with a clear description of what changed and why.

## Ideas for Contributions

- Stateful cross-cell execution using `evcxr` inside `src/executor.rs`
- Per-cell dependency configuration (`Cargo.toml` snippets)
- Additional example notebooks in `examples/`
- Keyboard navigation and accessibility improvements in `static/index.html`

## Reporting Issues

Please open an issue with steps to reproduce, your OS and `rustc --version` output, and any relevant error messages.
