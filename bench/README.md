# WaltzGPS benchmarks

Repeatable performance tests. Each scenario starts WaltzGPS on a private
headless weston, replays scripted input, and reports CPU and memory usage
together with rendering statistics.

## Requirements

* `weston` (headless backend and kiosk shell), `python3`, `curl`
* A build with the benchmark driver:

```bash
cargo build --release --features bench    # or pass --build to run.py
```

A plain `cargo build --release` overwrites the same binary without the
driver. `run.py` detects this and refuses to run.

## Usage

```bash
bench/run.py list                 # available scenarios
bench/run.py warm                 # download the tiles every scenario needs (once)
bench/run.py run                  # measure all scenarios, 5 runs each
bench/run.py run pan zoom_pinch --repeat 10
bench/run.py show                 # table of the latest results (or: show <dir>, show HEAD~3)
bench/run.py diff HEAD^           # clean run of HEAD^ vs the latest results
bench/run.py diff v0.1 main -s pan --all-metrics
bench/run.py run --compare HEAD   # measure, then diff against HEAD's results
bench/run.py warm --scale 2 && bench/run.py run --scale 2  # HiDPI
bench/run.py run --gsk-renderer cairo                      # pin the GTK renderer
```

Results are written to `bench/results/<timestamp>/`, with one JSON file per
scenario (every run plus the medians and stdevs) and a `summary.json`. A
summary table is printed at the end. `run` exits non-zero if any run was
invalid.

## Comparing results

`show [SPEC]` and `diff A [B]` take a *SPEC*, which can be:

* a results directory, as a path or a name under `bench/results` (`20261110-015024`);
* `latest`, the newest results (the default for `show` and for `diff`'s B);
* a git revision (`HEAD^`, a sha, a branch or tag). This means the newest
  results recorded on that exact commit **with a clean working tree**.
  `diff` also requires them to come from the same setup as the other side:
  CPU model, CPU count, kernel, weston version, output size, scale and
  renderers. If nothing matches, it lists the candidates and why each was
  rejected. `--ignore-env` lifts the setup check.

To get results for an older commit:

```bash
git switch --detach HEAD~5 && bench/run.py run && git switch -
bench/run.py diff HEAD~5
```

`diff` prints the median ± stdev of each metric for A and B, and the change.
A change smaller than two combined stdevs (or under 2%) is marked `~` (noise).
Larger changes are `better` or `worse` (lower is better), or `changed` for
metrics such as `frames` that just follow from the script. Results recorded
before commits were tracked can still be compared by directory.

## No network during measurements

Tiles come from a persistent disk cache in `bench/tile-cache/`, which is
gitignored and reused across sessions. The benchmark config sets no size or
age limit, so nothing is ever evicted.

* `warm` runs each scenario slowly, waiting for downloads to finish after
  every event. It then repeats a full-speed pass until that pass misses
  nothing. A stamp file per scenario (and per output size and scale) makes
  later `warm` calls no-ops until the scenario or `config.toml` changes.
* During `run`, `bench/bin/curl` comes first on `PATH`. Every call to it is a
  cache miss: it is logged and fails, and the run is marked **INVALID**. If
  that happens, run `warm` again.

Please be gentle with the public tile servers ([OSM tile usage
policy](https://operations.osmfoundation.org/policies/tiles/)). Warming all
scenarios downloads a few hundred tiles, once.

## Metrics

All timings use `CLOCK_MONOTONIC`, so the app's events and the harness's
`/proc` samples line up.

| Column | Meaning |
|---|---|
| ready ms | process spawn → first frame painted with no tile downloads pending |
| start cpu | app CPU seconds from spawn to the end of `[[setup]]` |
| run cpu s / cpu % | app CPU seconds (utime+stime) during the `run` phase, and as % of one core |
| peak % | highest CPU % between two samples (50 ms) during `run` |
| weston s | compositor CPU seconds during `run` (software compositing ends up here) |
| frames | frames painted during `run` |
| frame p50/p95 | µs from frame-clock before-paint to after-paint (snapshot + GSK render) |
| snap p95 | µs spent in `MapArea::snapshot` |
| rss MB | peak RSS of the app |

The JSON files also include frame intervals, tile decode times, tiles decoded,
texture count, bytes read, thread count, and user/sys split.

One discarded run per scenario comes first (`--warmup-runs`) so the page cache
is warm. Treat differences smaller than the stdev as noise, and compare only
results from the same machine and `--gsk-renderer`.

## Scenarios

Scenarios live in `bench/scenarios/*.toml`. `[[setup]]` steps run once, inside
the `startup` phase. The `[[steps]]` list then runs `repeat` times in the
`run` phase. Top-level keys such as `repeat` must come before the first
`[[…]]` table.

| action | fields |
|---|---|
| `goto` | `lon`, `lat`, `zoom`, `provider` (optional index), `mapset` (index, default 0) |
| `drag` | `dx`, `dy` (px), `duration_ms` |
| `scroll` | `dy` (per event; −1 = one notch in), `count`, `interval_ms`, `x`, `y` (pointer, default centre) |
| `resize` | `width`, `height`, `duration_ms`: resize the window gradually (needs `window`) |
| `pinch` | `scale_to` (2 = one level in), `duration_ms`; released at the end |
| `key` | `name` (GDK name: `Left`, `i`, `2`, …), `count`, `interval_ms` |
| `provider` | `index`, `mapset` (index, default 0) |
| `wait` | `ms` |
| `settle` | `timeout_ms` (optional): wait until no downloads are pending |
| `mark` | `name`: start a new phase, reported separately |

Scenarios normally run fullscreen at `--size` (weston's kiosk shell). A
top-level `window = [W, H]` instead runs the app as a floating W×H window under
the desktop shell, on an output of `output = [W, H]` (default 1920×1200). The
window can then be resized; see `resize.toml`.

The driver (`src/bench.rs`) calls the same functions as the GTK input
controllers (`map_view::drag_update`, `scroll`, `pinch_scale`, …,
`window::handle_key`). Only GTK's own gesture recognition is not exercised.
