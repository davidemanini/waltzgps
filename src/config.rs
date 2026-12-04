//! Configuration: providers, start position and cache policy.
//!
//! Stored as TOML at `~/.config/waltzgps/config.toml` (or an explicit path
//! passed on the command line). A default file is written on first run.

use serde::{Deserialize, Serialize};
use std::error::Error;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// A tile provider: one URL template, API key and header set, serving one
/// or more maps ("mapsets", e.g. basic/outdoor/aerial).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provider {
    pub name: String,
    /// URL template using `{z}`/`{x}`/`{y}`/`{api_key}`/`{mapset}`
    /// placeholders. `{mapset}` must appear iff `mapsets` is non-empty.
    pub url: String,
    /// When true, use TMS Y-axis convention (flipped) instead of XYZ.
    #[serde(default)]
    pub tms: bool,
    #[serde(default = "default_max_zoom")]
    pub max_zoom: u8,
    /// Where to obtain `{api_key}`'s value, if the URL template uses it.
    #[serde(default)]
    pub api_key_source: Option<ApiKeySource>,
    /// Extra HTTP headers sent with every tile request for this provider.
    /// Header values may use the `{api_key}` placeholder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<Header>,
    /// Maps selectable from this provider. Empty means the provider serves
    /// a single map and its URL has no `{mapset}` placeholder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mapsets: Vec<Mapset>,
    /// The provider is unusable without an API key. Until `api_key_source`
    /// is set it is "dormant": listed in preferences but never fetched from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_api_key: bool,
    /// Where the user can obtain an API key, shown for dormant providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signup_url: Option<String>,
}

/// One map served by a provider, selected by substituting `id` into the
/// URL template's `{mapset}` placeholder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapset {
    /// Value substituted for `{mapset}`; also names the cache subdirectory.
    pub id: String,
    /// Display name; falls back to `id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Overrides the provider's `max_zoom` for this mapset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_zoom: Option<u8>,
}

impl Default for Provider {
    fn default() -> Self {
        Provider {
            name: String::new(),
            url: String::new(),
            tms: false,
            max_zoom: default_max_zoom(),
            api_key_source: None,
            headers: Vec::new(),
            mapsets: Vec::new(),
            requires_api_key: false,
            signup_url: None,
        }
    }
}

impl Provider {
    /// False for a provider that requires an API key but has none
    /// configured yet (a dormant provider).
    pub fn is_active(&self) -> bool {
        !self.requires_api_key || self.api_key_source.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// Number of selectable maps: at least one, even without mapsets.
    pub fn mapset_count(&self) -> usize {
        self.mapsets.len().max(1)
    }

    /// The `{mapset}` value for mapset `i`, or `None` for a single-map
    /// provider (or an out-of-range index).
    pub fn mapset_id(&self, i: usize) -> Option<&str> {
        self.mapsets.get(i).map(|m| m.id.as_str())
    }

    /// Display name of mapset `i` (its label, else its id).
    pub fn mapset_label(&self, i: usize) -> Option<&str> {
        self.mapsets.get(i).map(|m| m.label.as_deref().unwrap_or(&m.id))
    }

    /// Max zoom for mapset `i`: its own override, else the provider's.
    pub fn max_zoom_for(&self, i: usize) -> u8 {
        self.mapsets.get(i).and_then(|m| m.max_zoom).unwrap_or(self.max_zoom)
    }

    /// Check the provider on its own (name uniqueness is checked by
    /// [`Config::validate`]). Returns a user-facing message on failure.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("A provider needs a name.".into());
        }
        let name = &self.name;
        if self.url.trim().is_empty() {
            return Err(format!("Provider '{name}' needs a URL template."));
        }
        if let Some(src) = &self.api_key_source {
            if src.is_empty() {
                return Err(format!("Provider '{name}' has an API key source with an empty value."));
            }
        }
        let has_placeholder = self.url.contains("{mapset}");
        if self.mapsets.is_empty() && has_placeholder {
            return Err(format!("Provider '{name}' uses {{mapset}} in its URL but has no mapsets."));
        }
        if !self.mapsets.is_empty() && !has_placeholder {
            return Err(format!("Provider '{name}' has mapsets but its URL lacks {{mapset}}."));
        }
        for (i, m) in self.mapsets.iter().enumerate() {
            if m.id.trim().is_empty() {
                return Err(format!("Provider '{name}' has a mapset without an id."));
            }
            if self.mapsets[..i].iter().any(|other| other.id == m.id) {
                return Err(format!("Provider '{name}' has mapset '{}' twice.", m.id));
            }
        }
        Ok(())
    }
}

fn default_max_zoom() -> u8 {
    19
}

/// Where a provider's API key comes from. At most one source is active at
/// a time (enforced by construction, since this is an enum rather than
/// three separate optional fields).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ApiKeySource {
    /// Typed directly into the config/UI.
    Literal(String),
    /// Read the entire file contents (trimmed) each time the key is resolved.
    File(PathBuf),
    /// Run via a shell, capture trimmed stdout.
    Command(String),
}

impl ApiKeySource {
    /// True when the source's value is blank (so it can never yield a key).
    pub fn is_empty(&self) -> bool {
        match self {
            ApiKeySource::Literal(s) => s.trim().is_empty(),
            ApiKeySource::File(path) => path.as_os_str().is_empty(),
            ApiKeySource::Command(cmd) => cmd.trim().is_empty(),
        }
    }
}

/// A custom HTTP header sent with a provider's tile requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// Startup position and default provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct General {
    /// Mouse-wheel zoom sensitivity: scroll deltas are scaled by this before
    /// accumulating toward a one-level zoom step. Lower = less sensitive.
    #[serde(default = "default_scroll_sensitivity")]
    pub scroll_sensitivity: f64,
    /// Whether trackpad pinch-to-zoom is active at all.
    #[serde(default = "default_pinch_zoom_enabled")]
    pub pinch_zoom_enabled: bool,
    /// Pinch-gesture zoom sensitivity: the gesture's scale delta (in log2
    /// units, i.e. zoom levels) is scaled by this. Lower = less sensitive.
    #[serde(default = "default_pinch_zoom_sensitivity")]
    pub pinch_zoom_sensitivity: f64,
}

fn default_scroll_sensitivity() -> f64 {
    0.1
}

fn default_pinch_zoom_enabled() -> bool {
    true
}

fn default_pinch_zoom_sensitivity() -> f64 {
    1.0
}

/// On-disk cache limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachePolicy {
    /// Cache directory; defaults to the XDG cache dir when omitted.
    #[serde(default)]
    pub directory: Option<PathBuf>,
    #[serde(default = "default_max_size_mb")]
    pub max_size_mb: u64,
    #[serde(default = "default_max_age_days")]
    pub max_age_days: u64,
}

fn default_max_size_mb() -> u64 {
    500
}
fn default_max_age_days() -> u64 {
    30
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self { directory: None, max_size_mb: 500, max_age_days: 30 }
    }
}

/// The full configuration document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub general: General,
    pub providers: Vec<Provider>,
    #[serde(default)]
    pub cache: CachePolicy,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            general: General {
                scroll_sensitivity: 1.0,
                pinch_zoom_enabled: default_pinch_zoom_enabled(),
                pinch_zoom_sensitivity: default_pinch_zoom_sensitivity(),
            },
            providers: crate::catalog::providers(),
            cache: CachePolicy::default(),
        }
    }
}

impl Config {
    /// Default config path: `~/.config/waltzgps/config.toml`.
    pub fn default_path() -> PathBuf {
        config_home().join("waltzgps").join("config.toml")
    }

    /// Load config from `path`, writing a default file if none exists.
    pub fn load(path: &Path) -> Result<Config> {
        if path.exists() {
            let text = std::fs::read_to_string(path)?;
            let cfg: Config = toml::from_str(&text)?;
            cfg.validate()?;
            Ok(cfg)
        } else {
            let cfg = Config::default();
            cfg.save(path)?;
            eprintln!("Wrote default config to {}", path.display());
            Ok(cfg)
        }
    }

    /// Serialise the config to `path`, creating parent directories.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Check every provider, and that there is at least one and their names
    /// are unique (a name is both the cache directory and the persisted key).
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.providers.is_empty() {
            return Err("At least one provider is required.".into());
        }
        for (i, p) in self.providers.iter().enumerate() {
            p.validate()?;
            if self.providers[..i].iter().any(|other| other.name == p.name) {
                return Err(format!("Provider name '{}' is used twice.", p.name));
            }
        }
        Ok(())
    }

    /// (provider, mapset) indices for the given names, falling back to the
    /// first provider and/or its first mapset when not found.
    pub fn layer_index(&self, provider: &str, mapset: &str) -> (usize, usize) {
        let Some(p) = self.providers.iter().position(|p| p.name == provider) else {
            return (0, 0);
        };
        let m = self.providers[p].mapsets.iter().position(|m| m.id == mapset).unwrap_or(0);
        (p, m)
    }
}

/// `$XDG_CONFIG_HOME` or `~/.config`.
pub fn config_home() -> PathBuf {
    base_dir("XDG_CONFIG_HOME", ".config")
}

/// `$XDG_CACHE_HOME` or `~/.cache`.
pub fn cache_home() -> PathBuf {
    base_dir("XDG_CACHE_HOME", ".cache")
}

/// `$XDG_STATE_HOME` or `~/.local/state` (for transient state like last view).
pub fn state_home() -> PathBuf {
    base_dir("XDG_STATE_HOME", ".local/state")
}

fn base_dir(env: &str, fallback: &str) -> PathBuf {
    if let Some(val) = std::env::var_os(env) {
        if !val.is_empty() {
            return PathBuf::from(val);
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_with(source: ApiKeySource) -> Provider {
        Provider {
            name: "t".into(),
            url: "https://s/{z}/{x}/{y}.png?key={api_key}".into(),
            api_key_source: Some(source),
            headers: vec![Header { name: "X-Custom".into(), value: "abc".into() }],
            ..Provider::default()
        }
    }

    fn roundtrip(p: Provider) -> Provider {
        let toml_text = toml::to_string_pretty(&p).unwrap();
        toml::from_str(&toml_text).unwrap()
    }

    #[test]
    fn roundtrips_literal_api_key_source() {
        let p = provider_with(ApiKeySource::Literal("secret".into()));
        let back = roundtrip(p);
        assert!(matches!(back.api_key_source, Some(ApiKeySource::Literal(s)) if s == "secret"));
        assert_eq!(back.headers, vec![Header { name: "X-Custom".into(), value: "abc".into() }]);
    }

    #[test]
    fn roundtrips_file_api_key_source() {
        let p = provider_with(ApiKeySource::File(PathBuf::from("/tmp/key.txt")));
        let back = roundtrip(p);
        assert!(
            matches!(back.api_key_source, Some(ApiKeySource::File(ref path)) if path == Path::new("/tmp/key.txt"))
        );
    }

    #[test]
    fn roundtrips_command_api_key_source() {
        let p = provider_with(ApiKeySource::Command("echo abc".into()));
        let back = roundtrip(p);
        assert!(matches!(back.api_key_source, Some(ApiKeySource::Command(c)) if c == "echo abc"));
    }

    fn mapy() -> Provider {
        Provider {
            name: "mapy".into(),
            url: "https://s/{mapset}/{z}/{x}/{y}".into(),
            max_zoom: 19,
            mapsets: vec![
                Mapset { id: "basic".into(), label: None, max_zoom: None },
                Mapset { id: "aerial".into(), label: Some("Aerial".into()), max_zoom: Some(20) },
            ],
            ..Provider::default()
        }
    }

    #[test]
    fn roundtrips_mapsets() {
        let p = mapy();
        let back = roundtrip(p.clone());
        assert_eq!(back.mapsets, p.mapsets);
    }

    #[test]
    fn mapset_helpers() {
        let p = mapy();
        assert_eq!(p.mapset_count(), 2);
        assert_eq!(p.mapset_id(1), Some("aerial"));
        assert_eq!(p.mapset_label(0), Some("basic"));
        assert_eq!(p.mapset_label(1), Some("Aerial"));
        assert_eq!(p.max_zoom_for(0), 19);
        assert_eq!(p.max_zoom_for(1), 20);
        let single = Config::default().providers[0].clone();
        assert_eq!(single.mapset_count(), 1);
        assert_eq!(single.mapset_id(0), None);
        assert_eq!(single.max_zoom_for(0), single.max_zoom);
    }

    #[test]
    fn validate_checks_mapset_placeholder_and_ids() {
        assert!(mapy().validate().is_ok());
        let mut no_placeholder = mapy();
        no_placeholder.url = "https://s/{z}/{x}/{y}".into();
        assert!(no_placeholder.validate().is_err());
        let mut no_mapsets = mapy();
        no_mapsets.mapsets.clear();
        assert!(no_mapsets.validate().is_err());
        let mut empty_id = mapy();
        empty_id.mapsets[0].id = " ".into();
        assert!(empty_id.validate().is_err());
        let mut dup = mapy();
        dup.mapsets[1].id = "basic".into();
        assert!(dup.validate().is_err());
    }

    #[test]
    fn config_validate_rejects_duplicate_names() {
        let mut cfg = Config::default();
        assert!(cfg.validate().is_ok());
        cfg.providers[1].name = cfg.providers[0].name.clone();
        assert!(cfg.validate().is_err());
        cfg.providers.clear();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn layer_index_falls_back() {
        let mut cfg = Config::default();
        let mapy_idx = cfg.providers.len();
        cfg.providers.push(mapy());
        assert_eq!(cfg.layer_index("mapy", "aerial"), (mapy_idx, 1));
        assert_eq!(cfg.layer_index("mapy", "gone"), (mapy_idx, 0));
        assert_eq!(cfg.layer_index("OpenTopoMap", ""), (1, 0));
        assert_eq!(cfg.layer_index("gone", "aerial"), (0, 0));
    }

    #[test]
    fn provider_without_api_key_source_omits_it() {
        let p = Provider {
            name: "t".into(),
            url: "https://s/{z}/{x}/{y}.png".into(),
            ..Provider::default()
        };
        assert!(!toml::to_string_pretty(&p).unwrap().contains("mapsets"));
        let back = roundtrip(p);
        assert!(back.api_key_source.is_none());
        assert!(back.headers.is_empty());
        assert!(back.mapsets.is_empty());
    }

    #[test]
    fn is_active_requires_a_nonblank_key_source_only_when_required() {
        let mut p = Provider::default();
        assert!(p.is_active());
        p.requires_api_key = true;
        assert!(!p.is_active());
        p.api_key_source = Some(ApiKeySource::Literal("  ".into()));
        assert!(!p.is_active());
        p.api_key_source = Some(ApiKeySource::Literal("abc".into()));
        assert!(p.is_active());
    }
}
