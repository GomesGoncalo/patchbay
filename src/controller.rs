//! Everything that blocks happens here, on a worker thread. The UI sends
//! [`Command`]s and receives [`Snapshot`]s.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::devices::{AudioInput, AudioOutput};
use crate::domain::SshHost;
use crate::pipeline::{Direction, Pipeline, Route};
use crate::relay::Status;
use crate::serial::SerialDevice;
use crate::video::devices::VideoDevices;

const TICK: Duration = Duration::from_millis(500);
const RESCAN: Duration = Duration::from_secs(3);

/// The devices one computer has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inventory {
    pub inputs: Vec<AudioInput>,
    pub outputs: Vec<AudioOutput>,
    pub video: VideoDevices,
    pub serial: Vec<SerialDevice>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub connection: Connection,
    pub local: Inventory,
    /// Empty unless connected.
    pub remote: Inventory,
    pub routes: Vec<(Route, Status)>,
}

#[derive(Debug)]
pub enum Command {
    Connect(SshHost),
    Disconnect,
    /// The wires that should be running.
    SetPipeline(Pipeline),
    Quit,
}

/// How to reach computers.
pub trait Connector {
    type Link: Link;

    fn connect(&mut self, host: &SshHost) -> Result<Self::Link, String>;
    fn local_inventory(&mut self) -> Inventory;
    /// Runs the wires that stay on this computer.
    fn apply_local(&mut self, pipeline: &Pipeline);
    fn local_routes(&self) -> Vec<(Route, Status)>;
}

/// An established connection. Dropping it must clean everything up.
pub trait Link {
    fn check(&mut self) -> Result<(), String>;
    fn remote_inventory(&mut self) -> Inventory;
    fn apply(&mut self, pipeline: &Pipeline);
    fn routes(&self) -> Vec<(Route, Status)>;
}

fn stays_here(route: &Route) -> bool {
    route.direction() == Direction::WithinLocal
}

/// The controller's state, free of threads so it can be tested directly.
struct Core<C: Connector> {
    connector: C,
    link: Option<C::Link>,
    pipeline: Pipeline,
    snapshot: Snapshot,
}

impl<C: Connector> Core<C> {
    fn new(connector: C) -> Self {
        Self {
            connector,
            link: None,
            pipeline: Pipeline::default(),
            snapshot: Snapshot::default(),
        }
    }

    fn handle(&mut self, command: Command, publish: &mut impl FnMut(&Snapshot)) {
        match command {
            Command::Connect(host) => {
                self.disconnect(Connection::Connecting);
                publish(&self.snapshot);
                match self.connector.connect(&host) {
                    Ok(mut link) => {
                        link.apply(&self.pipeline.only(|r| !stays_here(r)));
                        self.link = Some(link);
                        self.snapshot.connection = Connection::Connected;
                        self.rescan();
                    }
                    Err(e) => self.snapshot.connection = Connection::Failed(e),
                }
            }
            Command::Disconnect => self.disconnect(Connection::Disconnected),
            Command::Quit => {
                self.connector.apply_local(&Pipeline::default());
                self.disconnect(Connection::Disconnected);
            }
            Command::SetPipeline(pipeline) => {
                self.pipeline = pipeline;
                self.connector.apply_local(&self.pipeline.only(stays_here));
                if let Some(link) = &mut self.link {
                    link.apply(&self.pipeline.only(|r| !stays_here(r)));
                }
            }
        }
        self.tick();
        publish(&self.snapshot);
    }

    fn disconnect(&mut self, connection: Connection) {
        self.link = None;
        self.snapshot.connection = connection;
        self.snapshot.remote = Inventory::default();
        self.snapshot.routes = self.connector.local_routes();
    }

    /// Notices a lost connection and refreshes route statuses.
    fn tick(&mut self) {
        if let Some(Err(e)) = self.link.as_mut().map(Link::check) {
            self.disconnect(Connection::Failed(e));
        }
        let mut routes = self.connector.local_routes();
        if let Some(link) = &self.link {
            routes.extend(link.routes());
        }
        self.snapshot.routes = routes;
    }

    fn rescan(&mut self) {
        self.snapshot.local = self.connector.local_inventory();
        if let Some(link) = &mut self.link {
            self.snapshot.remote = link.remote_inventory();
        }
    }
}

/// Handle to the worker thread. Dropping it disconnects and waits for cleanup.
pub struct Controller {
    commands: Sender<Command>,
    snapshots: Receiver<Snapshot>,
    worker: Option<JoinHandle<()>>,
}

impl Controller {
    /// The connector is built on the worker thread, so it need not be `Send`.
    pub fn spawn<C: Connector>(connector: impl FnOnce() -> C + Send + 'static) -> Self {
        let (commands, inbox) = mpsc::channel();
        let (outbox, snapshots) = mpsc::channel();
        let worker = thread::spawn(move || run(Core::new(connector()), &inbox, &outbox));
        Self {
            commands,
            snapshots,
            worker: Some(worker),
        }
    }

    pub fn send(&self, command: Command) {
        // Only fails if the worker is gone, which happens after `Quit`.
        let _ = self.commands.send(command);
    }

    /// The most recent snapshot, if there is a new one.
    pub fn latest(&self) -> Option<Snapshot> {
        self.snapshots.try_iter().last()
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run<C: Connector>(mut core: Core<C>, inbox: &Receiver<Command>, outbox: &Sender<Snapshot>) {
    let mut publish = |snapshot: &Snapshot| {
        let _ = outbox.send(snapshot.clone());
    };
    core.rescan();
    publish(&core.snapshot);
    let mut scanned = Instant::now();
    loop {
        match inbox.recv_timeout(TICK) {
            Ok(command) => {
                let quit = matches!(command, Command::Quit);
                core.handle(command, &mut publish);
                if quit {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let before = core.snapshot.clone();
                if scanned.elapsed() >= RESCAN {
                    core.rescan();
                    scanned = Instant::now();
                }
                core.tick();
                if core.snapshot != before {
                    publish(&core.snapshot);
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[derive(Default)]
    struct Fake {
        refuse: bool,
        alive: Rc<Cell<bool>>,
        local: Pipeline,
    }

    fn running(pipeline: &Pipeline) -> Vec<(Route, Status)> {
        pipeline
            .routes()
            .iter()
            .map(|r| (r.clone(), Status::Running))
            .collect()
    }

    struct FakeLink {
        alive: Rc<Cell<bool>>,
        applied: Pipeline,
    }

    impl Connector for Fake {
        type Link = FakeLink;

        fn connect(&mut self, _: &SshHost) -> Result<FakeLink, String> {
            if self.refuse {
                return Err("permission denied".into());
            }
            self.alive.set(true);
            Ok(FakeLink {
                alive: Rc::clone(&self.alive),
                applied: Pipeline::default(),
            })
        }

        fn local_inventory(&mut self) -> Inventory {
            Inventory::default()
        }

        fn apply_local(&mut self, pipeline: &Pipeline) {
            self.local = pipeline.clone();
        }

        fn local_routes(&self) -> Vec<(Route, Status)> {
            running(&self.local)
        }
    }

    impl Link for FakeLink {
        fn check(&mut self) -> Result<(), String> {
            self.alive.get().then_some(()).ok_or_else(|| "gone".into())
        }

        fn remote_inventory(&mut self) -> Inventory {
            Inventory::default()
        }

        fn apply(&mut self, pipeline: &Pipeline) {
            self.applied = pipeline.clone();
        }

        fn routes(&self) -> Vec<(Route, Status)> {
            running(&self.applied)
        }
    }

    fn connect() -> Command {
        Command::Connect("laptop".parse().unwrap())
    }

    fn one_wire() -> Pipeline {
        let mut pipeline = Pipeline::default();
        pipeline
            .add(Route::SendInput {
                input: "mic".parse().unwrap(),
            })
            .unwrap();
        pipeline
    }

    #[test]
    fn connecting_is_announced_before_it_completes() {
        let mut core = Core::new(Fake::default());
        let mut seen = Vec::new();
        core.handle(connect(), &mut |s| seen.push(s.connection.clone()));
        assert_eq!(seen, [Connection::Connecting, Connection::Connected]);
    }

    #[test]
    fn refusal_is_reported() {
        let mut core = Core::new(Fake {
            refuse: true,
            ..Fake::default()
        });
        core.handle(connect(), &mut |_| {});
        assert_eq!(
            core.snapshot.connection,
            Connection::Failed("permission denied".into())
        );
    }

    #[test]
    fn wires_drawn_before_connecting_start_on_connect() {
        let mut core = Core::new(Fake::default());
        core.handle(Command::SetPipeline(one_wire()), &mut |_| {});
        assert!(core.snapshot.routes.is_empty());
        core.handle(connect(), &mut |_| {});
        assert_eq!(core.snapshot.routes.len(), 1);
    }

    #[test]
    fn local_wires_run_without_a_connection_and_survive_losing_it() {
        let mut pipeline = one_wire();
        let monitor = Route::Monitor {
            input: "mic".parse().unwrap(),
            play_on: "hp".parse().unwrap(),
        };
        pipeline.add(monitor.clone()).unwrap();
        let mut core = Core::new(Fake::default());
        core.handle(Command::SetPipeline(pipeline), &mut |_| {});
        assert_eq!(core.snapshot.routes, [(monitor.clone(), Status::Running)]);
        core.handle(connect(), &mut |_| {});
        assert_eq!(core.snapshot.routes.len(), 2);
        core.handle(Command::Disconnect, &mut |_| {});
        assert_eq!(core.snapshot.routes, [(monitor, Status::Running)]);
    }

    #[test]
    fn a_lost_connection_clears_routes() {
        let fake = Fake::default();
        let alive = Rc::clone(&fake.alive);
        let mut core = Core::new(fake);
        core.handle(Command::SetPipeline(one_wire()), &mut |_| {});
        core.handle(connect(), &mut |_| {});
        alive.set(false);
        core.tick();
        assert_eq!(core.snapshot.connection, Connection::Failed("gone".into()));
        assert!(core.snapshot.routes.is_empty());
    }

    #[test]
    fn disconnecting_drops_the_link() {
        let mut core = Core::new(Fake::default());
        core.handle(connect(), &mut |_| {});
        core.handle(Command::Disconnect, &mut |_| {});
        assert!(core.link.is_none());
        assert_eq!(core.snapshot.connection, Connection::Disconnected);
    }
}
