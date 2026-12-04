//! Ruche: a small supervisor for self-hosted GitHub Actions runners.
//! See `SPEC.md` for the design.

pub mod admin;
pub mod ci;
pub mod config;
pub mod ghauth;
pub mod github;
pub mod log;
pub mod newrelease;
pub mod onboarding;
pub mod prefs;
pub mod proc;
pub mod procfs;
pub mod redirect;
pub mod reload;
pub mod repos;
pub mod runners;
pub mod sandbox;
pub mod secret;
pub mod selftest;
pub mod store;
pub mod updater;
pub mod vault;
pub mod watchdog;
pub mod web;

#[cfg(test)]
pub mod testutil;
