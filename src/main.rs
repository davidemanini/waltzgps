//! WaltzGPS — a GTK4 Tile Map Service / Web-Mercator map viewer.

mod app_state;
#[cfg(feature = "bench")]
mod bench;
mod cache;
mod catalog;
mod config;
mod downloader;
mod geo;
mod persist;
mod tile;
mod texture_cache;
mod ui;

use crate::app_state::AppState;
use crate::cache::Cache;
use crate::config::Config;
use crate::downloader::Downloader;
use clap::Parser;
use gtk::prelude::*;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

const APP_ID: &str = "org.waltzgps.WaltzGPS";

/// WaltzGPS — a GTK4 Tile Map Service / Web-Mercator map viewer.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Path to the configuration file
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Replay a benchmark scenario, report statistics on stdout and quit
    #[cfg(feature = "bench")]
    #[arg(long, value_name = "PATH")]
    bench_script: Option<PathBuf>,

    /// With --bench-script: let downloads finish after every event, to
    /// fill the tile cache for later measured runs
    #[cfg(feature = "bench")]
    #[arg(long, requires = "bench_script")]
    bench_warmup: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Parse our own args before GTK gets a chance to consume them.
    let cli = Cli::parse();

    let config_path = cli.config.unwrap_or_else(Config::default_path);
    let config = Rc::new(Config::load(&config_path)?);
    let config_path = Rc::new(config_path);
    #[cfg(feature = "bench")]
    let bench = cli.bench_script.map(|path| (path, cli.bench_warmup));

    let app = gtk::Application::builder().application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
	.build();

    app.connect_activate(move |app| {
        let config = (*config).clone();
        let config_path = (*config_path).clone();

        // Restore the last-viewed position/zoom, if any.
        let path = crate::persist::MapPersist::path();
        let saved = crate::persist::MapPersist::load(&path).unwrap_or_default();
//        st.map.zoom = saved.zoom.min(max_zoom);

        // Disk cache shared with worker threads; trim it in the background.
        let cache = Arc::new(Cache::new(&config.cache));
        {
            let cache = cache.clone();
            std::thread::spawn(move || cache.enforce_policy());
        }

        let downloader = Rc::new(Downloader::new(config.providers.clone(), cache));
        let state = AppState::new(config, saved, config_path);


        let _ui = ui::window::build_ui(app, state, downloader);
        #[cfg(feature = "bench")]
        if let Some((path, warmup)) = &bench {
            bench::start(app, _ui, path, *warmup);
        }
    });

    // Don't let GTK parse our own CLI arguments.
    app.run_with_args(&["waltzgps"]);
    Ok(())
}


