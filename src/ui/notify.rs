//! Noticing what is worth telling someone who is not looking at the window.

use std::collections::HashSet;

use super::model;
use crate::controller::{Connection, Snapshot};
use crate::pipeline::Route;
use crate::relay::Status;

/// Something to tell the user. The `key` is the same for what replaces an
/// earlier notice, so a wire that keeps changing does not pile them up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub key: String,
    pub title: String,
    pub body: String,
}

/// Compares each snapshot with the ones before it.
#[derive(Default)]
pub struct Watch {
    /// The connection was up, so losing it is news.
    connected: bool,
    /// The connection went away and has not come back.
    lost: bool,
    /// Wires already reported as failing. A wire that fails, is retried and
    /// fails again is reported once, until it has worked.
    failed: HashSet<Route>,
}

impl Watch {
    /// What changed since the previous snapshot. Wires are left alone while
    /// the connection is down, because they all fail then and it says so.
    pub fn update(&mut self, snapshot: &Snapshot) -> Vec<Notice> {
        let mut notices = Vec::new();
        match &snapshot.connection {
            Connection::Connected => {
                if self.lost {
                    self.lost = false;
                    notices.push(Notice {
                        key: "connection".into(),
                        title: "Connection restored".into(),
                        body: "Your wires are starting again.".into(),
                    });
                }
                self.connected = true;
            }
            Connection::Reconnecting(why) | Connection::Failed(why) => {
                if self.connected {
                    self.connected = false;
                    self.lost = true;
                    notices.push(Notice {
                        key: "connection".into(),
                        title: "Connection lost".into(),
                        body: why.clone(),
                    });
                }
            }
            // The user is doing this, and looking at the window.
            Connection::Disconnected | Connection::Connecting => {
                self.connected = false;
                self.lost = false;
            }
        }

        let reachable = matches!(
            snapshot.connection,
            Connection::Connected | Connection::Disconnected
        );
        self.failed
            .retain(|route| snapshot.routes.iter().any(|(r, _)| r == route));
        if reachable {
            for (route, status) in &snapshot.routes {
                let name = model::describe(route, snapshot);
                match status {
                    Status::Failed(why) if self.failed.insert(route.clone()) => {
                        notices.push(Notice {
                            key: format!("wire {name}"),
                            title: "A wire stopped working".into(),
                            body: format!("{name}: {why}"),
                        });
                    }
                    Status::Running if self.failed.remove(route) => {
                        notices.push(Notice {
                            key: format!("wire {name}"),
                            title: "A wire is working again".into(),
                            body: name,
                        });
                    }
                    _ => {}
                }
            }
        }
        notices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire() -> Route {
        Route::SendInput {
            input: "mic".parse().unwrap(),
        }
    }

    fn with(connection: Connection, status: Option<Status>) -> Snapshot {
        Snapshot {
            connection,
            routes: status.map(|s| (wire(), s)).into_iter().collect(),
            ..Snapshot::default()
        }
    }

    fn titles(notices: &[Notice]) -> Vec<&str> {
        notices.iter().map(|n| n.title.as_str()).collect()
    }

    #[test]
    fn losing_and_regaining_the_connection_is_news_once() {
        let mut watch = Watch::default();
        assert!(watch.update(&with(Connection::Connecting, None)).is_empty());
        assert!(watch.update(&with(Connection::Connected, None)).is_empty());
        let lost = watch.update(&with(Connection::Reconnecting("asleep".into()), None));
        assert_eq!(titles(&lost), ["Connection lost"]);
        assert_eq!(lost[0].body, "asleep");
        assert!(
            watch
                .update(&with(Connection::Reconnecting("asleep".into()), None))
                .is_empty()
        );
        assert!(
            watch
                .update(&with(Connection::Failed("gone".into()), None))
                .is_empty()
        );
        let back = watch.update(&with(Connection::Connected, None));
        assert_eq!(titles(&back), ["Connection restored"]);
        assert_eq!(back[0].key, lost[0].key, "the second replaces the first");
    }

    #[test]
    fn a_failed_first_attempt_or_a_disconnect_is_not_news() {
        let mut watch = Watch::default();
        watch.update(&with(Connection::Connecting, None));
        assert!(
            watch
                .update(&with(Connection::Failed("no route".into()), None))
                .is_empty()
        );
        watch.update(&with(Connection::Connected, None));
        assert!(
            watch
                .update(&with(Connection::Disconnected, None))
                .is_empty()
        );
        assert!(watch.update(&with(Connection::Connected, None)).is_empty());
    }

    #[test]
    fn a_wire_that_keeps_failing_is_reported_once_until_it_works() {
        let mut watch = Watch::default();
        let failed = |why: &str| with(Connection::Connected, Some(Status::Failed(why.into())));
        let first = watch.update(&failed("device busy"));
        assert_eq!(titles(&first), ["A wire stopped working"]);
        assert!(first[0].body.ends_with("device busy"));
        assert!(
            watch
                .update(&with(Connection::Connected, Some(Status::Starting)))
                .is_empty()
        );
        assert!(watch.update(&failed("device busy")).is_empty());
        assert!(watch.update(&failed("still busy")).is_empty());
        let running = with(Connection::Connected, Some(Status::Running));
        assert_eq!(titles(&watch.update(&running)), ["A wire is working again"]);
        assert!(watch.update(&running).is_empty());
        assert_eq!(
            titles(&watch.update(&failed("unplugged"))),
            ["A wire stopped working"]
        );
    }

    #[test]
    fn wires_failing_with_the_connection_are_not_listed_one_by_one() {
        let mut watch = Watch::default();
        watch.update(&with(Connection::Connected, Some(Status::Running)));
        let down = with(
            Connection::Reconnecting("asleep".into()),
            Some(Status::Failed("link down".into())),
        );
        assert_eq!(titles(&watch.update(&down)), ["Connection lost"]);
        let back = with(Connection::Connected, Some(Status::Running));
        assert_eq!(titles(&watch.update(&back)), ["Connection restored"]);
    }

    #[test]
    fn a_removed_wire_is_forgotten() {
        let mut watch = Watch::default();
        let failed = with(Connection::Connected, Some(Status::Failed("x".into())));
        assert_eq!(watch.update(&failed).len(), 1);
        assert!(watch.update(&with(Connection::Connected, None)).is_empty());
        assert_eq!(watch.update(&failed).len(), 1);
    }
}
