//! Everything that blocks happens here, on a worker thread. The UI sends
//! [`Command`]s and receives [`Snapshot`]s.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::devices::{AudioInput, AudioOutput};
use crate::domain::SshHost;
use crate::engine::retry_delay;
use crate::pipeline::{Direction, Pipeline, Route};
use crate::relay::Status;
use crate::serial::SerialDevice;
use crate::stats::Counters;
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
    /// The connection was lost and is being re-established; holds why.
    Reconnecting(String),
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub connection: Connection,
    pub local: Inventory,
    /// Empty unless connected.
    pub remote: Inventory,
    pub routes: Vec<(Route, Status)>,
    /// Totals of the working wires.
    pub counters: Vec<(Route, Counters)>,
}

#[derive(Debug)]
pub enum Command {
    Connect(SshHost),
    Disconnect,
    /// The wires that should be running.
    SetPipeline(Pipeline),
    /// Stop a wire and start it afresh, without waiting for a retry.
    Restart(Route),
    Quit,
}

/// How to reach computers.
pub trait Connector {
    type Link: Link;

    /// `may_ask` is false for attempts the user did not just start, which must
    /// not pop up password dialogs.
    fn connect(&mut self, host: &SshHost, may_ask: bool) -> Result<Self::Link, String>;
    fn local_inventory(&mut self) -> Inventory;
    /// Runs the wires that stay on this computer.
    fn apply_local(&mut self, pipeline: &Pipeline);
    fn retry_local(&mut self, now: Instant);
    fn local_routes(&self) -> Vec<(Route, Status)>;
    fn local_counters(&self) -> Vec<(Route, Counters)> {
        Vec::new()
    }
}

/// An established connection. Dropping it must clean everything up.
pub trait Link {
    fn check(&mut self) -> Result<(), String>;
    fn remote_inventory(&mut self) -> Inventory;
    fn apply(&mut self, pipeline: &Pipeline);
    fn retry_failed(&mut self, now: Instant);
    fn routes(&self) -> Vec<(Route, Status)>;
    fn counters(&self) -> Vec<(Route, Counters)> {
        Vec::new()
    }
}

/// Whether trying again without asking the user anything is pointless.
fn needs_the_user(error: &str) -> bool {
    ["Permission denied", "Host key verification failed"]
        .iter()
        .any(|sign| error.contains(sign))
}

struct Reconnect {
    due: Instant,
    attempts: u32,
}

fn stays_here(route: &Route) -> bool {
    route.direction() == Direction::WithinLocal
}

/// The controller's state, free of threads so it can be tested directly.
struct Core<C: Connector> {
    connector: C,
    link: Option<C::Link>,
    host: Option<SshHost>,
    /// Set while a lost connection should be re-established.
    reconnect: Option<Reconnect>,
    pipeline: Pipeline,
    snapshot: Snapshot,
}

impl<C: Connector> Core<C> {
    fn new(connector: C) -> Self {
        Self {
            connector,
            link: None,
            host: None,
            reconnect: None,
            pipeline: Pipeline::default(),
            snapshot: Snapshot::default(),
        }
    }

    fn handle(&mut self, command: Command, publish: &mut impl FnMut(&Snapshot)) {
        match command {
            Command::Connect(host) => {
                self.reconnect = None;
                self.disconnect(Connection::Connecting);
                publish(&self.snapshot);
                match self.connector.connect(&host, true) {
                    Ok(link) => self.connected(link),
                    Err(e) => self.snapshot.connection = Connection::Failed(e),
                }
                self.host = Some(host);
            }
            Command::Disconnect => {
                self.reconnect = None;
                self.disconnect(Connection::Disconnected);
            }
            Command::Quit => {
                self.reconnect = None;
                self.connector.apply_local(&Pipeline::default());
                self.disconnect(Connection::Disconnected);
            }
            Command::SetPipeline(pipeline) => {
                self.pipeline = pipeline;
                self.apply(&self.pipeline.clone());
            }
            Command::Restart(route) => {
                self.apply(&self.pipeline.only(|r| *r != route));
                self.apply(&self.pipeline.clone());
            }
        }
        self.refresh_routes();
        publish(&self.snapshot);
    }

    /// Makes the running wires, here and over the connection, match `pipeline`.
    fn apply(&mut self, pipeline: &Pipeline) {
        self.connector.apply_local(&pipeline.only(stays_here));
        if let Some(link) = &mut self.link {
            link.apply(&pipeline.only(|r| !stays_here(r)));
        }
    }

    fn connected(&mut self, mut link: C::Link) {
        link.apply(&self.pipeline.only(|r| !stays_here(r)));
        self.link = Some(link);
        self.reconnect = None;
        self.snapshot.connection = Connection::Connected;
        self.rescan();
    }

    fn disconnect(&mut self, connection: Connection) {
        self.link = None;
        self.snapshot.connection = connection;
        self.snapshot.remote = Inventory::default();
        self.snapshot.routes = self.connector.local_routes();
    }

    /// Periodic upkeep: notices a lost connection, reconnects, and retries
    /// failed wires.
    fn tick(&mut self, now: Instant) {
        if let Some(Err(e)) = self.link.as_mut().map(Link::check) {
            self.disconnect(Connection::Reconnecting(e));
            self.reconnect = Some(Reconnect {
                due: now + retry_delay(0),
                attempts: 0,
            });
        }
        self.try_reconnecting(now);
        self.connector.retry_local(now);
        if let Some(link) = &mut self.link {
            link.retry_failed(now);
        }
        self.refresh_routes();
    }

    fn try_reconnecting(&mut self, now: Instant) {
        let Some(attempts) = self
            .reconnect
            .as_ref()
            .filter(|r| now >= r.due)
            .map(|r| r.attempts + 1)
        else {
            return;
        };
        let Some(host) = &self.host else { return };
        match self.connector.connect(host, false) {
            Ok(link) => self.connected(link),
            Err(e) if needs_the_user(&e) => {
                self.reconnect = None;
                self.snapshot.connection = Connection::Failed(e);
            }
            Err(e) => {
                self.reconnect = Some(Reconnect {
                    due: now + retry_delay(attempts),
                    attempts,
                });
                self.snapshot.connection = Connection::Reconnecting(e);
            }
        }
    }

    fn refresh_routes(&mut self) {
        let mut routes = self.connector.local_routes();
        let mut counters = self.connector.local_counters();
        if let Some(link) = &self.link {
            routes.extend(link.routes());
            counters.extend(link.counters());
        }
        self.snapshot.routes = routes;
        self.snapshot.counters = counters;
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
                core.tick(Instant::now());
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
        /// Why connecting fails, if it does.
        refuse: Rc<Cell<Option<&'static str>>>,
        alive: Rc<Cell<bool>>,
        local: Pipeline,
        asked: Rc<Cell<u32>>,
        /// How many wires each call to apply the local ones had.
        local_history: Vec<usize>,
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

        fn connect(&mut self, _: &SshHost, may_ask: bool) -> Result<FakeLink, String> {
            if may_ask {
                self.asked.set(self.asked.get() + 1);
            }
            if let Some(why) = self.refuse.get() {
                return Err(why.into());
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
            self.local_history.push(pipeline.routes().len());
        }

        fn retry_local(&mut self, _: Instant) {}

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

        fn retry_failed(&mut self, _: Instant) {}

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
        let fake = Fake::default();
        fake.refuse.set(Some("permission denied"));
        let mut core = Core::new(fake);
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
        core.tick(Instant::now());
        assert_eq!(
            core.snapshot.connection,
            Connection::Reconnecting("gone".into())
        );
        assert!(core.snapshot.routes.is_empty());
    }

    /// A connected core with one wire whose connection has just been lost.
    struct Lost {
        core: Core<Fake>,
        refuse: Rc<Cell<Option<&'static str>>>,
        asked: Rc<Cell<u32>>,
        at: Instant,
    }

    fn lost() -> Lost {
        let fake = Fake::default();
        let (alive, refuse) = (Rc::clone(&fake.alive), Rc::clone(&fake.refuse));
        let asked = Rc::clone(&fake.asked);
        let mut core = Core::new(fake);
        core.handle(Command::SetPipeline(one_wire()), &mut |_| {});
        core.handle(connect(), &mut |_| {});
        alive.set(false);
        let at = Instant::now();
        core.tick(at);
        Lost {
            core,
            refuse,
            asked,
            at,
        }
    }

    #[test]
    fn a_lost_connection_comes_back_with_its_wires_and_without_prompting() {
        let Lost {
            mut core,
            asked,
            at,
            ..
        } = lost();
        core.tick(at + retry_delay(0));
        assert_eq!(core.snapshot.connection, Connection::Connected);
        assert_eq!(core.snapshot.routes.len(), 1);
        // Only the connection the user started was allowed to ask anything.
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn reconnecting_keeps_trying_while_the_other_computer_is_away() {
        let Lost {
            mut core,
            refuse,
            at,
            ..
        } = lost();
        refuse.set(Some("no route to host"));
        let first = at + retry_delay(0);
        core.tick(first);
        assert_eq!(
            core.snapshot.connection,
            Connection::Reconnecting("no route to host".into())
        );
        refuse.set(None);
        core.tick(first);
        assert!(core.link.is_none(), "retried too soon");
        core.tick(first + retry_delay(1));
        assert_eq!(core.snapshot.connection, Connection::Connected);
    }

    #[test]
    fn reconnecting_gives_up_when_a_password_would_be_needed() {
        let Lost {
            mut core,
            refuse,
            at,
            ..
        } = lost();
        refuse.set(Some("Permission denied (publickey,password)."));
        core.tick(at + retry_delay(0));
        assert!(matches!(core.snapshot.connection, Connection::Failed(_)));
        assert!(core.reconnect.is_none());
    }

    #[test]
    fn restarting_a_wire_stops_it_and_starts_it_again() {
        let monitor = Route::Monitor {
            input: "mic".parse().unwrap(),
            play_on: "hp".parse().unwrap(),
        };
        let mut pipeline = Pipeline::default();
        pipeline.add(monitor.clone()).unwrap();
        let mut core = Core::new(Fake::default());
        core.handle(Command::SetPipeline(pipeline), &mut |_| {});
        core.handle(Command::Restart(monitor), &mut |_| {});
        assert_eq!(core.connector.local_history, [1, 0, 1]);
    }

    #[test]
    fn disconnecting_stops_reconnecting() {
        let Lost { mut core, at, .. } = lost();
        core.handle(Command::Disconnect, &mut |_| {});
        core.tick(at + retry_delay(0));
        assert_eq!(core.snapshot.connection, Connection::Disconnected);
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
