//! Naming devices, hiding the ones that are never used, and collapsing groups
//! of them.

use super::*;

impl App {
    /// Offers to rename or hide the card that has been clicked.
    pub(super) fn show_device_controls(&self, state: &State) {
        let bar = &self.widgets.bar;
        let picked = state.picked.as_ref();
        bar.rename
            .set_visible(picked.is_some_and(End::can_be_renamed));
        bar.hide.set_visible(picked.is_some());
        let device = picked.and_then(End::virtual_device);
        bar.remove_device.set_visible(device.is_some());
        if let (Some(end), Some(device)) = (picked, device) {
            let free = !model::virtual_in_use(device, end.side(), &state.config.pipeline);
            bar.remove_device.set_sensitive(free);
            bar.remove_device
                .set_tooltip_text((!free).then_some("Remove its wires first"));
        }
        let Some(end) = picked else { return };
        let hidden = state.prefs.is_hidden(&end.id());
        let allowed = hidden || model::can_be_hidden(end, &state.config.pipeline);
        bar.hide.set_label(if hidden { "Unhide" } else { "Hide" });
        bar.hide.set_sensitive(allowed);
        bar.hide
            .set_tooltip_text((!allowed).then_some("Remove its wires first"));
    }

    pub(super) fn toggle_hidden(&self) {
        {
            let mut state = self.state.borrow_mut();
            let Some(end) = state.picked.take() else {
                return;
            };
            let id = end.id();
            let hidden = state.prefs.is_hidden(&id);
            state.prefs.set_hidden(id, !hidden);
        }
        self.prefs_changed();
    }

    pub(super) fn add_virtual(&self, place: Place, kind: VirtualKind) {
        {
            let mut state = self.state.borrow_mut();
            state.config.virtuals.add(place, kind);
            state.snapshot = state.named_snapshot();
        }
        self.save();
        self.refresh();
    }

    /// Forgets the virtual device that has been clicked, and what it was called.
    pub(super) fn remove_virtual(&self) {
        {
            let mut state = self.state.borrow_mut();
            let Some(end) = state.picked.clone() else {
                return;
            };
            let Some(device) = end.virtual_device() else {
                return;
            };
            let side = end.side();
            if model::virtual_in_use(device, side, &state.config.pipeline) {
                return;
            }
            // So that nothing is left to be inherited, or shown as hidden.
            for end in model::ends_of(device, model::place(side)) {
                state.prefs.rename(end.id(), None);
                state.prefs.set_hidden(end.id(), false);
            }
            state.config.virtuals.remove(device);
            state.picked = None;
            state.snapshot = state.named_snapshot();
        }
        self.save();
        self.prefs_changed();
    }

    pub(super) fn set_collapsed(&self, side: Side, kind: Kind, collapsed: bool) {
        {
            let mut state = self.state.borrow_mut();
            // The card being wired from may be about to disappear.
            state.picked = None;
            state
                .prefs
                .set_collapsed(model::section_id(side, kind), collapsed);
        }
        self.prefs_changed();
    }

    pub(super) fn ask_for_name(&self) {
        let (end, current) = {
            let state = self.state.borrow();
            let Some(end) = state.picked.clone() else {
                return;
            };
            let current = state.prefs.name(&end.id()).cloned();
            (end, current)
        };
        let entry = gtk::Entry::new();
        entry.set_text(current.as_ref().map_or("", Nickname::as_str));
        entry.set_placeholder_text(Some("e.g. Desk mic"));
        entry.set_activates_default(true);
        let dialog = adw::AlertDialog::new(
            Some("Rename this device"),
            Some("Only changes what patchbay calls it. Leave empty to use its own name."),
        );
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
        dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("rename"));
        dialog.set_close_response("cancel");
        let app = self.clone();
        let typed = entry.clone();
        dialog.connect_response(Some("rename"), move |_, _| {
            app.rename(&end, &typed.text());
        });
        dialog.present(Some(&self.widgets.window));
        entry.grab_focus();
    }

    fn rename(&self, end: &End, typed: &str) {
        let name = if typed.trim().is_empty() {
            None
        } else {
            match typed.parse::<Nickname>() {
                Ok(name) => Some(name),
                Err(e) => return self.toast(&e.to_string()),
            }
        };
        {
            let mut state = self.state.borrow_mut();
            state.prefs.rename(end.id(), name);
            state.snapshot = state.named_snapshot();
            state.picked = None;
        }
        self.prefs_changed();
    }

    fn prefs_changed(&self) {
        let saved = {
            let state = self.state.borrow();
            state
                .prefs_path
                .as_deref()
                .map(|path| state.prefs.save(path))
        };
        if let Some(Err(e)) = saved {
            self.toast(&e.to_string());
        }
        self.refresh();
    }
}
