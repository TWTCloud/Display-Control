// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use gtk::gdk;
use gtk::prelude::*;

use crate::agent::outputs::run_output;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Geometry {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl From<gdk::Rectangle> for Geometry {
    fn from(rectangle: gdk::Rectangle) -> Self {
        Self {
            x: rectangle.x(),
            y: rectangle.y(),
            width: rectangle.width(),
            height: rectangle.height(),
        }
    }
}

impl Geometry {
    fn physical(self, scale: i32) -> Self {
        Self {
            x: self.x.saturating_mul(scale),
            y: self.y.saturating_mul(scale),
            width: self.width.saturating_mul(scale),
            height: self.height.saturating_mul(scale),
        }
    }

    fn position(self) -> (i32, i32) {
        (self.x, self.y)
    }
}

#[derive(Clone)]
pub(super) struct Output {
    pub name: String,
    pub power_position: (i32, i32),
    geometry: Geometry,
    physical_geometry: Geometry,
}

impl Output {
    pub fn logical_bounds(&self) -> (i32, i32, i32, i32) {
        let geometry = self.geometry;
        (geometry.x, geometry.y, geometry.width, geometry.height)
    }

    pub fn chromium_bounds(&self) -> (i32, i32, i32, i32) {
        let geometry = self.physical_geometry;
        (geometry.x, geometry.y, geometry.width, geometry.height)
    }

    pub fn fullscreen(&self, window: &gtk::Window, display: &gdk::Display) {
        // XRandR restores the connector to its saved position. Resolve the current GTK
        // index from that position, since powering a monitor down changes those indices.
        let current = (0..display.n_monitors())
            .filter_map(|index| display.monitor(index).map(|monitor| (index, monitor)))
            .map(|(index, monitor)| (index, Geometry::from(monitor.geometry())))
            .find(|(_, geometry)| geometry.position() == self.geometry.position());
        let geometry = current.map_or(self.geometry, |(_, geometry)| geometry);
        if current.is_some()
            && window.is_visible()
            && window.position() == geometry.position()
            && window.size() == (geometry.width, geometry.height)
        {
            return;
        }
        window.hide();
        let screen = display.default_screen();
        window.set_screen(&screen);
        window.set_default_size(geometry.width, geometry.height);
        window.resize(geometry.width, geometry.height);
        window.move_(geometry.x, geometry.y);
        if let Some((index, _)) = current {
            window.fullscreen_on_monitor(&screen, index);
        } else {
            window.fullscreen();
        }
        window.show_all();
    }
}

pub(super) fn available(display: &gdk::Display) -> Vec<Output> {
    let connectors = if display.type_().name() == "GdkX11Display" {
        run_output("xrandr", &["--query".to_owned()])
            .ok()
            .map(|bytes| xrandr_outputs(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut used = BTreeSet::new();
    (0..display.n_monitors())
        .filter_map(|index| {
            let monitor = display.monitor(index)?;
            let geometry = Geometry::from(monitor.geometry());
            let physical = geometry.physical(monitor.scale_factor().max(1));
            let connector = connectors.iter().find(|(name, candidate)| {
                (*candidate == physical || *candidate == geometry) && !used.contains(name)
            });
            let model = monitor
                .model()
                .map(|value| value.to_string())
                .filter(|value| !value.is_empty() && !used.contains(value));
            let (name, power_position) = if let Some((name, connector_geometry)) = connector {
                (name.clone(), connector_geometry.position())
            } else {
                (
                    model.unwrap_or_else(|| format!("screen-{index}")),
                    physical.position(),
                )
            };
            used.insert(name.clone());
            Some(Output {
                name,
                power_position,
                geometry,
                physical_geometry: connector.map_or(physical, |(_, actual)| *actual),
            })
        })
        .collect()
}

fn xrandr_outputs(text: &str) -> Vec<(String, Geometry)> {
    text.lines()
        .filter_map(|line| {
            if line.starts_with(char::is_whitespace) {
                return None;
            }
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            if fields.next()? != "connected" {
                return None;
            }
            let geometry = fields.find_map(parse_geometry)?;
            Some((name.to_owned(), geometry))
        })
        .collect()
}

fn parse_geometry(value: &str) -> Option<Geometry> {
    let (width, rest) = value.split_once('x')?;
    let (height, position) = rest.split_at(rest.find(['+', '-'])?);
    let next_sign = 1 + position[1..].find(['+', '-'])?;
    let (x, y) = position.split_at(next_sign);
    let width = width.parse().ok()?;
    let height = height.parse().ok()?;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(Geometry {
        x: x.parse().ok()?,
        y: y.parse().ok()?,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connects_x11_names_to_active_geometries() {
        let outputs = xrandr_outputs(
            "Screen 0: minimum 8 x 8, current 3200 x 1080\n\
             eDP-1 connected primary 1280x720+1920+0 (normal)\n\
             HDMI-1 connected 1920x1080-10-25 (normal)\n\
             DP-1 connected (normal)\n\
             VGA-1 disconnected (normal)\n",
        );
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].0, "eDP-1");
        assert_eq!(outputs[0].1.position(), (1920, 0));
        assert_eq!(outputs[1].0, "HDMI-1");
        assert_eq!(outputs[1].1.position(), (-10, -25));
    }
}
