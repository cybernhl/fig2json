# fig2json-ui

Pure Rust desktop UI (egui/eframe) for fig2json. Operation console:
pick or drag-drop a `.fig` file (or an existing index bundle directory),
choose platforms / scale / rem-base / exclude-candidates, run
unpack + emit, see the report, open the output directory.

All conversion logic is the `fig2json` core crate shared with the CLI;
this crate is only the shell.

Headless: `fig2json-ui <in.fig|bundle-dir> <outdir>` runs the same
pipeline without opening a window.

Build: `cargo build --release` in this directory.
CI (`.github/workflows/ui.yml`) builds macOS (.app, ad-hoc signed and
verified), Windows and Linux artifacts.
