// SPDX-License-Identifier: AGPL-3.0-only

//! MQTT and Home Assistant integration for the controller's origin workspace.

mod bridge;
mod config;
mod discovery;
mod protocol;
mod transport;

pub use bridge::{BridgeError, MqttBridge};
pub use config::{ConfigError, MqttConfig};
