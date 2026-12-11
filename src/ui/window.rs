//! The window: two columns of devices with wires drawn between them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::FRAC_PI_2;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use libadwaita::prelude::*;
use libadwaita::{self as adw, gtk};

use gtk::{cairo, gdk, gio, glib};

use super::model::{self, End, Port, Side};
use super::presets_menu;
use super::wire::Curve;
use crate::capture::{self, Tap, Taps};
use crate::config::{self, Config};
use crate::controller::{Command, Connection, Controller, Inventory, Snapshot};
use crate::domain::{SshHost, VideoSource, VideoTarget};
use crate::live::SshConnector;
use crate::log;
use crate::pipeline::{Delay, Outlet, Pipeline, Route, Settings};
use crate::presets::Presets;
use crate::preview::{Listening, Watching};
use crate::relay::Status;
use crate::serial::Baud;
use crate::stats::{self, Meter};
use crate::video::pipeline::Quality;

const CLICK_TOLERANCE: f64 = 10.0;

const CSS: &str = "
.port { padding: 8px 12px; }
.port.picked { outline: 3px solid @accent_color; }
.port.compatible { outline: 2px dashed @accent_color; }
.port.incompatible { opacity: 0.35; }
";

struct State {
    config: Config,
    config_path: Option<PathBuf>,
    snapshot: Snapshot,
    /// First end of a wire being drawn.
    picked: Option<End>,
    selected: Option<Route>,
    /// Where the pointer is while dragging, in canvas coordinates.
    pointer: Option<(f64, f64)>,
    cards: HashMap<End, gtk::Button>,
    shown: (Vec<Port>, Vec<Port>),
    controller: Option<Controller>,
    /// At most one device is being looked at.
    preview: Option<Preview>,
    /// Set until the connection asked for on startup has been made.
    connect_when_ready: bool,
    /// For saving what goes through running wires.
    taps: Taps,
    meter: Meter,
}

enum Preview {
    Input(Listening),
    Camera(Watching),
}

#[derive(Clone)]
struct Widgets {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    host: gtk::Entry,
    connect: gtk::Button,
    load: gtk::Button,
    save: gtk::Button,
    here: gtk::Box,
    there: gtk::Box,
    there_heading: gtk::Label,
    here_hint: gtk::Label,
    there_hint: gtk::Label,
    canvas: gtk::DrawingArea,
    info: gtk::Label,
    delay_box: gtk::Box,
    delay: gtk::SpinButton,
    quality: gtk::DropDown,
    mirror: gtk::CheckButton,
    mute: gtk::CheckButton,
    baud: gtk::DropDown,
    add_audio: gtk::Button,
    restart: gtk::Button,
    screenshot: gtk::Button,
    record: gtk::Button,
    open_log: gtk::Button,
    level: gtk::LevelBar,
    preview: gtk::Button,
    remove: gtk::Button,
    autoconnect: gtk::CheckButton,
}

#[derive(Clone)]
struct App {
    state: Rc<RefCell<State>>,
    widgets: Widgets,
}

pub fn run() -> ExitCode {
    log::start();
    let app = adw::Application::builder()
        .application_id("io.github.lanaudio")
        .build();
    app.connect_activate(|app| match app.active_window() {
        Some(window) => window.present(),
        None => App::build(app),
    });
    if app.run() == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// A heading, the cards, and advice below them.
fn column(heading: &str) -> (gtk::Box, gtk::Box, gtk::Label, gtk::Label) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 8);
    outer.set_width_request(280);
    let label = gtk::Label::new(Some(heading));
    label.add_css_class("title-4");
    let cards = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let hint = gtk::Label::new(None);
    hint.set_wrap(true);
    hint.set_max_width_chars(36);
    hint.set_selectable(true);
    hint.set_can_focus(false);
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");
    outer.append(&label);
    outer.append(&cards);
    outer.append(&hint);
    (outer, cards, label, hint)
}

fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

impl App {
    fn build(application: &adw::Application) {
        install_css();
        let config_path = config::default_path();
        let loaded = config_path.as_deref().map(Config::load);
        let (config, config_error) = match loaded {
            Some(Ok(config)) => (config, None),
            // Keep the broken file for the user to fix rather than overwrite it.
            Some(Err(e)) => (Config::default(), Some(e.to_string())),
            None => (Config::default(), None),
        };
        let config_path = config_path.filter(|_| config_error.is_none());

        let host = gtk::Entry::new();
        host.set_placeholder_text(Some("SSH host, e.g. work-laptop"));
        host.set_width_chars(28);
        if let Some(saved) = &config.host {
            host.set_text(saved.as_str());
        }
        let connect = gtk::Button::with_label("Connect");

        let header = adw::HeaderBar::new();
        header.pack_start(&host);
        header.pack_start(&connect);
        let save = gtk::Button::with_label("Save…");
        save.set_tooltip_text(Some("Save this setup to a file"));
        let load = gtk::Button::with_label("Load…");
        load.set_tooltip_text(Some("Load a setup from a file"));
        header.pack_end(&save);
        header.pack_end(&load);

        let (here_column, here, _, here_hint) = column("This computer");
        let (there_column, there, there_heading, there_hint) = column("Other computer");
        let canvas = gtk::DrawingArea::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_width_request(220);

        let board = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        board.set_margin_top(16);
        board.set_margin_bottom(16);
        board.set_margin_start(16);
        board.set_margin_end(16);
        board.append(&here_column);
        board.append(&canvas);
        board.append(&there_column);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&board));
        scroll.set_vexpand(true);

        let info = gtk::Label::new(None);
        info.set_wrap(true);
        info.set_hexpand(true);
        info.set_xalign(0.0);
        let remove = gtk::Button::with_label("Remove wire");
        remove.add_css_class("destructive-action");
        remove.set_visible(false);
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
        let preview = gtk::Button::new();
        preview.set_visible(false);
        footer.append(&preview);
        footer.append(&remove);
        let autoconnect = gtk::CheckButton::with_label("Connect on startup");
        footer.append(&autoconnect);

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&scroll));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&toasts));
        // The description goes above the controls, which for some wires need
        // the whole width.
        footer.set_halign(gtk::Align::End);
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
        info.set_margin_top(8);
        info.set_margin_start(16);
        info.set_margin_end(16);
        bottom.append(&info);
        bottom.append(&footer);
        view.add_bottom_bar(&bottom);

        let window = adw::ApplicationWindow::builder()
            .application(application)
            .title("lanaudio")
            .default_width(960)
            .default_height(640)
            .content(&view)
            .build();

        let askpass = std::env::current_exe().ok();
        let config_file = std::env::var_os("LANAUDIO_SSH_CONFIG").map(PathBuf::from);
        let taps = Taps::default();
        let for_wires = taps.clone();
        let controller =
            Controller::spawn(move || SshConnector::new(askpass, config_file, for_wires));
        controller.send(Command::SetPipeline(config.pipeline.clone()));

        let connect_when_ready = config.connect_on_start && config.host.is_some();
        autoconnect.set_active(config.connect_on_start);

        let app = App {
            state: Rc::new(RefCell::new(State {
                config,
                config_path,
                snapshot: Snapshot::default(),
                picked: None,
                selected: None,
                pointer: None,
                cards: HashMap::new(),
                shown: Default::default(),
                controller: Some(controller),
                preview: None,
                connect_when_ready,
                taps,
                meter: Meter::default(),
            })),
            widgets: Widgets {
                window,
                toasts,
                host,
                connect,
                load,
                save,
                here,
                there,
                there_heading,
                here_hint,
                there_hint,
                canvas,
                info,
                delay_box,
                delay,
                quality,
                mirror,
                mute,
                baud,
                add_audio,
                restart,
                screenshot,
                record,
                open_log,
                level,
                preview,
                remove,
                autoconnect,
            },
        };
        app.wire_signals(&board);
        // Without a usable config directory there is nowhere to keep presets.
        if let Some(path) = &app.state.borrow().config_path {
            let menu = presets_menu::button(Presets::beside(path), Rc::new(app.clone()));
            header.pack_start(&menu);
        }
        app.refresh();
        app.widgets.window.present();
        app.widgets.host.grab_focus();
        if let Some(e) = config_error {
            app.toast(&format!("{e}. Changes will not be saved."));
        }
    }

    fn wire_signals(&self, board: &gtk::Box) {
        let app = self.clone();
        self.widgets
            .connect
            .connect_clicked(move |_| app.toggle_connection());
        let app = self.clone();
        self.widgets
            .host
            .connect_activate(move |_| app.toggle_connection());

        let app = self.clone();
        self.widgets
            .save
            .connect_clicked(move |_| app.choose_file_to_save());
        let app = self.clone();
        self.widgets
            .load
            .connect_clicked(move |_| app.choose_file_to_load());

        let app = self.clone();
        self.widgets.delay.connect_value_changed(move |spin| {
            // The range of the widget keeps this within bounds.
            if let Ok(delay) = Delay::from_ms(spin.value_as_int().unsigned_abs()) {
                app.change_settings(|settings| settings.delay = delay);
            }
        });
        let app = self.clone();
        self.widgets.quality.connect_selected_notify(move |list| {
            if let Some(&quality) = Quality::ALL.get(list.selected() as usize) {
                app.change_settings(|settings| settings.quality = quality);
            }
        });

        let app = self.clone();
        self.widgets.mirror.connect_toggled(move |check| {
            let mirror = check.is_active();
            app.change_settings(|settings| settings.mirror = mirror);
        });

        let app = self.clone();
        self.widgets.mute.connect_toggled(move |check| {
            let muted = check.is_active();
            app.change_settings(|settings| settings.muted = muted);
        });

        let app = self.clone();
        self.widgets.baud.connect_selected_notify(move |list| {
            if let Some(&baud) = Baud::ALL.get(list.selected() as usize) {
                app.change_settings(|settings| settings.baud = baud);
            }
        });

        let app = self.clone();
        self.widgets.add_audio.connect_clicked(move |_| {
            if let Some(audio) = app.companion_audio() {
                app.add_wire(audio);
                app.refresh();
            }
        });

        let app = self.clone();
        self.widgets.restart.connect_clicked(move |_| {
            let selected = app.state.borrow().selected.clone();
            if let Some(route) = selected {
                app.send(Command::Restart(route));
            }
        });

        let app = self.clone();
        self.widgets
            .open_log
            .connect_clicked(move |_| app.open_log());

        let app = self.clone();
        self.widgets
            .screenshot
            .connect_clicked(move |_| app.take_screenshot());
        let app = self.clone();
        self.widgets
            .record
            .connect_clicked(move |_| app.toggle_recording());

        let app = self.clone();
        self.widgets
            .preview
            .connect_clicked(move |_| app.toggle_preview());

        let app = self.clone();
        self.widgets.remove.connect_clicked(move |_| {
            let selected = app.state.borrow_mut().selected.take();
            if let Some(route) = selected {
                app.state.borrow_mut().config.pipeline.remove(&route);
                app.pipeline_changed();
            }
        });

        let app = self.clone();
        self.widgets
            .autoconnect
            .connect_toggled(move |check| app.set_connect_on_start(check.is_active()));

        let app = self.clone();
        self.widgets
            .canvas
            .set_draw_func(move |_, cr, width, _| app.draw(cr, f64::from(width)));

        let click = gtk::GestureClick::new();
        let app = self.clone();
        click.connect_released(move |_, _, x, y| {
            let width = f64::from(app.widgets.canvas.width());
            let hit = {
                let state = app.state.borrow();
                state
                    .config
                    .pipeline
                    .routes()
                    .iter()
                    .filter_map(|r| Some((app.curve(&state, r, width)?.distance(x, y), r)))
                    .filter(|(distance, _)| *distance <= CLICK_TOLERANCE)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, r)| r.clone())
            };
            {
                let mut state = app.state.borrow_mut();
                state.selected = hit;
                state.picked = None;
            }
            app.refresh();
        });
        self.widgets.canvas.add_controller(click);

        // Follows the pointer during a drag so the new wire can be drawn.
        let motion = gtk::DropControllerMotion::new();
        let app = self.clone();
        let origin = board.clone();
        motion.connect_motion(move |_, x, y| {
            let point = gtk::graphene::Point::new(x as f32, y as f32);
            let local = origin.compute_point(&app.widgets.canvas, &point);
            app.state.borrow_mut().pointer = local.map(|p| (f64::from(p.x()), f64::from(p.y())));
            app.widgets.canvas.queue_draw();
        });
        board.add_controller(motion);

        let app = self.clone();
        glib::timeout_add_local(Duration::from_millis(150), move || {
            let latest = app
                .state
                .borrow()
                .controller
                .as_ref()
                .and_then(Controller::latest);
            if let Some(snapshot) = latest {
                if let Connection::Failed(e) = &snapshot.connection
                    && app.state.borrow().snapshot.connection != snapshot.connection
                {
                    app.toast(e);
                }
                {
                    let mut state = app.state.borrow_mut();
                    state.meter.update(Instant::now(), &snapshot.counters);
                    state.snapshot = snapshot;
                }
                app.pin_devices();
                app.refresh();
                app.connect_on_start_if_due();
            }
            app.update_preview();
            // Card positions are only known after layout, so keep redrawing.
            app.widgets.canvas.queue_draw();
            glib::ControlFlow::Continue
        });

        let app = self.clone();
        self.widgets.window.connect_close_request(move |_| {
            let (controller, connecting) = {
                let mut state = app.state.borrow_mut();
                let connecting = state.snapshot.connection == Connection::Connecting;
                (state.controller.take(), connecting)
            };
            if connecting {
                // The worker is waiting for a login; do not freeze waiting for
                // it. Nothing has been created on the other computer yet.
                std::mem::forget(controller);
            } else {
                // Waits for the other computer to be cleaned up.
                drop(controller);
            }
            glib::Propagation::Proceed
        });
    }

    /// Rewrites wires that name devices by number, now that their stable names
    /// are known.
    fn pin_devices(&self) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let renames: Vec<(Route, Route)> = state
                .config
                .pipeline
                .routes()
                .iter()
                .filter_map(|old| Some((old.clone(), model::pinned(old, &state.snapshot)?)))
                .collect();
            let mut changed = false;
            for (old, new) in renames {
                if state.config.pipeline.replace(&old, new.clone()) {
                    if state.selected.as_ref() == Some(&old) {
                        state.selected = Some(new);
                    }
                    changed = true;
                }
            }
            changed
        };
        if changed {
            self.pipeline_changed();
        }
    }

    fn toast(&self, message: &str) {
        let toast = adw::Toast::new(&glib::markup_escape_text(message));
        toast.set_timeout(8);
        self.widgets.toasts.add_toast(toast);
    }

    fn send(&self, command: Command) {
        if let Some(controller) = &self.state.borrow().controller {
            controller.send(command);
        }
    }

    fn save(&self) {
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

    fn pipeline_changed(&self) {
        self.save();
        let pipeline = self.state.borrow().config.pipeline.clone();
        self.send(Command::SetPipeline(pipeline));
        self.refresh();
    }

    /// Changes the selected wire. Does nothing if the value is already so,
    /// which is the case when the widgets are only being filled in.
    fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        {
            // Busy means this was called while filling in the widgets.
            let Ok(mut state) = self.state.try_borrow_mut() else {
                return;
            };
            let Some(route) = state.selected.clone() else {
                return;
            };
            let before = state.config.pipeline.settings(&route);
            let mut after = before;
            change(&mut after);
            if after == before {
                return;
            }
            state.config.pipeline.set_settings(&route, after);
        }
        self.pipeline_changed();
    }

    /// The selected wire and its tap, if it is one that can be saved from.
    fn tapped(state: &State) -> Option<(&Route, Arc<Tap>)> {
        let route = state.selected.as_ref()?;
        let running = state
            .snapshot
            .routes
            .iter()
            .any(|(r, status)| r == route && *status == Status::Running);
        let tap = state.taps.get(route)?;
        running.then_some((route, tap))
    }

    fn take_screenshot(&self) {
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

    fn toggle_recording(&self) {
        let (video, tap) = match Self::tapped(&self.state.borrow()) {
            Some((route, tap)) => (is_video(route), tap),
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

    fn open_log(&self) {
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
    fn show_log_button(&self, state: &State) {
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
            .open_log
            .set_visible(log::path().is_some() && (wire_failed || connection_failed));
    }

    fn show_capture_controls(&self, state: &State) {
        let tapped = Self::tapped(state);
        let video = tapped.as_ref().is_some_and(|(route, _)| is_video(route));
        self.widgets.screenshot.set_visible(video);
        self.widgets.record.set_visible(tapped.is_some());
        let Some((_, tap)) = tapped else { return };
        self.widgets
            .record
            .set_label(match (tap.recording().is_some(), video) {
                (true, true) => "Stop recording",
                (true, false) => "Stop log",
                (false, true) => "Record",
                (false, false) => "Log to file",
            });
    }

    /// The device a preview would show: the picked card, if it is an input or
    /// camera on this computer.
    fn previewable(state: &State) -> Option<&Outlet> {
        match &state.picked {
            Some(End::From(
                outlet @ (Outlet::LocalInput(_) | Outlet::LocalVideo(VideoSource::Camera(_))),
            )) => Some(outlet),
            _ => None,
        }
    }

    fn toggle_preview(&self) {
        let started = {
            let mut state = self.state.borrow_mut();
            if state.preview.take().is_some() {
                None
            } else {
                match Self::previewable(&state) {
                    Some(Outlet::LocalInput(input)) => {
                        Some(Ok(Preview::Input(Listening::start(input.clone()))))
                    }
                    Some(Outlet::LocalVideo(VideoSource::Camera(capture))) => {
                        Some(Watching::start(capture).map(Preview::Camera))
                    }
                    _ => None,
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
    fn update_preview(&self) {
        let ended = match &self.state.borrow().preview {
            Some(Preview::Input(listening)) => match listening.level() {
                Ok(level) => {
                    self.widgets.level.set_value(level);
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
    fn show_preview_controls(&self, state: &State) {
        let label = match (&state.preview, Self::previewable(state)) {
            (Some(Preview::Input(_)), _) => Some("Stop meter"),
            (Some(Preview::Camera(_)), _) => Some("Close preview"),
            (None, Some(Outlet::LocalInput(_))) => Some("Show level"),
            (None, Some(Outlet::LocalVideo(_))) => Some("Preview"),
            _ => None,
        };
        self.widgets.preview.set_visible(label.is_some());
        self.widgets.preview.set_label(label.unwrap_or_default());
        self.widgets
            .level
            .set_visible(matches!(state.preview, Some(Preview::Input(_))));
    }

    fn companion_audio(&self) -> Option<Route> {
        let state = self.state.borrow();
        model::companion_audio(
            state.selected.as_ref()?,
            &state.snapshot,
            &state.config.pipeline,
        )
    }

    /// Shows the controls that apply to the selected wire.
    fn show_settings(&self, state: &State) {
        let selected = state.selected.as_ref();
        let video = selected.is_some_and(is_video);
        let serial = matches!(
            selected,
            Some(Route::SendSerial { .. } | Route::ReceiveSerial { .. })
        );
        let clipboard = selected == Some(&Route::ShareClipboard);
        let audio = selected.is_some() && !video && !serial && !clipboard;
        self.widgets.delay_box.set_visible(audio);
        self.widgets.quality.set_visible(video);
        self.widgets.mirror.set_visible(video);
        self.widgets.mute.set_visible(audio || video);
        let (label, tooltip) = if video {
            ("Hide picture", "Send black instead, and release the camera")
        } else {
            ("Mute", "Send silence, keeping the device in place")
        };
        self.widgets.mute.set_label(Some(label));
        self.widgets.mute.set_tooltip_text(Some(tooltip));
        self.widgets.baud.set_visible(serial);
        let offer = selected.and_then(|route| {
            model::companion_audio(route, &state.snapshot, &state.config.pipeline)
        });
        self.widgets.add_audio.set_visible(offer.is_some());
        let restart = selected.and_then(|route| {
            let (route, status) = state.snapshot.routes.iter().find(|(r, _)| r == route)?;
            match status {
                Status::Stopped if shows_in_window(route) => Some("Reopen window"),
                Status::Failed(_) => Some("Retry now"),
                _ => None,
            }
        });
        self.widgets.restart.set_visible(restart.is_some());
        self.widgets.restart.set_label(restart.unwrap_or_default());
        let Some(route) = selected else { return };
        let settings = state.config.pipeline.settings(route);
        self.widgets.delay.set_value(f64::from(settings.delay.ms()));
        if let Some(position) = Quality::ALL.iter().position(|q| *q == settings.quality) {
            self.widgets.quality.set_selected(position as u32);
        }
        self.widgets.mirror.set_active(settings.mirror);
        self.widgets.mute.set_active(settings.muted);
        if let Some(position) = Baud::ALL.iter().position(|b| *b == settings.baud) {
            self.widgets.baud.set_selected(position as u32);
        }
    }

    fn toggle_connection(&self) {
        let connection = self.state.borrow().snapshot.connection.clone();
        match connection {
            Connection::Connecting => {}
            Connection::Connected | Connection::Reconnecting(_) => self.send(Command::Disconnect),
            Connection::Disconnected | Connection::Failed(_) => {
                match self.widgets.host.text().parse::<SshHost>() {
                    Ok(host) => self.ask_to_connect(host),
                    Err(e) => self.toast(&e.to_string()),
                }
            }
        }
    }

    /// Waits until this computer's devices are known, so wires are pinned to
    /// them before starting.
    fn connect_on_start_if_due(&self) {
        let due = {
            let mut state = self.state.borrow_mut();
            let ready = state.snapshot.local != Inventory::default();
            ready && std::mem::take(&mut state.connect_when_ready)
        };
        if due {
            let host = self.state.borrow().config.host.clone();
            if let Some(host) = host {
                self.send(Command::Connect(host));
            }
        }
    }

    /// Turning it on gives permission in advance, so it asks for that first.
    fn set_connect_on_start(&self, wanted: bool) {
        if self.state.borrow().config.connect_on_start == wanted {
            return;
        }
        if !wanted {
            self.state.borrow_mut().config.connect_on_start = false;
            self.save();
            return;
        }
        // Stays unticked until allowed.
        self.widgets.autoconnect.set_active(false);
        let wires = self
            .consequences(&self.state.borrow().config.pipeline)
            .unwrap_or_default();
        let body = format!(
            "Each time lanaudio opens it will connect and start your wires, \
             including ones you add later, without asking again.\n\n{wires}"
        );
        let app = self.clone();
        self.ask_permission("Connect on startup?", &body, move || {
            app.state.borrow_mut().config.connect_on_start = true;
            app.widgets.autoconnect.set_active(true);
            app.save();
        });
    }

    /// Connecting starts any saved wires, so those need permission first.
    fn ask_to_connect(&self, host: SshHost) {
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
    fn consequences(&self, pipeline: &Pipeline) -> Option<String> {
        let state = self.state.borrow();
        let lines: Vec<String> = pipeline
            .routes()
            .iter()
            .filter(|r| model::touches_other_computer(r))
            .map(|r| format!("• {}", model::consequence(r, &state.snapshot)))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn file_dialog(title: &str) -> gtk::FileDialog {
        let json = gtk::FileFilter::new();
        json.set_name(Some("lanaudio setups (*.json)"));
        json.add_pattern("*.json");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&json);
        gtk::FileDialog::builder()
            .title(title)
            .filters(&filters)
            .initial_name("lanaudio.json")
            .build()
    }

    fn choose_file_to_save(&self) {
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
    fn config_to_save(&self) -> Config {
        let mut config = self.state.borrow().config.clone();
        if let Ok(host) = self.widgets.host.text().parse() {
            config.host = Some(host);
        }
        config
    }

    fn save_to(&self, path: &Path) {
        match self.config_to_save().save(path) {
            Ok(()) => self.toast(&format!("Saved {}", path.display())),
            Err(e) => self.toast(&e.to_string()),
        }
    }

    fn choose_file_to_load(&self) {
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
    fn use_config(&self, loaded: Config) {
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

    fn ask_permission(&self, heading: &str, body: &str, allowed: impl Fn() + 'static) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_responses(&[("cancel", "Cancel"), ("allow", "Allow")]);
        dialog.set_response_appearance("allow", adw::ResponseAppearance::Suggested);
        dialog.set_close_response("cancel");
        dialog.connect_response(Some("allow"), move |_, _| allowed());
        dialog.present(Some(&self.widgets.window));
    }

    /// A card was clicked, or something was dropped on it.
    fn choose(&self, end: End) {
        // A camera cannot be previewed and wired at the same time.
        let (picked, preview) = {
            let mut state = self.state.borrow_mut();
            (state.picked.take(), state.preview.take())
        };
        drop(preview);
        match picked {
            None => {
                let mut state = self.state.borrow_mut();
                state.picked = Some(end);
                state.selected = None;
            }
            Some(first) if first == end => {}
            Some(first) => match model::join(&first, &end) {
                Ok(route) => self.add_wire(route),
                Err(e) => self.toast(&e.to_string()),
            },
        }
        self.refresh();
    }

    fn add_wire(&self, route: Route) {
        let (check, connected, consequence) = {
            let state = self.state.borrow();
            (
                state.config.pipeline.clone().add(route.clone()),
                // While reconnecting, a new wire starts as soon as the link
                // is back, so it needs permission now.
                matches!(
                    state.snapshot.connection,
                    Connection::Connected | Connection::Reconnecting(_)
                ),
                model::consequence(&route, &state.snapshot),
            )
        };
        if let Err(e) = check {
            self.toast(&e.to_string());
            return;
        }
        let app = self.clone();
        let route_added = route.clone();
        let add = move || {
            let added = app.state.borrow_mut().config.pipeline.add(route.clone());
            match added {
                Ok(()) => {
                    app.state.borrow_mut().selected = Some(route.clone());
                    app.pipeline_changed();
                }
                Err(e) => app.toast(&e.to_string()),
            }
        };
        // While disconnected nothing happens yet; permission is asked on connect.
        if connected && model::touches_other_computer(&route_added) {
            self.ask_permission("Allow this on the other computer?", &consequence, add);
        } else {
            add();
        }
    }

    fn card(&self, port: &Port) -> gtk::Button {
        let title = gtk::Label::new(Some(&port.title));
        title.set_wrap(true);
        title.set_max_width_chars(30);
        let detail = gtk::Label::new(Some(port.detail));
        detail.add_css_class("dim-label");
        detail.add_css_class("caption");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
        content.append(&title);
        content.append(&detail);
        let card = gtk::Button::new();
        card.set_child(Some(&content));
        card.add_css_class("card");
        card.add_css_class("port");

        let app = self.clone();
        let end = port.end.clone();
        card.connect_clicked(move |_| app.choose(end.clone()));

        let drag = gtk::DragSource::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        drag.set_actions(gdk::DragAction::LINK);
        drag.connect_prepare(|_, _, _| Some(gdk::ContentProvider::for_value(&"wire".to_value())));
        let app = self.clone();
        let end = port.end.clone();
        drag.connect_drag_begin(move |_, _| {
            {
                let mut state = app.state.borrow_mut();
                state.picked = Some(end.clone());
                state.selected = None;
            }
            app.highlight();
        });
        let app = self.clone();
        drag.connect_drag_end(move |_, _, _| {
            {
                let mut state = app.state.borrow_mut();
                state.picked = None;
                state.pointer = None;
            }
            app.refresh();
        });
        card.add_controller(drag);

        let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::LINK);
        let app = self.clone();
        let end = port.end.clone();
        drop.connect_drop(move |_, _, _, _| {
            app.state.borrow_mut().pointer = None;
            app.choose(end.clone());
            true
        });
        card.add_controller(drop);
        card
    }

    /// Brings every widget up to date with the state.
    fn refresh(&self) {
        let (here, there) = {
            let state = self.state.borrow();
            let ports = |side| model::ports(side, &state.snapshot, &state.config.pipeline);
            (ports(Side::Here), ports(Side::There))
        };
        // Rebuilding cards would cancel a drag, so only do it when they change.
        if self.state.borrow().shown != (here.clone(), there.clone()) {
            self.state.borrow_mut().cards.clear();
            for (container, ports) in [(&self.widgets.here, &here), (&self.widgets.there, &there)] {
                while let Some(child) = container.first_child() {
                    container.remove(&child);
                }
                for port in ports {
                    let card = self.card(port);
                    container.append(&card);
                    self.state.borrow_mut().cards.insert(port.end.clone(), card);
                }
            }
            self.state.borrow_mut().shown = (here, there);
        }
        self.highlight();

        let state = self.state.borrow();
        let connection = &state.snapshot.connection;
        self.widgets.connect.set_label(match connection {
            Connection::Connected => "Disconnect",
            Connection::Reconnecting(_) => "Stop reconnecting",
            Connection::Connecting => "Connecting…",
            Connection::Disconnected | Connection::Failed(_) => "Connect",
        });
        self.widgets
            .connect
            .set_sensitive(*connection != Connection::Connecting);
        let idle = matches!(connection, Connection::Disconnected | Connection::Failed(_));
        self.widgets.host.set_sensitive(idle);
        let heading = match (&state.config.host, connection) {
            (Some(host), Connection::Connected) => host.to_string(),
            _ => "Other computer".to_owned(),
        };
        self.widgets.there_heading.set_label(&heading);
        for (label, side) in [
            (&self.widgets.here_hint, Side::Here),
            (&self.widgets.there_hint, Side::There),
        ] {
            let hint = model::hint(side, &state.snapshot, &state.config.pipeline);
            label.set_visible(hint.is_some());
            label.set_label(hint.as_deref().unwrap_or_default());
        }

        self.widgets.remove.set_visible(state.selected.is_some());
        // A setting of the app, so only shown when no wire or device is.
        self.widgets
            .autoconnect
            .set_visible(state.selected.is_none() && state.picked.is_none());
        self.show_settings(&state);
        self.show_capture_controls(&state);
        self.show_log_button(&state);
        self.show_preview_controls(&state);
        let info = match (&state.selected, connection) {
            (Some(route), _) => {
                let status = match state.snapshot.routes.iter().find(|(r, _)| r == route) {
                    Some((_, Status::Starting)) => "starting".to_owned(),
                    Some((_, Status::Running)) => "running".to_owned(),
                    Some((_, Status::Failed(e))) => format!("failed: {e}"),
                    Some((route, Status::Stopped)) if shows_in_window(route) => {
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
        self.widgets.info.set_label(&info);
        self.widgets.canvas.queue_draw();
    }

    /// While a wire is being drawn, shows where it can go.
    fn highlight(&self) {
        let state = self.state.borrow();
        for (end, card) in &state.cards {
            for class in ["picked", "compatible", "incompatible"] {
                card.remove_css_class(class);
            }
            if let Some(picked) = &state.picked {
                card.add_css_class(if picked == end {
                    "picked"
                } else if model::join(picked, end).is_ok() {
                    "compatible"
                } else {
                    "incompatible"
                });
            }
        }
    }

    /// Vertical centre of a card in canvas coordinates.
    fn height_of(&self, state: &State, end: &End) -> Option<f64> {
        let card = state.cards.get(end)?;
        let middle = gtk::graphene::Point::new(0.0, card.height() as f32 / 2.0);
        let point = card.compute_point(&self.widgets.canvas, &middle)?;
        Some(f64::from(point.y()))
    }

    /// The curve of a wire, from its source to its destination.
    fn curve(&self, state: &State, route: &Route, width: f64) -> Option<Curve> {
        let from = End::From(route.outlet());
        let to = End::To(route.inlet());
        let (from_y, to_y) = (self.height_of(state, &from)?, self.height_of(state, &to)?);
        let edge = |end: &End| match end.side() {
            Side::Here => 0.0,
            Side::There => width,
        };
        Some(if from.side() == to.side() {
            // Both ends in one column: bulge out into the gap and come back.
            let bulge = match from.side() {
                Side::Here => width * 0.4,
                Side::There => width * 0.6,
            };
            Curve::looped((edge(&from), from_y), (edge(&to), to_y), bulge)
        } else {
            Curve::across((edge(&from), from_y), (edge(&to), to_y))
        })
    }

    fn draw(&self, cr: &cairo::Context, width: f64) {
        let state = self.state.borrow();
        for route in state.config.pipeline.routes() {
            let Some(curve) = self.curve(&state, route, width) else {
                continue;
            };
            let status = state.snapshot.routes.iter().find(|(r, _)| r == route);
            let (red, green, blue) = match status.map(|(_, s)| s) {
                Some(Status::Running) => (0.18, 0.76, 0.49),
                Some(Status::Starting) => (0.96, 0.76, 0.07),
                Some(Status::Failed(_)) => (0.88, 0.11, 0.14),
                Some(Status::Stopped) | None => (0.55, 0.55, 0.55),
            };
            cr.set_source_rgb(red, green, blue);
            let selected = state.selected.as_ref() == Some(route);
            cr.set_line_width(if selected { 6.0 } else { 3.0 });
            // A muted wire is dashed.
            if state.config.pipeline.settings(route).muted {
                cr.set_dash(&[10.0, 7.0], 0.0);
            }
            trace(cr, curve);
            // Failing to paint a frame is harmless; the next one retries.
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
            arrow_head(cr, curve, End::To(route.inlet()).side());
        }
        // Drawn after all the wires, so no wire crosses out another's numbers.
        for route in state.config.pipeline.routes() {
            if let Some(curve) = self.curve(&state, route, width)
                && let Some(rates) = state.meter.rates(route)
            {
                label(cr, curve.point(0.5), &stats::short(route, &rates));
            }
        }

        if let (Some(picked), Some((x, y))) = (&state.picked, state.pointer)
            && let Some(start) = self.height_of(&state, picked)
        {
            let start_x = match picked.side() {
                Side::Here => 0.0,
                Side::There => width,
            };
            cr.set_source_rgb(0.21, 0.52, 0.89);
            cr.set_line_width(2.0);
            cr.set_dash(&[6.0, 4.0], 0.0);
            cr.move_to(start_x, start);
            cr.line_to(x, y);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
    }
}

impl presets_menu::Window for App {
    fn current_setup(&self) -> Config {
        self.config_to_save()
    }

    fn use_setup(&self, setup: Config) {
        self.use_config(setup);
    }

    fn report(&self, message: &str) {
        self.toast(message);
    }
}

/// Small text on a pill, readable on light and dark themes alike.
fn label(cr: &cairo::Context, (x, y): (f64, f64), text: &str) {
    cr.set_font_size(11.0);
    // Without a measurement there is nowhere to put it; try again next frame.
    let Ok(size) = cr.text_extents(text) else {
        return;
    };
    let (width, height) = (size.width() + 12.0, 18.0);
    let (left, top, radius) = (x - width / 2.0, y - height / 2.0, height / 2.0);
    cr.new_sub_path();
    cr.arc(
        left + width - radius,
        top + radius,
        radius,
        -FRAC_PI_2,
        FRAC_PI_2,
    );
    cr.arc(
        left + radius,
        top + radius,
        radius,
        FRAC_PI_2,
        3.0 * FRAC_PI_2,
    );
    cr.close_path();
    cr.set_source_rgba(0.15, 0.15, 0.17, 0.85);
    let _ = cr.fill();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.move_to(left + 6.0, top + 13.0);
    let _ = cr.show_text(text);
}

fn is_video(route: &Route) -> bool {
    matches!(route, Route::SendVideo { .. } | Route::ReceiveVideo { .. })
}

fn shows_in_window(route: &Route) -> bool {
    matches!(
        route,
        Route::SendVideo {
            target: VideoTarget::Window,
            ..
        } | Route::ReceiveVideo {
            target: VideoTarget::Window,
            ..
        }
    )
}

fn trace(cr: &cairo::Context, curve: Curve) {
    let [start, first, second, end] = curve.points;
    cr.move_to(start.0, start.1);
    cr.curve_to(first.0, first.1, second.0, second.1, end.0, end.1);
}

/// A triangle at the destination end, pointing into its column.
fn arrow_head(cr: &cairo::Context, curve: Curve, destination: Side) {
    let [.., (x, y)] = curve.points;
    let back = match destination {
        Side::Here => 12.0,
        Side::There => -12.0,
    };
    cr.move_to(x, y);
    cr.line_to(x + back, y - 7.0);
    cr.line_to(x + back, y + 7.0);
    cr.close_path();
    let _ = cr.fill();
}
