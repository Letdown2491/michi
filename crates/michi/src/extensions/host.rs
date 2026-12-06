//! The running side of extensions: every script context that can use the
//! API, the messages and ports between them, storage and alarms.
//!
//! A context is one frame's copy of the API: a background page, a popup, an
//! extension page in a tab, or one frame's content scripts. Each says hello
//! when it starts and then keeps one call waiting, which Michi answers with
//! the events meant for it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::RenderImage;
use michi_engine::{Page, Reply};
use serde_json::{Map, Value, json};

use super::Extension;

pub const NO_RECEIVER: &str = "Could not establish connection. Receiving end does not exist.";

/// A context that stops collecting its events, such as one whose page
/// crashed, is dropped once this many wait for it.
/// The page a sleeping background's context is in: none.
const DORMANT_PAGE: u64 = u64::MAX;
const MAX_QUEUED_EVENTS: usize = 1000;
const MAX_QUEUED_BYTES: usize = 16 << 20;
/// Alarms go off at most this often, in minutes, as in other browsers.
const MIN_ALARM_MINUTES: f64 = 0.5;
/// How long storage changes wait before they're saved together.
pub const STORAGE_DELAY: Duration = Duration::from_secs(1);

pub struct Context {
    pub host: String,
    /// The page it's in, as [`Page::content_id`].
    pub page: u64,
    pub frame: i64,
    pub url: String,
    /// Content scripts, rather than one of the extension's own pages.
    pub content: bool,
    pub top: bool,
    /// A sleeping background page's: it keeps its listeners and collects
    /// events, and the first one wakes the page.
    dormant: bool,
    /// A background page waking up, which takes over the sleeping one's
    /// context once it has loaded. Until then events go to that one.
    starting: bool,
    /// The events it has listeners for.
    listening: HashSet<String>,
    poll: Option<Reply>,
    /// Its events, as JSON, waiting for it to collect them.
    queue: Vec<Rc<str>>,
    queued_bytes: usize,
}

impl Context {
    pub fn listens(&self, event: &str) -> bool {
        self.listening.contains(event)
    }
}

/// Sends a context its events.
fn hand_over(reply: Reply, queue: Vec<Rc<str>>) {
    let mut text = String::with_capacity(queue.iter().map(|e| e.len() + 1).sum::<usize>() + 8);
    text.push_str("{\"ok\":[");
    for (i, event) in queue.iter().enumerate() {
        if i > 0 {
            text.push(',');
        }
        text.push_str(event);
    }
    text.push_str("]}");
    reply.send(&text);
}

#[derive(Default)]
pub struct Action {
    /// Values set for every tab, and for single tabs: `badge`, `badgeColor`,
    /// `title`, `popup`, `enabled`.
    pub values: Map<String, Value>,
    pub tab_values: HashMap<i64, Map<String, Value>>,
    pub icon: Option<Arc<RenderImage>>,
    pub tab_icons: HashMap<i64, Arc<RenderImage>>,
}

impl Action {
    pub fn value(&self, key: &str, tab: Option<i64>) -> Option<&Value> {
        tab.and_then(|t| self.tab_values.get(&t)?.get(key)).or_else(|| self.values.get(key)).filter(|v| !v.is_null())
    }

    pub fn icon(&self, tab: Option<i64>) -> Option<Arc<RenderImage>> {
        tab.and_then(|t| self.tab_icons.get(&t).cloned()).or_else(|| self.icon.clone())
    }
}

pub struct Alarm {
    /// When it next goes off, in milliseconds since 1970.
    pub when: f64,
    pub period: Option<f64>,
}

pub struct Running {
    pub extension: Rc<Extension>,
    /// Proves a message from the main world came from this extension's pages.
    pub token: String,
    /// The message channel its content scripts use.
    pub channel: String,
    pub background: Option<Rc<Page>>,
    pub background_loaded: bool,
    /// Whether the background is asleep: its page closed, its context
    /// dormant.
    pub asleep: bool,
    /// When the extension's own pages last did or got something.
    pub last_active: Instant,
    /// How often the background has been restarted after its process died.
    pub restarts: u32,
    pub action: Action,
    pub alarms: BTreeMap<String, Alarm>,
    storage: BTreeMap<String, Map<String, Value>>,
    storage_path: PathBuf,
    /// Since when storage has had changes not yet saved.
    storage_changed: Option<std::time::Instant>,
}

impl Running {
    pub fn new(extension: Rc<Extension>, channel: String, data_dir: PathBuf) -> Self {
        let storage_path = data_dir.join("storage.json");
        let storage: BTreeMap<String, Map<String, Value>> = crate::store::load(&storage_path);
        Self {
            extension,
            token: super::random_hex(),
            channel,
            background: None,
            background_loaded: false,
            asleep: false,
            last_active: Instant::now(),
            restarts: 0,
            action: Action::default(),
            alarms: BTreeMap::new(),
            storage,
            storage_path,
            storage_changed: None,
        }
    }

    fn area(&mut self, area: &str) -> &mut Map<String, Value> {
        self.storage.entry(area.to_string()).or_default()
    }

    /// Saves storage, if it changed, in the background.
    fn save_storage(&mut self) {
        if self.storage_changed.take().is_none() {
            return;
        }
        let lasting: BTreeMap<&String, &Map<String, Value>> =
            self.storage.iter().filter(|(k, _)| *k != "session").collect();
        match serde_json::to_vec(&lasting) {
            Ok(json) => crate::store::write_later(
                self.storage_path.clone(),
                json,
                &format!("what {} stores", self.extension.name),
            ),
            Err(error) => log::warn!("couldn't save {}'s storage: {error}", self.extension.name),
        }
    }
}

struct Pending {
    reply: Option<Reply>,
    waiting: HashSet<String>,
    listeners: u64,
}

struct Port {
    opener: String,
    peers: Vec<String>,
}

#[derive(Default)]
pub struct Host {
    pub running: BTreeMap<String, Running>,
    pub contexts: HashMap<String, Context>,
    frames: HashMap<(u64, String), i64>,
    pending: HashMap<u64, Pending>,
    ports: HashMap<String, Port>,
    next_message: u64,
    /// Extensions whose sleeping background has an event to wake for.
    wake_requests: BTreeSet<String>,
    /// Tells the browser something is due sooner than it thought.
    pub waker: Option<async_channel::Sender<()>>,
}

pub fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.).unwrap_or(0.)
}

pub fn ok(reply: Reply, value: Value) {
    reply.send(&json!({ "ok": value }).to_string());
}

pub fn err(reply: Reply, message: impl std::fmt::Display) {
    reply.send(&json!({ "err": message.to_string() }).to_string());
}

impl Host {
    pub fn running_for_token(&self, token: &str) -> Option<&str> {
        if token.is_empty() {
            return None;
        }
        self.running.values().find(|r| r.token == token).map(|r| r.extension.host())
    }

    pub fn running_for_channel(&self, channel: &str) -> Option<&str> {
        self.running.values().find(|r| r.channel == channel).map(|r| r.extension.host())
    }

    /// A context says hello. Returns its frame ID.
    pub fn hello(&mut self, id: &str, host: &str, page: u64, content: bool, url: String, top: bool) -> i64 {
        if top {
            // A new top document: the page's earlier contexts of this kind are gone.
            let stale: Vec<String> = self
                .contexts
                .iter()
                .filter(|(other, c)| c.page == page && c.host == host && c.content == content && other.as_str() != id)
                .map(|(other, _)| other.clone())
                .collect();
            for other in stale {
                self.drop_context(&other);
            }
        }
        let frame = if top {
            0
        } else {
            let next = self.frames.entry((page, host.to_string())).or_insert(0);
            *next += 1;
            *next
        };
        let (poll, queue, queued_bytes, listening) = match self.contexts.remove(id) {
            Some(old) => (old.poll, old.queue, old.queued_bytes, old.listening),
            None => (None, Vec::new(), 0, HashSet::new()),
        };
        self.contexts.insert(
            id.to_string(),
            Context {
                host: host.to_string(),
                page,
                frame,
                url,
                content,
                top,
                dormant: false,
                starting: false,
                listening,
                poll,
                queue,
                queued_bytes,
            },
        );
        frame
    }

    /// A context has listeners for `event` now.
    pub fn listen(&mut self, id: &str, event: &str) {
        if let Some(context) = self.contexts.get_mut(id) {
            context.listening.insert(event.to_string());
        }
    }

    pub fn poll(&mut self, id: &str, reply: Reply) {
        let Some(context) = self.contexts.get_mut(id) else {
            err(reply, "gone");
            return;
        };
        if context.queue.is_empty() {
            context.poll = Some(reply);
        } else {
            context.queued_bytes = 0;
            hand_over(reply, std::mem::take(&mut context.queue));
        }
    }

    pub fn deliver(&mut self, id: &str, event: Value) {
        self.deliver_json(id, event.to_string().into());
    }

    /// Delivers an event already made JSON, which many contexts can share.
    pub fn deliver_json(&mut self, id: &str, event: Rc<str>) {
        let Some(context) = self.contexts.get_mut(id) else { return };
        if !context.content
            && let Some(running) = self.running.get_mut(&context.host)
        {
            running.last_active = Instant::now();
        }
        if context.dormant {
            self.wake_requests.insert(context.host.clone());
        }
        context.queued_bytes += event.len();
        context.queue.push(event);
        if let Some(reply) = context.poll.take() {
            context.queued_bytes = 0;
            hand_over(reply, std::mem::take(&mut context.queue));
        } else if context.queue.len() > MAX_QUEUED_EVENTS || context.queued_bytes > MAX_QUEUED_BYTES {
            log::warn!("dropping an extension context that stopped collecting its events");
            self.drop_context(id);
        }
    }

    /// The contexts of `host` that `filter` picks. A background page
    /// that's waking isn't one yet: its sleeping context takes its events.
    pub fn contexts_where(&self, host: &str, filter: impl Fn(&Context) -> bool) -> Vec<String> {
        self.contexts
            .iter()
            .filter(|(_, c)| c.host == host && !c.starting && filter(c))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The extension's own pages did something.
    pub fn touch(&mut self, host: &str) {
        if let Some(running) = self.running.get_mut(host) {
            running.last_active = Instant::now();
        }
    }

    /// Puts a background page's context to sleep, if nothing is waiting on
    /// it: no events to collect and no messages to answer. Its ports close,
    /// as they do when Chrome stops an idle service worker, and the other
    /// ends hear so and connect again when they need to. The caller then
    /// closes the page.
    pub fn sleep(&mut self, host: &str, page: u64) -> bool {
        let Some(id) = self
            .contexts
            .iter()
            .find(|(_, c)| c.host == host && c.page == page && c.top && !c.content)
            .map(|(id, _)| id.clone())
        else {
            return false;
        };
        let busy = !self.contexts[&id].queue.is_empty() || self.pending.values().any(|p| p.waiting.contains(&id));
        if busy {
            return false;
        }
        let ports: Vec<String> = self
            .ports
            .iter()
            .filter(|(_, p)| p.opener == id || p.peers.contains(&id))
            .map(|(port, _)| port.clone())
            .collect();
        for port in ports {
            self.close_port(&port, Some(&id));
        }
        let Some(mut context) = self.contexts.remove(&id) else { return false };
        // Its frames go with the page.
        self.drop_page(page);
        context.dormant = true;
        context.page = DORMANT_PAGE;
        context.poll = None;
        self.contexts.insert(id, context);
        true
    }

    /// The extensions whose sleeping background has events waiting.
    pub fn take_wake_requests(&mut self) -> Vec<String> {
        std::mem::take(&mut self.wake_requests).into_iter().collect()
    }

    /// Whether the extension's background is asleep, so a new background
    /// page saying hello is it waking.
    pub fn has_dormant(&self, host: &str) -> bool {
        self.contexts.values().any(|c| c.host == host && c.dormant)
    }

    /// A background page waking up has said hello.
    pub fn mark_starting(&mut self, id: &str) {
        if let Some(context) = self.contexts.get_mut(id) {
            context.starting = true;
        }
    }

    /// A woken background page has loaded, and has its listeners: it takes
    /// over the sleeping context, with the events that wait there and the
    /// ports and messages that wait on it. Returns whether there was one.
    pub fn adopt_dormant(&mut self, host: &str, id: &str) -> bool {
        let Some(old) = self.contexts.iter().find(|(_, c)| c.host == host && c.dormant).map(|(id, _)| id.clone())
        else {
            return false;
        };
        let Some(dormant) = self.contexts.remove(&old) else { return false };
        for pending in self.pending.values_mut() {
            if pending.waiting.remove(&old) {
                pending.waiting.insert(id.to_string());
            }
        }
        for port in self.ports.values_mut() {
            if port.opener == old {
                port.opener = id.to_string();
            }
            for peer in &mut port.peers {
                if *peer == old {
                    *peer = id.to_string();
                }
            }
        }
        let Some(context) = self.contexts.get_mut(id) else { return true };
        context.starting = false;
        context.listening.extend(dormant.listening);
        let mut queue = dormant.queue;
        queue.append(&mut context.queue);
        context.queued_bytes = queue.iter().map(|e| e.len()).sum();
        context.queue = queue;
        if !context.queue.is_empty()
            && let Some(reply) = context.poll.take()
        {
            context.queued_bytes = 0;
            hand_over(reply, std::mem::take(&mut context.queue));
        }
        true
    }

    /// Fires an API event, such as `tabs.onUpdated`, in the extension's own
    /// pages that listen for it.
    pub fn fire(&mut self, host: &str, name: &str, args: Value) {
        let targets = self.contexts_where(host, |c| !c.content && c.listens(name));
        if targets.is_empty() {
            return;
        }
        let event: Rc<str> = json!({ "e": "event", "name": name, "args": args }).to_string().into();
        for id in targets {
            self.deliver_json(&id, event.clone());
        }
    }

    /// Whether any of the extension's own pages listen for `name`.
    pub fn listened(&self, host: &str, name: &str) -> bool {
        self.contexts.values().any(|c| c.host == host && !c.content && c.listens(name))
    }

    pub fn drop_context(&mut self, id: &str) {
        let Some(context) = self.contexts.remove(id) else { return };
        drop(context.poll);
        // Ports with it at either end close.
        let ports: Vec<String> = self
            .ports
            .iter()
            .filter(|(_, p)| p.opener == id || p.peers.iter().any(|peer| peer == id))
            .map(|(port, _)| port.clone())
            .collect();
        for port in ports {
            self.close_port(&port, Some(id));
        }
        // Messages it was to answer stop waiting for it.
        let waiting: Vec<u64> = self.pending.iter().filter(|(_, p)| p.waiting.contains(id)).map(|(m, _)| *m).collect();
        for message in waiting {
            self.answered(message, id, None, 0);
        }
    }

    pub fn drop_page(&mut self, page: u64) {
        let ids: Vec<String> = self.contexts.iter().filter(|(_, c)| c.page == page).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.drop_context(&id);
        }
        self.frames.retain(|(p, _), _| *p != page);
    }

    pub fn stop(&mut self, host: &str) {
        // Every context, a background page waking up included.
        let ids: Vec<String> = self.contexts.iter().filter(|(_, c)| c.host == host).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.drop_context(&id);
        }
        if let Some(mut running) = self.running.remove(host) {
            running.save_storage();
        }
    }

    /// Forgets what extensions set for a tab that has closed.
    pub fn forget_tab(&mut self, tab: i64) {
        for running in self.running.values_mut() {
            running.action.tab_values.remove(&tab);
            if let Some(icon) = running.action.tab_icons.remove(&tab) {
                crate::tabs::retire(icon);
            }
        }
    }

    /// Sends a message to `targets`; the first to answer it answers `reply`.
    pub fn send_message(&mut self, targets: Vec<String>, message: Value, sender: Value, reply: Reply) {
        if targets.is_empty() {
            err(reply, NO_RECEIVER);
            return;
        }
        self.next_message += 1;
        let id = self.next_message;
        self.pending
            .insert(id, Pending { reply: Some(reply), waiting: targets.iter().cloned().collect(), listeners: 0 });
        let event = json!({ "e": "message", "id": id, "msg": message, "sender": sender });
        for target in targets {
            self.deliver(&target, event.clone());
        }
    }

    /// A context answers a message: `answer` is `{handled, value, error, listeners}`.
    pub fn respond(&mut self, from: &str, answer: &Value) {
        let Some(id) = answer["id"].as_u64() else { return };
        // Only a context the message went to can answer it.
        if !self.pending.get(&id).is_some_and(|p| p.waiting.contains(from)) {
            return;
        }
        let result = if answer["handled"].as_bool() == Some(true) {
            Some(match answer["error"].as_str() {
                Some(error) => Err(error.to_string()),
                None => Ok(answer["value"].clone()),
            })
        } else {
            None
        };
        self.answered(id, from, result, answer["listeners"].as_u64().unwrap_or(0));
    }

    fn answered(&mut self, id: u64, from: &str, result: Option<Result<Value, String>>, listeners: u64) {
        let Some(pending) = self.pending.get_mut(&id) else { return };
        pending.waiting.remove(from);
        pending.listeners += listeners;
        let finished = match result {
            Some(result) => {
                if let Some(reply) = pending.reply.take() {
                    match result {
                        Ok(value) => ok(reply, value),
                        Err(error) => err(reply, error),
                    }
                }
                true
            }
            None if pending.waiting.is_empty() => {
                if let Some(reply) = pending.reply.take() {
                    if pending.listeners == 0 { err(reply, NO_RECEIVER) } else { ok(reply, Value::Null) }
                }
                true
            }
            None => false,
        };
        if finished {
            self.pending.remove(&id);
        }
    }

    /// Opens a port from `opener` to `targets`.
    pub fn connect(&mut self, opener: &str, port: &str, name: &str, targets: Vec<String>, sender: Value) {
        if self.ports.contains_key(port) || !port.starts_with(&format!("{opener}:")) {
            return;
        }
        if targets.is_empty() {
            self.deliver(opener, json!({ "e": "disconnect", "port": port, "error": NO_RECEIVER }));
            return;
        }
        let event = json!({ "e": "connect", "port": port, "name": name, "sender": sender });
        for target in &targets {
            self.deliver(target, event.clone());
        }
        self.ports.insert(port.to_string(), Port { opener: opener.to_string(), peers: targets });
    }

    pub fn port_post(&mut self, from: &str, port: &str, message: Value) {
        let Some(open) = self.ports.get(port) else { return };
        let targets: Vec<String> = if open.opener == from {
            open.peers.clone()
        } else if open.peers.iter().any(|p| p == from) {
            vec![open.opener.clone()]
        } else {
            return;
        };
        let event = json!({ "e": "port", "port": port, "msg": message });
        for target in targets {
            self.deliver(&target, event.clone());
        }
    }

    /// Closes a port. `from` closed it, or is gone; the other end hears of it.
    pub fn close_port(&mut self, port: &str, from: Option<&str>) {
        let Some(open) = self.ports.get_mut(port) else { return };
        if from.is_some_and(|from| open.opener != from && !open.peers.iter().any(|p| p == from)) {
            return;
        }
        let targets: Vec<String> = match from {
            Some(from) if open.opener != from => {
                // One peer leaving closes the port only when it was the last.
                open.peers.retain(|p| p != from);
                if !open.peers.is_empty() {
                    return;
                }
                vec![open.opener.clone()]
            }
            _ => open.peers.clone(),
        };
        self.ports.remove(port);
        let event = json!({ "e": "disconnect", "port": port });
        for target in targets {
            self.deliver(&target, event.clone());
        }
    }

    pub fn storage(&mut self, host: &str, call: &str, args: &[Value]) -> Result<Value, String> {
        let area = args.first().and_then(Value::as_str).unwrap_or("local").to_string();
        let arg = args.get(1).cloned().unwrap_or(Value::Null);
        let Some(running) = self.running.get_mut(host) else { return Err("the extension isn't running".into()) };
        let store = running.area(&area);
        let keys = |arg: &Value| -> Vec<String> {
            match arg {
                Value::String(key) => vec![key.clone()],
                Value::Array(keys) => keys.iter().filter_map(|k| k.as_str().map(str::to_string)).collect(),
                Value::Object(map) => map.keys().cloned().collect(),
                _ => Vec::new(),
            }
        };
        let mut changes = Map::new();
        let result = match call {
            "storage.get" => {
                let mut out = Map::new();
                match &arg {
                    Value::Null => out = store.clone(),
                    Value::Object(defaults) => {
                        for (key, default) in defaults {
                            out.insert(key.clone(), store.get(key).cloned().unwrap_or_else(|| default.clone()));
                        }
                    }
                    other => {
                        for key in keys(other) {
                            if let Some(value) = store.get(&key) {
                                out.insert(key, value.clone());
                            }
                        }
                    }
                }
                Value::Object(out)
            }
            "storage.getKeys" => Value::Array(store.keys().cloned().map(Value::String).collect()),
            "storage.getBytesInUse" => {
                let picked: Vec<&Value> = match &arg {
                    Value::Null => store.values().collect(),
                    other => keys(other).iter().filter_map(|k| store.get(k)).collect(),
                };
                json!(picked.iter().map(|v| v.to_string().len()).sum::<usize>())
            }
            "storage.set" => {
                let Value::Object(items) = arg else { return Err("storage.set takes an object".into()) };
                for (key, value) in items {
                    let old = store.insert(key.clone(), value.clone());
                    if old.as_ref() != Some(&value) {
                        let mut change = json!({ "newValue": value });
                        if let Some(old) = old {
                            change["oldValue"] = old;
                        }
                        changes.insert(key, change);
                    }
                }
                Value::Null
            }
            "storage.remove" => {
                for key in keys(&arg) {
                    if let Some(old) = store.remove(&key) {
                        changes.insert(key, json!({ "oldValue": old }));
                    }
                }
                Value::Null
            }
            "storage.clear" => {
                for (key, old) in std::mem::take(store) {
                    changes.insert(key, json!({ "oldValue": old }));
                }
                Value::Null
            }
            _ => return Err(format!("{call} isn't available")),
        };
        if !changes.is_empty() {
            if area != "session" {
                running.storage_changed.get_or_insert_with(std::time::Instant::now);
                self.wake();
            }
            // Only to contexts that listen: a large value would otherwise
            // be copied into every frame of every tab.
            let targets = self.contexts_where(host, |c| c.listens("storage.onChanged"));
            if !targets.is_empty() {
                let event: Rc<str> =
                    json!({ "e": "event", "name": "storage.onChanged", "args": [changes, area] }).to_string().into();
                for id in targets {
                    self.deliver_json(&id, event.clone());
                }
            }
        }
        Ok(result)
    }

    pub fn alarms(&mut self, host: &str, call: &str, args: &[Value]) -> Result<Value, String> {
        let Some(running) = self.running.get_mut(host) else { return Err("the extension isn't running".into()) };
        let name = args.first().and_then(Value::as_str).unwrap_or("").to_string();
        let describe = |name: &str, alarm: &Alarm| {
            let mut value = json!({ "name": name, "scheduledTime": alarm.when });
            if let Some(period) = alarm.period {
                value["periodInMinutes"] = json!(period);
            }
            value
        };
        Ok(match call {
            "alarms.create" => {
                let info = args.get(1).cloned().unwrap_or(Value::Null);
                let now = now_ms();
                let period = info["periodInMinutes"].as_f64().map(|m| m.max(MIN_ALARM_MINUTES));
                let when = info["when"]
                    .as_f64()
                    .or_else(|| info["delayInMinutes"].as_f64().map(|m| now + m.max(MIN_ALARM_MINUTES) * 60_000.))
                    .or_else(|| period.map(|m| now + m * 60_000.))
                    .unwrap_or(now);
                running.alarms.insert(name, Alarm { when, period });
                self.wake();
                Value::Null
            }
            "alarms.get" => running.alarms.get(&name).map(|a| describe(&name, a)).unwrap_or(Value::Null),
            "alarms.getAll" => Value::Array(running.alarms.iter().map(|(n, a)| describe(n, a)).collect()),
            "alarms.clear" => json!(running.alarms.remove(&name).is_some()),
            "alarms.clearAll" => {
                let had = !running.alarms.is_empty();
                running.alarms.clear();
                json!(had)
            }
            _ => return Err(format!("{call} isn't available")),
        })
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            let _ = waker.try_send(());
        }
    }

    /// Saves the storage that changed, in the background.
    pub fn save_storage(&mut self) {
        for running in self.running.values_mut() {
            running.save_storage();
        }
    }

    /// When something next needs doing: an alarm, or saving storage.
    pub fn next_due(&self) -> Option<Duration> {
        let save = self
            .running
            .values()
            .filter_map(|r| r.storage_changed)
            .map(|since| STORAGE_DELAY.saturating_sub(since.elapsed()))
            .min();
        let now = now_ms();
        let alarm = self
            .running
            .values()
            .flat_map(|r| r.alarms.values())
            .map(|a| Duration::from_millis((a.when - now).max(0.) as u64))
            .min();
        save.into_iter().chain(alarm).min()
    }

    /// Fires the alarms that are due.
    pub fn ring_alarms(&mut self) {
        let now = now_ms();
        let mut due: Vec<(String, Value)> = Vec::new();
        for (host, running) in &mut self.running {
            let mut finished = Vec::new();
            for (name, alarm) in &mut running.alarms {
                if alarm.when > now {
                    continue;
                }
                let mut info = json!({ "name": name, "scheduledTime": alarm.when });
                match alarm.period {
                    Some(period) => {
                        info["periodInMinutes"] = json!(period);
                        alarm.when = now + period * 60_000.;
                    }
                    None => finished.push(name.clone()),
                }
                due.push((host.clone(), info));
            }
            for name in finished {
                running.alarms.remove(&name);
            }
        }
        for (host, info) in due {
            self.fire(&host, "alarms.onAlarm", json!([info]));
        }
    }
}

/// Reads a `{tabId, <key>}` setter's tab.
pub fn detail_tab(details: &Value) -> Option<i64> {
    details["tabId"].as_i64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(host: &Host, id: &str) -> Vec<String> {
        host.contexts[id].queue.iter().map(|e| serde_json::from_str::<Value>(e).unwrap()["e"].to_string()).collect()
    }

    #[test]
    fn stopping_forgets_a_background_page_waking_up() {
        let mut host = Host::default();
        host.hello("bg1", "x", 1, false, "michi-extension://x/bg".into(), true);
        host.contexts.get_mut("bg1").unwrap().queue.clear();
        assert!(host.sleep("x", 1));
        host.hello("bg2", "x", 3, false, "michi-extension://x/bg".into(), true);
        host.mark_starting("bg2");
        host.stop("x");
        assert!(host.contexts.is_empty());
        assert!(!host.has_dormant("x"));
    }

    #[test]
    fn a_sleeping_background_keeps_its_events_for_when_it_wakes() {
        let mut host = Host::default();
        host.hello("bg1", "x", 1, false, "michi-extension://x/bg".into(), true);
        host.listen("bg1", "tabs.onUpdated");
        host.hello("cs", "x", 2, true, "https://site.example/".into(), true);
        host.connect("cs", "cs:1", "", vec!["bg1".into()], Value::Null);
        // Events it hasn't collected keep it awake.
        assert!(!host.sleep("x", 1));
        host.contexts.get_mut("bg1").unwrap().queue.clear();

        // Asleep, its ports close and the other end hears so.
        assert!(host.sleep("x", 1));
        assert!(host.has_dormant("x"));
        assert_eq!(events(&host, "cs"), ["\"disconnect\""]);
        assert!(host.take_wake_requests().is_empty());

        // An event it listens for asks to wake it, and waits.
        host.fire("x", "tabs.onUpdated", json!([]));
        assert_eq!(host.take_wake_requests(), ["x"]);

        // The new page gets nothing until it has loaded and takes over.
        host.hello("bg2", "x", 3, false, "michi-extension://x/bg".into(), true);
        host.mark_starting("bg2");
        host.fire("x", "tabs.onUpdated", json!([]));
        assert!(events(&host, "bg2").is_empty());
        assert!(host.adopt_dormant("x", "bg2"));
        assert!(!host.has_dormant("x"));
        assert_eq!(events(&host, "bg2"), ["\"event\"", "\"event\""]);
        assert!(host.contexts_where("x", |c| !c.content).contains(&"bg2".to_string()));
        assert!(host.listened("x", "tabs.onUpdated"));
    }
}
