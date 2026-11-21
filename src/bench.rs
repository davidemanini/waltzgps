//! Scripted benchmark driver (only built with the `bench` cargo feature).
//!
//! Replays a scenario file through the same handler functions the GTK input
//! controllers call (see `ui::map_view` and `ui::window::handle_key`), and
//! reports rendering statistics as JSON lines on stdout for `bench/run.py`.
//!
//! A scenario is TOML: an optional `[[setup]]` list run once, then a
//! `[[steps]]` list run `repeat` times. Each step is a table with an `action`
//! key; see [`Step`]. Timestamps (`t`, in µs) are `CLOCK_MONOTONIC`, so the
//! harness can line them up with its own `/proc` samples.
//!
//! The run is split into phases: `startup` (process start until setup is
//! done), `run` (the repeated steps) and any extra phases opened by `mark`
//! steps. Each phase is reported with its own statistics.

use crate::ui::map_view;
use crate::ui::window::{self, UiHandles};
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Driver tick while a continuous gesture (drag, pinch) is in progress:
/// roughly the event rate of a 125 Hz mouse.
const GESTURE_TICK_MS: u64 = 8;
/// Poll interval while waiting for the download queue to drain.
const SETTLE_POLL_MS: u64 = 30;
/// Consecutive empty-queue polls required before a view counts as settled.
const SETTLE_POLLS: u32 = 3;

#[derive(Debug, Deserialize)]
struct Script {
    #[serde(default)]
    setup: Vec<Step>,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default = "one")]
    repeat: u32,
    /// Initial window size, for scenarios run as a floating window.
    window: Option<(i32, i32)>,
}

fn one() -> u32 {
    1
}

fn default_interval() -> u64 {
    100
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Step {
    /// Jump to a position (and optionally a provider/mapset) instantly.
    Goto {
        lon: f64,
        lat: f64,
        zoom: u8,
        provider: Option<usize>,
        #[serde(default)]
        mapset: usize,
    },
    /// Drag the map by (`dx`, `dy`) screen px over `duration_ms`.
    Drag { dx: f64, dy: f64, duration_ms: u64 },
    /// `count` wheel events of `dy` each, with the pointer at (`x`, `y`)
    /// (defaults to the viewport centre).
    Scroll {
        dy: f64,
        #[serde(default = "one")]
        count: u32,
        #[serde(default = "default_interval")]
        interval_ms: u64,
        x: Option<f64>,
        y: Option<f64>,
    },
    /// Resize the window from its current size to `width`×`height` over
    /// `duration_ms`, like dragging a window corner. Needs a floating window
    /// (`window = [W, H]` in the scenario, see bench/README.md).
    Resize { width: i32, height: i32, duration_ms: u64 },
    /// Pinch from scale 1 to `scale_to` over `duration_ms`, then release.
    Pinch { scale_to: f64, duration_ms: u64 },
    /// `count` presses of the key named `name` (GDK key name, e.g. "Left").
    Key {
        name: String,
        #[serde(default = "one")]
        count: u32,
        #[serde(default = "default_interval")]
        interval_ms: u64,
    },
    /// Switch to the provider at zero-based `index` (and its zero-based
    /// `mapset`, default 0).
    Provider {
        index: usize,
        #[serde(default)]
        mapset: usize,
    },
    /// Do nothing for `ms`.
    Wait { ms: u64 },
    /// Wait until every requested tile has arrived.
    Settle {
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// Close the current phase and start a new one called `name`.
    Mark { name: String },
}

/// Load `path` and start replaying it once the main loop is running.
/// With `warmup`, the driver waits for the download queue to drain after
/// every discrete event, so a single slow run fetches every tile the
/// scenario can touch into the disk cache.
pub fn start(app: &gtk::Application, ui: UiHandles, path: &Path, warmup: bool) {
    let script: Script = match std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| toml::from_str(&text).map_err(|e| e.to_string()))
    {
        Ok(script) => script,
        Err(e) => {
            eprintln!("bench: cannot load {}: {e}", path.display());
            std::process::exit(2);
        }
    };

    if let Some((w, h)) = script.window {
        ui.window.set_default_size(w, h);
    }

    let mut steps = script.setup;
    steps.push(Step::Mark { name: "run".into() });
    for _ in 0..script.repeat {
        steps.extend(script.steps.iter().cloned());
    }

    emit(&format!(r#"{{"ev":"start","t":{},"warmup":{warmup}}}"#, glib::monotonic_time()));
    STATS.with(|s| s.borrow_mut().begin_phase("startup"));
    install_frame_hooks(&ui);

    let driver = Rc::new(RefCell::new(Driver {
        app: app.clone(),
        ui,
        steps,
        idx: 0,
        warmup,
        progress: Progress::default(),
        pending_settle: None,
    }));
    schedule(driver, 0);
}

// --- Statistics ----------------------------------------------------------

/// Statistics for the current phase. Main-thread only.
#[derive(Default)]
struct Stats {
    phase: String,
    phase_t0: i64,
    /// Widget `snapshot()` durations, µs.
    snapshot_us: Vec<u64>,
    /// Frame-clock before-paint → after-paint durations, µs.
    frame_work_us: Vec<u64>,
    /// Intervals between consecutive painted frames, µs.
    frame_interval_us: Vec<u64>,
    last_paint: Option<i64>,
    before_paint: Option<i64>,
    /// Tile decode durations (successful decodes only), µs.
    decode_us: Vec<u64>,
    tiles_ok: u64,
    /// Fetches that returned no data (cache miss and download failed).
    tiles_failed: u64,
    /// Fetched bytes that would not decode.
    tiles_bad: u64,
    ready: bool,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

impl Stats {
    fn begin_phase(&mut self, name: &str) {
        let ready = self.ready;
        *self = Stats { phase: name.into(), phase_t0: glib::monotonic_time(), ready, ..Stats::default() };
    }

    /// Report the current phase as one JSON line.
    fn end_phase(&mut self, textures: usize, size: (i32, i32)) {
        let t1 = glib::monotonic_time();
        emit(&format!(
            concat!(
                r#"{{"ev":"phase","name":"{}","t0":{},"t1":{},"frames":{},"#,
                r#""frame_work_us":{},"frame_interval_us":{},"snapshot_us":{},"decode_us":{},"#,
                r#""tiles_ok":{},"tiles_failed":{},"tiles_bad":{},"textures":{},"size":[{},{}]}}"#
            ),
            self.phase,
            self.phase_t0,
            t1,
            self.frame_work_us.len(),
            summary(&mut self.frame_work_us),
            summary(&mut self.frame_interval_us),
            summary(&mut self.snapshot_us),
            summary(&mut self.decode_us),
            self.tiles_ok,
            self.tiles_failed,
            self.tiles_bad,
            textures,
            size.0,
            size.1,
        ));
    }
}

/// `{"n":…,"mean":…,"p50":…,"p95":…,"max":…}` of `v` (sorted in place).
fn summary(v: &mut [u64]) -> String {
    if v.is_empty() {
        return r#"{"n":0}"#.into();
    }
    v.sort_unstable();
    let pct = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    let mean = v.iter().sum::<u64>() as f64 / v.len() as f64;
    format!(
        r#"{{"n":{},"mean":{:.1},"p50":{},"p95":{},"max":{}}}"#,
        v.len(),
        mean,
        pct(0.5),
        pct(0.95),
        v[v.len() - 1]
    )
}

fn emit(line: &str) {
    println!("{line}");
}

/// Times one `MapArea::snapshot` call (recorded on drop).
pub struct SnapshotTimer(Instant);

impl SnapshotTimer {
    pub fn start() -> Self {
        SnapshotTimer(Instant::now())
    }
}

impl Drop for SnapshotTimer {
    fn drop(&mut self) {
        let us = self.0.elapsed().as_micros() as u64;
        STATS.with(|s| s.borrow_mut().snapshot_us.push(us));
    }
}

/// Times one tile decode in the result pump.
pub struct DecodeTimer {
    start: Instant,
    had_data: bool,
}

impl DecodeTimer {
    pub fn start(had_data: bool) -> Self {
        DecodeTimer { start: Instant::now(), had_data }
    }

    pub fn finish(self, decoded: bool) {
        let us = self.start.elapsed().as_micros() as u64;
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            match (self.had_data, decoded) {
                (false, _) => s.tiles_failed += 1,
                (true, false) => s.tiles_bad += 1,
                (true, true) => {
                    s.tiles_ok += 1;
                    s.decode_us.push(us);
                }
            }
        });
    }
}

/// Hook the window's frame clock to time frames, and report the first frame
/// after which nothing is left to download (`ready`).
fn install_frame_hooks(ui: &UiHandles) {
    let hook = {
        let state = ui.state.clone();
        move |fc: gdk::FrameClock| {
            fc.connect_before_paint(|_| {
                STATS.with(|s| s.borrow_mut().before_paint = Some(glib::monotonic_time()));
            });
            let state = state.clone();
            fc.connect_after_paint(move |_| {
                let now = glib::monotonic_time();
                let (inflight, textures) = {
                    let st = state.borrow();
                    (st.inflight.len(), st.textures.len())
                };
                STATS.with(|s| {
                    let mut s = s.borrow_mut();
                    if let Some(t) = s.before_paint.take() {
                        s.frame_work_us.push((now - t) as u64);
                    }
                    if let Some(t) = s.last_paint.replace(now) {
                        s.frame_interval_us.push((now - t) as u64);
                    }
                    if !s.ready && inflight == 0 && textures > 0 {
                        s.ready = true;
                        emit(&format!(r#"{{"ev":"ready","t":{now},"textures":{textures}}}"#));
                    }
                });
            });
        }
    };
    match ui.window.frame_clock() {
        Some(fc) => hook(fc),
        None => {
            ui.window.connect_realize(move |w| {
                if let Some(fc) = w.frame_clock() {
                    hook(fc);
                }
            });
        }
    }
}

// --- Driver --------------------------------------------------------------

struct Driver {
    app: gtk::Application,
    ui: UiHandles,
    steps: Vec<Step>,
    idx: usize,
    warmup: bool,
    progress: Progress,
    /// A settle inserted (in warmup mode) before the driver may continue.
    pending_settle: Option<Progress>,
}

/// Per-step progress, reset whenever a step completes.
#[derive(Default, Clone)]
struct Progress {
    started: Option<i64>,
    /// Discrete events sent so far.
    sent: u32,
    last_sent: i64,
    empty_polls: u32,
    /// Window size when a resize step started.
    from_size: Option<(i32, i32)>,
}

enum Poll {
    /// The step is finished; move on immediately.
    Done,
    /// Call again in this many milliseconds.
    Again(u64),
}

fn schedule(driver: Rc<RefCell<Driver>>, delay_ms: u64) {
    glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
        let next = driver.borrow_mut().advance();
        if let Some(delay) = next {
            schedule(driver, delay);
        }
    });
}

impl Driver {
    /// Run steps until one needs time to pass. Returns the delay before the
    /// next call, or `None` once the script is finished.
    fn advance(&mut self) -> Option<u64> {
        loop {
            if let Some(mut p) = self.pending_settle.take() {
                match self.settle(&mut p, 60_000) {
                    Poll::Done => {}
                    Poll::Again(ms) => {
                        self.pending_settle = Some(p);
                        return Some(ms);
                    }
                }
            }
            let Some(step) = self.steps.get(self.idx).cloned() else {
                self.finish();
                return None;
            };
            let now = glib::monotonic_time();
            let started = *self.progress.started.get_or_insert(now);
            match self.run_step(&step, now, started) {
                Poll::Done => {
                    self.idx += 1;
                    self.progress = Progress::default();
                    if self.warmup {
                        self.pending_settle = Some(Progress::default());
                    }
                }
                Poll::Again(ms) => return Some(ms),
            }
        }
    }

    fn run_step(&mut self, step: &Step, now: i64, started: i64) -> Poll {
        let ui = &self.ui;
        let elapsed_ms = (now - started) as f64 / 1000.0;
        match step {
            Step::Goto { lon, lat, zoom, provider, mapset } => {
                if let Some(idx) = provider {
                    activate_layer(ui, *idx, *mapset);
                }
                {
                    let mut st = ui.state.borrow_mut();
                    st.map.center_lon = *lon;
                    st.map.center_lat = *lat;
                    st.map.zoom = (*zoom).min(st.max_zoom());
                    st.map.zoom_frac = 0.0;
                    st.inflight.clear();
                }
                ui.downloader.clear_queue();
                ui.area.queue_draw();
                Poll::Done
            }
            Step::Drag { dx, dy, duration_ms } => {
                if self.progress.sent == 0 {
                    map_view::drag_begin(&ui.state);
                    self.progress.sent = 1;
                }
                let frac = (elapsed_ms / (*duration_ms).max(1) as f64).min(1.0);
                map_view::drag_update(&ui.state, &ui.area, dx * frac, dy * frac);
                if frac >= 1.0 {
                    Poll::Done
                } else {
                    Poll::Again(GESTURE_TICK_MS)
                }
            }
            Step::Resize { width, height, duration_ms } => {
                let (w0, h0) =
                    *self.progress.from_size.get_or_insert((ui.window.width(), ui.window.height()));
                let frac = (elapsed_ms / (*duration_ms).max(1) as f64).min(1.0);
                let lerp = |a: i32, b: i32| (a as f64 + (b - a) as f64 * frac).round() as i32;
                ui.window.set_default_size(lerp(w0, *width), lerp(h0, *height));
                if frac >= 1.0 {
                    Poll::Done
                } else {
                    Poll::Again(GESTURE_TICK_MS)
                }
            }
            Step::Pinch { scale_to, duration_ms } => {
                let frac = (elapsed_ms / (*duration_ms).max(1) as f64).min(1.0);
                map_view::pinch_scale(&ui.state, &ui.area, scale_to.powf(frac));
                if frac >= 1.0 {
                    map_view::pinch_end(&ui.state, &ui.area, &ui.downloader);
                    Poll::Done
                } else {
                    Poll::Again(GESTURE_TICK_MS)
                }
            }
            Step::Scroll { dy, count, interval_ms, x, y } => {
                let (x, y, dy) = (*x, *y, *dy);
                self.discrete(*count, *interval_ms, now, |ui| {
                    let px = x.unwrap_or(ui.area.width() as f64 / 2.0);
                    let py = y.unwrap_or(ui.area.height() as f64 / 2.0);
                    map_view::pointer_motion(&ui.state, px, py);
                    map_view::scroll(&ui.state, &ui.area, &ui.downloader, dy);
                })
            }
            Step::Key { name, count, interval_ms } => {
                let Some(key) = gdk::Key::from_name(name) else {
                    eprintln!("bench: unknown key name {name:?}");
                    std::process::exit(2);
                };
                self.discrete(*count, *interval_ms, now, |ui| {
                    window::handle_key(&ui.window, &ui.state, &ui.area, &ui.downloader, key);
                })
            }
            Step::Provider { index, mapset } => {
                activate_layer(ui, *index, *mapset);
                Poll::Done
            }
            Step::Wait { ms } => {
                let left = *ms as f64 - elapsed_ms;
                if left <= 0.0 {
                    Poll::Done
                } else {
                    Poll::Again(left.ceil() as u64)
                }
            }
            Step::Settle { timeout_ms } => {
                let timeout = timeout_ms.unwrap_or(if self.warmup { 60_000 } else { 10_000 });
                let mut p = self.progress.clone();
                let poll = self.settle(&mut p, timeout);
                self.progress = p;
                poll
            }
            Step::Mark { name } => {
                let textures = ui.state.borrow().textures.len();
                let size = (ui.window.width(), ui.window.height());
                STATS.with(|s| {
                    let mut s = s.borrow_mut();
                    s.end_phase(textures, size);
                    s.begin_phase(name);
                });
                Poll::Done
            }
        }
    }

    /// Send `count` events produced by `send`, `interval_ms` apart. In warmup
    /// mode, every event is followed by a settle, so each intermediate view
    /// is fully downloaded before the next one replaces it.
    fn discrete(&mut self, count: u32, interval_ms: u64, now: i64, send: impl Fn(&UiHandles)) -> Poll {
        if self.progress.sent >= count {
            return Poll::Done;
        }
        let due = self.progress.last_sent + interval_ms as i64 * 1000;
        if self.progress.sent > 0 && now < due {
            return Poll::Again(((due - now) / 1000).max(1) as u64);
        }
        send(&self.ui);
        self.progress.sent += 1;
        self.progress.last_sent = now;
        if self.progress.sent >= count {
            return Poll::Done;
        }
        if self.warmup {
            self.pending_settle = Some(Progress::default());
            return Poll::Again(0);
        }
        Poll::Again(interval_ms)
    }

    /// Done once `inflight` has been empty for a few consecutive polls (a
    /// redraw in between could request more tiles), or after `timeout_ms`.
    fn settle(&self, p: &mut Progress, timeout_ms: u64) -> Poll {
        let now = glib::monotonic_time();
        let started = *p.started.get_or_insert(now);
        if self.ui.state.borrow().inflight.is_empty() {
            p.empty_polls += 1;
        } else {
            p.empty_polls = 0;
        }
        if p.empty_polls >= SETTLE_POLLS {
            return Poll::Done;
        }
        if now - started > timeout_ms as i64 * 1000 {
            let pending = self.ui.state.borrow().inflight.len();
            emit(&format!(r#"{{"ev":"settle_timeout","t":{now},"pending":{pending}}}"#));
            return Poll::Done;
        }
        Poll::Again(SETTLE_POLL_MS)
    }

    fn finish(&self) {
        let textures = self.ui.state.borrow().textures.len();
        let size = (self.ui.window.width(), self.ui.window.height());
        STATS.with(|s| s.borrow_mut().end_phase(textures, size));
        emit(&format!(r#"{{"ev":"done","t":{}}}"#, glib::monotonic_time()));
        self.app.quit();
    }
}

/// Switch provider/mapset through the window action, exactly like the menu
/// and the digit keys do.
fn activate_layer(ui: &UiHandles, idx: usize, mapset: usize) {
    let count = ui.state.borrow().config.providers.get(idx).map(|p| p.mapset_count());
    match count {
        None => {
            eprintln!("bench: no provider with index {idx}");
            std::process::exit(2);
        }
        Some(n) if mapset >= n => {
            eprintln!("bench: provider {idx} has no mapset with index {mapset}");
            std::process::exit(2);
        }
        Some(_) => {}
    }
    gtk::prelude::ActionGroupExt::activate_action(
        &ui.window,
        "layer",
        Some(&(idx as i32, mapset as i32).to_variant()),
    );
}
