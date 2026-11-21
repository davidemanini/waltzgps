//! Modal dialog for adding or editing one [`Provider`], opened from the
//! Providers tab of the preferences window.
//!
//! The dialog edits a copy and hands it back through `on_ok` only once it
//! validates, so the preferences draft never holds a half-edited provider and
//! Cancel needs no undo. Committing to the running app is still up to the
//! preferences window's own Apply/OK.

use crate::config::Provider;
use crate::ui::api_key_field::ApiKeySourceField;
use crate::ui::field::{Field, FieldForm};
use crate::ui::header_field::HeaderListField;
use crate::ui::mapset_field::MapsetListField;
use gtk::prelude::*;
use std::rc::Rc;

/// Scalar `Provider` fields shown at the top of the dialog.
fn provider_fields() -> Vec<Field<Provider>> {
    vec![
        Field::text("Name", |p| p.name.clone(), |p, v| p.name = v),
        Field::text("URL template", |p| p.url.clone(), |p, v| p.url = v),
        Field::bool_switch("TMS (flip Y)", |p| p.tms, |p, v| p.tms = v),
        Field::u64_spin(
            "Max zoom",
            1.0,
            22.0,
            1.0,
            |p| p.max_zoom as u64,
            |p, v| p.max_zoom = v as u8,
        ),
    ]
}

/// Open the dialog on a copy of `initial`. `other_names` are the names of
/// the remaining providers, which the edited one must not reuse. `on_ok`
/// receives the validated provider; the dialog then closes itself.
pub fn show_provider_dialog(
    parent: &gtk::Window,
    title: &str,
    initial: Provider,
    other_names: Vec<String>,
    on_ok: Rc<dyn Fn(Provider)>,
) {
    let window = gtk::Window::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .default_width(640)
        .default_height(620)
        .build();

    let form = FieldForm::<Provider>::build(&provider_fields(), &initial, Some(&window));
    let placeholders = gtk::Label::new(Some(
        "URL placeholders: {z} {x} {y}, {mapset} (the selected mapset's id), \
         {api_key} (the resolved API key, also allowed in header values).",
    ));
    placeholders.set_halign(gtk::Align::Start);
    placeholders.set_wrap(true);
    placeholders.set_xalign(0.0);
    placeholders.add_css_class("dim-label");

    let mapset_field = MapsetListField::build();
    mapset_field.load(&initial);
    let api_key_field = ApiKeySourceField::build(Some(&window));
    api_key_field.load(&initial);
    let header_field = HeaderListField::build();
    header_field.load(&initial);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(12);
    body.set_margin_end(12);
    body.append(&form.grid);
    body.append(&placeholders);
    for (label, child) in [
        ("Mapsets", mapset_field.widget()),
        ("API key", api_key_field.widget()),
        ("Custom headers", header_field.widget()),
    ] {
        let frame = gtk::Frame::new(Some(label));
        child.set_margin_top(6);
        child.set_margin_bottom(6);
        child.set_margin_start(6);
        child.set_margin_end(6);
        frame.set_child(Some(child));
        body.append(&frame);
    }

    let status = gtk::Label::new(None);
    status.set_halign(gtk::Align::Start);
    status.set_hexpand(true);
    status.set_wrap(true);
    status.set_xalign(0.0);

    let cancel_button = gtk::Button::with_label("Cancel");
    let ok_button = gtk::Button::with_label("OK");
    ok_button.add_css_class("suggested-action");

    {
        let window = window.clone();
        cancel_button.connect_clicked(move |_| window.close());
    }
    {
        let window = window.clone();
        let status = status.clone();
        ok_button.connect_clicked(move |_| {
            let mut p = initial.clone();
            form.store(&mut p);
            mapset_field.store(&mut p);
            api_key_field.store(&mut p);
            header_field.store(&mut p);
            let result = p.validate().and_then(|()| {
                if other_names.contains(&p.name) {
                    Err(format!("Another provider is already named '{}'.", p.name))
                } else {
                    Ok(())
                }
            });
            match result {
                Ok(()) => {
                    on_ok(p);
                    window.close();
                }
                Err(msg) => status.set_text(&msg),
            }
        });
    }

    // Plain `gtk::Window`s don't close on Escape by themselves.
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Escape"),
        Some(gtk::NamedAction::new("window.close")),
    ));
    window.add_controller(shortcuts);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    buttons.append(&cancel_button);
    buttons.append(&ok_button);

    let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    bottom.set_margin_start(12);
    bottom.set_margin_end(12);
    bottom.set_margin_top(6);
    bottom.set_margin_bottom(12);
    bottom.append(&status);
    bottom.append(&buttons);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.append(&body);
    root.append(&bottom);

    window.set_child(Some(&root));
    window.set_default_widget(Some(&ok_button));
    window.present();
}
