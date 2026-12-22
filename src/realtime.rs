//! Supabase Realtime: Broadcast, Presence and Postgres Changes over one
//! WebSocket, speaking the Phoenix channel protocol (`vsn=1.0.0`).
//!
//! It's synchronous: you call [`RealtimeConnection::next_event`] in a loop,
//! and it also sends heartbeats and reconnects (then rejoins every channel)
//! when the link drops.
//!
//! ```ignore
//! let mut realtime = client.realtime().connect()?;
//! realtime.join(
//!     "room-1",
//!     ChannelConfig::default()
//!         .broadcast_self(true)
//!         .presence_key("ana")
//!         .postgres_changes(PostgresChanges::all("public", Some("todos"))),
//! )?;
//! realtime.track("room-1", Json::object().set("status", "online"))?;
//! realtime.broadcast("room-1", "cursor", Json::object().set("x", 10))?;
//! loop {
//!     match realtime.next_event(Some(Duration::from_secs(1)))? {
//!         Some(RealtimeEvent::Broadcast { event, payload, .. }) => println!("{} {}", event, payload),
//!         Some(RealtimeEvent::PostgresChange { change, .. }) => println!("{:?}", change),
//!         Some(other) => println!("{:?}", other),
//!         None => {}
//!     }
//! }
//! ```

use crate::client::Client;
use crate::error::{Error, Result};
use crate::http::Method;
use crate::json::Json;
use crate::websocket::{Message, WebSocket};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Which row changes a channel wants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChangeEvent {
    All,
    Insert,
    Update,
    Delete,
}

impl ChangeEvent {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeEvent::All => "*",
            ChangeEvent::Insert => "INSERT",
            ChangeEvent::Update => "UPDATE",
            ChangeEvent::Delete => "DELETE",
        }
    }
}

/// A subscription to row changes, as `{event, schema, table, filter}`.
#[derive(Debug, Clone, PartialEq)]
pub struct PostgresChanges {
    pub event: ChangeEvent,
    pub schema: String,
    pub table: Option<String>,
    /// A PostgREST-style filter, as `"id=eq.1"`.
    pub filter: Option<String>,
}

impl PostgresChanges {
    pub fn all(schema: &str, table: Option<&str>) -> PostgresChanges {
        PostgresChanges::on(ChangeEvent::All, schema, table)
    }

    pub fn on(event: ChangeEvent, schema: &str, table: Option<&str>) -> PostgresChanges {
        PostgresChanges {
            event,
            schema: schema.to_string(),
            table: table.map(|table| table.to_string()),
            filter: None,
        }
    }

    pub fn filter(mut self, filter: &str) -> PostgresChanges {
        self.filter = Some(filter.to_string());
        self
    }

    fn to_json(&self) -> Json {
        let mut json = Json::object()
            .set("event", self.event.as_str())
            .set("schema", self.schema.as_str());
        if let Some(table) = &self.table {
            json = json.set("table", table.as_str());
        }
        if let Some(filter) = &self.filter {
            json = json.set("filter", filter.as_str());
        }
        json
    }
}

/// How to join a channel.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChannelConfig {
    /// Receive your own broadcasts.
    pub broadcast_self: bool,
    /// Ask the server to acknowledge each broadcast.
    pub broadcast_ack: bool,
    /// This client's key in the presence state.
    pub presence_key: String,
    pub presence_enabled: bool,
    pub postgres_changes: Vec<PostgresChanges>,
    /// A private channel, which Realtime authorizes with RLS policies on
    /// `realtime.messages`.
    pub private: bool,
}

impl ChannelConfig {
    pub fn broadcast_self(mut self, on: bool) -> ChannelConfig {
        self.broadcast_self = on;
        self
    }

    pub fn broadcast_ack(mut self, on: bool) -> ChannelConfig {
        self.broadcast_ack = on;
        self
    }

    pub fn presence_key(mut self, key: &str) -> ChannelConfig {
        self.presence_key = key.to_string();
        self.presence_enabled = true;
        self
    }

    pub fn postgres_changes(mut self, changes: PostgresChanges) -> ChannelConfig {
        self.postgres_changes.push(changes);
        self
    }

    pub fn private(mut self, on: bool) -> ChannelConfig {
        self.private = on;
        self
    }

    fn to_json(&self) -> Json {
        let mut changes = Json::array();
        for each in self.postgres_changes.iter() {
            changes = changes.push(each.to_json());
        }
        Json::object()
            .set(
                "broadcast",
                Json::object()
                    .set("ack", self.broadcast_ack)
                    .set("self", self.broadcast_self),
            )
            .set(
                "presence",
                Json::object()
                    .set("key", self.presence_key.as_str())
                    .set("enabled", self.presence_enabled),
            )
            .set("postgres_changes", changes)
            .set("private", self.private)
    }
}

/// A row change.
#[derive(Debug, Clone, PartialEq)]
pub struct PostgresChange {
    /// `INSERT`, `UPDATE` or `DELETE`.
    pub event_type: String,
    pub schema: String,
    pub table: String,
    pub commit_timestamp: Option<String>,
    /// The new row (empty for a delete).
    pub record: Json,
    /// The old row: needs `replica identity full` for more than the key.
    pub old_record: Json,
    pub errors: Json,
}

impl PostgresChange {
    fn from_payload(payload: &Json) -> Result<PostgresChange> {
        let data = match payload.get("data") {
            Some(data) => data,
            None => payload,
        };
        Ok(PostgresChange {
            event_type: data.field("type")?,
            schema: data.field("schema")?,
            table: data.field("table")?,
            commit_timestamp: data.field("commit_timestamp")?,
            record: data.get("record").cloned().unwrap_or(Json::Null),
            old_record: data.get("old_record").cloned().unwrap_or(Json::Null),
            errors: data.get("errors").cloned().unwrap_or(Json::Null),
        })
    }
}

/// Who is present on a channel: each key's metas (one per connection).
pub type PresenceState = BTreeMap<String, Vec<Json>>;

/// Something that happened on the connection.
#[derive(Debug, Clone, PartialEq)]
pub enum RealtimeEvent {
    /// The join was accepted (again, after a reconnect).
    Subscribed {
        topic: String,
    },
    Broadcast {
        topic: String,
        event: String,
        payload: Json,
    },
    /// The presence state changed; read it with [`RealtimeConnection::presence`].
    PresenceSync {
        topic: String,
        joins: PresenceState,
        leaves: PresenceState,
    },
    PostgresChange {
        topic: String,
        change: PostgresChange,
    },
    /// A message from Realtime itself, such as a postgres_changes setup error.
    System {
        topic: String,
        payload: Json,
    },
    /// The server refused or dropped a channel. The connection joins it again
    /// after a delay, until [`RealtimeConnection::leave`].
    ChannelError {
        topic: String,
        message: String,
    },
    ChannelClosed {
        topic: String,
    },
    /// The link dropped; it will be retried after `retry_in`.
    Disconnected {
        reason: String,
        retry_in: Duration,
    },
    Reconnected,
    /// Any other event on a channel.
    Other {
        topic: String,
        event: String,
        payload: Json,
    },
}

/// Realtime for a client. [`Realtime::connect`] opens the WebSocket.
#[derive(Debug, Clone)]
pub struct Realtime {
    client: Client,
}

#[derive(Debug)]
struct Channel {
    topic: String,
    config: ChannelConfig,
    join_ref: String,
    joined: bool,
    /// When to send the join again: after its reply is overdue, or after the
    /// server refused or dropped the channel. `None` once joined.
    rejoin_at: Option<Instant>,
    /// Joins that failed in a row, which picks the next delay.
    failures: usize,
    presence: PresenceState,
}

/// Settings for the connection's upkeep.
#[derive(Debug, Clone, PartialEq)]
pub struct RealtimeOptions {
    pub heartbeat_interval: Duration,
    /// How long a join or a heartbeat may wait for its reply.
    pub reply_timeout: Duration,
    /// Waits between tries to reconnect, and to rejoin a channel that the
    /// server dropped; the last one repeats.
    pub reconnect_delays: Vec<Duration>,
}

impl RealtimeOptions {
    /// The wait after `failures` tries that failed.
    fn delay(&self, failures: usize) -> Duration {
        match self.reconnect_delays.get(failures) {
            Some(delay) => *delay,
            None => match self.reconnect_delays.last() {
                Some(delay) => *delay,
                None => Duration::from_secs(1),
            },
        }
    }
}

impl Default for RealtimeOptions {
    fn default() -> RealtimeOptions {
        RealtimeOptions {
            heartbeat_interval: Duration::from_secs(25),
            reply_timeout: Duration::from_secs(10),
            reconnect_delays: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(5),
                Duration::from_secs(10),
            ],
        }
    }
}

impl Realtime {
    pub(crate) fn new(client: Client) -> Realtime {
        Realtime { client }
    }

    /// The WebSocket URL: the project URL with `ws(s)://`, the key and the
    /// protocol version.
    pub fn socket_url(&self) -> String {
        let base = self.client.url();
        let base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{}", rest)
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{}", rest)
        } else {
            base.to_string()
        };
        format!(
            "{}/realtime/v1/websocket?apikey={}&vsn=1.0.0",
            base,
            crate::url::encode_component(self.client.key())
        )
    }

    pub fn connect(&self) -> Result<RealtimeConnection> {
        self.connect_with(RealtimeOptions::default())
    }

    pub fn connect_with(&self, options: RealtimeOptions) -> Result<RealtimeConnection> {
        let mut connection = RealtimeConnection {
            client: self.client.clone(),
            url: self.socket_url(),
            options,
            socket: None,
            next_ref: 1,
            channels: Vec::new(),
            events: VecDeque::new(),
            last_heartbeat: Instant::now(),
            pending_heartbeat: None,
            failures: 0,
            reconnect_at: None,
            access_token: self.client.access_token().map(|token| token.to_string()),
        };
        connection.open()?;
        Ok(connection)
    }

    /// Sends broadcasts over HTTP, without a WebSocket: each message is
    /// `(topic, event, payload)`.
    pub fn broadcast_http(&self, messages: &[(&str, &str, Json)], private: bool) -> Result<()> {
        let mut list = Json::array();
        for message in messages.iter() {
            list = list.push(
                Json::object()
                    .set("topic", message.0)
                    .set("event", message.1)
                    .set("payload", message.2.clone())
                    .set("private", private),
            );
        }
        let request = self
            .client
            .request(Method::Post, "/realtime/v1/api/broadcast")
            .json(&Json::object().set("messages", list));
        self.client.execute(request)?.error_for_status()?;
        Ok(())
    }
}

/// An open Realtime connection. See the module docs.
#[derive(Debug)]
pub struct RealtimeConnection {
    client: Client,
    url: String,
    options: RealtimeOptions,
    socket: Option<WebSocket>,
    next_ref: u64,
    channels: Vec<Channel>,
    events: VecDeque<RealtimeEvent>,
    last_heartbeat: Instant,
    pending_heartbeat: Option<String>,
    failures: usize,
    reconnect_at: Option<Instant>,
    access_token: Option<String>,
}

fn full_topic(topic: &str) -> String {
    if topic.starts_with("realtime:") {
        topic.to_string()
    } else {
        format!("realtime:{}", topic)
    }
}

fn short_topic(topic: &str) -> String {
    match topic.strip_prefix("realtime:") {
        Some(rest) => rest.to_string(),
        None => topic.to_string(),
    }
}

/// Applies a presence diff: joins add metas, leaves remove them by
/// `phx_ref`, and a key with no metas left is gone.
pub fn apply_presence_diff(
    state: &mut PresenceState,
    joins: &PresenceState,
    leaves: &PresenceState,
) {
    for (key, metas) in joins.iter() {
        let entry = state.entry(key.clone()).or_default();
        for meta in metas.iter() {
            let reference = meta.str_field("phx_ref");
            let known = reference.is_some()
                && entry
                    .iter()
                    .any(|existing| existing.str_field("phx_ref") == reference);
            if !known {
                entry.push(meta.clone());
            }
        }
    }
    for (key, metas) in leaves.iter() {
        let mut empty = false;
        if let Some(entry) = state.get_mut(key) {
            let gone: Vec<Option<String>> =
                metas.iter().map(|meta| meta.str_field("phx_ref")).collect();
            entry.retain(|existing| !gone.contains(&existing.str_field("phx_ref")));
            empty = entry.is_empty();
        }
        if empty {
            state.remove(key);
        }
    }
}

/// Reads `{key: {metas: [...]}}`.
pub fn parse_presence(json: &Json) -> PresenceState {
    let mut state = PresenceState::new();
    if let Some(pairs) = json.as_object() {
        for pair in pairs.iter() {
            let metas = match pair.1.get("metas").and_then(|metas| metas.as_array()) {
                Some(metas) => metas.clone(),
                None => Vec::new(),
            };
            state.insert(pair.0.clone(), metas);
        }
    }
    state
}

impl RealtimeConnection {
    fn make_ref(&mut self) -> String {
        let reference = self.next_ref.to_string();
        self.next_ref = self.next_ref.wrapping_add(1);
        reference
    }

    fn open(&mut self) -> Result<()> {
        let timeout = Some(self.options.reply_timeout);
        let socket = WebSocket::connect(
            self.url.as_str(),
            &[],
            self.client.options().tls_bridge.as_deref(),
            timeout,
        )?;
        self.socket = Some(socket);
        self.last_heartbeat = Instant::now();
        self.pending_heartbeat = None;
        Ok(())
    }

    fn push(
        &mut self,
        topic: &str,
        event: &str,
        payload: Json,
        join_ref: Option<String>,
    ) -> Result<String> {
        let reference = self.make_ref();
        let mut message = Json::object()
            .set("topic", topic)
            .set("event", event)
            .set("payload", payload)
            .set("ref", reference.as_str());
        if let Some(join_ref) = join_ref {
            message = message.set("join_ref", join_ref.as_str());
        }
        self.send(&message)?;
        Ok(reference)
    }

    /// Sends a message, and drops the link if that fails. With no link there
    /// is none to drop: counting that as a failure would put off the
    /// reconnect each time.
    fn send(&mut self, message: &Json) -> Result<()> {
        let text = message.to_json_string();
        let result = match self.socket.as_mut() {
            Some(socket) => socket.send_text(text.as_str()),
            None => {
                return Err(Error::Realtime(
                    "not connected; next_event reconnects".to_string(),
                ));
            }
        };
        if let Err(error) = &result {
            self.drop_link(error.to_string());
        }
        result
    }

    fn join_payload(&self, config: &ChannelConfig) -> Json {
        let mut payload = Json::object().set("config", config.to_json());
        if let Some(token) = &self.access_token {
            payload = payload.set("access_token", token.as_str());
        } else if self.client.key_kind().may_be_bearer() {
            payload = payload.set("access_token", self.client.key());
        }
        payload
    }

    fn send_join(&mut self, index: usize) -> Result<()> {
        let topic = self.channels[index].topic.clone();
        let payload = self.join_payload(&self.channels[index].config);
        let reference = self.make_ref();
        self.channels[index].join_ref = reference.clone();
        self.channels[index].joined = false;
        let message = Json::object()
            .set("topic", topic.as_str())
            .set("event", "phx_join")
            .set("payload", payload)
            .set("ref", reference.as_str())
            .set("join_ref", reference.as_str());
        // Try again if no reply comes.
        self.channels[index].rejoin_at = Some(Instant::now() + self.options.reply_timeout);
        self.send(&message)
    }

    /// Plans the next join of a channel that the server refused or dropped.
    fn rejoin_later(&mut self, index: usize) {
        let delay = self.options.delay(self.channels[index].failures);
        let channel = &mut self.channels[index];
        channel.joined = false;
        channel.failures = channel.failures.saturating_add(1);
        channel.rejoin_at = Some(Instant::now() + delay);
    }

    /// Joins the channels whose time has come.
    fn rejoin_due(&mut self) {
        let now = Instant::now();
        for index in 0..self.channels.len() {
            let due = match self.channels[index].rejoin_at {
                Some(at) => at <= now,
                None => false,
            };
            // A failure to send drops the link, which plans every rejoin.
            if due && self.send_join(index).is_err() {
                return;
            }
        }
    }

    fn find(&self, topic: &str) -> Option<usize> {
        let full = full_topic(topic);
        self.channels
            .iter()
            .position(|channel| channel.topic == full)
    }

    /// Joins a channel and waits for Realtime to accept it. Events that
    /// arrive meanwhile are kept for `next_event`. If it fails, the channel
    /// isn't joined, and isn't tried again. Joining a channel again changes
    /// its configuration.
    pub fn join(&mut self, topic: &str, config: ChannelConfig) -> Result<()> {
        let index = match self.find(topic) {
            Some(index) => {
                self.channels[index].config = config;
                index
            }
            None => {
                self.channels.push(Channel {
                    topic: full_topic(topic),
                    config,
                    join_ref: String::new(),
                    joined: false,
                    rejoin_at: None,
                    failures: 0,
                    presence: PresenceState::new(),
                });
                self.channels.len() - 1
            }
        };
        // Any error before this point is about an earlier join.
        let earlier = self.events.len();
        let result = match self.send_join(index) {
            Ok(()) => self.await_join(topic, earlier),
            Err(error) => Err(error),
        };
        match &result {
            Ok(()) => {}
            // The server may still accept it, so say that it's off.
            Err(Error::Timeout) => {
                let _ = self.leave(topic);
            }
            Err(_) => {
                if let Some(index) = self.find(topic) {
                    self.channels.remove(index);
                }
            }
        }
        result
    }

    fn await_join(&mut self, topic: &str, earlier: usize) -> Result<()> {
        let short = short_topic(full_topic(topic).as_str());
        let deadline = Instant::now() + self.options.reply_timeout;
        loop {
            if let Some(index) = self.find(topic) {
                if self.channels[index].joined {
                    return Ok(());
                }
            }
            // A refusal was queued as a ChannelError for this topic.
            for position in earlier..self.events.len() {
                let refusal = match &self.events[position] {
                    RealtimeEvent::ChannelError { topic, message } if *topic == short => {
                        Some(message.clone())
                    }
                    _ => None,
                };
                if let Some(message) = refusal {
                    self.events.remove(position);
                    return Err(Error::Realtime(format!(
                        "can't join {}: {}",
                        short, message
                    )));
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Timeout);
            }
            self.pump(Some(deadline - now))?;
        }
    }

    /// Leaves a channel.
    pub fn leave(&mut self, topic: &str) -> Result<()> {
        if let Some(index) = self.find(topic) {
            let channel = self.channels.remove(index);
            if self.socket.is_some() {
                self.push(
                    channel.topic.as_str(),
                    "phx_leave",
                    Json::object(),
                    Some(channel.join_ref),
                )?;
            }
        }
        Ok(())
    }

    fn channel_push(&mut self, topic: &str, event: &str, payload: Json) -> Result<()> {
        let index = match self.find(topic) {
            Some(index) => index,
            None => return Err(Error::InvalidInput(format!("{} isn't joined", topic))),
        };
        let full = self.channels[index].topic.clone();
        let join_ref = self.channels[index].join_ref.clone();
        self.push(full.as_str(), event, payload, Some(join_ref))?;
        Ok(())
    }

    /// Sends a broadcast to everyone on the channel.
    pub fn broadcast(&mut self, topic: &str, event: &str, payload: Json) -> Result<()> {
        let message = Json::object()
            .set("type", "broadcast")
            .set("event", event)
            .set("payload", payload);
        self.channel_push(topic, "broadcast", message)
    }

    /// Announces this client on the channel, with `state` as its meta.
    pub fn track(&mut self, topic: &str, state: Json) -> Result<()> {
        let message = Json::object()
            .set("type", "presence")
            .set("event", "track")
            .set("payload", state);
        self.channel_push(topic, "presence", message)
    }

    pub fn untrack(&mut self, topic: &str) -> Result<()> {
        let message = Json::object()
            .set("type", "presence")
            .set("event", "untrack");
        self.channel_push(topic, "presence", message)
    }

    /// Who is on a channel now.
    pub fn presence(&self, topic: &str) -> Option<&PresenceState> {
        self.find(topic).map(|index| &self.channels[index].presence)
    }

    /// Switches every channel to a new user token, as after a refresh.
    pub fn set_auth(&mut self, access_token: &str) -> Result<()> {
        self.access_token = Some(access_token.to_string());
        let targets: Vec<(String, String)> = self
            .channels
            .iter()
            .filter(|channel| channel.joined)
            .map(|channel| (channel.topic.clone(), channel.join_ref.clone()))
            .collect();
        for target in targets.into_iter() {
            self.push(
                target.0.as_str(),
                "access_token",
                Json::object().set("access_token", access_token),
                Some(target.1),
            )?;
        }
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        self.socket.is_some()
    }

    /// Closes the connection.
    pub fn close(mut self) -> Result<()> {
        match self.socket.take() {
            Some(mut socket) => socket.close(1000, "bye"),
            None => Ok(()),
        }
    }

    fn drop_link(&mut self, reason: String) {
        if let Some(mut socket) = self.socket.take() {
            let _ = socket.close(1001, "");
        }
        for channel in self.channels.iter_mut() {
            channel.joined = false;
            // Reconnecting joins them all.
            channel.rejoin_at = None;
        }
        let retry_in = self.options.delay(self.failures);
        self.failures = self.failures.saturating_add(1);
        self.reconnect_at = Some(Instant::now() + retry_in);
        self.events
            .push_back(RealtimeEvent::Disconnected { reason, retry_in });
    }

    fn try_reconnect(&mut self) {
        match self.open() {
            Ok(()) => {
                self.reconnect_at = None;
                self.events.push_back(RealtimeEvent::Reconnected);
                for index in 0..self.channels.len() {
                    if self.send_join(index).is_err() {
                        return;
                    }
                }
            }
            Err(error) => self.drop_link(error.to_string()),
        }
    }

    /// Sends a heartbeat when due, and drops the link if the last one went
    /// unanswered.
    fn keep_alive(&mut self) {
        if self.socket.is_none() {
            return;
        }
        if self.last_heartbeat.elapsed() < self.options.heartbeat_interval {
            return;
        }
        if self.pending_heartbeat.is_some() {
            self.drop_link("the server missed a heartbeat".to_string());
            return;
        }
        self.last_heartbeat = Instant::now();
        if let Ok(reference) = self.push("phoenix", "heartbeat", Json::object(), None) {
            self.pending_heartbeat = Some(reference);
        }
    }

    /// Reads from the socket for at most `wait`, turning messages into
    /// queued events.
    fn pump(&mut self, wait: Option<Duration>) -> Result<()> {
        if self.socket.is_none() {
            let now = Instant::now();
            match self.reconnect_at {
                Some(at) if at > now => {
                    let pause = match wait {
                        Some(limit) if limit < at - now => limit,
                        _ => at - now,
                    };
                    std::thread::sleep(pause);
                    return Ok(());
                }
                _ => {
                    self.try_reconnect();
                    return Ok(());
                }
            }
        }
        self.rejoin_due();
        // Wake in time for the next heartbeat or rejoin.
        let until_heartbeat = self
            .options
            .heartbeat_interval
            .checked_sub(self.last_heartbeat.elapsed())
            .unwrap_or(Duration::from_millis(1));
        let wait = match wait {
            Some(limit) if limit < until_heartbeat => limit,
            _ => until_heartbeat,
        };
        let now = Instant::now();
        let mut wait = wait;
        for channel in self.channels.iter() {
            if let Some(at) = channel.rejoin_at {
                let left = at.saturating_duration_since(now);
                if left < wait {
                    wait = left;
                }
            }
        }
        let read = match self.socket.as_mut() {
            Some(socket) => socket.read(Some(wait)),
            None => return Ok(()),
        };
        match read {
            Ok(Some(Message::Text(text))) => {
                self.failures = 0;
                self.handle(text.as_str());
            }
            Ok(Some(Message::Close(code, reason))) => {
                self.drop_link(format!("closed by the server ({:?}) {}", code, reason));
            }
            Ok(Some(_)) => {}
            Ok(None) => {}
            Err(error) => self.drop_link(error.to_string()),
        }
        self.keep_alive();
        Ok(())
    }

    fn handle(&mut self, text: &str) {
        let message = match Json::parse(text) {
            Ok(message) => message,
            Err(_) => return,
        };
        let topic = message.str_field("topic").unwrap_or_default();
        let event = message.str_field("event").unwrap_or_default();
        let payload = message.get("payload").cloned().unwrap_or(Json::Null);
        let reference = message.str_field("ref");
        let short = short_topic(topic.as_str());

        if event == "phx_reply" {
            if topic == "phoenix" {
                if reference.is_some() && reference == self.pending_heartbeat {
                    self.pending_heartbeat = None;
                }
                return;
            }
            let ok = payload.str_field("status").as_deref() == Some("ok");
            if let Some(index) = self
                .channels
                .iter()
                .position(|channel| channel.topic == topic)
            {
                let is_join = reference.as_deref() == Some(self.channels[index].join_ref.as_str());
                if is_join {
                    if ok {
                        self.channels[index].joined = true;
                        self.channels[index].rejoin_at = None;
                        self.channels[index].failures = 0;
                        self.events
                            .push_back(RealtimeEvent::Subscribed { topic: short });
                    } else {
                        let reason = payload
                            .get("response")
                            .map(|response| {
                                response
                                    .str_field("reason")
                                    .unwrap_or_else(|| response.to_json_string())
                            })
                            .unwrap_or_default();
                        self.rejoin_later(index);
                        self.events.push_back(RealtimeEvent::ChannelError {
                            topic: short,
                            message: reason,
                        });
                    }
                }
            }
            return;
        }

        let index = self
            .channels
            .iter()
            .position(|channel| channel.topic == topic);
        // Phoenix ends a join by its ref. When a topic is joined again, the
        // end of the earlier join must not take the new one with it.
        if event == "phx_close" || event == "phx_error" {
            if let (Some(index), Some(ended)) = (index, &reference) {
                if self.channels[index].join_ref != *ended {
                    return;
                }
            }
        }
        match event.as_str() {
            "broadcast" => {
                let inner = payload.get("payload").cloned().unwrap_or(Json::Null);
                let name = payload.str_field("event").unwrap_or_default();
                self.events.push_back(RealtimeEvent::Broadcast {
                    topic: short,
                    event: name,
                    payload: inner,
                });
            }
            "presence_state" => {
                let state = parse_presence(&payload);
                if let Some(index) = index {
                    let leaves = self.channels[index].presence.clone();
                    self.channels[index].presence = state.clone();
                    self.events.push_back(RealtimeEvent::PresenceSync {
                        topic: short,
                        joins: state,
                        leaves,
                    });
                }
            }
            "presence_diff" => {
                let joins = parse_presence(payload.get("joins").unwrap_or(&Json::Null));
                let leaves = parse_presence(payload.get("leaves").unwrap_or(&Json::Null));
                if let Some(index) = index {
                    apply_presence_diff(&mut self.channels[index].presence, &joins, &leaves);
                    self.events.push_back(RealtimeEvent::PresenceSync {
                        topic: short,
                        joins,
                        leaves,
                    });
                }
            }
            "postgres_changes" => match PostgresChange::from_payload(&payload) {
                Ok(change) => self.events.push_back(RealtimeEvent::PostgresChange {
                    topic: short,
                    change,
                }),
                Err(error) => self.events.push_back(RealtimeEvent::ChannelError {
                    topic: short,
                    message: error.to_string(),
                }),
            },
            "system" => self.events.push_back(RealtimeEvent::System {
                topic: short,
                payload,
            }),
            "phx_error" => {
                if let Some(index) = index {
                    self.rejoin_later(index);
                }
                self.events.push_back(RealtimeEvent::ChannelError {
                    topic: short,
                    message: payload.to_json_string(),
                });
            }
            "phx_close" => {
                if let Some(index) = index {
                    self.channels.remove(index);
                }
                self.events
                    .push_back(RealtimeEvent::ChannelClosed { topic: short });
            }
            _ => self.events.push_back(RealtimeEvent::Other {
                topic: short,
                event,
                payload,
            }),
        }
    }

    /// The next event, waiting at most `wait` (`None` waits forever).
    /// `Ok(None)` means nothing happened in time. A `wait` of zero polls for
    /// what has already arrived. Heartbeats, reconnects and rejoins happen in
    /// here, so call it often.
    pub fn next_event(&mut self, wait: Option<Duration>) -> Result<Option<RealtimeEvent>> {
        let started = Instant::now();
        let mut has_pumped = false;
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            let remaining = match wait {
                Some(limit) => {
                    let spent = started.elapsed();
                    if spent >= limit && has_pumped {
                        return Ok(None);
                    }
                    Some(limit.saturating_sub(spent))
                }
                None => None,
            };
            has_pumped = true;
            self.pump(remaining)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_socket_url() {
        let client = Client::new("https://abc.supabase.co", "sb_publishable_x").unwrap();
        assert_eq!(
            client.realtime().socket_url(),
            "wss://abc.supabase.co/realtime/v1/websocket?apikey=sb_publishable_x&vsn=1.0.0"
        );
        let client = Client::new("http://127.0.0.1:54321", "a.b.c").unwrap();
        assert!(
            client
                .realtime()
                .socket_url()
                .starts_with("ws://127.0.0.1:54321/")
        );
    }

    #[test]
    fn writes_the_join_config() {
        let config = ChannelConfig::default()
            .broadcast_self(true)
            .presence_key("ana")
            .postgres_changes(
                PostgresChanges::on(ChangeEvent::Insert, "public", Some("todos")).filter("id=eq.1"),
            );
        assert_eq!(
            config.to_json().to_json_string(),
            "{\"broadcast\":{\"ack\":false,\"self\":true},\"presence\":{\"key\":\"ana\",\"enabled\":true},\
             \"postgres_changes\":[{\"event\":\"INSERT\",\"schema\":\"public\",\"table\":\"todos\",\"filter\":\"id=eq.1\"}],\
             \"private\":false}"
        );
    }

    #[test]
    fn tracks_presence() {
        let mut state = parse_presence(
            &Json::parse("{\"ana\":{\"metas\":[{\"phx_ref\":\"1\",\"s\":\"on\"}]}}").unwrap(),
        );
        let joins = parse_presence(
            &Json::parse("{\"ben\":{\"metas\":[{\"phx_ref\":\"2\"}]},\"ana\":{\"metas\":[{\"phx_ref\":\"3\"}]}}")
                .unwrap(),
        );
        apply_presence_diff(&mut state, &joins, &PresenceState::new());
        assert_eq!(state.get("ana").unwrap().len(), 2);
        assert_eq!(state.get("ben").unwrap().len(), 1);
        // Joining the same ref twice changes nothing.
        apply_presence_diff(&mut state, &joins, &PresenceState::new());
        assert_eq!(state.get("ana").unwrap().len(), 2);

        let leaves = parse_presence(
            &Json::parse("{\"ben\":{\"metas\":[{\"phx_ref\":\"2\"}]},\"ana\":{\"metas\":[{\"phx_ref\":\"1\"}]}}")
                .unwrap(),
        );
        apply_presence_diff(&mut state, &PresenceState::new(), &leaves);
        assert!(!state.contains_key("ben"));
        assert_eq!(
            state.get("ana").unwrap()[0].str_field("phx_ref").as_deref(),
            Some("3")
        );
    }

    #[test]
    fn reads_postgres_changes() {
        let payload = Json::parse(
            "{\"ids\":[1],\"data\":{\"type\":\"UPDATE\",\"schema\":\"public\",\"table\":\"todos\",\
             \"commit_timestamp\":\"2026-12-21T00:00:00Z\",\"record\":{\"id\":1,\"done\":true},\
             \"old_record\":{\"id\":1,\"done\":false},\"columns\":[],\"errors\":null}}",
        )
        .unwrap();
        let change = PostgresChange::from_payload(&payload).unwrap();
        assert_eq!(change.event_type, "UPDATE");
        assert_eq!(change.record.get("done"), Some(&Json::Bool(true)));
        assert_eq!(change.old_record.get("done"), Some(&Json::Bool(false)));
    }
}
