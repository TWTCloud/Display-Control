// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(all(target_os = "linux", feature = "kiosk"))]
pub mod agent;
pub mod auth;
pub mod controller;
pub mod discovery;
pub mod entitlements;
pub mod mail;
pub mod mqtt;
pub mod operator;
pub mod reader;
pub mod relay;
pub mod remote;
pub mod storage;
pub mod surfaces;
pub mod usage;
pub mod web;

pub const RELEASE_LABEL: &str = concat!("BETA · v", env!("CARGO_PKG_VERSION"));
