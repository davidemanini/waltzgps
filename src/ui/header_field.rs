//! An editable list of custom HTTP header name/value pairs for a
//! [`Provider`].
//!
//! The rows live in a `gtk::ListBox`, which is the single source of truth:
//! no parallel `Vec` of rows to keep in sync. "Add" appends an empty row,
//! "Delete" removes the selected one. Focusing an entry selects its row, so
//! "Delete" acts on the row being edited.
//!
//! It is laid out as a table: a fixed column header above a fixed-height
//! scrolled body, so adding rows scrolls instead of growing the dialog.

use crate::config::{Header, Provider};
use crate::ui::set_margins;
use gtk::prelude::*;

/// Height of the scrolled table body (about 3-4 rows).
const LIST_HEIGHT: i32 = 160;
/// Spacing between columns, shared by the header and the rows so they line up.
const COLUMN_SPACING: i32 = 6;
/// Inner margin of the header and of each row.
const ROW_MARGIN: i32 = 4;

pub struct HeaderListField {
    container: gtk::Box,
    list_box: gtk::ListBox,
}

impl HeaderListField {
    pub fn build() -> HeaderListField {
        let list_box = gtk::ListBox::new();
        list_box.set_selection_mode(gtk::SelectionMode::Single);
        list_box.set_placeholder(Some(&gtk::Label::new(Some("No custom headers"))));

        let header = gtk::Box::new(gtk::Orientation::Horizontal, COLUMN_SPACING);
        header.set_homogeneous(true);
        set_margins(&header, ROW_MARGIN);
        for title in ["Name", "Value"] {
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.0);
            // Roughly the entry's internal padding, so titles sit over the text.
            label.set_margin_start(8);
            label.add_css_class("heading");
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
            add_button.connect_clicked(move |_| {
                let (row, name_entry) = add_row(&list_box, "", "");
                list_box.select_row(Some(&row));
                name_entry.grab_focus();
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

        let container = gtk::Box::new(gtk::Orientation::Vertical, 6);
        container.append(&frame);
        container.append(&buttons);

        HeaderListField { container, list_box }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Rebuild the row list from `provider.headers`.
    pub fn load(&self, provider: &Provider) {
        self.list_box.remove_all();
        for h in &provider.headers {
            add_row(&self.list_box, &h.name, &h.value);
        }
    }

    /// Collect all rows with a non-empty name into `provider.headers`,
    /// silently dropping blank-name rows (e.g. a trailing empty row left
    /// over from "Add").
    pub fn store(&self, provider: &mut Provider) {
        let mut headers = Vec::new();
        let mut index = 0;
        while let Some(row) = self.list_box.row_at_index(index) {
            index += 1;
            let (name_entry, value_entry) = row_entries(&row);
            let name = name_entry.text().trim().to_string();
            if name.is_empty() {
                continue;
            }
            let value = value_entry.text().trim().to_string();
            headers.push(Header { name, value });
        }
        provider.headers = headers;
    }
}

/// Build one row (name entry + value entry), append it to `list_box`, and
/// return it along with its name entry so the caller can focus it.
fn add_row(list_box: &gtk::ListBox, name: &str, value: &str) -> (gtk::ListBoxRow, gtk::Entry) {
    let name_entry = gtk::Entry::new();
    name_entry.set_placeholder_text(Some("Header name"));
    name_entry.set_text(name);
    name_entry.set_hexpand(true);
    let value_entry = gtk::Entry::new();
    value_entry.set_placeholder_text(Some("Header value ({api_key} allowed)"));
    value_entry.set_text(value);
    value_entry.set_hexpand(true);

    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, COLUMN_SPACING);
    row_box.set_homogeneous(true);
    set_margins(&row_box, ROW_MARGIN);
    row_box.append(&name_entry);
    row_box.append(&value_entry);

    let row = gtk::ListBoxRow::new();
    row.set_activatable(false);
    row.set_child(Some(&row_box));
    list_box.append(&row);

    // Clicking into an entry doesn't select the row by itself (the entry
    // claims the click), so select it on focus. Weak ref: the row owns the
    // entries, which own this controller.
    for entry in [&name_entry, &value_entry] {
        let focus = gtk::EventControllerFocus::new();
        let row = row.downgrade();
        focus.connect_enter(move |_| {
            let Some(row) = row.upgrade() else { return };
            if let Some(list_box) = row.parent().and_downcast::<gtk::ListBox>() {
                list_box.select_row(Some(&row));
            }
        });
        entry.add_controller(focus);
    }

    (row, name_entry)
}

/// The name and value entries of a row built by [`add_row`].
fn row_entries(row: &gtk::ListBoxRow) -> (gtk::Entry, gtk::Entry) {
    let row_box = row.child().expect("header row has a child");
    let name_entry = row_box
        .first_child()
        .and_downcast::<gtk::Entry>()
        .expect("first child is the name entry");
    let value_entry = name_entry
        .next_sibling()
        .and_downcast::<gtk::Entry>()
        .expect("second child is the value entry");
    (name_entry, value_entry)
}
