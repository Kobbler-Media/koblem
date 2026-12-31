//! How urgent a request is, and whose turn that makes it.
//!
//! A caller says so in `X-Priority` (0 to 100, higher first; missing or invalid counts as 50) and
//! may name what the request belongs to in `X-Summon-Id`. [`carry`] keeps both beside the request in
//! a task local, so neither has to be handed through every function between a route and an engine.
//! A spawned task starts without them: wrap it in [`carried`].
//!
//! Waiting work is ordered by it, equals oldest first. Work that has begun is never interrupted.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{extract::Request, http::HeaderMap, middleware::Next, response::Response};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const PRIORITY_HEADER: &str = "x-priority";
const SUMMON_HEADER: &str = "x-summon-id";
const DEFAULT_PRIORITY: u8 = 50;
const HIGHEST_PRIORITY: u8 = 100;
const MAX_SUMMON_ID: usize = 64;

tokio::task_local! {
    static CURRENT: Urgency;
}

#[derive(Clone, Debug)]
struct Urgency {
    priority: u8,
    summon_id: Option<String>,
    waited_ms: Arc<Mutex<BTreeMap<&'static str, u64>>>,
}

impl Default for Urgency {
    fn default() -> Self {
        Self {
            priority: DEFAULT_PRIORITY,
            summon_id: None,
            waited_ms: Arc::default(),
        }
    }
}

impl Urgency {
    fn of(headers: &HeaderMap) -> Self {
        let text = |name: &'static str| headers.get(name).and_then(|v| v.to_str().ok());
        Self {
            priority: text(PRIORITY_HEADER)
                .and_then(|v| v.trim().parse::<u8>().ok())
                .filter(|p| *p <= HIGHEST_PRIORITY)
                .unwrap_or(DEFAULT_PRIORITY),
            summon_id: text(SUMMON_HEADER)
                .filter(|id| !id.is_empty() && id.len() <= MAX_SUMMON_ID)
                .filter(|id| id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                .map(str::to_string),
            ..Self::default()
        }
    }
}

fn current() -> Urgency {
    CURRENT.try_with(Clone::clone).unwrap_or_default()
}

/// Middleware: everything a request does in its own task knows how urgent it is.
pub async fn carry(request: Request, next: Next) -> Response {
    let urgency = Urgency::of(request.headers());
    CURRENT.scope(urgency, next.run(request)).await
}

/// `work` with the urgency of whoever calls this, for handing to `tokio::spawn`.
pub fn carried<F: Future>(work: F) -> impl Future<Output = F::Output> {
    CURRENT.scope(current(), work)
}

/// Passes the urgency on to an engine that sorts its own queue.
pub fn tag(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let urgency = current();
    let request = request.header(PRIORITY_HEADER, u16::from(urgency.priority));
    match urgency.summon_id {
        Some(id) => request.header(SUMMON_HEADER, id),
        None => request,
    }
}

/// Adds to what this request has waited in `queue`, for the log.
pub fn waited(queue: &'static str, time: Duration) {
    let _ = CURRENT.try_with(|urgency| {
        let mut waited = urgency.waited_ms.lock().expect("waited_ms poisoned");
        *waited.entry(queue).or_default() += time.as_millis() as u64;
    });
}

/// Writes down in a `gpu_logs` row how urgent the request was and where it waited.
pub fn note_in(meta: &mut Value) {
    let _ = CURRENT.try_with(|urgency| {
        if let Some(meta) = meta.as_object_mut() {
            let waited = urgency.waited_ms.lock().expect("waited_ms poisoned");
            meta.insert(
                "urgency".to_string(),
                json!({
                    "priority": urgency.priority,
                    "summon_id": urgency.summon_id,
                    "waited_ms": *waited,
                }),
            );
        }
    });
}

/// One at a time, the most urgent first.
#[derive(Clone, Default)]
pub struct TurnGate(Arc<Mutex<Line>>);

#[derive(Default)]
struct Line {
    busy: bool,
    arrivals: u64,
    waiting: BTreeMap<(Reverse<u8>, u64), oneshot::Sender<()>>,
}

/// Held for as long as the turn lasts.
pub struct Turn(TurnGate);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.pass_on();
    }
}

/// A place in the line. Given up when its future is dropped, together with a turn that arrived
/// too late to be taken.
struct Place {
    gate: TurnGate,
    called: oneshot::Receiver<()>,
    taken: bool,
}

impl Drop for Place {
    fn drop(&mut self) {
        if self.taken {
            return;
        }
        self.called.close();
        if self.called.try_recv().is_ok() {
            self.gate.pass_on();
        }
    }
}

impl TurnGate {
    /// Waits for a turn. `queue` names the wait in the log.
    pub async fn turn(&self, queue: &'static str) -> Turn {
        let asked = Instant::now();
        if let Some(called) = self.line_up() {
            let mut place = Place {
                gate: self.clone(),
                called,
                taken: false,
            };
            // An error would mean the line is gone, and `place` holds on to it.
            let _ = (&mut place.called).await;
            place.taken = true;
        }
        waited(queue, asked.elapsed());
        Turn(self.clone())
    }

    /// `None` if it is this caller's turn already.
    fn line_up(&self) -> Option<oneshot::Receiver<()>> {
        let mut line = self.0.lock().expect("turn gate poisoned");
        if !line.busy {
            line.busy = true;
            return None;
        }
        let (call, called) = oneshot::channel();
        let place = (Reverse(current().priority), line.arrivals);
        line.arrivals += 1;
        line.waiting.insert(place, call);
        Some(called)
    }

    fn pass_on(&self) {
        let mut line = self.0.lock().expect("turn gate poisoned");
        while let Some((_, call)) = line.waiting.pop_first() {
            if call.send(()).is_ok() {
                return;
            }
        }
        line.busy = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(priority: &str) -> u8 {
        let mut headers = HeaderMap::new();
        headers.insert(PRIORITY_HEADER, priority.parse().unwrap());
        Urgency::of(&headers).priority
    }

    fn urgent(priority: u8) -> Urgency {
        Urgency {
            priority,
            ..Urgency::default()
        }
    }

    #[test]
    fn a_priority_is_a_whole_number_up_to_a_hundred_or_else_fifty() {
        assert_eq!(Urgency::of(&HeaderMap::new()).priority, 50);
        for (said, meant) in [("0", 0), ("90", 90), ("100", 100)] {
            assert_eq!(asked(said), meant);
        }
        for nonsense in ["101", "300", "-1", "7.5", "high", ""] {
            assert_eq!(asked(nonsense), 50, "{nonsense}");
        }
    }

    #[tokio::test]
    async fn the_most_urgent_goes_first_and_equals_in_order() {
        let gate = TurnGate::default();
        let first = gate.turn("test").await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for (name, priority) in [("stock", 10), ("a", 50), ("b", 50), ("player", 90)] {
            let (line, order) = (gate.clone(), order.clone());
            tasks.push(tokio::spawn(CURRENT.scope(urgent(priority), async move {
                let _turn = line.turn("test").await;
                order.lock().unwrap().push(name);
            })));
            tokio::task::yield_now().await;
        }
        drop(first);
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), ["player", "a", "b", "stock"]);
    }

    #[tokio::test]
    async fn whoever_gives_up_holds_nobody_up() {
        let gate = TurnGate::default();
        let first = gate.turn("test").await;
        let mut quitter = Box::pin(gate.turn("test"));
        assert!(futures::poll!(&mut quitter).is_pending());
        let mut called = Box::pin(gate.turn("test"));
        assert!(futures::poll!(&mut called).is_pending());
        drop(quitter);
        drop(first);
        // Its turn has come, and it leaves without having noticed.
        drop(called);
        let _turn = tokio::time::timeout(Duration::from_secs(1), gate.turn("test"))
            .await
            .expect("the turn was lost");
    }

    #[tokio::test]
    async fn a_spawned_task_can_carry_the_urgency_along() {
        let inside = CURRENT.scope(urgent(90), async {
            let carried = tokio::spawn(carried(async { current().priority }));
            let left = tokio::spawn(async { current().priority });
            (carried.await.unwrap(), left.await.unwrap())
        });
        assert_eq!(inside.await, (90, DEFAULT_PRIORITY));
    }
}
