// SPDX-License-Identifier: AGPL-3.0-only

mod announce;
mod config;
mod kiosk;
mod lan;
mod outputs;
mod relay_provider;
mod remote;
mod remote_journal;
mod routes;
mod runtime;
mod state;
mod ui;

pub use runtime::serve_from_environment;
