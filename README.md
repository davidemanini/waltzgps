# WARNING

This project was mostly vibe-coded.  Use at your own risk.

# WaltzGPS -- Dance around the world!


WaltzGPS is a map viewer for the Linux desktop

## Why not simply opening OpenStreetMap in a browser?

Because:
 * OSM does not cache tiles
 * No website lets you personalize map providers and switch between
   them with one keypress


## Features

 * Personalizable providers, each with one or more maps ("mapsets")
 * Disc cache
 * Support for HiDPI screens
 * Exploits GPU acceleration
 * Implemented in rust

## Build

```bash
sudo apt install curl cargo librust-gtk4-dev
cargo build --release
```


## Usage

Navigate with the mouse and zoom using the mouse wheel.  Pinch to zoom
is supported, as well.

### Keybinding

* `i` and `o`: zoom in and out
* arrows: move around
* `1`, `2`, ... `9`: switch provider; pressing the digit of the provider
  already shown cycles through its mapsets

## Providers and mapsets

Providers are configured in `~/.config/waltzgps/config.toml`, or from
Preferences → Providers.  A provider is a URL template with the
placeholders `{z}`, `{x}`, `{y}`, and optionally `{api_key}` and
`{mapset}`:

```toml
[[providers]]
name = "OpenStreetMap"
url = "https://tile.openstreetmap.org/{z}/{x}/{y}.png"
max_zoom = 19
```

A provider serving several maps from the same template lists them as
mapsets.  `{mapset}` is replaced by the selected mapset's `id`; `label`
(shown in the menu) and `max_zoom` (overriding the provider's) are
optional:

```toml
[[providers]]
name = "Mapy.com"
url = "https://api.mapy.com/v1/maptiles/{mapset}/256/{z}/{x}/{y}?apikey={api_key}"
max_zoom = 19
api_key_source = { kind = "command", value = "pass show mapy.com" }

[[providers.mapsets]]
id = "outdoor"
label = "Outdoor"

[[providers.mapsets]]
id = "aerial"
label = "Aerial"
max_zoom = 20
```

The API key comes from `api_key_source`, whose `kind` is `literal`, `file`
or `command`.  Header values may use `{api_key}` too, for providers that
take the key as a header instead of in the URL:

```toml
[[providers.headers]]
name = "X-Mapy-Api-Key"
value = "{api_key}"
```

## Warning

Possible breaking changes in configuration syntax.  Please, backup
before upgrading.  Provider names must now be unique, and a URL
containing `{mapset}` requires a mapset list (and vice versa).
