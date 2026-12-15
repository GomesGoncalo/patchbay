//! Saving and loading setups, and asking permission for what they do.

use super::*;

impl App {
    pub(super) fn save(&self) {
        let result = {
            let state = self.state.borrow();
            state
                .config_path
                .as_deref()
                .map(|path| state.config.save(path))
        };
        if let Some(Err(e)) = result {
            self.toast(&e.to_string());
        }
    }

    /// Turning it on gives permission in advance, so it asks for that first.
    pub(super) fn set_connect_on_start(&self, wanted: bool) {
        if self.state.borrow().config.connect_on_start == wanted {
            return;
        }
        if !wanted {
            self.state.borrow_mut().config.connect_on_start = false;
            self.save();
            return;
        }
        // Stays unticked until allowed.
        self.widgets.bar.autoconnect.set_active(false);
        let wires = self
            .consequences(&self.state.borrow().config.pipeline)
            .unwrap_or_default();
        let body = format!(
            "Each time patchbay opens it will connect and start your wires, \
             including ones you add later, without asking again.\n\n{wires}"
        );
        let app = self.clone();
        self.ask_permission("Connect on startup?", &body, move || {
            app.state.borrow_mut().config.connect_on_start = true;
            app.widgets.bar.autoconnect.set_active(true);
            app.save();
        });
    }

    /// Connecting starts any saved wires, so those need permission first.
    pub(super) fn ask_to_connect(&self, host: SshHost) {
        let changes = self.consequences(&self.state.borrow().config.pipeline);
        let app = self.clone();
        let connect = move || {
            app.state.borrow_mut().config.host = Some(host.clone());
            app.save();
            app.send(Command::Connect(host.clone()));
        };
        match changes {
            None => connect(),
            Some(changes) => {
                self.ask_permission("Connect and start these wires?", &changes, connect);
            }
        }
    }

    /// A bulleted list of what the wires will do, if there are any.
    pub(super) fn consequences(&self, pipeline: &Pipeline) -> Option<String> {
        let state = self.state.borrow();
        let lines: Vec<String> = pipeline
            .routes()
            .iter()
            .filter(|r| model::touches_other_computer(r))
            .map(|r| format!("• {}", model::consequence(r, &state.snapshot)))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    pub(super) fn file_dialog(title: &str) -> gtk::FileDialog {
        let json = gtk::FileFilter::new();
        json.set_name(Some("patchbay setups (*.json)"));
        json.add_pattern("*.json");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&json);
        gtk::FileDialog::builder()
            .title(title)
            .filters(&filters)
            .initial_name("patchbay.json")
            .build()
    }

    pub(super) fn choose_file_to_save(&self) {
        let app = self.clone();
        Self::file_dialog("Save setup").save(
            Some(&self.widgets.window),
            gio::Cancellable::NONE,
            // An error here means the user dismissed the dialog.
            move |chosen| {
                if let Some(path) = chosen.ok().and_then(|file| file.path()) {
                    app.save_to(&path);
                }
            },
        );
    }

    /// The config as it would be saved, including a host that has been typed
    /// but not connected to yet.
    pub(super) fn config_to_save(&self) -> Config {
        let mut config = self.state.borrow().config.clone();
        if let Ok(host) = self.widgets.host.text().parse() {
            config.host = Some(host);
        }
        config
    }

    pub(super) fn save_to(&self, path: &Path) {
        match self.config_to_save().save(path) {
            Ok(()) => self.toast(&format!("Saved {}", path.display())),
            Err(e) => self.toast(&e.to_string()),
        }
    }

    pub(super) fn choose_file_to_load(&self) {
        let app = self.clone();
        Self::file_dialog("Load setup").open(
            Some(&self.widgets.window),
            gio::Cancellable::NONE,
            move |chosen| {
                if let Some(path) = chosen.ok().and_then(|file| file.path()) {
                    match Config::load(&path) {
                        Ok(config) => app.use_config(config),
                        Err(e) => app.toast(&e.to_string()),
                    }
                }
            },
        );
    }

    /// Replaces the wires, and the host too unless a connection is in use.
    pub(super) fn use_config(&self, loaded: Config) {
        let connection = self.state.borrow().snapshot.connection.clone();
        let connected = matches!(
            connection,
            Connection::Connected | Connection::Connecting | Connection::Reconnecting(_)
        );
        let changes = self.consequences(&loaded.pipeline);
        let app = self.clone();
        let apply = move || {
            {
                let mut state = app.state.borrow_mut();
                state.config.pipeline = loaded.pipeline.clone();
                state.config.virtuals = loaded.virtuals.clone();
                state.snapshot = state.named_snapshot();
                state.selected = None;
                state.picked = None;
                if !connected && let Some(host) = &loaded.host {
                    state.config.host = Some(host.clone());
                    app.widgets.host.set_text(host.as_str());
                }
            }
            app.pipeline_changed();
        };
        match changes {
            Some(changes) if connected => {
                self.ask_permission("Replace the running wires?", &changes, apply);
            }
            _ => apply(),
        }
    }

    pub(super) fn ask_permission(&self, heading: &str, body: &str, allowed: impl Fn() + 'static) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_responses(&[("cancel", "Cancel"), ("allow", "Allow")]);
        dialog.set_response_appearance("allow", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        dialog.connect_response(Some("allow"), move |_, _| allowed());
        dialog.present(Some(&self.widgets.window));
    }
}
