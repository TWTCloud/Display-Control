// SPDX-License-Identifier: AGPL-3.0-only

pub mod auth;
pub mod storage;
pub mod web;

pub const RELEASE_LABEL: &str = concat!("BETA · v", env!("CARGO_PKG_VERSION"));
