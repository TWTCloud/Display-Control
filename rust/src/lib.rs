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
pub mod updates;
pub mod usage;
pub mod web;

pub const APPLICATION_VERSION: &str = env!("DISPLAY_CONTROL_BUILD_VERSION");
pub const APPLICATION_BUILD_ID: &str = env!("DISPLAY_CONTROL_BUILD_ID");
pub const RELEASE_LABEL: &str = concat!("BETA · v", env!("DISPLAY_CONTROL_BUILD_VERSION"));
