pub mod api_key_field;
pub mod field;
pub mod header_field;
pub mod map_view;
pub mod mapset_field;
pub mod preferences;
pub mod provider_dialog;
pub mod window;

use gtk::prelude::*;

/// Set the same `margin` on all four sides of `widget`.
pub fn set_margins(widget: &impl IsA<gtk::Widget>, margin: i32) {
    widget.set_margin_top(margin);
    widget.set_margin_bottom(margin);
    widget.set_margin_start(margin);
    widget.set_margin_end(margin);
}
