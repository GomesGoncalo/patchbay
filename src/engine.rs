//! Keeps the running routes matching the pipeline the user has drawn.

use crate::audio::{Audio, AudioRoute};
use crate::pipeline::{Pipeline, Route, Settings};
use crate::relay::Status;

/// Something that can bring a route to life.
pub trait Backend {
    /// Dropping this must stop the route and remove anything it created.
    type Running: Running;

    fn start(&mut self, route: &Route, settings: Settings) -> Result<Self::Running, String>;
}

pub trait Running {
    fn status(&self) -> Status;
}

impl Backend for Audio {
    type Running = AudioRoute;

    fn start(&mut self, route: &Route, settings: Settings) -> Result<AudioRoute, String> {
        Audio::start(self, route, settings)
    }
}

pub struct Engine<B: Backend> {
    backend: B,
    active: Vec<Active<B>>,
}

struct Active<B: Backend> {
    route: Route,
    settings: Settings,
    running: Result<B::Running, String>,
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
    /// settings changed is restarted. Others are left alone, even failed ones.
    pub fn apply(&mut self, pipeline: &Pipeline) {
        self.active.retain(|a| {
            pipeline.routes().contains(&a.route) && pipeline.settings(&a.route) == a.settings
        });
        for route in pipeline.routes() {
            if !self.active.iter().any(|a| a.route == *route) {
                let settings = pipeline.settings(route);
                let running = self.backend.start(route, settings);
                self.active.push(Active {
                    route: route.clone(),
                    settings,
                    running,
                });
            }
        }
    }

    pub fn statuses(&self) -> Vec<(Route, Status)> {
        self.active
            .iter()
            .map(|active| {
                let status = match &active.running {
                    Ok(running) => running.status(),
                    Err(e) => Status::Failed(e.clone()),
                };
                (active.route.clone(), status)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::pipeline::Delay;

    type Log = Rc<RefCell<Vec<String>>>;

    struct Fake(Log);

    struct FakeRoute(Log, String);

    impl Running for FakeRoute {
        fn status(&self) -> Status {
            Status::Running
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
    fn dropping_the_engine_stops_everything() {
        let log = Log::default();
        let mut engine = Engine::new(Fake(Rc::clone(&log)));
        engine.apply(&pipeline(&[send("a")]));
        drop(engine);
        assert_eq!(log.borrow().last().map(String::as_str), Some("stop a"));
    }
}
