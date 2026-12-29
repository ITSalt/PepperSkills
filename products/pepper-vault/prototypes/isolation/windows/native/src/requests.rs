//! The state behind both channels. The operation only increments a counter in memory.

pub const LIFETIME: u64 = 120; // Seconds.
const LIMIT: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Pending,
    Succeeded,
    Denied,
    Expired(End),
}

/// What ended a request that nobody decided.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End {
    Deadline,
    Suspension,
    WindowGone,
}

impl State {
    fn text(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Succeeded => "succeeded",
            State::Denied => "denied",
            State::Expired(_) => "expired",
        }
    }

    /// Only the service knows which of two things came first.
    fn reason(self) -> &'static str {
        match self {
            State::Expired(End::Deadline) => "deadline",
            State::Expired(End::Suspension) => "suspension",
            State::Expired(End::WindowGone) => "window gone",
            other => other.text(),
        }
    }
}

struct Request {
    id: String,
    state: State,
    deadline: u64,
}

/// Who is on the other end. The number tells connections of one channel apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Peer {
    pub approval: bool,
    pub number: u64,
    /// How often the person had gone when this connection was made.
    pub born: u64,
}

#[derive(Default)]
pub struct Desk {
    requests: Vec<Request>,
    approver: Option<u64>,
    gone: u64,
    effects: u32,
}

impl Desk {
    pub fn gone(&self) -> u64 {
        self.gone
    }

    fn expire(&mut self, end: End, due: impl Fn(&Request) -> bool) {
        for request in &mut self.requests {
            if request.state == State::Pending && due(request) {
                request.state = State::Expired(end);
            }
        }
    }

    /// Before anything else happens. What comes after the deadline did not end the request.
    fn pass(&mut self, now: u64) {
        self.expire(End::Deadline, |request| now >= request.deadline);
    }

    /// Nobody can approve any more: drop what is pending and close every agent channel.
    fn withdraw(&mut self, end: End) {
        self.approver = None;
        self.gone += 1;
        self.expire(end, |_| true);
    }

    pub fn left(&mut self, peer: Peer, now: u64) {
        self.pass(now);
        if peer.approval && self.approver == Some(peer.number) {
            self.withdraw(End::WindowGone);
        }
    }

    /// Answer one message, fields separated by tabs. None closes the connection.
    pub fn answer(
        &mut self,
        peer: Peer,
        message: &str,
        now: u64,
        fresh: impl FnOnce() -> String,
    ) -> Option<String> {
        self.pass(now);
        let mut words = message.split(' ');
        let verb = words.next().unwrap_or_default();
        let (id, choice) = (words.next().unwrap_or_default(), words.next());
        if peer.approval {
            return Some(self.window(peer.number, verb, id, choice));
        }
        if peer.born != self.gone {
            return None;
        }
        Some(match verb {
            "request" if self.approver.is_none() => "refused: nobody can approve".into(),
            "request" if self.requests.len() == LIMIT => "refused: too many requests".into(),
            "request" => {
                let id = fresh();
                self.requests.push(Request {
                    id: id.clone(),
                    state: State::Pending,
                    deadline: now + LIFETIME,
                });
                format!("pending\t{id}")
            }
            "status" | "reason" => match self.requests.iter().find(|request| request.id == id) {
                Some(request) if verb == "status" => request.state.text().into(),
                Some(request) => request.state.reason().into(),
                None => "unknown request".into(),
            },
            _ => "refused: verb".into(),
        })
    }

    fn window(&mut self, number: u64, verb: &str, id: &str, choice: Option<&str>) -> String {
        match verb {
            "attach" => {
                self.approver = Some(number);
                format!("attached\t{}\t{}", std::process::id(), self.effects)
            }
            "suspend" => {
                self.withdraw(End::Suspension);
                "suspended".into()
            }
            "next" => {
                let next = self
                    .requests
                    .iter()
                    .find(|request| request.state == State::Pending);
                next.map_or("none".into(), |request| format!("pending\t{}", request.id))
            }
            "decide" => {
                let found = self
                    .requests
                    .iter_mut()
                    .find(|request| request.id == id && request.state == State::Pending);
                let (Some(request), Some(choice @ ("allow" | "deny"))) = (found, choice) else {
                    return "not pending".into();
                };
                if choice == "allow" {
                    self.effects += 1; // One decision, at most one effect.
                    request.state = State::Succeeded;
                } else {
                    request.state = State::Denied;
                }
                request.state.text().into()
            }
            _ => "refused: verb".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Peer = Peer {
        approval: true,
        number: 1,
        born: 0,
    };

    fn agent(desk: &Desk) -> Peer {
        Peer {
            approval: false,
            number: 2,
            born: desk.gone(),
        }
    }

    fn ask(desk: &mut Desk, peer: Peer, message: &str, now: u64) -> String {
        desk.answer(peer, message, now, || "r1".into())
            .unwrap_or("closed".into())
    }

    fn pending() -> Desk {
        let mut desk = Desk::default();
        assert!(ask(&mut desk, WINDOW, "attach", 0).starts_with("attached\t"));
        let peer = agent(&desk);
        assert_eq!(ask(&mut desk, peer, "request", 0), "pending\tr1");
        desk
    }

    #[test]
    fn one_approval_has_one_effect() {
        let mut desk = pending();
        assert_eq!(ask(&mut desk, WINDOW, "next", 1), "pending\tr1");
        assert_eq!(ask(&mut desk, WINDOW, "decide r1 allow", 1), "succeeded");
        assert_eq!(ask(&mut desk, WINDOW, "decide r1 allow", 1), "not pending");
        assert_eq!(ask(&mut desk, WINDOW, "next", 1), "none");
        assert_eq!(desk.effects, 1);
    }

    #[test]
    fn a_denial_has_none() {
        let mut desk = pending();
        assert_eq!(ask(&mut desk, WINDOW, "decide r1", 1), "not pending");
        assert_eq!(ask(&mut desk, WINDOW, "decide r1 deny", 1), "denied");
        assert_eq!(ask(&mut desk, WINDOW, "decide r1 allow", 1), "not pending");
        assert_eq!(desk.effects, 0);
    }

    #[test]
    fn the_agent_channel_cannot_decide() {
        let mut desk = pending();
        let peer = agent(&desk);
        for verb in ["attach", "suspend", "next", "decide r1 allow", ""] {
            assert_eq!(ask(&mut desk, peer, verb, 1), "refused: verb");
        }
        assert_eq!(ask(&mut desk, peer, "status r1", 1), "pending");
        assert_eq!(ask(&mut desk, peer, "status r2", 1), "unknown request");
        assert_eq!(ask(&mut desk, WINDOW, "reason r1", 1), "refused: verb");
    }

    #[test]
    fn without_a_person_everything_ends() {
        for leave in [
            |desk: &mut Desk| desk.left(WINDOW, 1),
            |desk: &mut Desk| {
                assert_eq!(ask(desk, WINDOW, "suspend", 1), "suspended");
            },
        ] {
            let mut desk = pending();
            let old = agent(&desk);
            leave(&mut desk);
            assert_eq!(ask(&mut desk, old, "status r1", 1), "closed");
            let new = agent(&desk);
            assert_eq!(ask(&mut desk, new, "status r1", 1), "expired");
            assert_eq!(
                ask(&mut desk, new, "request", 1),
                "refused: nobody can approve"
            );
        }
    }

    #[test]
    fn another_connection_does_not_end_the_approval() {
        let mut desk = pending();
        let other = Peer {
            number: 7,
            ..WINDOW
        };
        desk.left(other, 1);
        let peer = agent(&desk);
        desk.left(peer, 1);
        assert_eq!(ask(&mut desk, peer, "status r1", 1), "pending");
    }

    #[test]
    fn requests_expire() {
        let mut desk = pending();
        assert_eq!(ask(&mut desk, WINDOW, "next", LIFETIME - 1), "pending\tr1");
        assert_eq!(
            ask(&mut desk, WINDOW, "decide r1 allow", LIFETIME),
            "not pending"
        );
        assert_eq!(desk.effects, 0);
    }

    #[test]
    fn the_reason_is_what_came_first() {
        type Act = fn(&mut Desk, u64);
        let steps: [(Act, &str); 4] = [
            (
                |desk, now| _ = ask(desk, WINDOW, "decide r1 allow", now),
                "succeeded",
            ),
            (
                |desk, now| _ = ask(desk, WINDOW, "decide r1 deny", now),
                "denied",
            ),
            (
                |desk, now| _ = ask(desk, WINDOW, "suspend", now),
                "suspension",
            ),
            (|desk, now| desk.left(WINDOW, now), "window gone"),
        ];
        for (act, reason) in steps {
            for (now, expected) in [
                (LIFETIME - 1, reason),
                (LIFETIME, "deadline"),
                (LIFETIME + 1, "deadline"),
            ] {
                // The window may have noticed the deadline or not. The answer is the same.
                for polled in [false, true] {
                    let mut desk = pending();
                    let peer = agent(&desk);
                    assert_eq!(ask(&mut desk, peer, "reason r1", 1), "pending");
                    if polled {
                        ask(&mut desk, WINDOW, "next", now);
                    }
                    act(&mut desk, now);
                    ask(&mut desk, WINDOW, "suspend", now + 1); // Too late to be the reason.
                    let peer = agent(&desk);
                    assert_eq!(ask(&mut desk, peer, "reason r1", now + 2), expected);
                    assert_eq!(
                        ask(&mut desk, peer, "reason r2", now + 2),
                        "unknown request"
                    );
                }
            }
        }
    }

    #[test]
    fn there_is_a_limit() {
        let mut desk = pending();
        let peer = agent(&desk);
        for _ in 1..LIMIT {
            assert_eq!(ask(&mut desk, peer, "request", 0), "pending\tr1");
        }
        assert_eq!(
            ask(&mut desk, peer, "request", 0),
            "refused: too many requests"
        );
    }
}
