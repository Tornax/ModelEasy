//! Abrir escenas sin terminal: el diálogo de archivos del sistema (portal XDG)
//! y la última escena abierta, para cuando la interfaz se lanza desde el menú
//! de aplicaciones sin argumentos.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;

/// Diálogo «Abrir» en curso. Corre en su hilo porque el portal bloquea hasta
/// que el usuario elige; la interfaz recoge la respuesta con `poll`.
#[derive(Default)]
pub struct OpenDialog {
    rx: Option<Receiver<Option<PathBuf>>>,
}

impl OpenDialog {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Abre el diálogo en `dir` (si no hay otro abierto).
    pub fn start(&mut self, ctx: &egui::Context, dir: Option<PathBuf>) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("abrir escena".into()).spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Abrir escena")
                .add_filter("Escena de ModelEasy", &["json"]);
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = tx.send(dialog.pick_file());
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.rx = Some(rx);
        }
    }

    /// `Some(Some(ruta))` si se eligió un archivo, `Some(None)` si se cerró sin elegir.
    pub fn poll(&mut self) -> Option<Option<PathBuf>> {
        let result = match self.rx.as_ref()?.try_recv() {
            Ok(path) => path,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.rx = None;
        Some(result)
    }
}

/// Archivo donde se apunta la última escena: `$XDG_STATE_HOME/modeleasy/ultima-escena`.
fn state_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(base.join("modeleasy").join("ultima-escena"))
}

/// Las capturas (`MODELEASY_SCREENSHOT`) no leen ni apuntan la última escena.
fn enabled() -> bool {
    std::env::var_os("MODELEASY_SCREENSHOT").is_none()
}

/// Última escena abierta, si aún existe.
pub fn last_scene() -> Option<PathBuf> {
    if !enabled() {
        return None;
    }
    let text = std::fs::read_to_string(state_file()?).ok()?;
    let path = PathBuf::from(text.trim_end_matches('\n'));
    path.is_file().then_some(path)
}

/// Apunta `path` como última escena (los fallos se ignoran: es una comodidad).
pub fn remember(path: &Path) {
    let Some(file) = state_file().filter(|_| enabled()) else {
        return;
    };
    let Ok(path) = path.canonicalize() else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, format!("{}\n", path.display()));
}
