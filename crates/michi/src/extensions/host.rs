//! The running side of extensions: every script context that can use the
//! API, the messages and ports between them, storage and alarms.
//!
//! A context is one frame's copy of the API: a background page, a popup, an
//! extension page in a tab, or one frame's content scripts. Each says hello
//! when it starts and then keeps one call waiting, which Michi answers with
//! the events meant for it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::RenderImage;
use michi_engine::{Page, Reply};
use serde_json::{json, Map, Value};

use super::Extension;

pub const NO_RECEIVER: &str = "Could not establish connection. Receiving end does not exist.";

pub struct Context {
    pub host: String,
    /// The page it's in, as [`Page::content_id`].
    pub page: u64,
    pub frame: i64,
    pub url: String,
    /// Content scripts, rather than one of the extension's own pages.
    pub content: bool,
    pub top: bool,
    poll: Option<Reply>,
    queue: Vec<Value>,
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
    pub action: Action,
    pub alarms: BTreeMap<String, Alarm>,
    storage: BTreeMap<String, Map<String, Value>>,
    storage_path: PathBuf,
}

impl Running {
    pub fn new(extension: Rc<Extension>, channel: String, data_dir: PathBuf) -> Self {
        let storage_path = data_dir.join("storage.json");
        let storage: BTreeMap<String, Map<String, Value>> = std::fs::read(&storage_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            extension,
            token: super::random_token(),
            channel,
            background: None,
            background_loaded: false,
            action: Action::default(),
            alarms: BTreeMap::new(),
            storage,
            storage_path,
        }
    }

    fn area(&mut self, area: &str) -> &mut Map<String, Value> {
        self.storage.entry(area.to_string()).or_default()
    }

    fn save_storage(&self) {
        let lasting: BTreeMap<&String, &Map<String, Value>> = self.storage.iter().filter(|(k, _)| *k != "session").collect();
        let Some(dir) = self.storage_path.parent() else { return };
        let temporary = self.storage_path.with_extension("json.new");
        let written = std::fs::create_dir_all(dir)
            .and_then(|()| serde_json::to_vec(&lasting).map_err(std::io::Error::other))
            .and_then(|json| std::fs::write(&temporary, json))
            .and_then(|()| std::fs::rename(&temporary, &self.storage_path));
        if let Err(error) = written {
            log::warn!("couldn't save {}'s storage: {error}", self.extension.name);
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
        let (poll, queue) = match self.contexts.remove(id) {
            Some(old) => (old.poll, old.queue),
            None => (None, Vec::new()),
        };
        self.contexts.insert(id.to_string(), Context { host: host.to_string(), page, frame, url, content, top, poll, queue });
        frame
    }

    pub fn poll(&mut self, id: &str, reply: Reply) {
        let Some(context) = self.contexts.get_mut(id) else {
            err(reply, "gone");
            return;
        };
        if context.queue.is_empty() {
            context.poll = Some(reply);
        } else {
            ok(reply, Value::Array(std::mem::take(&mut context.queue)));
        }
    }

    pub fn deliver(&mut self, id: &str, event: Value) {
        let Some(context) = self.contexts.get_mut(id) else { return };
        context.queue.push(event);
        if let Some(reply) = context.poll.take() {
            ok(reply, Value::Array(std::mem::take(&mut context.queue)));
        }
    }

    /// The contexts of `host` that `filter` picks.
    pub fn contexts_where(&self, host: &str, filter: impl Fn(&Context) -> bool) -> Vec<String> {
        self.contexts.iter().filter(|(_, c)| c.host == host && filter(c)).map(|(id, _)| id.clone()).collect()
    }

    /// Fires an API event, such as `tabs.onUpdated`, in the extension's own pages.
    pub fn fire(&mut self, host: &str, name: &str, args: Value) {
        let event = json!({ "e": "event", "name": name, "args": args });
        for id in self.contexts_where(host, |c| !c.content) {
            self.deliver(&id, event.clone());
        }
    }

    /// Fires an event in every running extension's own pages.
    pub fn fire_all(&mut self, name: &str, args: Value) {
        let hosts: Vec<String> = self.running.keys().cloned().collect();
        for host in hosts {
            self.fire(&host, name, args.clone());
        }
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
        for id in self.contexts_where(host, |_| true) {
            self.drop_context(&id);
        }
        self.running.remove(host);
    }

    /// Sends a message to `targets`; the first to answer it answers `reply`.
    pub fn send_message(&mut self, targets: Vec<String>, message: Value, sender: Value, reply: Reply) {
        if targets.is_empty() {
            err(reply, NO_RECEIVER);
            return;
        }
        self.next_message += 1;
        let id = self.next_message;
        self.pending.insert(id, Pending { reply: Some(reply), waiting: targets.iter().cloned().collect(), listeners: 0 });
        let event = json!({ "e": "message", "id": id, "msg": message, "sender": sender });
        for target in targets {
            self.deliver(&target, event.clone());
        }
    }

    /// A context answers a message: `answer` is `{handled, value, error, listeners}`.
    pub fn respond(&mut self, from: &str, answer: &Value) {
        let Some(id) = answer["id"].as_u64() else { return };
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
        let targets: Vec<String> =
            if open.opener == from { open.peers.clone() } else { vec![open.opener.clone()] };
        let event = json!({ "e": "port", "port": port, "msg": message });
        for target in targets {
            self.deliver(&target, event.clone());
        }
    }

    /// Closes a port. `from` closed it, or is gone; the other end hears of it.
    pub fn close_port(&mut self, port: &str, from: Option<&str>) {
        let Some(open) = self.ports.get_mut(port) else { return };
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
                running.save_storage();
            }
            let event = json!({ "e": "event", "name": "storage.onChanged", "args": [changes, area] });
            for id in self.contexts_where(host, |_| true) {
                self.deliver(&id, event.clone());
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
                let period = info["periodInMinutes"].as_f64();
                let when = info["when"]
                    .as_f64()
                    .or_else(|| info["delayInMinutes"].as_f64().map(|m| now + m * 60_000.))
                    .or_else(|| period.map(|m| now + m * 60_000.))
                    .unwrap_or(now);
                running.alarms.insert(name, Alarm { when, period });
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
                        alarm.when = now + period.max(0.5) * 60_000.;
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
