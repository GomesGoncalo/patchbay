//! Keeps the running routes matching the pipeline the user has drawn.

use std::time::{Duration, Instant};

use crate::audio::{Audio, AudioRoute};
use crate::pipeline::{Buffering, Pipeline, Route, Settings, Volume};
use crate::relay::Status;
use crate::stats::Counters;

/// Something that can bring a route to life.
pub trait Backend {
    /// Dropping this must stop the route and remove anything it created.
    type Running: Running;

    fn start(&mut self, route: &Route, settings: Settings) -> Result<Self::Running, String>;
}

pub trait Running {
    fn status(&self) -> Status;

    fn counters(&self) -> Counters {
        Counters::default()
    }

    /// Mutes or unmutes without restarting. False if that is not possible.
    fn set_muted(&self, _muted: bool) -> bool {
        false
    }

    /// Changes the volume without restarting. False if that is not possible.
    fn set_volume(&self, _volume: Volume) -> bool {
        false
    }

    /// Changes how the wire rides out an uneven link without restarting. False
    /// if that is not possible.
    fn set_buffering(&self, _buffering: Buffering) -> bool {
        false
    }

    /// Tries again after failing, keeping what was created. False if it has to
    /// be stopped and started afresh.
    fn retry(&mut self, _settings: Settings) -> bool {
        false
    }
}

impl Backend for Audio {
    type Running = AudioRoute;

    fn start(&mut self, route: &Route, settings: Settings) -> Result<AudioRoute, String> {
        Audio::start(self, route, settings)
    }
}

/// How long a wire stays failed before being tried again. Grows so that
/// something permanently broken is not hammered.
pub fn retry_delay(attempts: u32) -> Duration {
    Duration::from_secs(match attempts {
        0 => 3,
        1 => 10,
        2 => 30,
        _ => 60,
    })
}

pub struct Engine<B: Backend> {
    backend: B,
    active: Vec<Active<B>>,
}

struct Active<B: Backend> {
    route: Route,
    settings: Settings,
    running: Result<B::Running, String>,
    failed_since: Option<Instant>,
    /// Restarts since it last worked.
    attempts: u32,
}

impl<B: Backend> Active<B> {
    fn status(&self) -> Status {
        match &self.running {
            Ok(running) => running.status(),
            Err(e) => Status::Failed(e.clone()),
        }
    }
}

impl<B: Backend> Engine<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            active: Vec::new(),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Stops routes that were removed and starts new ones. A route whose
    /// settings changed is restarted, unless only muting, volume or buffering
    /// changed and it can do that while running. Others are left alone, even failed ones, which
    /// [`Engine::retry_failed`] deals with.
    pub fn apply(&mut self, pipeline: &Pipeline) {
        self.active.retain_mut(|a| {
            if !pipeline.routes().contains(&a.route) {
                return false;
            }
            let wanted = pipeline.settings(&a.route);
            let only_live = Settings {
                muted: wanted.muted,
                volume: wanted.volume,
                buffering: wanted.buffering,
                ..a.settings
            } == wanted;
            let adjusted = a.settings == wanted
                || (only_live
                    && a.running.as_ref().is_ok_and(|running| {
                        (a.settings.muted == wanted.muted || running.set_muted(wanted.muted))
                            && (a.settings.volume == wanted.volume
                                || running.set_volume(wanted.volume))
                            && (a.settings.buffering == wanted.buffering
                                || running.set_buffering(wanted.buffering))
                    }));
            if adjusted {
                a.settings = wanted;
            }
            adjusted
        });
        for route in pipeline.routes() {
            if !self.active.iter().any(|a| a.route == *route) {
                let settings = pipeline.settings(route);
                let running = self.backend.start(route, settings);
                self.active.push(Active {
                    route: route.clone(),
                    settings,
                    running,
                    failed_since: None,
                    attempts: 0,
                });
            }
        }
    }

    /// Restarts wires that have been failed for a while: a capture device may
    /// have wedged, or something been unplugged and plugged back in.
    pub fn retry_failed(&mut self, now: Instant) {
        for active in &mut self.active {
            match active.status() {
                Status::Running => {
                    active.failed_since = None;
                    active.attempts = 0;
                }
                Status::Failed(why) => {
                    let since = *active.failed_since.get_or_insert(now);
                    if now.saturating_duration_since(since) >= retry_delay(active.attempts) {
                        let retried = active
                            .running
                            .as_mut()
                            .is_ok_and(|running| running.retry(active.settings));
                        if !retried {
                            // Stop the old one first: devices can be exclusive.
                            active.running = Err(why);
                            active.running = self.backend.start(&active.route, active.settings);
                        }
                        active.failed_since = None;
                        active.attempts += 1;
                    }
                }
                Status::Starting | Status::Stopped => active.failed_since = None,
            }
        }
    }

    /// The totals of the wires that are working.
    pub fn counters(&self) -> Vec<(Route, Counters)> {
        self.active
            .iter()
            .filter_map(|active| {
                let running = active.running.as_ref().ok()?;
                (running.status() == Status::Running)
                    .then(|| (active.route.clone(), running.counters()))
            })
            .collect()
    }

    pub fn statuses(&self) -> Vec<(Route, Status)> {
        self.active
            .iter()
            .map(|active| (active.route.clone(), active.status()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::pipeline::{Delay, Margin};

    type Log = Rc<RefCell<Vec<String>>>;

    struct Fake(Log);

    struct FakeRoute(Log, String);

    impl Running for FakeRoute {
        fn status(&self) -> Status {
            Status::Running
        }

        fn set_muted(&self, muted: bool) -> bool {
            self.0.borrow_mut().push(format!("muted {muted}"));
            true
        }

        fn set_buffering(&self, buffering: Buffering) -> bool {
            self.0
                .borrow_mut()
                .push(format!("margin {}", buffering.margin.ms()));
            true
        }

        fn set_volume(&self, volume: Volume) -> bool {
            self.0
                .borrow_mut()
                .push(format!("volume {}", volume.percent()));
            true
        }
    }

    impl Drop for FakeRoute {
        fn drop(&mut self) {
            self.0.borrow_mut().push(format!("stop {}", self.1));
        }
    }

    impl Backend for Fake {
        type Running = FakeRoute;

        fn start(&mut self, route: &Route, _: Settings) -> Result<FakeRoute, String> {
            let Route::SendInput { input } = route else {
                return Err("unsupported".into());
            };
            self.0.borrow_mut().push(format!("start {input}"));
            Ok(FakeRoute(Rc::clone(&self.0), input.to_string()))
        }
    }

    fn send(input: &str) -> Route {
        Route::SendInput {
            input: input.parse().unwrap(),
        }
    }

    fn pipeline(routes: &[Route]) -> Pipeline {
        let mut pipeline = Pipeline::default();
        for route in routes {
            pipeline.add(route.clone()).unwrap();
        }
        pipeline
    }

    #[test]
    fn only_changes_are_started_and_stopped() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        engine.apply(&pipeline(&[send("a"), send("b")]));
        engine.apply(&pipeline(&[send("b"), send("c")]));
        assert_eq!(*log.borrow(), ["start a", "start b", "stop a", "start c"]);
    }

    #[test]
    fn changing_a_setting_restarts_only_that_route() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        let mut wanted = pipeline(&[send("a"), send("b")]);
        engine.apply(&wanted);
        let delayed = Settings {
            delay: Delay::from_ms(50).unwrap(),
            ..Settings::default()
        };
        wanted.set_settings(&send("b"), delayed);
        engine.apply(&wanted);
        assert_eq!(*log.borrow(), ["start a", "start b", "stop b", "start b"]);
    }

    #[test]
    fn a_route_that_cannot_start_shows_why() {
        let mut engine = Engine::new(Fake(Log::default()));
        let route = Route::ReceiveNewSpeaker {
            play_on: "hp".parse().unwrap(),
        };
        engine.apply(&pipeline(std::slice::from_ref(&route)));
        assert_eq!(
            engine.statuses(),
            [(route, Status::Failed("unsupported".into()))]
        );
    }

    #[test]
    fn a_failed_route_is_retried_after_a_growing_delay() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        // The fake cannot start anything but inputs, so this one keeps failing.
        let route = Route::ReceiveNewSpeaker {
            play_on: "hp".parse().unwrap(),
        };
        engine.apply(&pipeline(std::slice::from_ref(&route)));
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let attempts = |engine: &Engine<Fake>| engine.active[0].attempts;

        engine.retry_failed(at(0));
        engine.retry_failed(at(2));
        assert_eq!(attempts(&engine), 0);
        engine.retry_failed(at(3));
        assert_eq!(attempts(&engine), 1);
        // The second wait is longer.
        engine.retry_failed(at(4));
        engine.retry_failed(at(13));
        assert_eq!(attempts(&engine), 1);
        engine.retry_failed(at(14));
        assert_eq!(attempts(&engine), 2);
    }

    #[test]
    fn muting_does_not_restart_a_route() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        let mut wanted = pipeline(&[send("a")]);
        engine.apply(&wanted);
        let muted = Settings {
            muted: true,
            ..Settings::default()
        };
        wanted.set_settings(&send("a"), muted);
        engine.apply(&wanted);
        engine.apply(&wanted);
        assert_eq!(*log.borrow(), ["start a", "muted true"]);
    }

    #[test]
    fn a_working_route_is_left_alone() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        engine.apply(&pipeline(&[send("a")]));
        engine.retry_failed(Instant::now() + Duration::from_secs(3600));
        assert_eq!(*log.borrow(), ["start a"]);
    }

    #[test]
    fn changing_the_volume_does_not_restart_a_route() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        let mut wanted = pipeline(&[send("a")]);
        engine.apply(&wanted);
        let quieter = Settings {
            volume: Volume::from_percent(40).unwrap(),
            ..Settings::default()
        };
        wanted.set_settings(&send("a"), quieter);
        engine.apply(&wanted);
        engine.apply(&wanted);
        assert_eq!(*log.borrow(), ["start a", "volume 40"]);
    }

    #[test]
    fn changing_the_buffering_does_not_restart_a_route() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        let mut wanted = pipeline(&[send("a")]);
        engine.apply(&wanted);
        let steadier = Settings {
            buffering: Buffering {
                margin: Margin::from_ms(60).unwrap(),
                ..Buffering::default()
            },
            ..Settings::default()
        };
        wanted.set_settings(&send("a"), steadier);
        engine.apply(&wanted);
        engine.apply(&wanted);
        assert_eq!(*log.borrow(), ["start a", "margin 60"]);
    }

    #[test]
    fn dropping_the_engine_stops_everything() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        engine.apply(&pipeline(&[send("a")]));
        drop(engine);
        assert_eq!(log.borrow().last().map(String::as_str), Some("stop a"));
    }
}
