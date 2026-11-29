//! mydownloader-core: Rapidgator API client, download engine, persistence.
//!
//! The entry point is [`Core`]. Build a [`CoreConfig`], call [`Core::open`],
//! call the async command methods and consume [`CoreEvent`]s from
//! [`Core::subscribe`].

pub mod api;
mod core;
mod db;
mod engine;
pub mod error;
pub mod extract;
pub mod links;
pub mod session;
mod transfer;
pub mod types;
pub mod util;

pub use crate::core::{Core, CoreConfig, RevealTarget, Tuning};
pub use crate::extract::{Extractor, RealExtractor};
pub use crate::session::{CredentialStore, MemoryCredentialStore, StoredCredentials};
pub use crate::types::*;
