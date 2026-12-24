//! A Linux keyring that keeps its entries in OpenBao. The design is in
//! `docs/technical-designs/architecture.yml`.

pub mod bus;
pub mod cli;
pub mod config;
pub mod item;
pub mod keyring;
pub mod store;
pub mod vault;
