//! Built-in providers that need an API key.
//!
//! They are part of the default config but dormant (see
//! `Provider::is_active`) until the user supplies a key.

use crate::config::{Mapset, Provider};

fn mapset(id: &str, label: &str) -> Mapset {
    Mapset {
        id: id.into(),
        label: Some(label.into()),
        max_zoom: None,
    }
}

/// Providers known to the app, all with `requires_api_key` set.
pub fn providers() -> Vec<Provider> {
    vec![
        Provider {
            name: "OpenStreetMap".into(),
            url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
            tms: false,
            max_zoom: 19,
            ..Provider::default()
        },
        Provider {
            name: "OpenTopoMap".into(),
            url: "https://a.tile.opentopomap.org/{z}/{x}/{y}.png".into(),
            tms: false,
            max_zoom: 17,
            ..Provider::default()
        },
        Provider {
            name: "OPNVKarte".into(),
            url: "https://tileserver.memomaps.de/tilegen/{z}/{x}/{y}.png".into(),
            tms: false,
            max_zoom: 18,
            ..Provider::default()
        },
        Provider {
            name: "Mapy.com".into(),
            url: "https://api.mapy.com/v1/maptiles/{mapset}/256/{z}/{x}/{y}?apikey={api_key}"
                .into(),
            mapsets: vec![
                mapset("basic", "Basic"),
                mapset("outdoor", "Outdoor"),
                mapset("winter", "Winter"),
                mapset("aerial", "Aerial"),
            ],
            requires_api_key: true,
            signup_url: Some("https://developer.mapy.com/".into()),
            ..Provider::default()
        },
        Provider {
            name: "Thunderforest".into(),
            url: "https://tile.thunderforest.com/{mapset}/{z}/{x}/{y}.png?apikey={api_key}".into(),
            mapsets: vec![
                mapset("cycle", "OpenCycleMap"),
                mapset("outdoors", "Outdoors"),
                mapset("transport", "Transport"),
                mapset("landscape", "Landscape"),
            ],
            requires_api_key: true,
            signup_url: Some("https://www.thunderforest.com/pricing/".into()),
            ..Provider::default()
        },
        Provider {
            name: "MapTiler".into(),
            url: "https://api.maptiler.com/maps/{mapset}/256/{z}/{x}/{y}.png?key={api_key}".into(),
            mapsets: vec![
                mapset("streets-v2", "Streets"),
                mapset("outdoor-v2", "Outdoor"),
            ],
            requires_api_key: true,
            signup_url: Some("https://cloud.maptiler.com/account/keys/".into()),
            ..Provider::default()
        },
        Provider {
            name: "Stadia Maps".into(),
            url: "https://tiles.stadiamaps.com/tiles/{mapset}/{z}/{x}/{y}.png?api_key={api_key}"
                .into(),
            mapsets: vec![
                mapset("alidade_smooth", "Alidade Smooth"),
                mapset("alidade_smooth_dark", "Alidade Smooth Dark"),
                mapset("alidade_bright", "Alidade Bright"),
                mapset("alidade_satellite", "Alidade Satellite"),
                mapset("outdoors", "Outdoors"),
            ],
            requires_api_key: true,
            signup_url: Some("https://client.stadiamaps.com/signup/".into()),
            ..Provider::default()
        },
    ]
}
