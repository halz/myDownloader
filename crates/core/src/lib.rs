//! mydownloader-core: Rapidgator API client, download engine, persistence.
//!
//! The entry point is [`Core`]. Build a [`CoreConfig`], call [`Core::open`],
//! call the async command methods and consume [`CoreEvent`]s from
//! [`Core::subscribe`].

pub mod ai;
pub mod api;
mod add_links;
mod core;
mod db;
mod engine;
pub mod error;
mod existing;
pub mod extract;
pub mod links;
mod pages;
mod plan;
mod remote_db;
mod rename;
mod rules;
pub mod session;
pub mod titlekey;
mod transfer;
pub mod types;
pub mod util;
mod watch;

pub use crate::ai::mover::Fault;
pub use crate::ai::{AiEndpoints, KeyStore, MemoryKeyStore};
pub use crate::core::{Core, CoreConfig, RevealTarget, Tuning};
pub use crate::remote_db::*;
pub use crate::extract::{Extractor, RealExtractor};
pub use crate::session::{CredentialStore, MemoryCredentialStore, StoredCredentials};
pub use crate::types::*;
