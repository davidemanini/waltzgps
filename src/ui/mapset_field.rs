//! An editable list of a [`Provider`]'s mapsets (id, optional label,
//! optional max-zoom override), for the provider edit dialog.
//!
//! The rows live in a `gtk::ListBox`, which is the single source of truth:
//! no parallel `Vec` of rows to keep in sync. "Add" appends an empty row,
//! "Delete" removes the selected one. Focusing a field selects its row, so
//! "Delete" acts on the row being edited.
//!
//! It is laid out as a table: a fixed column header above a fixed-height
//! scrolled body, so adding rows scrolls instead of growing the dialog.
//! Columns have different natural widths (the zoom spin is narrow), so each
//! column is a horizontal `gtk::SizeGroup` shared by its header label and
//! its cells, which keeps them aligned.

use crate::config::{Mapset, Provider};
use crate::ui::set_margins;
use gtk::prelude::*;

/// Upper bound of the max-zoom spin; 0 means "use the provider's".
const MAX_ZOOM_LIMIT: f64 = 22.0;
/// Height of the scrolled table body (about 3-4 rows).
const LIST_HEIGHT: i32 = 160;
/// Spacing between columns, shared by the header and the rows so they line up.
const COLUMN_SPACING: i32 = 6;
/// Inner margin of the header and of each row.
const ROW_MARGIN: i32 = 4;

/// One size group per column: id, label, max zoom.
type Columns = [gtk::SizeGroup; 3];

pub struct MapsetListField {
    container: gtk::Box,
    list_box: gtk::ListBox,
    columns: Columns,
}

impl MapsetListField {
    pub fn build() -> MapsetListField {
        let columns: Columns =
            std::array::from_fn(|_| gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal));

        let list_box = gtk::ListBox::new();
        list_box.set_selection_mode(gtk::SelectionMode::Single);
        list_box.set_placeholder(Some(&gtk::Label::new(Some("No mapsets"))));

        let header = gtk::Box::new(gtk::Orientation::Horizontal, COLUMN_SPACING);
        set_margins(&header, ROW_MARGIN);
        for ((title, expand), column) in
            [("Id", true), ("Label", true), ("Max zoom", false)].into_iter().zip(&columns)
        {
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.0);
            label.set_hexpand(expand);
            // Roughly the entry's internal padding, so titles sit over the text.
            label.set_margin_start(8);
            label.add_css_class("heading");
            column.add_widget(&label);
            header.append(&label);
        }

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_min_content_height(LIST_HEIGHT);
        scrolled.set_vexpand(true);
        scrolled.set_child(Some(&list_box));

        let table = gtk::Box::new(gtk::Orientation::Vertical, 0);
        table.append(&header);
        table.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        table.append(&scrolled);

        let frame = gtk::Frame::new(None);
        frame.set_child(Some(&table));

        let add_button = gtk::Button::with_label("Add");
        let delete_button = gtk::Button::with_label("Delete");
        delete_button.set_sensitive(false);

        {
            let list_box = list_box.clone();
            let columns = columns.clone();
            add_button.connect_clicked(move |_| {
                let (row, id_entry) = add_row(&list_box, &columns, None);
                list_box.select_row(Some(&row));
                id_entry.grab_focus();
            });
        }
        {
            let list_box = list_box.clone();
            delete_button.connect_clicked(move |_| {
                let Some(row) = list_box.selected_row() else { return };
                let index = row.index();
                list_box.remove(&row);
                // Keep a selection so repeated "Delete" clicks keep working.
                let next = list_box
                    .row_at_index(index)
                    .or_else(|| (index > 0).then(|| list_box.row_at_index(index - 1)).flatten());
                list_box.select_row(next.as_ref());
            });
        }
        {
            let delete_button = delete_button.clone();
            list_box.connect_row_selected(move |_, row| delete_button.set_sensitive(row.is_some()));
        }

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.append(&add_button);
        buttons.append(&delete_button);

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
        container.append(&frame);
        container.append(&buttons);

        MapsetListField { container, list_box, columns }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Rebuild the row list from `provider.mapsets`.
    pub fn load(&self, provider: &Provider) {
        self.list_box.remove_all();
        for m in &provider.mapsets {
            add_row(&self.list_box, &self.columns, Some(m));
        }
    }

    /// Collect all rows with a non-empty id into `provider.mapsets`,
    /// silently dropping blank-id rows. A blank label and a zero max zoom
    /// are stored as `None` (fall back to the id / provider max zoom).
    pub fn store(&self, provider: &mut Provider) {
        let mut mapsets = Vec::new();
        let mut index = 0;
        while let Some(row) = self.list_box.row_at_index(index) {
            index += 1;
            let (id_entry, label_entry, max_zoom_spin) = row_fields(&row);
            let id = id_entry.text().trim().to_string();
            if id.is_empty() {
                continue;
            }
            let label = label_entry.text().trim().to_string();
            let max_zoom = max_zoom_spin.value_as_int() as u8;
            mapsets.push(Mapset {
                id,
                label: (!label.is_empty()).then_some(label),
                max_zoom: (max_zoom != 0).then_some(max_zoom),
            });
        }
        provider.mapsets = mapsets;
    }
}

/// Build one row (id + label + max zoom), append it to `list_box`, and
/// return it along with its id entry so the caller can focus it.
fn add_row(
    list_box: &gtk::ListBox,
    columns: &Columns,
    mapset: Option<&Mapset>,
) -> (gtk::ListBoxRow, gtk::Entry) {
    let id_entry = gtk::Entry::new();
    id_entry.set_placeholder_text(Some("e.g. outdoor"));
    id_entry.set_hexpand(true);
    let label_entry = gtk::Entry::new();
    label_entry.set_placeholder_text(Some("Same as id"));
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

    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, COLUMN_SPACING);
    set_margins(&row_box, ROW_MARGIN);
    let cells: [&gtk::Widget; 3] =
        [id_entry.upcast_ref(), label_entry.upcast_ref(), max_zoom_spin.upcast_ref()];
    for (cell, column) in cells.into_iter().zip(columns) {
        column.add_widget(cell);
        row_box.append(cell);
    }

    let row = gtk::ListBoxRow::new();
    row.set_activatable(false);
    row.set_child(Some(&row_box));
    list_box.append(&row);

    // Clicking into a field doesn't select the row by itself (the field
    // claims the click), so select it on focus. Weak ref: the row owns the
    // fields, which own this controller.
    for cell in cells {
        let focus = gtk::EventControllerFocus::new();
        let row = row.downgrade();
        focus.connect_enter(move |_| {
            let Some(row) = row.upgrade() else { return };
            if let Some(list_box) = row.parent().and_downcast::<gtk::ListBox>() {
                list_box.select_row(Some(&row));
            }
        });
        cell.add_controller(focus);
    }

    (row, id_entry)
}

/// The id entry, label entry and max-zoom spin of a row built by [`add_row`].
fn row_fields(row: &gtk::ListBoxRow) -> (gtk::Entry, gtk::Entry, gtk::SpinButton) {
    let row_box = row.child().expect("mapset row has a child");
    let id_entry = row_box
        .first_child()
        .and_downcast::<gtk::Entry>()
        .expect("first child is the id entry");
    let label_entry = id_entry
        .next_sibling()
        .and_downcast::<gtk::Entry>()
        .expect("second child is the label entry");
    let max_zoom_spin = label_entry
        .next_sibling()
        .and_downcast::<gtk::SpinButton>()
        .expect("third child is the max-zoom spin");
    (id_entry, label_entry, max_zoom_spin)
}
