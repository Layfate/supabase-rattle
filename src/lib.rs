//! A Supabase client for Rattle, in the spirit of `nedpals/supabase-go`.
//!
//! ```ignore
//! use supabase::{Client, Json};
//!
//! let client = Client::new("http://localhost:54321", "your-anon-key")?;
//! let todos = client.from("todos").select("id,title").eq("done", "false").execute()?;
//! ```
//!
//! Everything is written against Rattle's `std` alone: HTTP/1.1, JSON and URL
//! encoding live in this crate, so there are no dependencies to vendor.
//!
//! The crate is in the Rust dialect (`.rs` files), so Rattle proves it free of
//! undefined behavior without contracts. The pure parts (`json`, `url`, and
//! `http`'s encoder and parser) do no IO, so they are the natural place to add
//! functional contracts later.
//!
//! Rattle's `std` has no TLS, so only `http://` URLs work, which is what a
//! local stack from `supabase start` serves. `https://` gives
//! [`Error::TlsNotSupported`].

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
mod stress_tests;

pub use auth::{
    AssuranceLevel, Auth, AuthAdmin, Factor, Identity, Mfa, OtpType, Session, SignOutScope, SignUp,
    TotpEnrollment, User,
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
    Bucket, BucketApi, FileObject, FileOptions, ListOptions, ResumableUpload, SignedUpload,
    SignedUrl, Storage, TransformOptions,
};
pub use transport::{CancelToken, HttpTransport, Transport};
pub use typed::{Table, TypedQuery};
