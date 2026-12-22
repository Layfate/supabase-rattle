//! Keeping a user signed in: sessions that refresh themselves and survive
//! restarts.
//!
//! ```ignore
//! let store = Arc::new(FileStore::new("/var/lib/app/session.json"));
//! let manager = SessionManager::new(client.clone(), store)?;
//! if manager.session().is_none() {
//!     manager.sign_in("ana@example.com", "password")?;
//! }
//! // Refreshes the access token first if it is about to expire.
//! let rows = manager.client()?.from("todos").select("*").execute()?;
//! ```
//!
//! The session moves through the states of [`Phase`] only along the edges
//! that [`transition`] allows; it is a pure function so that it can be
//! checked on its own (and, once Rattle builds the crate, proved).

use crate::auth::{Auth, Session, SignOutScope};
use crate::client::Client;
use crate::error::{Error, Result};
use crate::json::{FromJson, Json, ToJson};
use crate::sync::lock;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Where a session is kept between runs.
pub trait SessionStore: Send + Sync {
    fn load(&self) -> Result<Option<Session>>;
    fn save(&self, session: &Session) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

/// Keeps the session in memory only.
#[derive(Default)]
pub struct MemoryStore {
    session: Mutex<Option<Session>>,
}

impl MemoryStore {
    pub fn new() -> MemoryStore {
        MemoryStore::default()
    }
}

impl SessionStore for MemoryStore {
    fn load(&self) -> Result<Option<Session>> {
        Ok(lock(&self.session).clone())
    }

    fn save(&self, session: &Session) -> Result<()> {
        *lock(&self.session) = Some(session.clone());
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        *lock(&self.session) = None;
        Ok(())
    }
}

/// Keeps the session in a JSON file. The file holds a refresh token, which
/// is as good as a password: on Unix it is created readable by its owner
/// only, and it should live in a directory that only the app can read.
pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn new(path: &str) -> FileStore {
        FileStore {
            path: PathBuf::from(path),
        }
    }
}

#[cfg(unix)]
fn create_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create(path)
}

impl SessionStore for FileStore {
    fn load(&self) -> Result<Option<Session>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let json = Json::parse_bytes(bytes.as_slice())?;
                Ok(Some(Session::from_json(&json)?))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::from(error)),
        }
    }

    fn save(&self, session: &Session) -> Result<()> {
        use std::io::Write;
        // Write beside the file and rename, so a crash never leaves half a file.
        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        let temporary = PathBuf::from(temporary);
        // One left by a crash may have another mode, which opening it would keep.
        let _ = std::fs::remove_file(&temporary);
        {
            let mut file = create_private(&temporary)?;
            file.write_all(session.to_json().to_json_string().as_bytes())?;
            file.sync_all()?;
        }
        std::fs::rename(&temporary, &self.path)?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Error::from(error)),
        }
    }
}

/// Where a managed session stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    SignedOut,
    /// Holds a session whose access token is still good.
    Active,
    /// Holds a session whose access token has expired or soon will.
    Expiring,
}

/// What happened to a session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AuthEvent {
    SignedIn,
    /// The clock passed the refresh margin.
    TokenExpiring,
    TokenRefreshed,
    /// Auth refused the refresh token, so the session is gone.
    RefreshRejected,
    UserUpdated,
    SignedOut,
}

/// The session state machine. `None` means the event can't happen in that
/// phase, which the manager treats as a bug in itself, not in the caller.
///
/// - Signing in works from any phase and gives `Active`.
/// - Only a held session can expire, be refreshed or have its user updated.
/// - A rejected refresh or a sign-out always ends in `SignedOut`.
pub fn transition(phase: Phase, event: AuthEvent) -> Option<Phase> {
    match (phase, event) {
        (_, AuthEvent::SignedIn) => Some(Phase::Active),
        (_, AuthEvent::SignedOut) => Some(Phase::SignedOut),
        (Phase::SignedOut, _) => None,
        (_, AuthEvent::TokenExpiring) => Some(Phase::Expiring),
        (_, AuthEvent::TokenRefreshed) => Some(Phase::Active),
        (_, AuthEvent::RefreshRejected) => Some(Phase::SignedOut),
        (current, AuthEvent::UserUpdated) => Some(current),
    }
}

type Listener = Arc<dyn Fn(AuthEvent, Option<&Session>) + Send + Sync>;

struct State {
    phase: Phase,
    session: Option<Session>,
    /// Why the store doesn't hold `session` yet, if saving it failed.
    unsaved: Option<Error>,
}

/// Changes that the listeners haven't heard of yet.
struct Events {
    waiting: VecDeque<(AuthEvent, Option<Session>)>,
    /// Whether some thread is calling the listeners now.
    is_delivering: bool,
}

/// Holds one user's session: refreshes it before it expires, saves it in a
/// [`SessionStore`], and tells listeners what changed. Share it between
/// threads in an `Arc`; refreshes happen once, under a lock, because Auth
/// rotates refresh tokens and a second use of the old one would fail.
pub struct SessionManager {
    client: Client,
    store: Arc<dyn SessionStore>,
    state: Mutex<State>,
    listeners: Mutex<Vec<Listener>>,
    events: Mutex<Events>,
    margin_seconds: u64,
}

/// Lets others deliver events again, even if a listener panics.
struct Delivery<'a> {
    events: &'a Mutex<Events>,
    is_done: bool,
}

impl Drop for Delivery<'_> {
    fn drop(&mut self) {
        // Once done, another thread may be delivering already.
        if !self.is_done {
            lock(self.events).is_delivering = false;
        }
    }
}

/// The store's error, if it doesn't hold the state's session.
fn saved(state: &State) -> Result<()> {
    match &state.unsaved {
        Some(error) => Err(error.clone()),
        None => Ok(()),
    }
}

impl SessionManager {
    /// A manager that starts with whatever session `store` holds.
    pub fn new(client: Client, store: Arc<dyn SessionStore>) -> Result<SessionManager> {
        let session = store.load()?;
        let phase = if session.is_some() {
            Phase::Active
        } else {
            Phase::SignedOut
        };
        Ok(SessionManager {
            client,
            store,
            state: Mutex::new(State {
                phase,
                session,
                unsaved: None,
            }),
            listeners: Mutex::new(Vec::new()),
            events: Mutex::new(Events {
                waiting: VecDeque::new(),
                is_delivering: false,
            }),
            margin_seconds: 60,
        })
    }

    /// Refresh this many seconds before the access token expires (default 60).
    pub fn refresh_margin(mut self, seconds: u64) -> SessionManager {
        self.margin_seconds = seconds;
        self
    }

    /// Calls `listener` after every change, in order, with the new session.
    /// Nothing is locked meanwhile, so it may use the manager. If another
    /// thread is already calling the listeners, that thread tells them of
    /// this change too, perhaps after the call that made it has returned.
    pub fn on_change<F>(&self, listener: F)
    where
        F: Fn(AuthEvent, Option<&Session>) + Send + Sync + 'static,
    {
        lock(&self.listeners).push(Arc::new(listener));
    }

    pub fn phase(&self) -> Phase {
        lock(&self.state).phase
    }

    /// The current session, as it is: it may have expired.
    pub fn session(&self) -> Option<Session> {
        lock(&self.state).session.clone()
    }

    /// Moves to the next phase. The session in memory always changes, even if
    /// the store fails: Auth has already retired the old refresh token, so
    /// going back to it would sign the user out. The failure is kept in
    /// `state.unsaved`, and the next use tries again.
    fn apply(&self, state: &mut State, event: AuthEvent, session: Option<Session>) -> Result<()> {
        let next = match transition(state.phase, event) {
            Some(next) => next,
            None => {
                return Err(Error::InvalidInput(format!(
                    "{:?} can't happen while {:?}",
                    event, state.phase
                )));
            }
        };
        state.phase = next;
        if next == Phase::SignedOut {
            state.session = None;
            self.store_state(state);
        } else if session.is_some() {
            state.session = session;
            self.store_state(state);
        }
        lock(&self.events)
            .waiting
            .push_back((event, state.session.clone()));
        Ok(())
    }

    /// Makes the store hold what the state does.
    fn store_state(&self, state: &mut State) {
        let result = match &state.session {
            Some(session) => self.store.save(session),
            None => self.store.clear(),
        };
        state.unsaved = result.err();
    }

    /// Tells the listeners what changed. Call it with no lock held.
    fn deliver(&self) {
        {
            let mut events = lock(&self.events);
            if events.is_delivering {
                return;
            }
            events.is_delivering = true;
        }
        let mut delivery = Delivery {
            events: &self.events,
            is_done: false,
        };
        loop {
            let next = {
                let mut events = lock(delivery.events);
                let next = events.waiting.pop_front();
                if next.is_none() {
                    // Under the same lock, or a change that comes in now
                    // would wait for the one after it.
                    events.is_delivering = false;
                }
                next
            };
            let (event, session) = match next {
                Some(next) => next,
                None => {
                    delivery.is_done = true;
                    return;
                }
            };
            let listeners = lock(&self.listeners).clone();
            for listener in listeners.iter() {
                listener(event, session.as_ref());
            }
        }
    }

    /// Runs `change` on the state, then tells the listeners.
    fn change<T, F: FnOnce(&mut State) -> Result<T>>(&self, change: F) -> Result<T> {
        let result = {
            let mut state = lock(&self.state);
            change(&mut state)
        };
        self.deliver();
        result
    }

    /// Whether the store holds the current session. If not, every use of the
    /// manager tries to save it again.
    pub fn is_saved(&self) -> bool {
        lock(&self.state).unsaved.is_none()
    }

    /// Starts managing a session you got elsewhere, as from `verify_otp`. An
    /// error means that the store failed: the session is managed all the same,
    /// but wouldn't survive a restart yet.
    pub fn set_session(&self, session: Session) -> Result<()> {
        self.change(|state| {
            self.apply(state, AuthEvent::SignedIn, Some(session))?;
            saved(state)
        })
    }

    pub fn sign_in(&self, email: &str, password: &str) -> Result<Session> {
        let session = Auth::new(self.client.clone()).sign_in(email, password)?;
        self.set_session(session.clone())?;
        Ok(session)
    }

    pub fn sign_in_anonymously(&self) -> Result<Session> {
        let session = Auth::new(self.client.clone()).sign_in_anonymously(Json::object(), None)?;
        self.set_session(session.clone())?;
        Ok(session)
    }

    /// Refreshes the session now, whatever its expiry.
    pub fn refresh(&self) -> Result<Session> {
        self.change(|state| {
            let session = self.refresh_locked(state)?;
            saved(state)?;
            Ok(session)
        })
    }

    fn refresh_locked(&self, state: &mut State) -> Result<Session> {
        let refresh_token = match &state.session {
            Some(session) => session.refresh_token.clone(),
            None => return Err(Error::InvalidInput("no one is signed in".to_string())),
        };
        match Auth::new(self.client.clone()).refresh(refresh_token.as_str()) {
            Ok(session) => {
                self.apply(state, AuthEvent::TokenRefreshed, Some(session.clone()))?;
                Ok(session)
            }
            Err(error) => {
                // A 4xx means the refresh token is dead (revoked, reused or
                // expired). Anything else may pass, so keep the session.
                let rejected = match error.status() {
                    Some(status) => (400..500).contains(&status) && status != 408 && status != 429,
                    None => false,
                };
                if rejected {
                    self.apply(state, AuthEvent::RefreshRejected, None)?;
                }
                Err(error)
            }
        }
    }

    /// A good access token, refreshed first if it is within the margin of
    /// expiring.
    pub fn access_token(&self) -> Result<String> {
        self.change(|state| {
            let expiring = match &state.session {
                Some(session) => session.expires_within(self.margin_seconds),
                None => return Err(Error::InvalidInput("no one is signed in".to_string())),
            };
            if expiring {
                if state.phase == Phase::Active {
                    self.apply(state, AuthEvent::TokenExpiring, None)?;
                }
                // The new token is good even if the store failed.
                return Ok(self.refresh_locked(state)?.access_token);
            }
            if state.unsaved.is_some() {
                self.store_state(state);
            }
            match &state.session {
                Some(session) => Ok(session.access_token.clone()),
                None => Err(Error::InvalidInput("no one is signed in".to_string())),
            }
        })
    }

    /// A client that acts as the user, with a fresh access token.
    pub fn client(&self) -> Result<Client> {
        let token = self.access_token()?;
        Ok(self.client.with_auth(token.as_str()))
    }

    /// Changes the user (see [`Auth::update_user`]) and keeps the session's
    /// copy of them current.
    pub fn update_user(&self, attributes: Json) -> Result<crate::auth::User> {
        let token = self.access_token()?;
        let user = Auth::new(self.client.clone()).update_user(token.as_str(), attributes)?;
        self.change(|state| {
            // Someone else may have signed in, or out, meanwhile.
            let updated = match &state.session {
                Some(session) if session.user.id == user.id => {
                    let mut session = session.clone();
                    session.user = user.clone();
                    session
                }
                _ => return Ok(()),
            };
            self.apply(state, AuthEvent::UserUpdated, Some(updated))?;
            saved(state)
        })?;
        Ok(user)
    }

    /// Signs out on the server, then forgets the session. The session is
    /// forgotten even if the server can't be reached. With
    /// [`SignOutScope::Others`] only the user's other sessions end, and this
    /// one stays.
    pub fn sign_out(&self, scope: SignOutScope) -> Result<()> {
        let token = self.session().map(|session| session.access_token);
        let result = match token {
            Some(token) => {
                Auth::new(self.client.clone()).sign_out_with_scope(token.as_str(), scope)
            }
            None => Ok(()),
        };
        if scope == SignOutScope::Others {
            return result;
        }
        self.change(|state| {
            self.apply(state, AuthEvent::SignedOut, None)?;
            saved(state)
        })?;
        match result {
            // An expired token can't sign out, but the session is gone anyway.
            Err(Error::Api(api)) if api.status == 401 || api.status == 403 => Ok(()),
            other => other,
        }
    }

    /// Refreshes in the background so the token never lapses while idle.
    /// Stops when the handle is dropped or stopped.
    pub fn start_auto_refresh(manager: &Arc<SessionManager>, check_every: Duration) -> AutoRefresh {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let manager = manager.clone();
        let worker = thread::spawn(move || {
            let step = Duration::from_millis(50);
            let mut waited = Duration::from_millis(0);
            while !flag.load(Ordering::SeqCst) {
                if waited >= check_every {
                    waited = Duration::from_millis(0);
                    if manager.phase() != Phase::SignedOut {
                        // Errors show up on the next access_token() call.
                        let _ = manager.access_token();
                    }
                }
                thread::sleep(step);
                waited += step;
            }
        });
        AutoRefresh {
            stop,
            worker: Some(worker),
        }
    }
}

/// The background refresher from [`SessionManager::start_auto_refresh`].
pub struct AutoRefresh {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl AutoRefresh {
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for AutoRefresh {
    fn drop(&mut self) {
        self.halt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;

    pub(crate) fn session(token: &str, expires_at: u64) -> Session {
        Session {
            access_token: token.to_string(),
            refresh_token: format!("refresh-{}", token),
            token_type: "bearer".to_string(),
            expires_in: 3600,
            expires_at,
            user: User {
                id: "u1".to_string(),
                email: None,
                raw: Json::object().set("id", "u1"),
            },
        }
    }

    #[test]
    fn allows_only_sensible_transitions() {
        let phases = [Phase::SignedOut, Phase::Active, Phase::Expiring];
        let events = [
            AuthEvent::SignedIn,
            AuthEvent::TokenExpiring,
            AuthEvent::TokenRefreshed,
            AuthEvent::RefreshRejected,
            AuthEvent::UserUpdated,
            AuthEvent::SignedOut,
        ];
        for phase in phases.iter() {
            for event in events.iter() {
                let next = transition(*phase, *event);
                match event {
                    AuthEvent::SignedIn | AuthEvent::TokenRefreshed => {
                        assert!(next == Some(Phase::Active) || *phase == Phase::SignedOut)
                    }
                    AuthEvent::SignedOut => assert_eq!(next, Some(Phase::SignedOut)),
                    _ => {}
                }
                if *phase == Phase::SignedOut && *event != AuthEvent::SignedIn {
                    // Nothing but signing in (or a no-op sign-out) leaves SignedOut.
                    assert!(next.is_none() || next == Some(Phase::SignedOut));
                }
            }
        }
        assert_eq!(
            transition(Phase::Active, AuthEvent::RefreshRejected),
            Some(Phase::SignedOut)
        );
    }

    #[test]
    fn stores_sessions_in_files() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "supabase-rattle-session-{}.json",
            std::process::id()
        ));
        let store = FileStore::new(path.to_str().unwrap());
        assert_eq!(store.load().unwrap(), None);
        let saved = session("a.b.c", 1_900_000_000);
        store.save(&saved).unwrap();
        assert_eq!(store.load().unwrap(), Some(saved));
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.clear().unwrap();
    }

    #[test]
    fn redacts_tokens_in_debug() {
        let printed = format!("{:?}", session("secret-access", 1));
        assert!(!printed.contains("secret-access"));
    }

    #[test]
    fn reports_and_forgets() {
        let client = Client::new("http://127.0.0.1:9", "anon").unwrap();
        let store = Arc::new(MemoryStore::new());
        let manager = SessionManager::new(client, store.clone()).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        manager.on_change(move |event, _| lock(&log).push(event));
        assert_eq!(manager.phase(), Phase::SignedOut);
        assert!(manager.access_token().is_err());

        manager.set_session(session("t1", u64::MAX)).unwrap();
        assert_eq!(manager.access_token().unwrap(), "t1");
        assert!(store.load().unwrap().is_some());

        // Nothing listens at port 9, so signing out on the server fails, but
        // the session is still forgotten.
        let _ = manager.sign_out(SignOutScope::Local);
        assert_eq!(manager.phase(), Phase::SignedOut);
        assert_eq!(store.load().unwrap(), None);
        assert_eq!(
            *lock(&seen),
            vec![AuthEvent::SignedIn, AuthEvent::SignedOut]
        );
    }
}
