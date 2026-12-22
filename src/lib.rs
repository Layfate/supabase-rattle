//! A Supabase client for Rattle.
//!
//! ```ignore
//! use supabase::{Client, Json};
//!
//! let client = Client::from_env()?; // SUPABASE_URL, SUPABASE_KEY
//! let todos = client.from("todos").select("id,title").eq("done", "false").execute()?;
//! ```
//!
//! | Service | Entry point |
//! |---|---|
//! | Database (PostgREST) | [`Client::from`], [`Client::rpc`], [`Client::table`] |
//! | Auth | [`Client::auth`], [`SessionManager`] |
//! | Storage | [`Client::storage`] |
//! | Edge Functions | [`Client::functions`] |
//! | Realtime | [`Client::realtime`] |
//! | Management API | [`ManagementClient`] |
//! | Type generation | [`codegen`] |
//!
//! Everything is written against Rattle's `std` alone: HTTP/1.1, JSON, URL
//! encoding, WebSockets and the hashes they need live in this crate, so there
//! are no dependencies to vendor.
//!
//! The crate is in the Rust dialect (`.rs` files), so Rattle proves it free of
//! undefined behavior without contracts. The pure parts (`json`, `url`,
//! `base64`, `sha1`, `http`'s encoder and parsers, `websocket`'s frames and
//! `session::transition`) do no IO, so they are where functional contracts
//! go. See `VERIFICATION.md`.
//!
//! Rattle's `std` has no TLS. `http://` URLs (a local stack from
//! `supabase start`) work directly; `https://` ones go through a local TLS
//! bridge ([`ClientOptions::tls_bridge`], `docs/TLS.md`), and give
//! [`Error::TlsNotSupported`] without one.

// Rattle's dialect is stricter than rustc about some sugar, so the code keeps
// a few spellings that clippy would shorten. Rattle erases lint attributes.
#![allow(clippy::explicit_auto_deref)]
#![allow(clippy::collapsible_if)]
// Index loops read like the specs they follow (SHA-1, base64), and stay
// clear of iterator adapters that Rattle may not have.
#![allow(clippy::needless_range_loop)]

pub mod auth;
pub mod base64;
mod client;
pub mod codegen;
mod error;
pub mod functions;
pub mod http;
pub mod json;
pub mod management;
pub mod pkce;
pub mod postgrest;
mod random;
pub mod realtime;
pub mod session;
pub mod sha1;
pub mod storage;
mod sync;
pub mod transport;
pub mod typed;
pub mod url;
pub mod websocket;

#[cfg(test)]
mod integration_tests;
#[cfg(test)]
mod mock_tests;
#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod stress_tests;

pub use auth::{
    AssuranceLevel, Auth, AuthAdmin, AuthOptions, Factor, Identity, Mfa, OtpType, PhoneChannel,
    PhoneOtpType, Session, SignOutScope, SignUp, SsoProvider, TotpEnrollment, User,
};
pub use client::{Client, ClientOptions, KeyKind, RetryPolicy, redacted};
pub use error::{ApiError, Error, Result};
pub use functions::{FunctionRegion, Functions, InvokeBody, InvokeOptions};
pub use http::{Limits, Response};
pub use json::{FromJson, Json, ToJson};
pub use management::{ApiKeyType, ManagementClient};
pub use postgrest::QueryBuilder;
pub use realtime::{
    ChangeEvent, ChannelConfig, PostgresChange, PostgresChanges, Realtime, RealtimeConnection,
    RealtimeEvent, RealtimeOptions,
};
pub use session::{AuthEvent, FileStore, MemoryStore, SessionManager, SessionStore};
pub use storage::{
    Bucket, BucketApi, BucketOptions, FileObject, FileOptions, ListOptions, ResumableUpload,
    SignedUpload, SignedUrl, Storage, TransformOptions,
};
pub use transport::{CancelToken, HttpTransport, Transport};
pub use typed::{Table, TypedQuery};
