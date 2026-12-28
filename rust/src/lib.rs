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
pub mod schedule;
pub mod storage;
pub mod surfaces;
pub mod updates;
pub mod usage;
pub mod web;

pub const APPLICATION_VERSION: &str = env!("TWT_CAST_BUILD_VERSION");
pub const APPLICATION_BUILD_ID: &str = env!("TWT_CAST_BUILD_ID");
/// The source of this very build, offered to its users as AGPL section 13 asks.
pub const APPLICATION_SOURCE_URL: &str = env!("TWT_CAST_SOURCE_URL");
