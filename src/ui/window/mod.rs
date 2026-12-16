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

use super::model::{self, Column, End, Port, Side};
use super::notify::Watch;
use super::presets_menu;
use super::wire::Curve;
use crate::capture::{self, Tap, Taps};
use crate::config::{self, Config};
use crate::controller::{Command, Connection, Controller, Inventory, Snapshot};
use crate::devices::{Place, VirtualKind};
use crate::domain::{CapturePath, SshHost, VideoSource};
use crate::live::SshConnector;
use crate::log;
use crate::pipeline::{
    Backlog, BufferMode, Delay, Kind, Margin, Outlet, Pipeline, Route, Settings, Volume,
};
use crate::prefs::{DevicePrefs, Nickname};
use crate::presets::Presets;
use crate::preview::{Listening, Source, Watching};
use crate::relay::Status;
use crate::serial::Baud;
use crate::stats::{self, Meter};
use crate::video::pipeline::Quality;

mod bar;
mod board;
mod devices;
mod record;
mod setup;
mod spectrogram;

use bar::Bar;
use record::RecordControls;

const CLICK_TOLERANCE: f64 = 10.0;

const CSS: &str = "
.port { padding: 8px 12px; }
.port.picked { outline: 3px solid @accent_color; }
.port.compatible { outline: 2px dashed @accent_color; }
.port.incompatible { opacity: 0.35; }
.section { padding: 2px 4px; }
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
    /// The heading of each group, where wires go while it is collapsed.
    headings: HashMap<(Side, Kind), gtk::Button>,
    shown: [Column; 2],
    controller: Option<Controller>,
    prefs: DevicePrefs,
    /// `None` when there is nowhere to keep them, or the file there is broken.
    prefs_path: Option<PathBuf>,
    /// The snapshot with the devices' own names, to rename from.
    unnamed: Snapshot,
    /// Whether each column is showing what has been hidden.
    show_hidden: [bool; 2],
    /// At most one device is being looked at.
    preview: Option<Preview>,
    /// Devices being recorded to files.
    recording: record::Recording,
    /// Set until the connection asked for on startup has been made.
    connect_when_ready: bool,
    /// For saving what goes through running wires.
    taps: Taps,
    meter: Meter,
    /// Notices what is worth a notification while the window is out of sight.
    watch: Watch,
}

impl State {
    /// What the cards show: the devices found, the ones the user made, and the
    /// names the user gave them.
    fn named_snapshot(&self) -> Snapshot {
        let with_virtuals = model::with_virtuals(self.unnamed.clone(), &self.config.virtuals);
        model::with_names(with_virtuals, &self.prefs)
    }
}

enum Preview {
    Audio(Listening),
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
    /// Shows or hides the hidden cards of each column.
    unhide: [gtk::Button; 2],
    /// Per column: make a virtual speaker, and a virtual microphone.
    add_virtual: [[gtk::Button; 2]; 2],
    canvas: gtk::DrawingArea,
    bar: Bar,
    record: RecordControls,
}

#[derive(Clone)]
struct App {
    state: Rc<RefCell<State>>,
    widgets: Widgets,
}

/// Also names the desktop file in `packaging/`.
pub const APP_ID: &str = "io.github.patchbay";

pub fn run() -> ExitCode {
    log::start();
    let app = adw::Application::builder().application_id(APP_ID).build();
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

/// The widgets of one column.
struct Pane {
    outer: gtk::Box,
    cards: gtk::Box,
    heading: gtk::Label,
    hint: gtk::Label,
    unhide: gtk::Button,
    /// Make a virtual speaker, and a virtual microphone.
    add: [gtk::Button; 2],
}

/// A heading, the cards, and advice below them.
fn column(heading: &str) -> Pane {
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
    let unhide = gtk::Button::new();
    unhide.add_css_class("flat");
    unhide.set_halign(gtk::Align::Center);
    unhide.set_visible(false);
    outer.append(&cards);
    outer.append(&unhide);
    let adding = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    adding.set_halign(gtk::Align::Center);
    let add = ["Add virtual speaker", "Add virtual microphone"].map(|text| {
        let button = gtk::Button::with_label(text);
        button.add_css_class("flat");
        button.set_tooltip_text(Some(
            "Made when a wire first uses it, and removed with the last one",
        ));
        adding.append(&button);
        button
    });
    outer.append(&adding);
    outer.append(&hint);
    Pane {
        outer,
        cards,
        heading: label,
        hint,
        unhide,
        add,
    }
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
        let prefs_path = config_path
            .as_deref()
            .map(|path| path.with_file_name("devices.json"));
        let (prefs, prefs_path, prefs_error) = match prefs_path {
            Some(path) => match DevicePrefs::load(&path) {
                Ok(prefs) => (prefs, Some(path), None),
                Err(e) => (DevicePrefs::default(), None, Some(e.to_string())),
            },
            None => (DevicePrefs::default(), None, None),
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
        let record = RecordControls::new();
        header.pack_end(&record.choose);
        header.pack_end(&record.stop);

        let (here_pane, there_pane) = (column("This computer"), column("Other computer"));
        let (here_column, here, here_hint, unhide_here) = (
            here_pane.outer,
            here_pane.cards,
            here_pane.hint,
            here_pane.unhide,
        );
        let (there_column, there, there_heading, there_hint, unhide_there) = (
            there_pane.outer,
            there_pane.cards,
            there_pane.heading,
            there_pane.hint,
            there_pane.unhide,
        );
        let add_virtual = [here_pane.add, there_pane.add];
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

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&scroll));
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&toasts));
        let (bar, bar_box) = Bar::new();
        view.add_bottom_bar(&bar_box);

        let window = adw::ApplicationWindow::builder()
            .application(application)
            .title("patchbay")
            .default_width(960)
            .default_height(640)
            .content(&view)
            .build();

        let askpass = std::env::current_exe().ok();
        let config_file = std::env::var_os("PATCHBAY_SSH_CONFIG").map(PathBuf::from);
        let taps = Taps::default();
        let for_wires = taps.clone();
        let controller =
            Controller::spawn(move || SshConnector::new(askpass, config_file, for_wires));
        controller.send(Command::SetPipeline(config.pipeline.clone()));

        let connect_when_ready = config.connect_on_start && config.host.is_some();

        let app = App {
            state: Rc::new(RefCell::new(State {
                config,
                config_path,
                snapshot: Snapshot::default(),
                picked: None,
                selected: None,
                pointer: None,
                cards: HashMap::new(),
                headings: HashMap::new(),
                shown: Default::default(),
                prefs,
                prefs_path,
                unnamed: Snapshot::default(),
                show_hidden: [false; 2],
                controller: Some(controller),
                preview: None,
                recording: record::Recording::default(),
                connect_when_ready,
                taps,
                meter: Meter::default(),
                watch: Watch::default(),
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
                unhide: [unhide_here, unhide_there],
                add_virtual,
                canvas,
                bar,
                record,
            },
        };
        app.widgets
            .bar
            .autoconnect
            .set_active(app.state.borrow().config.connect_on_start);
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
        if let Some(e) = prefs_error {
            app.toast(&format!("{e}. Names and hidden devices will not be saved."));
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
        self.widgets.bar.delay.connect_value_changed(move |spin| {
            // The range of the widget keeps this within bounds.
            if let Ok(delay) = Delay::from_ms(spin.value_as_int().unsigned_abs()) {
                app.change_settings(|settings| settings.delay = delay);
            }
        });
        let app = self.clone();
        self.widgets
            .bar
            .buffer_mode
            .connect_selected_notify(move |list| {
                let mode = if list.selected() == 1 {
                    BufferMode::Adaptive
                } else {
                    BufferMode::Fixed
                };
                app.change_settings(|settings| settings.buffering.mode = mode);
            });
        let app = self.clone();
        self.widgets.bar.margin.connect_value_changed(move |spin| {
            // The range of the widget keeps this within bounds.
            if let Ok(margin) = Margin::from_ms(spin.value_as_int().unsigned_abs()) {
                app.change_settings(|settings| settings.buffering.margin = margin);
            }
        });
        let app = self.clone();
        self.widgets.bar.backlog.connect_value_changed(move |spin| {
            if let Ok(backlog) = Backlog::from_ms(spin.value_as_int().unsigned_abs()) {
                app.change_settings(|settings| settings.buffering.backlog = backlog);
            }
        });
        let app = self.clone();
        self.widgets.bar.volume.connect_value_changed(move |scale| {
            // The range of the widget keeps this within bounds.
            if let Ok(volume) = Volume::from_percent(scale.value().round() as u8) {
                app.change_settings(|settings| settings.volume = volume);
            }
        });
        let app = self.clone();
        self.widgets
            .bar
            .quality
            .connect_selected_notify(move |list| {
                if let Some(&quality) = Quality::ALL.get(list.selected() as usize) {
                    app.change_settings(|settings| settings.quality = quality);
                }
            });

        let app = self.clone();
        self.widgets.bar.mirror.connect_toggled(move |check| {
            let mirror = check.is_active();
            app.change_settings(|settings| settings.mirror = mirror);
        });

        let app = self.clone();
        self.widgets.bar.mute.connect_toggled(move |check| {
            let muted = check.is_active();
            app.change_settings(|settings| settings.muted = muted);
        });

        let app = self.clone();
        self.widgets.bar.baud.connect_selected_notify(move |list| {
            if let Some(&baud) = Baud::ALL.get(list.selected() as usize) {
                app.change_settings(|settings| settings.baud = baud);
            }
        });

        let app = self.clone();
        self.widgets.bar.add_audio.connect_clicked(move |_| {
            if let Some(audio) = app.companion_audio() {
                app.add_wire(audio);
                app.refresh();
            }
        });

        let app = self.clone();
        self.widgets.bar.restart.connect_clicked(move |_| {
            let selected = app.state.borrow().selected.clone();
            if let Some(route) = selected {
                app.send(Command::Restart(route));
            }
        });

        let app = self.clone();
        self.widgets
            .bar
            .open_log
            .connect_clicked(move |_| app.open_log());

        let app = self.clone();
        self.widgets
            .bar
            .screenshot
            .connect_clicked(move |_| app.take_screenshot());
        let app = self.clone();
        self.widgets
            .bar
            .record
            .connect_clicked(move |_| app.toggle_recording());

        let app = self.clone();
        self.widgets
            .bar
            .preview
            .connect_clicked(move |_| app.toggle_preview());

        self.connect_spectrogram();
        self.connect_recording();

        let app = self.clone();
        self.widgets
            .bar
            .reverse
            .connect_clicked(move |_| app.reverse_wire());

        let app = self.clone();
        self.widgets.bar.remove.connect_clicked(move |_| {
            let selected = app.state.borrow_mut().selected.take();
            if let Some(route) = selected {
                app.state.borrow_mut().config.pipeline.remove(&route);
                app.pipeline_changed();
            }
        });

        let app = self.clone();
        self.widgets
            .bar
            .autoconnect
            .connect_toggled(move |check| app.set_connect_on_start(check.is_active()));

        for (column, button) in self.widgets.unhide.iter().enumerate() {
            let app = self.clone();
            button.connect_clicked(move |_| {
                {
                    let mut state = app.state.borrow_mut();
                    state.show_hidden[column] = !state.show_hidden[column];
                }
                app.refresh();
            });
        }

        for (buttons, place) in self
            .widgets
            .add_virtual
            .iter()
            .zip([Place::Here, Place::There])
        {
            for (button, kind) in buttons
                .iter()
                .zip([VirtualKind::Speaker, VirtualKind::Microphone])
            {
                let app = self.clone();
                button.connect_clicked(move |_| app.add_virtual(place, kind));
            }
        }
        let app = self.clone();
        self.widgets
            .bar
            .remove_device
            .connect_clicked(move |_| app.remove_virtual());

        let app = self.clone();
        self.widgets
            .bar
            .rename
            .connect_clicked(move |_| app.ask_for_name());
        let app = self.clone();
        self.widgets
            .bar
            .hide
            .connect_clicked(move |_| app.toggle_hidden());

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
                    state.unnamed = snapshot;
                    state.snapshot = state.named_snapshot();
                }
                app.notify();
                app.pin_devices();
                app.refresh();
                app.connect_on_start_if_due();
            }
            app.update_preview();
            app.update_recording();
            // Card positions are only known after layout, so keep redrawing.
            app.widgets.canvas.queue_draw();
            glib::ControlFlow::Continue
        });

        let app = self.clone();
        self.widgets.window.connect_close_request(move |_| {
            // Closing now would leave the files unfinished.
            if app.state.borrow().recording.is_busy() {
                app.toast("Stop the recording first, and wait for it to be saved");
                return glib::Propagation::Stop;
            }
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

    pub(super) fn toast(&self, message: &str) {
        let toast = adw::Toast::new(&glib::markup_escape_text(message));
        toast.set_timeout(8);
        self.widgets.toasts.add_toast(toast);
    }

    /// Tells the user about what went wrong or got better, if they are not
    /// looking at the window.
    fn notify(&self) {
        let notices = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            state.watch.update(&state.snapshot)
        };
        if self.widgets.window.is_active() {
            return;
        }
        if let Some(application) = self.widgets.window.application() {
            for notice in notices {
                let message = gio::Notification::new(&notice.title);
                message.set_body(Some(&notice.body));
                application.send_notification(Some(&notice.key), &message);
            }
        }
    }

    pub(super) fn send(&self, command: Command) {
        if let Some(controller) = &self.state.borrow().controller {
            controller.send(command);
        }
    }

    pub(super) fn pipeline_changed(&self) {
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

    /// Brings every widget up to date with the state.
    pub(super) fn refresh(&self) {
        self.show_cards();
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

        self.show_bar(&state);
        self.widgets.canvas.queue_draw();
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
