//! LRU-tracked cache of decoded tile textures.

use crate::downloader::TileKey;
use gtk::gdk::Texture;
use std::collections::HashMap;

/// Decoded tiles, uploaded once as GPU textures, ready to paint, with
/// least-recently-used eviction once the cache grows past `TEXTURE_CAP`.
pub struct TextureCache {
    textures: HashMap<TileKey, Texture>,
    /// Recency tracking for LRU eviction: maps each tile key to the access
    /// clock value when it was last touched.
    tile_last_used: HashMap<TileKey, u64>,
    /// Monotonic counter incremented each time a texture is touched; used as
    /// timestamps in `tile_last_used`.
    access_clock: u64,

    /// Texture cap
    cap: usize,

    /// Target
    target: usize,
}

impl TextureCache {
    pub fn new(cap: usize) -> Self {
        TextureCache {
            textures: HashMap::new(),
            tile_last_used: HashMap::new(),
            access_clock: 0,
	    cap: cap,
	    target: (cap as f64 * 0.75) as usize
        }
    }

    pub fn len(&self) -> usize {
        self.textures.len()
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.tile_last_used.clear();
    }

    /// Increment the access clock and record this tile's recency for LRU.
    fn touch(&mut self, key: TileKey) {
        self.access_clock = self.access_clock.wrapping_add(1);
        self.tile_last_used.insert(key, self.access_clock);
    }

    /// Look up a tile texture and mark it as recently used.
    pub fn get(&mut self, key: &TileKey) -> Option<Texture> {
        let result = self.textures.get(key).cloned();
        if result.is_some() {
            self.touch(*key);
        }
        result
    }

    /// Evict the least-recently-used tiles until the cache is at or below `target` size.
    pub fn evict_down_to(&mut self, target: usize) {
        while self.textures.len() > target {
            let evict_key = self.tile_last_used
                .iter()
                .min_by_key(|(_, &clock)| clock)
                .map(|(&key, _)| key);
            if let Some(key) = evict_key {
                self.textures.remove(&key);
                self.tile_last_used.remove(&key);
            } else {
                break;
            }
        }
    }

    /// Insert a decoded tile; evict older tiles if the cache grows past the soft cap.
    pub fn insert(&mut self, key: TileKey, texture: Texture) {
        self.touch(key);
        self.textures.insert(key, texture);
	self.autoevict()
    }

    pub fn set_cap(&mut self, cap: usize) {
	self.cap = cap;
	self.autoevict();
    }

    fn autoevict(&mut self) {
        if self.textures.len() > self.cap {
            self.evict_down_to(self.target);
        }
    }
}
