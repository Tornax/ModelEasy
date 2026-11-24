//! Caché de mallas por prefijo de ops.
//!
//! Cada estado de la evaluación de un objeto (la malla tras sus k primeras
//! ops) tiene una clave: el hash de la clave anterior, de la op y de lo que la
//! op lee de fuera (la clave de cada herramienta con su posición, la versión
//! del archivo importado). Dos listas de ops que empiezan igual comparten esas
//! claves, así que cambiar la op k solo rehace desde ella: las formas clave con
//! `params`, arrastrar un parámetro en la interfaz, `analyze` con `upto` o el
//! servidor MCP, que evalúa la escena de nuevo en cada herramienta.
//!
//! Es una sola para todo el proceso (escenas e hilos) y guarda los estados
//! usados más recientemente hasta un presupuesto de memoria
//! (`MODELEASY_CACHE_MB`, 256 por defecto; 0 la apaga).

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, LazyLock, Mutex};

use crate::mesh::Mesh;

pub type Key = u64;

/// Clave de la malla vacía (antes de la primera op).
pub const EMPTY: Key = 0x6d6f_6465_6c65_6173;

/// Hash de cualquier cosa (estable dentro del proceso).
pub fn key_of(value: impl Hash) -> Key {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

struct Entry {
    mesh: Arc<Mesh>,
    bytes: usize,
    used: u64,
}

struct Store {
    map: HashMap<Key, Entry>,
    bytes: usize,
    clock: u64,
    budget: usize,
}

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| {
    let mb = std::env::var("MODELEASY_CACHE_MB").ok().and_then(|v| v.trim().parse::<usize>().ok());
    Mutex::new(Store { map: HashMap::new(), bytes: 0, clock: 0, budget: mb.unwrap_or(256) << 20 })
});

fn store() -> std::sync::MutexGuard<'static, Store> {
    // Un pánico a mitad no deja la tabla a medias: cada cambio se hace entero.
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// ¿Está encendida?
pub fn enabled() -> bool {
    store().budget > 0
}

impl Store {
    fn get(&mut self, key: Key) -> Option<Arc<Mesh>> {
        self.clock += 1;
        let now = self.clock;
        let e = self.map.get_mut(&key)?;
        e.used = now;
        Some(e.mesh.clone())
    }

    fn put(&mut self, key: Key, mesh: Arc<Mesh>) {
        let bytes = approx_bytes(&mesh);
        // Una malla enorme no echa todo lo demás.
        if bytes > self.budget / 4 {
            return;
        }
        self.clock += 1;
        let used = self.clock;
        if let Some(old) = self.map.insert(key, Entry { mesh, bytes, used }) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        if self.bytes > self.budget {
            // Se baja al 90 % para no ordenar en cada inserción.
            let target = self.budget / 10 * 9;
            let mut order: Vec<(u64, Key)> = self.map.iter().map(|(k, e)| (e.used, *k)).collect();
            order.sort_unstable();
            for (_, k) in order {
                if self.bytes <= target {
                    break;
                }
                if let Some(e) = self.map.remove(&k) {
                    self.bytes -= e.bytes;
                }
            }
        }
    }
}

/// La malla de un estado, si está guardada.
pub fn get(key: Key) -> Option<Arc<Mesh>> {
    store().get(key)
}

/// Guarda la malla de un estado; si no cabe, olvida las menos usadas.
pub fn put(key: Key, mesh: Arc<Mesh>) {
    store().put(key, mesh)
}

/// Lo que ocupa una malla en memoria, aproximadamente.
pub fn approx_bytes(mesh: &Mesh) -> usize {
    const VEC: usize = std::mem::size_of::<Vec<u8>>();
    let faces: usize = mesh
        .faces
        .iter()
        .map(|f| {
            6 * VEC + 8 + f.corner_count() * 4 + f.holes.len() * VEC + f.tags.len() * 2 + f.uv.len() * 16
                + f.color.len() * 16
                + f.mask.len() * 16
        })
        .sum();
    let names: usize = mesh.tag_names.iter().chain(&mesh.material_names).chain(&mesh.mask_names).map(|n| n.len() + VEC).sum();
    std::mem::size_of::<Mesh>() + mesh.positions.len() * 24 + faces + names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_most_recent_within_budget() {
        let m = Arc::new(crate::primitives::cube([1.0; 3], [1, 1, 1]).unwrap());
        let one = approx_bytes(&m);
        // Una tabla propia: la global la comparten los tests.
        let mut s = Store { map: HashMap::new(), bytes: 0, clock: 0, budget: one * 40 };
        for k in 0..100u64 {
            s.put(k, m.clone());
            if k == 50 {
                // Usarla la mantiene.
                assert!(s.get(3).is_none() && s.get(45).is_some());
            }
            if k > 50 {
                s.get(45);
            }
        }
        assert!(s.bytes <= s.budget && s.bytes == s.map.len() * one);
        assert!(s.get(99).is_some() && s.get(45).is_some() && s.get(0).is_none());
        // Lo que no cabe ni en una cuarta parte no se guarda.
        s.budget = one * 3;
        s.put(1000, m);
        assert!(s.get(1000).is_none());
    }
}
