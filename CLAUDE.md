# CLAUDE.md

WaltzGPS: a GTK4 map viewer (Rust, ~4.5k lines) for Tile Map Service / Web-Mercator providers. See `README.md` for features and keybindings.

## Build and test

```bash
sudo apt install curl cargo librust-gtk4-dev   # system deps (GTK4 >= 4.12 via the v4_12 feature)
cargo build --release
cargo test                                     # unit tests live inline in src/ (`#[cfg(test)]`)
cargo build --release --features bench         # adds the --bench-script driver
```

- A plain release build and a `--features bench` build write the same binary; `bench/run.py` refuses to run against one without the driver.
- Run with a throwaway config to avoid touching the real one: `target/release/waltzgps --config /path/to/config.toml`.

## Architecture

- `main.rs`: CLI (clap), config load, `gtk::Application` (flagged `NON_UNIQUE` so several instances can run).
- `config.rs`: TOML config at `~/.config/waltzgps/config.toml` (providers with their mapsets, start position, cache policy). A default file is written on first run.
- `persist.rs`: last viewed position/zoom, kept in `$XDG_STATE_HOME/waltzgps/state.toml`, deliberately separate from config.
- `geo.rs`: Web-Mercator math (lon/lat <-> world pixels, viewport).
- `downloader.rs`: worker thread pool that serves tiles from the disk cache or downloads them by shelling out to the system `curl` (no HTTP/TLS crate on purpose). API-key resolution runs on its own one-off threads so a hanging command can't starve the workers.
- `cache.rs`: on-disk tile cache, `<dir>/<provider>[/<mapset>]/<z>/<x>/<y>.png`, size- and age-based eviction, policy swappable live behind a `Mutex`.
- `texture_cache.rs`: LRU cache of decoded `gdk::Texture`s (capped by `TEXTURE_CAP`).
- `app_state.rs`: shared state, main-thread only (`Rc<RefCell<..>>`).
- `ui/map_view.rs`: custom widget rendering through GSK snapshot (textures, not cairo) plus pan/zoom/pinch handlers. `ui/window.rs`: window assembly, key handling, and the pump that moves tile results from worker threads to the GTK main loop. `ui/preferences.rs`: preferences dialog; `ui/provider_dialog.rs`: modal add/edit dialog for one provider; the `ui/*_field.rs` files: form widgets used by both.
- `bench.rs`: scripted benchmark driver, compiled only with the `bench` feature.

Threading rule: workers never touch GTK. They send raw bytes over an async channel; decoding and texture upload happen on the main loop.

## Benchmarks

`bench/run.py` (needs `weston`, `python3`, `curl`) replays scenarios from `bench/scenarios/*.toml` on a headless weston and reports CPU, memory and frame stats. Details in `bench/README.md`.

- `bench/run.py warm` once to fill `bench/tile-cache/`, then `bench/run.py run`, `show`, `diff <rev>`.
- During `run`, `bench/bin/curl` shadows the real one and fails on any cache miss, which marks the run INVALID; re-run `warm`.
- The driver in `src/bench.rs` calls the same handlers as the GTK controllers (`map_view::drag_update`, `window::handle_key`, ...). If you rename or change their signatures, update `bench.rs`.
- Be gentle with public tile servers; don't warm repeatedly.
- `bench/tile-cache/` and `bench/results/` are gitignored.

## Conventions

- Keep the dependency list small. Prefer std (and `curl`) over new crates; the choice is documented in `Cargo.toml`.
- Doc-comment each module with `//!` explaining the why; follow that style in new modules.
- Config syntax may still change (the README warns users). Use `#[serde(default)]` for new fields so existing config files keep loading.
- The README notes that the project was largely vibe-coded; check assumptions rather than trusting existing comments blindly.
