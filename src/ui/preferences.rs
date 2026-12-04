//! Preferences: a single non-modal dialog covering general/cache settings
//! and TMS provider management, with classic OK / Cancel / Apply semantics.
//!
//! All edits happen against a local draft `Config`; nothing is written to
//! `state`/disk until OK or Apply is pressed, and Cancel simply drops the
//! draft. Apply and OK both take effect immediately in the running app
//! (provider list, cache policy, scroll sensitivity) via `on_commit`.
//!
//! The Providers tab is only a list; adding or editing a provider happens in
//! the modal [`crate::ui::provider_dialog`], which writes a validated
//! provider back into the draft.

use crate::app_state::SharedState;
use crate::cache::Cache;
use crate::config::{Config, Provider};
use crate::ui::field::{Field, FieldForm};
use crate::ui::provider_dialog::show_provider_dialog;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// Scalar `Config` fields shown on the "General" tab. Adding a future field
/// here (plus the struct field itself in `config.rs`) is all that's needed
/// to expose it in the dialog.
fn general_fields() -> Vec<Field<Config>> {
    vec![
        Field::f64_spin(
            "Mouse-wheel sensitivity",
            0.1,
            5.0,
            0.1,
            2,
            |c| c.general.scroll_sensitivity,
            |c, v| c.general.scroll_sensitivity = v,
        ),
        Field::path(
            "Cache directory (leave empty for default)",
            |c| c.cache.directory.clone(),
            |c, v| c.cache.directory = v,
        ),
        Field::u64_spin(
            "Max cache size (MB, 0 = unlimited)",
            0.0,
            1_000_000.0,
            50.0,
            |c| c.cache.max_size_mb,
            |c, v| c.cache.max_size_mb = v,
        ),
        Field::u64_spin(
            "Max cache age (days, 0 = never)",
            0.0,
            36_500.0,
            1.0,
            |c| c.cache.max_age_days,
            |c, v| c.cache.max_age_days = v,
        ),
    ]
}

/// Open the preferences window. `cache` is updated live on commit; `on_commit`
/// is invoked after a successful OK/Apply so the caller can refresh anything
/// else that depends on the (now-updated) `state.config` (provider menu,
/// downloader's provider list, redraw, ...).
pub fn show_preferences(
    parent: &gtk::ApplicationWindow,
    state: SharedState,
    cache: Arc<Cache>,
    on_commit: Rc<dyn Fn()>,
) -> gtk::Window {
    let window = gtk::Window::builder()
        .title("Preferences")
        .transient_for(parent)
        .default_width(680)
        .default_height(460)
        .build();

    let draft: Rc<RefCell<Config>> = Rc::new(RefCell::new(state.borrow().config.clone()));
    // The (provider, mapset) to make active on commit, kept pointing at the
    // same provider while the list is reordered or shrunk.
    let draft_active: Rc<Cell<(usize, usize)>> = {
        let st = state.borrow();
        Rc::new(Cell::new((st.active_provider, st.active_mapset)))
    };

    let status = gtk::Label::new(None);
    status.set_halign(gtk::Align::Start);
    status.set_wrap(true);

    // Bottom bar buttons, created early so `mark_dirty` (and the provider-tab
    // handlers below) can reference `apply_button`'s sensitivity.
    let reset_button = gtk::Button::with_label("Reset Defaults");
    reset_button.set_tooltip_text(Some("Restore all settings to their defaults"));
    let cancel_button = gtk::Button::with_label("Cancel");
    let apply_button = gtk::Button::with_label("Apply");
    let ok_button = gtk::Button::with_label("OK");
    ok_button.add_css_class("suggested-action");
    // Nothing to apply until something is actually edited.
    apply_button.set_sensitive(false);

    // Tracks whether any setting has been touched since the dialog opened
    // (or since the last successful Apply/OK). Drives Apply's sensitivity
    // and whether OK needs to do anything at all.
    let dirty: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let mark_dirty: Rc<dyn Fn()> = {
        let dirty = dirty.clone();
        let apply_button = apply_button.clone();
        Rc::new(move || {
            dirty.set(true);
            apply_button.set_sensitive(true);
        })
    };

    // --- General tab -------------------------------------------------
    let general_form =
        Rc::new(FieldForm::<Config>::build(&general_fields(), &draft.borrow(), Some(&window)));
    general_form.connect_changed(mark_dirty.clone());
    let general_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    general_page.set_margin_top(12);
    general_page.set_margin_bottom(12);
    general_page.set_margin_start(12);
    general_page.set_margin_end(12);
    general_page.append(&general_form.grid);

    // --- Providers tab -------------------------------------------------
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    refresh_list(&list, &draft);

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_child(Some(&list));
    scroller.set_hexpand(true);
    scroller.set_vexpand(true);
    scroller.set_has_frame(true);
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);

    let add_button = gtk::Button::with_label("Add…");
    let edit_button = gtk::Button::with_label("Edit…");
    let reset_providers_button = gtk::Button::with_label("Reset Defaults");
    reset_providers_button.set_tooltip_text(Some("Restore the default provider list"));
    let delete_button = gtk::Button::with_label("Delete");
    let up_button = gtk::Button::from_icon_name("go-up-symbolic");
    up_button.set_tooltip_text(Some("Move provider up"));
    let down_button = gtk::Button::from_icon_name("go-down-symbolic");
    down_button.set_tooltip_text(Some("Move provider down"));

    // Buttons acting on a provider are only usable with one selected.
    {
        let selection_buttons =
            [edit_button.clone(), delete_button.clone(), up_button.clone(), down_button.clone()];
        let sync = move |selected: bool| {
            for b in &selection_buttons {
                b.set_sensitive(selected);
            }
        };
        sync(false);
        list.connect_row_selected(move |_, row| sync(row.is_some()));
    }
    // Select the active provider initially.
    if let Some(row) = list.row_at_index(draft_active.get().0 as i32) {
        list.select_row(Some(&row));
    }

    // Add: open the dialog on a placeholder provider; append it on OK.
    {
        let window = window.clone();
        let draft = draft.clone();
        let list = list.clone();
        let mark_dirty = mark_dirty.clone();
        add_button.connect_clicked(move |_| {
            let template = Provider {
                name: "New provider".into(),
                url: "https://host/{z}/{x}/{y}.png".into(),
                ..Provider::default()
            };
            let other_names = draft.borrow().providers.iter().map(|p| p.name.clone()).collect();
            let on_ok: Rc<dyn Fn(Provider)> = {
                let draft = draft.clone();
                let list = list.clone();
                let mark_dirty = mark_dirty.clone();
                Rc::new(move |p| {
                    draft.borrow_mut().providers.push(p);
                    let last = draft.borrow().providers.len() - 1;
                    refresh_list(&list, &draft);
                    select_index(&list, last);
                    mark_dirty();
                })
            };
            show_provider_dialog(window.upcast_ref(), "Add Provider", template, other_names, on_ok);
        });
    }

    // Reset Defaults (providers tab): restore the default provider list,
    // with the first provider active.
    {
        let draft = draft.clone();
        let list = list.clone();
        let draft_active = draft_active.clone();
        let mark_dirty = mark_dirty.clone();
        reset_providers_button.connect_clicked(move |_| {
            draft.borrow_mut().providers = Config::default().providers;
            draft_active.set((0, 0));
            refresh_list(&list, &draft);
            select_index(&list, 0);
            mark_dirty();
        });
    }

    // Edit: open the dialog on a copy of the selected provider; replace it
    // on OK. Also bound to row activation (double-click / Enter).
    let edit: Rc<dyn Fn()> = {
        let window = window.clone();
        let draft = draft.clone();
        let list = list.clone();
        let mark_dirty = mark_dirty.clone();
        Rc::new(move || {
            let Some(row) = list.selected_row() else { return };
            let idx = row.index() as usize;
            let (provider, other_names) = {
                let d = draft.borrow();
                let Some(p) = d.providers.get(idx).cloned() else { return };
                let others = d
                    .providers
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != idx)
                    .map(|(_, p)| p.name.clone())
                    .collect();
                (p, others)
            };
            // The dialog is modal, so `idx` still names the same provider
            // when `on_ok` runs.
            let on_ok: Rc<dyn Fn(Provider)> = {
                let draft = draft.clone();
                let list = list.clone();
                let mark_dirty = mark_dirty.clone();
                Rc::new(move |p| {
                    draft.borrow_mut().providers[idx] = p;
                    refresh_list(&list, &draft);
                    select_index(&list, idx);
                    mark_dirty();
                })
            };
            show_provider_dialog(window.upcast_ref(), "Edit Provider", provider, other_names, on_ok);
        })
    };
    {
        let edit = edit.clone();
        edit_button.connect_clicked(move |_| edit());
    }

    // Delete: drop the selected provider (never below one), keeping the
    // draft active layer pointed at the same provider when it survives.
    {
        let draft = draft.clone();
        let list = list.clone();
        let status = status.clone();
        let draft_active = draft_active.clone();
        let mark_dirty = mark_dirty.clone();
        delete_button.connect_clicked(move |_| {
            let Some(row) = list.selected_row() else { return };
            let idx = row.index() as usize;
            {
                let mut d = draft.borrow_mut();
                if d.providers.len() <= 1 {
                    status.set_text("At least one provider is required.");
                    return;
                }
                d.providers.remove(idx);
            }
            let (ap, am) = draft_active.get();
            if ap == idx {
                draft_active.set((0, 0));
            } else if ap > idx {
                draft_active.set((ap - 1, am));
            }
            status.set_text("");
            refresh_list(&list, &draft);
            let count = draft.borrow().providers.len();
            select_index(&list, idx.min(count - 1));
            mark_dirty();
        });
    }

    // Move up / down: swap the selected provider with its neighbour, keeping
    // the draft active layer pointed at the same provider.
    let reorder = {
        let draft = draft.clone();
        let list = list.clone();
        let draft_active = draft_active.clone();
        let mark_dirty = mark_dirty.clone();
        Rc::new(move |up: bool| {
            let Some(row) = list.selected_row() else { return };
            let idx = row.index() as usize;
            let target = if up {
                if idx == 0 {
                    return;
                }
                idx - 1
            } else {
                idx + 1
            };
            {
                let mut d = draft.borrow_mut();
                if target >= d.providers.len() {
                    return;
                }
                d.providers.swap(idx, target);
                let (ap, am) = draft_active.get();
                if ap == idx {
                    draft_active.set((target, am));
                } else if ap == target {
                    draft_active.set((idx, am));
                }
            }
            refresh_list(&list, &draft);
            select_index(&list, target);
            mark_dirty();
        })
    };
    {
        let reorder = reorder.clone();
        up_button.connect_clicked(move |_| reorder(true));
    }
    {
        let reorder = reorder.clone();
        down_button.connect_clicked(move |_| reorder(false));
    }

    let move_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    move_buttons.set_homogeneous(true);
    move_buttons.append(&up_button);
    move_buttons.append(&down_button);

    let list_buttons = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list_buttons.append(&add_button);
    list_buttons.append(&edit_button);
    list_buttons.append(&delete_button);
    list_buttons.append(&move_buttons);
    list_buttons.append(&reset_providers_button);

    let providers_split = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    providers_split.set_margin_top(12);
    providers_split.set_margin_bottom(12);
    providers_split.set_margin_start(12);
    providers_split.set_margin_end(12);
    providers_split.append(&scroller);
    providers_split.append(&list_buttons);

    // --- Assembly --------------------------------------------------------
    let notebook = gtk::Notebook::new();
    notebook.append_page(&general_page, Some(&gtk::Label::new(Some("General"))));
    notebook.append_page(&providers_split, Some(&gtk::Label::new(Some("Providers"))));
    notebook.set_vexpand(true);

    // Validate the draft and, on success, write it back into `state`, persist
    // it, apply it live, and invoke `on_commit`. Returns whether it succeeded.
    let commit: Rc<dyn Fn() -> bool> = {
        let state = state.clone();
        let draft = draft.clone();
        let draft_active = draft_active.clone();
        let general_form = general_form.clone();
        let status = status.clone();
        let cache = cache.clone();
        let on_commit = on_commit.clone();
        let dirty = dirty.clone();
        let apply_button = apply_button.clone();
        Rc::new(move || {
            let mut cfg = draft.borrow().clone();
            general_form.store(&mut cfg);

            if let Err(msg) = cfg.validate() {
                status.set_text(&msg);
                return false;
            }

            {
                let mut st = state.borrow_mut();
                st.config = cfg.clone();
                // Clamp: the active provider may have lost mapsets in an edit.
                let (ap, am) = draft_active.get();
                let ap = ap.min(st.config.providers.len() - 1);
                let am = am.min(st.config.providers[ap].mapset_count() - 1);
                st.active_provider = ap;
                st.active_mapset = am;
                draft_active.set((ap, am));
                let max_zoom = st.max_zoom();
                st.map.zoom = st.map.zoom.min(max_zoom);
            }
            *draft.borrow_mut() = cfg.clone();

            let msg = match state.borrow().save_config() {
                Ok(()) => "Saved.".to_string(),
                Err(e) => format!("Save failed: {e}"),
            };
            status.set_text(&msg);

            cache.update_policy(&cfg.cache);
            {
                let cache = cache.clone();
                std::thread::spawn(move || cache.enforce_policy());
            }
            on_commit();
            dirty.set(false);
            apply_button.set_sensitive(false);
            true
        })
    };

    {
        let window = window.clone();
        cancel_button.connect_clicked(move |_| window.close());
    }
    {
        let commit = commit.clone();
        apply_button.connect_clicked(move |_| {
            commit();
        });
    }
    {
        let window = window.clone();
        let commit = commit.clone();
        let dirty = dirty.clone();
        ok_button.connect_clicked(move |_| {
            // Nothing to do: OK behaves like Cancel when nothing was touched.
            if !dirty.get() || commit() {
                window.close();
            }
        });
    }

    // Reset Defaults (all tabs): general/cache fields and the provider list.
    {
        let draft = draft.clone();
        let draft_active = draft_active.clone();
        let general_form = general_form.clone();
        let list = list.clone();
        reset_button.connect_clicked(move |_| {
            let defaults = Config::default();
            general_form.load(&defaults);
            draft.borrow_mut().providers = defaults.providers;
            draft_active.set((0, 0));
            refresh_list(&list, &draft);
            select_index(&list, 0);
            mark_dirty();
        });
    }

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&reset_button);
    buttons.append(&cancel_button);
    buttons.append(&apply_button);
    buttons.append(&ok_button);

    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    bottom.set_margin_start(12);
    bottom.set_margin_end(12);
    bottom.set_margin_bottom(12);
    bottom.append(&status);
    status.set_hexpand(true);
    bottom.append(&buttons);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&notebook);
    root.append(&bottom);

    window.set_child(Some(&root));
    window.present();
    window
}

/// Rebuild the provider list rows from the draft config: the name, plus a
/// dim line listing the mapsets of providers that have any.
fn refresh_list(list: &gtk::ListBox, draft: &Rc<RefCell<Config>>) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for provider in &draft.borrow().providers {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        row.set_margin_start(8);
        row.set_margin_end(8);
        let name = gtk::Label::new(Some(&provider.name));
        name.set_halign(gtk::Align::Start);
        if provider.is_active() {
            row.append(&name);
        } else {
            let title = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            title.append(&name);
            let inactive = gtk::Label::new(Some("inactive: needs an API key"));
            inactive.add_css_class("error");
            title.append(&inactive);
            row.append(&title);
        }
        if !provider.mapsets.is_empty() {
            let labels: Vec<&str> =
                (0..provider.mapsets.len()).filter_map(|i| provider.mapset_label(i)).collect();
            let mapsets = gtk::Label::new(Some(&labels.join(", ")));
            mapsets.set_halign(gtk::Align::Start);
            mapsets.set_ellipsize(gtk::pango::EllipsizeMode::End);
            mapsets.add_css_class("dim-label");
            row.append(&mapsets);
        }
        list.append(&row);
    }
}

fn select_index(list: &gtk::ListBox, idx: usize) {
    if let Some(row) = list.row_at_index(idx as i32) {
        list.select_row(Some(&row));
    }
}
