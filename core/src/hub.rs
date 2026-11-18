//! In-memory live state + WebSocket fan-out. Collectors publish here; the hub keeps the latest
//! message per topic (initial snapshot for new clients) and pushes to each client through its own
//! bounded queue: a slow client only loses its own oldest messages, it never blocks anyone.
//! Opt-in topics (OPTIONAL_TOPICS) go only to clients that subscribed; their producers run only
//! while somebody wants them.
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub const OPTIONAL_TOPICS: [&str; 2] = ["sky", "calib"];
const CLIENT_QUEUE: usize = 200;

pub struct Client {
    pub id: u64,
    queue: Mutex<VecDeque<Arc<String>>>,
    notify: Notify,
    topics: Mutex<HashSet<String>>,
}

impl Client {
    /// Next message for this client (waits).
    pub async fn next(&self) -> Arc<String> {
        loop {
            if let Some(m) = self.queue.lock().unwrap().pop_front() {
                return m;
            }
            self.notify.notified().await;
        }
    }
    fn push(&self, m: Arc<String>) {
        let mut q = self.queue.lock().unwrap();
        if q.len() >= CLIENT_QUEUE {
            q.pop_front(); // drop this client's oldest
        }
        q.push_back(m);
        drop(q);
        self.notify.notify_one();
    }
}

#[derive(Default)]
pub struct Hub {
    latest: Mutex<HashMap<String, Arc<String>>>,
    clients: Mutex<Vec<Arc<Client>>>,
    next_id: Mutex<u64>,
    /// Signalled whenever optional-topic interest changes.
    pub optional_changed: Notify,
}

impl Hub {
    pub fn subscribe(&self) -> Arc<Client> {
        let mut n = self.next_id.lock().unwrap();
        *n += 1;
        let c = Arc::new(Client { id: *n, queue: Mutex::new(VecDeque::new()), notify: Notify::new(), topics: Mutex::new(HashSet::new()) });
        self.clients.lock().unwrap().push(c.clone());
        c
    }
    pub fn unsubscribe(&self, c: &Client) {
        self.clients.lock().unwrap().retain(|x| x.id != c.id);
        self.optional_changed.notify_waiters();
    }
    pub fn set_topic(&self, c: &Client, topic: &str, on: bool) {
        if !OPTIONAL_TOPICS.contains(&topic) {
            return;
        }
        let mut t = c.topics.lock().unwrap();
        if on { t.insert(topic.to_string()); } else { t.remove(topic); }
        drop(t);
        self.optional_changed.notify_waiters();
    }
    pub fn wanted(&self, topic: &str) -> bool {
        self.clients.lock().unwrap().iter().any(|c| c.topics.lock().unwrap().contains(topic))
    }
    pub fn snapshot(&self) -> Vec<Arc<String>> {
        self.latest.lock().unwrap().values().cloned().collect()
    }
    pub fn client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }
    pub fn publish(&self, topic: &str, data: Value, keep: bool) {
        let msg = Arc::new(json!({"topic": topic, "ts": crate::metric::now(), "data": data}).to_string());
        let optional = OPTIONAL_TOPICS.contains(&topic);
        if keep && !optional {
            self.latest.lock().unwrap().insert(topic.to_string(), msg.clone());
        }
        for c in self.clients.lock().unwrap().iter() {
            if optional && !c.topics.lock().unwrap().contains(topic) {
                continue;
            }
            c.push(msg.clone());
        }
    }
}
