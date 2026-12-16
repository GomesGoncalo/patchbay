//! Recording several of this computer's devices at once, from the header bar.

use std::collections::HashSet;

use super::*;
use crate::platform::{AudioHost, Current, VideoHost};
use crate::recording::{Input, Outcome, Session};

use model::Recordable;

#[derive(Default)]
pub(super) enum Recording {
    #[default]
    Idle,
    Running {
        session: Session,
        /// Devices whose trouble has already been mentioned.
        reported: HashSet<String>,
    },
    Saving,
}

impl Recording {
    pub(super) fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

#[derive(Clone)]
pub(super) struct RecordControls {
    /// Opens the list of devices to record.
    pub(super) choose: gtk::MenuButton,
    pub(super) stop: gtk::Button,
    devices: gtk::Box,
    start: gtk::Button,
}

impl RecordControls {
    pub(super) fn new() -> Self {
        let devices = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_child(Some(&devices));
        scroll.set_propagate_natural_height(true);
        scroll.set_propagate_natural_width(true);
        scroll.set_max_content_height(360);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        let start = gtk::Button::with_label("Start recording");
        start.add_css_class("suggested-action");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.set_margin_start(8);
        content.set_margin_end(8);
        content.append(&scroll);
        content.append(&start);
        let popover = gtk::Popover::new();
        popover.set_child(Some(&content));
        let choose = gtk::MenuButton::new();
        choose.set_label("Record");
        choose.set_tooltip_text(Some("Record cameras, screens and audio to files"));
        choose.set_popover(Some(&popover));
        let stop = gtk::Button::new();
        stop.add_css_class("destructive-action");
        stop.set_visible(false);
        Self {
            choose,
            stop,
            devices,
            start,
        }
    }
}

fn clock(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn summary(outcome: &Outcome) -> Vec<String> {
    let mut lines = Vec::new();
    let count = outcome.saved.len();
    if count > 0 {
        let files = if count == 1 { "file" } else { "files" };
        let directory = outcome.directory.display();
        lines.push(format!("Saved {count} {files} in {directory}"));
    }
    for (name, why) in &outcome.failed {
        lines.push(format!("{name} was not recorded: {why}"));
    }
    lines
}

impl App {
    pub(super) fn connect_recording(&self) {
        let controls = &self.widgets.record;
        // The devices ticked, kept between recordings.
        let ticked: Rc<RefCell<Vec<Recordable>>> = Rc::default();
        if let Some(popover) = controls.choose.popover() {
            let (app, ticked) = (self.clone(), Rc::clone(&ticked));
            popover.connect_show(move |_| app.list_recordable(&ticked));
        }
        let app = self.clone();
        controls.start.connect_clicked(move |_| {
            let chosen = ticked.borrow().clone();
            app.start_recording(&chosen);
        });
        let app = self.clone();
        controls.stop.connect_clicked(move |_| app.stop_recording());
    }

    fn list_recordable(&self, ticked: &Rc<RefCell<Vec<Recordable>>>) {
        let available = {
            let state = self.state.borrow();
            model::recordable(&state.snapshot, &state.config.pipeline, &state.prefs)
        };
        // Forget devices that have gone since they were ticked.
        ticked
            .borrow_mut()
            .retain(|t| available.iter().any(|(device, _)| device == t));
        let controls = &self.widgets.record;
        while let Some(child) = controls.devices.first_child() {
            controls.devices.remove(&child);
        }
        controls.start.set_sensitive(!ticked.borrow().is_empty());
        let mut heading = None;
        for (device, title) in available {
            let group = match device {
                Recordable::Audio(_) => "Audio",
                Recordable::Video(_) => "Video",
            };
            if heading != Some(group) {
                let label = gtk::Label::new(Some(group));
                label.add_css_class("heading");
                label.set_xalign(0.0);
                label.set_margin_top(6);
                controls.devices.append(&label);
                heading = Some(group);
            }
            let check = gtk::CheckButton::with_label(&title);
            check.set_active(ticked.borrow().contains(&device));
            let (ticked, start) = (Rc::clone(ticked), controls.start.clone());
            check.connect_toggled(move |check| {
                let mut ticked = ticked.borrow_mut();
                ticked.retain(|t| *t != device);
                if check.is_active() {
                    ticked.push(device.clone());
                }
                start.set_sensitive(!ticked.is_empty());
            });
            controls.devices.append(&check);
        }
    }

    fn input_for(state: &State, device: &Recordable) -> Input {
        match device {
            Recordable::Audio(name) => {
                let name = name.clone();
                Input::audio(move || Current::record_audio(&name))
            }
            Recordable::Video(source) => {
                let pipeline = &state.config.pipeline;
                let tap = model::wire_showing(source, &state.snapshot, pipeline)
                    .and_then(|route| state.taps.get(route));
                if let Some(tap) = tap {
                    return Input::Wire(tap);
                }
                let source = source.clone();
                let session = crate::domain::SessionId(std::process::id());
                Input::encoder(move || Current::video_encoder(&source, Quality::High, session))
            }
        }
    }

    fn start_recording(&self, chosen: &[Recordable]) {
        let inputs = {
            let state = self.state.borrow();
            if state.recording.is_busy() {
                return;
            }
            model::recordable(&state.snapshot, &state.config.pipeline, &state.prefs)
                .into_iter()
                .filter(|(device, _)| chosen.contains(device))
                .map(|(device, title)| (title, Self::input_for(&state, &device)))
                .collect()
        };
        match Session::start(inputs) {
            Ok(session) => {
                self.state.borrow_mut().recording = Recording::Running {
                    session,
                    reported: HashSet::new(),
                };
                self.widgets.record.choose.popdown();
            }
            Err(e) => self.toast(&e),
        }
        self.update_recording();
    }

    fn stop_recording(&self) {
        let session = {
            let mut state = self.state.borrow_mut();
            match std::mem::replace(&mut state.recording, Recording::Saving) {
                Recording::Running { session, .. } => session,
                other => {
                    state.recording = other;
                    return;
                }
            }
        };
        self.update_recording();
        let app = self.clone();
        glib::spawn_future_local(async move {
            let saved = gio::spawn_blocking(move || session.finish()).await;
            app.state.borrow_mut().recording = Recording::Idle;
            app.update_recording();
            match saved {
                Ok(outcome) => {
                    for line in summary(&outcome) {
                        log::line(&line);
                        app.toast(&line);
                    }
                }
                Err(_) => app.toast("could not save the recording"),
            }
        });
    }

    /// Keeps the header up to date, and mentions devices that are in trouble.
    pub(super) fn update_recording(&self) {
        let mut problems = Vec::new();
        let controls = &self.widgets.record;
        {
            let mut state = self.state.borrow_mut();
            let label = match &mut state.recording {
                Recording::Idle => None,
                Recording::Saving => Some("Saving…".to_owned()),
                Recording::Running { session, reported } => {
                    for (name, why) in session.problems() {
                        if reported.insert(name.clone()) {
                            problems.push(format!("Not recording {name}: {why}"));
                        }
                    }
                    Some(format!("Stop recording  {}", clock(session.elapsed())))
                }
            };
            controls.choose.set_visible(label.is_none());
            controls.stop.set_visible(label.is_some());
            controls
                .stop
                .set_sensitive(matches!(state.recording, Recording::Running { .. }));
            if let Some(label) = label {
                controls.stop.set_label(&label);
            }
        }
        for problem in problems {
            log::line(&problem);
            self.toast(&problem);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_shows_hours_only_once_there_are_some() {
        assert_eq!(clock(Duration::from_secs(42)), "00:42");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn what_was_saved_and_what_was_not_are_both_said() {
        let outcome = Outcome {
            directory: "/videos/now".into(),
            saved: vec!["/videos/now/Mic.flac".into()],
            failed: vec![("Camera".into(), "nothing arrived from it".into())],
        };
        assert_eq!(
            summary(&outcome),
            [
                "Saved 1 file in /videos/now",
                "Camera was not recorded: nothing arrived from it"
            ]
        );
    }
}
