//! An add/remove-able list of custom HTTP header name/value pairs for a
//! [`Provider`].

use crate::config::{Header, Provider};
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

struct HeaderRow {
    row_box: gtk::Box,
    name_entry: gtk::Entry,
    value_entry: gtk::Entry,
}

pub struct HeaderListField {
    container: gtk::Box,
    rows_box: gtk::Box,
    rows: Rc<RefCell<Vec<HeaderRow>>>,
}

impl HeaderListField {
    pub fn build() -> HeaderListField {
        let rows_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let add_button = gtk::Button::with_label("Add header");
        let rows: Rc<RefCell<Vec<HeaderRow>>> = Rc::new(RefCell::new(Vec::new()));

        {
            let rows_box = rows_box.clone();
            let rows = rows.clone();
            add_button.connect_clicked(move |_| add_row(&rows_box, &rows, "", ""));
        }

        let container = gtk::Box::new(gtk::Orientation::Vertical, 6);
        container.append(&rows_box);
        container.append(&add_button);

        HeaderListField { container, rows_box, rows }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.container
    }

    /// Rebuild the row list from `provider.headers`.
    pub fn load(&self, provider: &Provider) {
        for row in self.rows.borrow_mut().drain(..) {
            self.rows_box.remove(&row.row_box);
        }
        for h in &provider.headers {
            add_row(&self.rows_box, &self.rows, &h.name, &h.value);
        }
    }

    /// Collect all rows with a non-empty name into `provider.headers`,
    /// silently dropping blank-name rows (e.g. a trailing empty row left
    /// over from "Add header").
    pub fn store(&self, provider: &mut Provider) {
        provider.headers = self
            .rows
            .borrow()
            .iter()
            .filter_map(|r| {
                let name = r.name_entry.text().trim().to_string();
                if name.is_empty() {
                    return None;
                }
                let value = r.value_entry.text().trim().to_string();
                Some(Header { name, value })
            })
            .collect();
    }
}

/// Build one row (name entry + value entry + remove button), wire its
/// remove button, and append it to both `rows_box` and `rows`.
fn add_row(rows_box: &gtk::Box, rows: &Rc<RefCell<Vec<HeaderRow>>>, name: &str, value: &str) {
    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name_entry = gtk::Entry::new();
    name_entry.set_placeholder_text(Some("Header name"));
    name_entry.set_text(name);
    name_entry.set_hexpand(true);
    let value_entry = gtk::Entry::new();
    value_entry.set_placeholder_text(Some("Header value ({api_key} allowed)"));
    value_entry.set_text(value);
    value_entry.set_hexpand(true);
    let remove_button = gtk::Button::from_icon_name("list-remove-symbolic");

    row_box.append(&name_entry);
    row_box.append(&value_entry);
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

    rows.borrow_mut().push(HeaderRow { row_box, name_entry, value_entry });
}
