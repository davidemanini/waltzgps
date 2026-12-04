//! Main window assembly: overlay + nav buttons, provider menu, keyboard input,
//! right-click "show coordinates", and the tile-result pump.

use crate::app_state::SharedState;
use crate::downloader::Downloader;
use crate::geo;
use crate::ui::map_view::{self, MapArea};
use futures_util::StreamExt;
use gtk::gdk::Key;
use gtk::glib;
use gtk::glib::prelude::*;
use gtk::prelude::*;
use gtk::gio;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Pixels moved per keyboard/button pan step.
const PAN_STEP: f64 = 120.0;
/// Seconds of inactivity before idle tile eviction kicks in.
const IDLE_THRESHOLD_SECS: u64 = 30;
/// Target cache size when idle eviction runs (tiles are thinned to this count).
const IDLE_TARGET_TILES: usize = 128;

/// Handles to the main pieces of the UI, for callers that drive it
/// programmatically (the benchmark driver).
#[cfg_attr(not(feature = "bench"), allow(dead_code))]
pub struct UiHandles {
    pub window: gtk::ApplicationWindow,
    pub area: MapArea,
    pub state: SharedState,
    pub downloader: Rc<Downloader>,
}

pub fn build_ui(app: &gtk::Application, state: SharedState, downloader: Rc<Downloader>) -> UiHandles {
    install_css();

    // HUD widgets, refreshed from the draw function and the result pump.
    let zoom_label = gtk::Label::new(None);
    zoom_label.add_css_class("hud");
    zoom_label.set_width_chars(2);
    let queue_label = gtk::Label::new(None);
    queue_label.add_css_class("hud");
    queue_label.set_visible(false);

    let area = map_view::build(
        state.clone(),
        downloader.clone(),
        zoom_label.clone(),
        queue_label.clone(),
    );

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&area));
    overlay.add_overlay(&build_nav(state.clone(), area.clone(), downloader.clone(), zoom_label));
    overlay.add_overlay(&build_queue_indicator(queue_label.clone()));

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("WaltzGPS")
        .default_width(1024)
        .default_height(768)
        .child(&overlay)
        .build();
    // No custom titlebar is set, so GTK asks the compositor for server-side
    // decorations (xdg-decoration on Wayland; the WM draws them on X11). GTK
    // falls back to its own client-side titlebar only if the compositor
    // doesn't support that protocol.
    window.set_decorated(true);

    let layer_action = install_actions(&window, &state, &area, &downloader);
    overlay.add_overlay(&build_controls(
        &window,
        &state,
        &area,
        &downloader,
        &layer_action,
    ));
    install_context_menu(&state, &area);
    install_keyboard(&window, &state, &area, &downloader);
    install_state_persistence(&window, &state);
    install_idle_eviction(&state);
    pump_results(state.clone(), area.clone(), downloader.clone(), queue_label);

    window.present();
    UiHandles { window, area, state, downloader }
}

/// Save the map position on close and periodically (so it survives a crash).
fn install_state_persistence(window: &gtk::ApplicationWindow, state: &SharedState) {
    {
        let state = state.clone();
        window.connect_close_request(move |_| {
            state.borrow().save_map_state();
            glib::Propagation::Proceed
        });
    }
    {
        let state = state.clone();
        // Only write when the view actually moved since the last save.
        let last = Cell::new((f64::NAN, f64::NAN, u8::MAX));
        glib::timeout_add_seconds_local(5, move || {
            let st = state.borrow();
            let cur = (st.map.center_lon, st.map.center_lat, st.map.zoom);
            if cur != last.get() {
                last.set(cur);
                st.save_map_state();
            }
            glib::ControlFlow::Continue
        });
    }
}

/// Periodically evict least-recently-used tiles when the app has been idle.
fn install_idle_eviction(state: &SharedState) {
    let state = state.clone();
    glib::timeout_add_seconds_local(10, move || {
        let mut st = state.borrow_mut();
        let idle_duration = st.last_activity.elapsed();
        if idle_duration.as_secs() >= IDLE_THRESHOLD_SECS && st.textures.len() > IDLE_TARGET_TILES {
            st.textures.evict_down_to(IDLE_TARGET_TILES);
        }
        glib::ControlFlow::Continue
    });
}

/// Install the application-wide CSS used by the floating HUD widgets.
fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".hud { background-color: rgba(0,0,0,0.65); color: #fff; \
         padding: 2px 8px; border-radius: 6px; }",
    );
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Bottom-left floating download-queue counter.
fn build_queue_indicator(queue_label: gtk::Label) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    container.set_halign(gtk::Align::Start);
    container.set_valign(gtk::Align::End);
    container.set_margin_start(12);
    container.set_margin_bottom(12);
    container.append(&queue_label);
    container
}

/// Floating top-right controls: a menu button (provider list + editor +
/// settings) and a quit button. Replaces the window titlebar.
fn build_controls(
    window: &gtk::ApplicationWindow,
    state: &SharedState,
    area: &MapArea,
    downloader: &Rc<Downloader>,
    layer_action: &gio::SimpleAction,
) -> gtk::Box {
    // Provider radio section (rebuilt when the provider list changes) plus a
    // static section of editor/settings entries.
    let provider_section = gio::Menu::new();
    populate_provider_section(&provider_section, state);
    let menu_model = gio::Menu::new();
    menu_model.append_section(None, &provider_section);
    let actions_section = gio::Menu::new();
    actions_section.append(Some("Preferences…"), Some("win.preferences"));
    menu_model.append_section(None, &actions_section);

    // Callback the preferences dialog invokes after a successful Apply/OK.
    let on_commit: Rc<dyn Fn()> = {
        let provider_section = provider_section.clone();
        let state = state.clone();
        let area = area.clone();
        let downloader = downloader.clone();
        let layer_action = layer_action.clone();
        Rc::new(move || {
            // Push the edited list to the worker pool and drop now-stale work
            // and decoded tiles (indices/URLs may have changed).
            downloader.set_providers(state.borrow().config.providers.clone());
            downloader.clear_queue();
            {
                let mut st = state.borrow_mut();
                st.textures.clear();
                st.inflight.clear();
            }
            populate_provider_section(&provider_section, &state);
            layer_action.set_state(&layer_variant(&state));
            area.queue_draw();
        })
    };

    // "Preferences…" action: non-modal, so a second activation while it's
    // already open re-presents the existing window instead of opening a
    // second editor with a second draft.
    let preferences_window: Rc<RefCell<Option<gtk::Window>>> = Rc::new(RefCell::new(None));
    let preferences_action = gio::SimpleAction::new("preferences", None);
    {
        let window = window.clone();
        let state = state.clone();
        let cache = downloader.cache();
        let on_commit = on_commit.clone();
        let guard = preferences_window.clone();
        preferences_action.connect_activate(move |_, _| {
            if let Some(existing) = guard.borrow().as_ref() {
                existing.present();
                return;
            }
            let dlg = crate::ui::preferences::show_preferences(
                &window,
                state.clone(),
                cache.clone(),
                on_commit.clone(),
            );
            {
                let guard = guard.clone();
                dlg.connect_close_request(move |_| {
                    *guard.borrow_mut() = None;
                    glib::Propagation::Proceed
                });
            }
            *guard.borrow_mut() = Some(dlg);
        });
    }
    window.add_action(&preferences_action);

    let menu_button = gtk::MenuButton::new();
    menu_button.set_icon_name("open-menu-symbolic");
    menu_button.add_css_class("osd");
    menu_button.set_popover(Some(&gtk::PopoverMenu::from_model(Some(&menu_model))));

    let quit_button = gtk::Button::from_icon_name("window-close-symbolic");
    quit_button.add_css_class("osd");
    quit_button.set_tooltip_text(Some("Quit"));
    {
        let window = window.clone();
        quit_button.connect_clicked(move |_| window.close());
    }

    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    controls.set_halign(gtk::Align::End);
    controls.set_valign(gtk::Align::Start);
    controls.set_margin_end(12);
    controls.set_margin_top(12);
    controls.append(&menu_button);
    controls.append(&quit_button);
    controls
}

/// Fill (or refill) the provider radio section of the menu: one item per
/// single-map provider, a submenu of mapsets for the others.
fn populate_provider_section(section: &gio::Menu, state: &SharedState) {
    section.remove_all();
    // Dormant providers are skipped but keep their indices, which are what
    // the `layer` action targets.
    for (i, provider) in
        state.borrow().config.providers.iter().enumerate().filter(|(_, p)| p.is_active())
    {
        let radio = |label: &str, mapset: usize| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(
                Some("win.layer"),
                Some(&(i as i32, mapset as i32).to_variant()),
            );
            item
        };
        if provider.mapsets.is_empty() {
            section.append_item(&radio(&provider.name, 0));
        } else {
            let submenu = gio::Menu::new();
            for j in 0..provider.mapsets.len() {
                submenu.append_item(&radio(provider.mapset_label(j).unwrap_or_default(), j));
            }
            section.append_submenu(Some(&provider.name), &submenu);
        }
    }
}

/// The active (provider, mapset) as the `layer` action's `(ii)` state.
fn layer_variant(state: &SharedState) -> glib::Variant {
    let st = state.borrow();
    (st.active_provider as i32, st.active_mapset as i32).to_variant()
}

/// Register the `layer` (stateful) and `show-coords` actions on the window.
/// Returns the layer action so callers can sync its state with the menu.
fn install_actions(
    window: &gtk::ApplicationWindow,
    state: &SharedState,
    area: &MapArea,
    downloader: &Rc<Downloader>,
) -> gio::SimpleAction {
    // Provider/mapset switching (radio-style stateful action, `(ii)` target
    // = (provider index, mapset index)).
    let layer_action = gio::SimpleAction::new_stateful(
        "layer",
        Some(&<(i32, i32)>::static_variant_type()),
        &layer_variant(state),
    );
    {
        let state = state.clone();
        let area = area.clone();
        let downloader = downloader.clone();
        layer_action.connect_activate(move |action, param| {
            if let Some((p, m)) = param.and_then(|v| v.get::<(i32, i32)>()) {
                set_layer(&state, &area, &downloader, p as usize, m as usize);
                action.set_state(&layer_variant(&state));
            }
        });
    }
    window.add_action(&layer_action);

    // Show coordinates of the last right-click.
    let coords_action = gio::SimpleAction::new("show-coords", None);
    {
        let state = state.clone();
        let window = window.clone();
        coords_action.connect_activate(move |_, _| {
            let (lon, lat) = state.borrow().last_click_lonlat;
            println!("Clicked position: lat={lat:.6}, lon={lon:.6}");
            gtk::AlertDialog::builder()
                .message("Clicked position")
                .detail(format!("Latitude:  {lat:.6}\nLongitude: {lon:.6}"))
                .build()
                .show(Some(&window));
        });
    }
    window.add_action(&coords_action);

    layer_action
}

/// Right-click popover on the map with a single "Show coordinates" item.
fn install_context_menu(state: &SharedState, area: &MapArea) {
    let menu = gio::Menu::new();
    menu.append(Some("Show coordinates"), Some("win.show-coords"));
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_parent(area);

    let click = gtk::GestureClick::builder().button(3).build();
    let state = state.clone();
    let area_weak = area.downgrade();
    click.connect_pressed(move |_, _n, x, y| {
        let Some(area) = area_weak.upgrade() else { return };
        {
            let mut st = state.borrow_mut();
            st.note_activity();
            let (w, h) = (area.width() as f64, area.height() as f64);
            st.last_click_lonlat = st.map.screen_to_lonlat(x, y, w, h);
        }
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.popup();
    });
    area.add_controller(click);
}

/// Arrow keys pan, `i`/`o` zoom, digit keys switch provider (or cycle the
/// current provider's mapsets).
fn install_keyboard(
    window: &gtk::ApplicationWindow,
    state: &SharedState,
    area: &MapArea,
    downloader: &Rc<Downloader>,
) {
    let keys = gtk::EventControllerKey::new();
    let state = state.clone();
    let area = area.clone();
    let downloader = downloader.clone();
    let window_for_closure = window.clone();
    keys.connect_key_pressed(move |_, keyval, _code, _mods| {
        handle_key(&window_for_closure, &state, &area, &downloader, keyval)
    });
    window.add_controller(keys);
}

/// Handle one key press on the main window.
pub(crate) fn handle_key(
    window: &gtk::ApplicationWindow,
    state: &SharedState,
    area: &MapArea,
    downloader: &Rc<Downloader>,
    keyval: Key,
) -> glib::Propagation {
    state.borrow_mut().note_activity();
    match keyval {
        Key::Up => pan(state, area, 0.0, -PAN_STEP),
        Key::Down => pan(state, area, 0.0, PAN_STEP),
        Key::Left => pan(state, area, -PAN_STEP, 0.0),
        Key::Right => pan(state, area, PAN_STEP, 0.0),
        Key::i | Key::I => zoom_center(state, area, downloader, true),
        Key::o | Key::O => zoom_center(state, area, downloader, false),
        _ => {
            if let Some(idx) = digit_index(keyval) {
                // The current provider's digit cycles to its next mapset;
                // any other digit switches to that provider's first one.
                let target = {
                    let st = state.borrow();
                    st.config.providers.get(idx).map(|p| {
                        if idx == st.active_provider {
                            (st.active_mapset + 1) % p.mapset_count()
                        } else {
                            0
                        }
                    })
                };
                if let Some(mapset) = target {
                    // `activate_action` exists on both WidgetExt and
                    // ActionGroupExt; the "layer" action lives on the
                    // window's own action group, so use the latter.
                    gtk::prelude::ActionGroupExt::activate_action(
                        window,
                        "layer",
                        Some(&(idx as i32, mapset as i32).to_variant()),
                    );
                }
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
    }
    glib::Propagation::Stop
}

/// Map digit keys `1`..=`9` to zero-based provider indices.
fn digit_index(key: Key) -> Option<usize> {
    match key {
        Key::_1 => Some(0),
        Key::_2 => Some(1),
        Key::_3 => Some(2),
        Key::_4 => Some(3),
        Key::_5 => Some(4),
        Key::_6 => Some(5),
        Key::_7 => Some(6),
        Key::_8 => Some(7),
        Key::_9 => Some(8),
        _ => None,
    }
}

/// On-screen navigation pad (pan arrows + zoom buttons), bottom-right.
/// `zoom_label` sits between the zoom-out and zoom-in buttons.
fn build_nav(
    state: SharedState,
    area: MapArea,
    downloader: Rc<Downloader>,
    zoom_label: gtk::Label,
) -> gtk::Box {
    let nav = gtk::Box::new(gtk::Orientation::Vertical, 6);
    nav.set_halign(gtk::Align::End);
    nav.set_valign(gtk::Align::End);
    nav.set_margin_end(12);
    nav.set_margin_bottom(12);

    let pan_button = |icon: &str, dx: f64, dy: f64| {
        let b = gtk::Button::from_icon_name(icon);
        let state = state.clone();
        let area = area.clone();
        b.connect_clicked(move |_| pan(&state, &area, dx, dy));
        b
    };

    let pad = gtk::Grid::new();
    pad.set_row_spacing(2);
    pad.set_column_spacing(2);
    pad.attach(&pan_button("go-up-symbolic", 0.0, -PAN_STEP), 1, 0, 1, 1);
    pad.attach(&pan_button("go-previous-symbolic", -PAN_STEP, 0.0), 0, 1, 1, 1);
    pad.attach(&pan_button("go-next-symbolic", PAN_STEP, 0.0), 2, 1, 1, 1);
    pad.attach(&pan_button("go-down-symbolic", 0.0, PAN_STEP), 1, 2, 1, 1);

    let zoom = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    let zoom_button = |icon: &str, zoom_in: bool| {
        let b = gtk::Button::from_icon_name(icon);
        let state = state.clone();
        let area = area.clone();
        let downloader = downloader.clone();
        b.connect_clicked(move |_| zoom_center(&state, &area, &downloader, zoom_in));
        b
    };
    zoom_label.set_halign(gtk::Align::Center);
    zoom_label.set_valign(gtk::Align::Center);
    zoom.append(&zoom_button("zoom-out-symbolic", false));
    zoom.append(&zoom_label);
    zoom.append(&zoom_button("zoom-in-symbolic", true));

    nav.append(&pad);
    nav.append(&zoom);
    nav
}

/// Drive tile results from the downloader into the texture cache and redraw.
fn pump_results(
    state: SharedState,
    area: MapArea,
    downloader: Rc<Downloader>,
    queue_label: gtk::Label,
) {
    let mut results = downloader.take_results();
    glib::spawn_future_local(async move {
        while let Some(res) = results.next().await {
            let (redraw, pending) = {
                let mut st = state.borrow_mut();
                st.inflight.remove(&res.key);
                #[cfg(feature = "bench")]
                let bench_timer = crate::bench::DecodeTimer::start(res.data.is_some());
                let texture = res.data.and_then(|bytes| map_view::decode_texture(&bytes));
                #[cfg(feature = "bench")]
                bench_timer.finish(texture.is_some());
                let redraw = match texture {
                    Some(texture) => {
                        let (w, h) = (area.width() as f64, area.height() as f64);
                        let tile = res.key.tile;
                        // A redraw re-snapshots the whole widget (cheap: it's
                        // just appending cached-texture nodes, not
                        // re-rasterizing pixels), but it's still not free, so
                        // skip it entirely when the tile that just arrived
                        // isn't even visible — e.g. a stale request left over
                        // from a view the user has since panned or zoomed away
                        // from. A same-zoom tile is checked directly; a zoom+1
                        // tile is only ever drawn as a quadrant of its parent
                        // (HiDPI compositing), so its parent's visibility is
                        // checked instead; any other zoom (an ancestor that
                        // just became usable as a fallback) conservatively
                        // redraws, since it may back several visible tiles.
                        let visible = if tile.z == st.map.zoom {
                            geo::tile_screen_rect(&st.map, tile, w, h).is_some()
                        } else if tile.z == st.map.zoom + 1 {
                            geo::ancestor_screen_rect(&st.map, tile, 1, w, h).is_some()
                        } else {
                            true
                        };
                        st.textures.insert(res.key, texture);
                        visible
                    }
                    None => false,
                };
                (redraw, st.inflight.len())
            };
            // Always reflect the queue size — failed fetches shrink it too,
            // without triggering a redraw.
            map_view::set_queue_label(&queue_label, pending);
            if redraw {
                area.queue_draw();
            }
        }
    });
}

// --- shared operations -------------------------------------------------------

fn pan(state: &SharedState, area: &MapArea, dx: f64, dy: f64) {
    state.borrow_mut().map.pan_px(dx, dy);
    area.queue_draw();
}

fn zoom_center(state: &SharedState, area: &MapArea, downloader: &Rc<Downloader>, zoom_in: bool) {
    let changed = {
        let mut st = state.borrow_mut();
        let (w, h) = (area.width() as f64, area.height() as f64);
        let max_zoom = st.max_zoom();
        let new_zoom = if zoom_in {
            (st.map.zoom + 1).min(max_zoom)
        } else {
            st.map.zoom.saturating_sub(1)
        };
        if new_zoom == st.map.zoom {
            false
        } else {
            st.map.zoom_around(w / 2.0, h / 2.0, w, h, new_zoom);
            // Old-zoom tiles are no longer wanted; re-request the new view.
            st.inflight.clear();
            true
        }
    };
    if changed {
        downloader.clear_queue();
    }
    area.queue_draw();
}

fn set_layer(
    state: &SharedState,
    area: &MapArea,
    downloader: &Rc<Downloader>,
    provider: usize,
    mapset: usize,
) {
    let changed = {
        let mut st = state.borrow_mut();
        let valid = st.config.providers.get(provider).is_some_and(|p| mapset < p.mapset_count());
        if valid && (provider, mapset) != (st.active_provider, st.active_mapset) {
            st.active_provider = provider;
            st.active_mapset = mapset;
            // Clamp zoom to the new layer's maximum.
            let max_zoom = st.max_zoom();
            if st.map.zoom > max_zoom {
                st.map.zoom = max_zoom;
            }
            // Discard the previous layer's queued/pending requests so the
            // new layer's current view is fetched first.
            st.inflight.clear();
            true
        } else {
            false
        }
    };
    if changed {
        downloader.clear_queue();
    }
    area.queue_draw();
}
