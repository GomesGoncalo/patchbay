//! The header menu for switching between named setups.

use std::rc::Rc;

use libadwaita::gtk;
use libadwaita::prelude::*;

use crate::config::Config;
use crate::presets::{PresetName, Presets};

/// What the menu needs from the window.
pub trait Window {
    /// The setup as it is now, to be saved.
    fn current_setup(&self) -> Config;
    fn use_setup(&self, setup: Config);
    fn report(&self, message: &str);
}

pub fn button(presets: Presets, window: Rc<dyn Window>) -> gtk::MenuButton {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.set_width_request(240);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&content));
    let menu = Menu {
        presets,
        window,
        content,
        popover: popover.clone(),
    };
    popover.connect_map(move |_| menu.fill());

    let button = gtk::MenuButton::new();
    button.set_label("Presets");
    button.set_popover(Some(&popover));
    button
}

#[derive(Clone)]
struct Menu {
    presets: Presets,
    window: Rc<dyn Window>,
    content: gtk::Box,
    popover: gtk::Popover,
}

impl Menu {
    /// Rebuilt each time it opens, so it matches what is on disk.
    fn fill(&self) {
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        match self.presets.list() {
            Ok(names) => {
                for name in names {
                    self.content.append(&self.row(name));
                }
            }
            Err(e) => self.window.report(&format!("cannot list presets: {e}")),
        }
        let (row, name) = self.save_row();
        self.content.append(&row);
        name.grab_focus();
    }

    fn row(&self, name: PresetName) -> gtk::Box {
        let apply = gtk::Button::with_label(&name.to_string());
        apply.set_hexpand(true);
        apply.add_css_class("flat");
        let delete = gtk::Button::from_icon_name("user-trash-symbolic");
        delete.set_tooltip_text(Some("Delete this preset"));
        delete.add_css_class("flat");

        let (menu, chosen) = (self.clone(), name.clone());
        apply.connect_clicked(move |_| {
            menu.popover.popdown();
            match menu.presets.load(&chosen) {
                Ok(setup) => menu.window.use_setup(setup),
                Err(e) => menu.window.report(&e.to_string()),
            }
        });
        let menu = self.clone();
        delete.connect_clicked(move |_| {
            if let Err(e) = menu.presets.delete(&name) {
                menu.window.report(&format!("cannot delete {name}: {e}"));
            }
            menu.fill();
        });

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&apply);
        row.append(&delete);
        row
    }

    /// A name field and a button that saves the current setup under it. Also
    /// returns the field, so it can be focused.
    fn save_row(&self) -> (gtk::Box, gtk::Entry) {
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Save current as…"));
        entry.set_hexpand(true);
        let save = gtk::Button::with_label("Save");

        let (menu, name) = (self.clone(), entry.clone());
        save.connect_clicked(move |_| match name.text().parse::<PresetName>() {
            Ok(name) => {
                match menu.presets.save(&name, &menu.window.current_setup()) {
                    Ok(()) => menu.window.report(&format!("Saved preset {name}")),
                    Err(e) => menu.window.report(&e.to_string()),
                }
                menu.fill();
            }
            Err(e) => menu.window.report(&e.to_string()),
        });
        let button = save.clone();
        entry.connect_activate(move |_| button.emit_clicked());

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.append(&entry);
        row.append(&save);
        (row, entry)
    }
}
