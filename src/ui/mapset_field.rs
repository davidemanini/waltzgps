//! An add/remove-able list of a [`Provider`]'s mapsets (id, optional label,
//! optional max-zoom override), for the provider edit dialog.

use crate::config::{Mapset, Provider};
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Upper bound of the max-zoom spin; 0 means "use the provider's".
const MAX_ZOOM_LIMIT: f64 = 22.0;

struct MapsetRow {
    row_box: gtk::Box,
    id_entry: gtk::Entry,
    label_entry: gtk::Entry,
    max_zoom_spin: gtk::SpinButton,
}

pub struct MapsetListField {
    container: gtk::Box,
    rows_box: gtk::Box,
    rows: Rc<RefCell<Vec<MapsetRow>>>,
}

impl MapsetListField {
    pub fn build() -> MapsetListField {
        let rows_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let add_button = gtk::Button::with_label("Add mapset");
        let rows: Rc<RefCell<Vec<MapsetRow>>> = Rc::new(RefCell::new(Vec::new()));

        {
            let rows_box = rows_box.clone();
            let rows = rows.clone();
            add_button.connect_clicked(move |_| add_row(&rows_box, &rows, None));
        }

        let hint = gtk::Label::new(Some(
            "Leave empty for a single-map provider. Otherwise the URL template \
             must contain {mapset}, which is replaced by the mapset id.",
        ));
        hint.set_halign(gtk::Align::Start);
        hint.set_wrap(true);
        hint.set_xalign(0.0);
        hint.add_css_class("dim-label");

        let container = gtk::Box::new(gtk::Orientation::Vertical, 6);
        container.append(&hint);
        container.append(&rows_box);
        container.append(&add_button);

        MapsetListField { container, rows_box, rows }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Rebuild the row list from `provider.mapsets`.
    pub fn load(&self, provider: &Provider) {
        for row in self.rows.borrow_mut().drain(..) {
            self.rows_box.remove(&row.row_box);
        }
        for m in &provider.mapsets {
            add_row(&self.rows_box, &self.rows, Some(m));
        }
    }

    /// Collect all rows with a non-empty id into `provider.mapsets`,
    /// silently dropping blank-id rows. A blank label and a zero max zoom
    /// are stored as `None` (fall back to the id / provider max zoom).
    pub fn store(&self, provider: &mut Provider) {
        provider.mapsets = self
            .rows
            .borrow()
            .iter()
            .filter_map(|r| {
                let id = r.id_entry.text().trim().to_string();
                if id.is_empty() {
                    return None;
                }
                let label = r.label_entry.text().trim().to_string();
                let max_zoom = r.max_zoom_spin.value_as_int() as u8;
                Some(Mapset {
                    id,
                    label: (!label.is_empty()).then_some(label),
                    max_zoom: (max_zoom != 0).then_some(max_zoom),
                })
            })
            .collect();
    }
}

/// Build one row (id + label + max zoom + remove button), wire its remove
/// button, and append it to both `rows_box` and `rows`.
fn add_row(rows_box: &gtk::Box, rows: &Rc<RefCell<Vec<MapsetRow>>>, mapset: Option<&Mapset>) {
    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let id_entry = gtk::Entry::new();
    id_entry.set_placeholder_text(Some("Id (e.g. outdoor)"));
    id_entry.set_hexpand(true);
    let label_entry = gtk::Entry::new();
    label_entry.set_placeholder_text(Some("Label (same as id)"));
    label_entry.set_hexpand(true);
    let max_zoom_spin = gtk::SpinButton::with_range(0.0, MAX_ZOOM_LIMIT, 1.0);
    max_zoom_spin.set_tooltip_text(Some("Max zoom (default = the provider's)"));
    // 0 means "no override"; show it as a word rather than a zoom level.
    max_zoom_spin.connect_output(|spin| {
        if spin.value_as_int() == 0 {
            spin.set_text("default");
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    max_zoom_spin.connect_input(|spin| (spin.text() == "default").then_some(Ok(0.0)));
    max_zoom_spin.set_width_chars(7);
    if let Some(m) = mapset {
        id_entry.set_text(&m.id);
        label_entry.set_text(m.label.as_deref().unwrap_or_default());
        max_zoom_spin.set_value(m.max_zoom.unwrap_or(0) as f64);
    }
    let remove_button = gtk::Button::from_icon_name("list-remove-symbolic");
    remove_button.set_tooltip_text(Some("Remove mapset"));

    row_box.append(&id_entry);
    row_box.append(&label_entry);
    row_box.append(&max_zoom_spin);
    row_box.append(&remove_button);
    rows_box.append(&row_box);

    {
        let rows_box = rows_box.clone();
        let rows = rows.clone();
        let row_box_for_remove = row_box.clone();
        remove_button.connect_clicked(move |_| {
            rows_box.remove(&row_box_for_remove);
            rows.borrow_mut().retain(|r| r.row_box != row_box_for_remove);
        });
    }

    rows.borrow_mut().push(MapsetRow { row_box, id_entry, label_entry, max_zoom_spin });
}
