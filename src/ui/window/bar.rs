//! The bar under the board: what is selected, and what can be done with it.

use super::*;

enum Previewable {
    Audio(SourceName),
    Camera(CapturePath),
}

/// The widgets of the bar. Most only show for the wires they apply to.
#[derive(Clone)]
pub(super) struct Bar {
    pub(super) info: gtk::Label,
    pub(super) delay_box: gtk::Box,
    pub(super) delay: gtk::SpinButton,
    pub(super) buffer_box: gtk::Box,
    pub(super) buffer_mode: gtk::DropDown,
    pub(super) margin: gtk::SpinButton,
    pub(super) backlog: gtk::SpinButton,
    pub(super) volume_box: gtk::Box,
    pub(super) volume: gtk::Scale,
    pub(super) quality: gtk::DropDown,
    pub(super) mirror: gtk::CheckButton,
    pub(super) mute: gtk::CheckButton,
    pub(super) baud: gtk::DropDown,
    pub(super) add_audio: gtk::Button,
    pub(super) restart: gtk::Button,
    pub(super) screenshot: gtk::Button,
    pub(super) record: gtk::Button,
    pub(super) open_log: gtk::Button,
    pub(super) rename: gtk::Button,
    pub(super) hide: gtk::Button,
    pub(super) remove_device: gtk::Button,
    pub(super) level: gtk::LevelBar,
    pub(super) spectrogram: gtk::DrawingArea,
    pub(super) preview: gtk::Button,
    pub(super) reverse: gtk::Button,
    pub(super) remove: gtk::Button,
    pub(super) autoconnect: gtk::CheckButton,
}

impl Bar {
    /// The widgets, and the box that holds them.
    pub(super) fn new() -> (Self, gtk::Box) {
        let info = gtk::Label::new(None);
        info.set_wrap(true);
        info.set_hexpand(true);
        info.set_xalign(0.0);
        let remove = gtk::Button::with_label("Remove wire");
        remove.add_css_class("destructive-action");
        remove.set_visible(false);
        let reverse = gtk::Button::with_label("Reverse direction");
        reverse.set_tooltip_text(Some("Hear the second speaker on the first instead"));
        reverse.set_visible(false);
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        footer.set_margin_top(8);
        footer.set_margin_bottom(8);
        footer.set_margin_start(16);
        footer.set_margin_end(16);
        let delay = gtk::SpinButton::with_range(0.0, f64::from(Delay::MAX_MS), 10.0);
        delay.set_tooltip_text(Some("Delay this audio to line it up with video"));
        let delay_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        delay_box.append(&gtk::Label::new(Some("Delay (ms)")));
        delay_box.append(&delay);
        delay_box.set_visible(false);
        let buffer_mode = gtk::DropDown::from_strings(&["Fixed buffer", "Adaptive buffer"]);
        buffer_mode.set_tooltip_text(Some(
            "Fixed uses the margin and backlog below. Adaptive grows the margin \
             when audio is late or dropped and shrinks it while the link behaves",
        ));
        let margin = gtk::SpinButton::with_range(0.0, f64::from(Margin::MAX_MS), 10.0);
        margin.set_tooltip_text(Some(
            "Audio held back before playing resumes after running dry",
        ));
        let backlog = gtk::SpinButton::with_range(
            f64::from(Backlog::MIN_MS),
            f64::from(Backlog::MAX_MS),
            10.0,
        );
        backlog.set_tooltip_text(Some(
            "Audio allowed to queue before the oldest is dropped, which is the \
             longest stall that is absorbed",
        ));
        let buffer_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buffer_box.append(&buffer_mode);
        buffer_box.append(&gtk::Label::new(Some("Margin (ms)")));
        buffer_box.append(&margin);
        buffer_box.append(&gtk::Label::new(Some("Backlog (ms)")));
        buffer_box.append(&backlog);
        buffer_box.set_visible(false);
        let volume = gtk::Scale::with_range(
            gtk::Orientation::Horizontal,
            0.0,
            f64::from(Volume::MAX_PERCENT),
            5.0,
        );
        volume.set_width_request(160);
        volume.set_draw_value(true);
        volume.set_format_value_func(|_, percent| format!("{percent:.0}%"));
        // Marks where the audio is left as it is.
        volume.add_mark(
            f64::from(Volume::default().percent()),
            gtk::PositionType::Bottom,
            None,
        );
        let volume_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        volume_box.append(&gtk::Label::new(Some("Volume")));
        volume_box.append(&volume);
        volume_box.set_visible(false);
        let quality = gtk::DropDown::from_strings(&[
            "480p · 1 Mbit/s",
            "720p · 4 Mbit/s",
            "1080p · 8 Mbit/s",
            "Native · 20 Mbit/s",
        ]);
        quality.set_visible(false);
        let rates = Baud::ALL.map(|b| format!("{} baud", b.rate()));
        let baud = gtk::DropDown::from_strings(&rates.each_ref().map(String::as_str));
        baud.set_visible(false);
        footer.append(&volume_box);
        footer.append(&delay_box);
        footer.append(&quality);
        let mirror = gtk::CheckButton::with_label("Mirror");
        mirror.set_tooltip_text(Some("Flip the picture left to right"));
        mirror.set_visible(false);
        footer.append(&mirror);
        let mute = gtk::CheckButton::new();
        mute.set_visible(false);
        footer.append(&mute);
        footer.append(&baud);
        let add_audio = gtk::Button::with_label("Also send its audio");
        add_audio.set_tooltip_text(Some("Add a separate wire for this device's sound"));
        add_audio.set_visible(false);
        footer.append(&add_audio);
        let restart = gtk::Button::new();
        restart.set_visible(false);
        footer.append(&restart);
        let screenshot = gtk::Button::with_label("Screenshot");
        screenshot.set_visible(false);
        footer.append(&screenshot);
        let record = gtk::Button::new();
        record.set_visible(false);
        footer.append(&record);
        let open_log = gtk::Button::with_label("Open log");
        open_log.set_visible(false);
        footer.append(&open_log);
        let level = gtk::LevelBar::new();
        level.set_width_request(160);
        level.set_valign(gtk::Align::Center);
        // The default colours suggest a high level is bad.
        for offset in ["low", "high", "full"] {
            level.remove_offset_value(Some(offset));
        }
        level.set_visible(false);
        footer.append(&level);
        let spectrogram = gtk::DrawingArea::new();
        spectrogram.set_content_height(180);
        spectrogram.set_margin_top(8);
        spectrogram.set_margin_start(16);
        spectrogram.set_margin_end(16);
        spectrogram.set_visible(false);
        let preview = gtk::Button::new();
        preview.set_visible(false);
        footer.append(&preview);
        let rename = gtk::Button::with_label("Rename…");
        rename.set_visible(false);
        footer.append(&rename);
        let hide = gtk::Button::new();
        hide.set_visible(false);
        footer.append(&hide);
        let remove_device = gtk::Button::with_label("Delete device");
        remove_device.set_visible(false);
        footer.append(&remove_device);
        footer.append(&reverse);
        footer.append(&remove);
        let autoconnect = gtk::CheckButton::with_label("Connect on startup");
        footer.append(&autoconnect);

        // The description goes above the controls, which for some wires need
        // the whole width.
        footer.set_halign(gtk::Align::End);
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
        info.set_margin_top(8);
        info.set_margin_start(16);
        info.set_margin_end(16);
        // On a row of its own: beside the other controls, it would make the
        // window wider than most screens leave room for.
        buffer_box.set_halign(gtk::Align::End);
        buffer_box.set_margin_top(8);
        buffer_box.set_margin_start(16);
        buffer_box.set_margin_end(16);
        bottom.append(&info);
        bottom.append(&spectrogram);
        bottom.append(&buffer_box);
        bottom.append(&footer);
        let widgets = Self {
            info,
            delay_box,
            delay,
            buffer_box,
            buffer_mode,
            margin,
            backlog,
            volume_box,
            volume,
            quality,
            mirror,
            mute,
            baud,
            add_audio,
            restart,
            screenshot,
            record,
            open_log,
            rename,
            hide,
            remove_device,
            level,
            spectrogram,
            preview,
            reverse,
            remove,
            autoconnect,
        };
        (widgets, bottom)
    }
}

impl App {
    /// Brings the bar up to date with what is selected.
    pub(super) fn show_bar(&self, state: &State) {
        let connection = &state.snapshot.connection;
        self.widgets
            .bar
            .remove
            .set_visible(state.selected.is_some());
        self.widgets.bar.reverse.set_visible(
            state
                .selected
                .as_ref()
                .is_some_and(|route| route.reversed().is_some()),
        );
        // A setting of the app, so only shown when no wire or device is.
        self.widgets
            .bar
            .autoconnect
            .set_visible(state.selected.is_none() && state.picked.is_none());
        self.show_settings(state);
        self.show_capture_controls(state);
        self.show_log_button(state);
        self.show_preview_controls(state);
        self.show_device_controls(state);
        let info = match (&state.selected, connection) {
            (Some(route), _) => {
                let status = match state.snapshot.routes.iter().find(|(r, _)| r == route) {
                    Some((_, Status::Starting)) => "starting".to_owned(),
                    Some((_, Status::Running)) => "running".to_owned(),
                    Some((_, Status::Failed(e))) => format!("failed: {e}"),
                    Some((route, Status::Stopped)) if route.shows_in_window() => {
                        "window closed".to_owned()
                    }
                    Some((_, Status::Stopped)) | None => "not running".to_owned(),
                };
                let mut wire = model::describe(route, &state.snapshot);
                if state.config.pipeline.settings(route).muted {
                    wire.push_str("  [muted]");
                }
                let mut info = format!("{wire}  ({status})");
                if let Some(rates) = state.meter.rates(route) {
                    info = format!("{info}\n{}", stats::long(route, &rates));
                    let history = stats::sparkline(&state.meter.history(route));
                    info = format!("{info}\nLast minute  {history}");
                }
                if let Some(path) = model::virtual_port_path(route) {
                    info = format!("{info}\nVirtual port: {path}");
                }
                if let Some(path) = state.taps.get(route).and_then(|tap| tap.recording()) {
                    info = format!("{info}\n● Saving to {}", path.display());
                }
                info
            }
            (None, Connection::Failed(e)) => e.clone(),
            (None, Connection::Reconnecting(e)) => {
                format!("Connection lost, reconnecting… ({e})")
            }
            (None, _) => "Drag from a source to a destination to add a wire, \
                          or click both ends. Click a wire to inspect it."
                .to_owned(),
        };
        self.widgets.bar.info.set_label(&info);
    }

    /// The selected wire and its tap, if it is one that can be saved from.
    pub(super) fn tapped(state: &State) -> Option<(&Route, Arc<Tap>)> {
        let route = state.selected.as_ref()?;
        let running = state
            .snapshot
            .routes
            .iter()
            .any(|(r, status)| r == route && *status == Status::Running);
        let tap = state.taps.get(route)?;
        running.then_some((route, tap))
    }

    pub(super) fn take_screenshot(&self) {
        let recent = Self::tapped(&self.state.borrow()).map(|(_, tap)| tap.recent());
        let Some(video) = recent else { return };
        let app = self.clone();
        // Decoding takes a moment, so do it off the window's thread.
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || capture::screenshot(video)).await {
                Ok(Ok(path)) => app.toast(&format!("Saved {}", path.display())),
                Ok(Err(e)) => app.toast(&e),
                Err(_) => app.toast("could not take the screenshot"),
            }
        });
    }

    pub(super) fn toggle_recording(&self) {
        let (video, tap) = match Self::tapped(&self.state.borrow()) {
            Some((route, tap)) => (route.kind() == Kind::Video, tap),
            None => return,
        };
        let Some(path) = tap.stop() else {
            let started = if video {
                capture::record_video(&tap)
            } else {
                capture::record_log(&tap)
            };
            if let Err(e) = started {
                self.toast(&e);
            }
            self.refresh();
            return;
        };
        self.refresh();
        if !video {
            self.toast(&format!("Saved {}", path.display()));
            return;
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            if let Ok(saved) = gio::spawn_blocking(move || capture::to_mp4(path)).await {
                app.toast(&format!("Saved {}", saved.display()));
            }
        });
    }

    pub(super) fn open_log(&self) {
        let Some(path) = log::path() else { return };
        let file = gio::File::for_path(path);
        let app = self.clone();
        gtk::FileLauncher::new(Some(&file)).launch(
            Some(&self.widgets.window),
            gio::Cancellable::NONE,
            move |opened| {
                // Not every desktop has a program set up for it.
                if opened.is_err() {
                    app.toast(&format!("The log is at {}", path.display()));
                }
            },
        );
    }

    /// Offered when something has gone wrong.
    pub(super) fn show_log_button(&self, state: &State) {
        let wire_failed = state.selected.as_ref().is_some_and(|selected| {
            state
                .snapshot
                .routes
                .iter()
                .any(|(r, s)| r == selected && matches!(s, Status::Failed(_)))
        });
        let connection_failed = state.selected.is_none()
            && matches!(
                state.snapshot.connection,
                Connection::Failed(_) | Connection::Reconnecting(_)
            );
        self.widgets
            .bar
            .open_log
            .set_visible(log::path().is_some() && (wire_failed || connection_failed));
    }

    pub(super) fn show_capture_controls(&self, state: &State) {
        let tapped = Self::tapped(state);
        let video = tapped
            .as_ref()
            .is_some_and(|(route, _)| route.kind() == Kind::Video);
        self.widgets.bar.screenshot.set_visible(video);
        self.widgets.bar.record.set_visible(tapped.is_some());
        let Some((_, tap)) = tapped else { return };
        self.widgets
            .bar
            .record
            .set_label(match (tap.recording().is_some(), video) {
                (true, true) => "Stop recording",
                (true, false) => "Stop log",
                (false, true) => "Record",
                (false, false) => "Log to file",
            });
    }

    /// What a preview of the picked card would show, if it can have one: the
    /// sound of an audio device, or a camera on this computer.
    fn previewable(state: &State) -> Option<Previewable> {
        let picked = state.picked.as_ref()?;
        if let End::From(Outlet::LocalVideo(VideoSource::Camera(capture))) = picked {
            return Some(Previewable::Camera(capture.clone()));
        }
        model::listenable(picked, &state.snapshot).map(Previewable::Audio)
    }

    pub(super) fn toggle_preview(&self) {
        let started = {
            let mut state = self.state.borrow_mut();
            if state.preview.take().is_some() {
                None
            } else {
                match Self::previewable(&state) {
                    Some(Previewable::Audio(source)) => {
                        Some(Ok(Preview::Audio(Listening::start(source))))
                    }
                    Some(Previewable::Camera(capture)) => {
                        Some(Watching::start(&capture).map(Preview::Camera))
                    }
                    None => None,
                }
            }
        };
        match started {
            Some(Ok(preview)) => self.state.borrow_mut().preview = Some(preview),
            Some(Err(e)) => self.toast(&e),
            None => {}
        }
        self.refresh();
    }

    /// Moves the level meter, and notices a preview that has ended.
    pub(super) fn update_preview(&self) {
        let ended = match &self.state.borrow().preview {
            Some(Preview::Audio(listening)) => match listening.level() {
                Ok(level) => {
                    self.widgets.bar.level.set_value(level);
                    return;
                }
                Err(why) => Err(why),
            },
            Some(Preview::Camera(watching)) => match watching.ended() {
                Some(ended) => ended,
                None => return,
            },
            None => return,
        };
        self.state.borrow_mut().preview = None;
        // Closing the window is not worth a message.
        if let Err(why) = ended {
            self.toast(&format!("preview: {why}"));
        }
        self.refresh();
    }

    /// Shows the preview button for whatever can be previewed.
    pub(super) fn show_preview_controls(&self, state: &State) {
        let label = match (&state.preview, Self::previewable(state)) {
            (Some(Preview::Audio(_)), _) => Some("Stop spectrogram"),
            (Some(Preview::Camera(_)), _) => Some("Close preview"),
            (None, Some(Previewable::Audio(_))) => Some("Show spectrogram"),
            (None, Some(Previewable::Camera(_))) => Some("Preview"),
            _ => None,
        };
        self.widgets.bar.preview.set_visible(label.is_some());
        self.widgets
            .bar
            .preview
            .set_label(label.unwrap_or_default());
        let listening = matches!(state.preview, Some(Preview::Audio(_)));
        self.widgets.bar.level.set_visible(listening);
        self.widgets.bar.spectrogram.set_visible(listening);
    }

    pub(super) fn companion_audio(&self) -> Option<Route> {
        let state = self.state.borrow();
        model::companion_audio(
            state.selected.as_ref()?,
            &state.snapshot,
            &state.config.pipeline,
        )
    }

    /// Shows the controls that apply to the selected wire.
    pub(super) fn show_settings(&self, state: &State) {
        let selected = state.selected.as_ref();
        let kind = selected.map(Route::kind);
        let video = kind == Some(Kind::Video);
        let serial = kind == Some(Kind::Serial);
        let audio = kind == Some(Kind::Audio);
        self.widgets.bar.delay_box.set_visible(audio);
        self.widgets.bar.buffer_box.set_visible(audio);
        self.widgets.bar.volume_box.set_visible(audio);
        self.widgets.bar.quality.set_visible(video);
        self.widgets.bar.mirror.set_visible(video);
        self.widgets.bar.mute.set_visible(audio || video);
        let (label, tooltip) = if video {
            ("Hide picture", "Send black instead, and release the camera")
        } else {
            ("Mute", "Send silence, keeping the device in place")
        };
        self.widgets.bar.mute.set_label(Some(label));
        self.widgets.bar.mute.set_tooltip_text(Some(tooltip));
        self.widgets.bar.baud.set_visible(serial);
        let offer = selected.and_then(|route| {
            model::companion_audio(route, &state.snapshot, &state.config.pipeline)
        });
        self.widgets.bar.add_audio.set_visible(offer.is_some());
        let restart = selected.and_then(|route| {
            let (route, status) = state.snapshot.routes.iter().find(|(r, _)| r == route)?;
            match status {
                Status::Stopped if route.shows_in_window() => Some("Reopen window"),
                Status::Failed(_) => Some("Retry now"),
                _ => None,
            }
        });
        self.widgets.bar.restart.set_visible(restart.is_some());
        self.widgets
            .bar
            .restart
            .set_label(restart.unwrap_or_default());
        let Some(route) = selected else { return };
        let settings = state.config.pipeline.settings(route);
        self.widgets
            .bar
            .delay
            .set_value(f64::from(settings.delay.ms()));
        let buffering = settings.buffering;
        let adaptive = buffering.mode == BufferMode::Adaptive;
        self.widgets
            .bar
            .buffer_mode
            .set_selected(u32::from(adaptive));
        self.widgets
            .bar
            .margin
            .set_value(f64::from(buffering.margin.ms()));
        self.widgets
            .bar
            .backlog
            .set_value(f64::from(buffering.backlog.ms()));
        // The values in use are shown on the wire's info line.
        self.widgets.bar.margin.set_sensitive(!adaptive);
        self.widgets.bar.backlog.set_sensitive(!adaptive);
        self.widgets
            .bar
            .volume
            .set_value(f64::from(settings.volume.percent()));
        if let Some(position) = Quality::ALL.iter().position(|q| *q == settings.quality) {
            self.widgets.bar.quality.set_selected(position as u32);
        }
        self.widgets.bar.mirror.set_active(settings.mirror);
        self.widgets.bar.mute.set_active(settings.muted);
        if let Some(position) = Baud::ALL.iter().position(|b| *b == settings.baud) {
            self.widgets.bar.baud.set_selected(position as u32);
        }
    }
}
