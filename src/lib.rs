//! Ruche: a small supervisor for self-hosted GitHub Actions runners.
//! See `SPEC.md` for the design.

pub mod config;
pub mod log;
pub mod secret;
pub mod web;

#[cfg(test)]
pub mod testutil;
