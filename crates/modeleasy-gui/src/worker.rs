//! Trabajo en segundo plano para que la ventana no se congele: un hilo que
//! atiende siempre la última petición (las intermedias se descartan, como al
//! arrastrar un valor) y avisa a egui cuando hay resultado.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use eframe::egui;

struct Slot<I> {
    job: Option<I>,
    stop: bool,
}

type Shared<I> = Arc<(Mutex<Slot<I>>, Condvar)>;

pub struct Latest<I, O> {
    shared: Shared<I>,
    results: Receiver<O>,
    thread: Option<JoinHandle<()>>,
}

impl<I: Send + 'static, O: Send + 'static> Latest<I, O> {
    /// Lanza el hilo. `work` puede guardar estado entre trabajos (cachés).
    pub fn spawn(
        name: &str,
        ctx: Option<egui::Context>,
        mut work: impl FnMut(I) -> O + Send + 'static,
    ) -> Self {
        let shared: Shared<I> = Arc::new((
            Mutex::new(Slot {
                job: None,
                stop: false,
            }),
            Condvar::new(),
        ));
        let (tx, results): (Sender<O>, Receiver<O>) = mpsc::channel();
        let inner = shared.clone();
        let thread = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || loop {
                let job = {
                    let (lock, cvar) = &*inner;
                    let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if slot.stop {
                            return;
                        }
                        if let Some(job) = slot.job.take() {
                            break job;
                        }
                        slot = cvar.wait(slot).unwrap_or_else(|e| e.into_inner());
                    }
                };
                if tx.send(work(job)).is_err() {
                    return;
                }
                if let Some(ctx) = &ctx {
                    ctx.request_repaint();
                }
            })
            .expect("no se pudo crear el hilo de trabajo");
        Latest {
            shared,
            results,
            thread: Some(thread),
        }
    }

    /// Encarga un trabajo; si había otro esperando, lo sustituye.
    pub fn submit(&self, job: I) {
        let (lock, cvar) = &*self.shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).job = Some(job);
        cvar.notify_one();
    }

    /// Resultados terminados desde la última consulta, en orden.
    pub fn results(&self) -> Vec<O> {
        self.results.try_iter().collect()
    }
}

impl<I, O> Drop for Latest<I, O> {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
        cvar.notify_one();
        // No se espera al hilo: si está en mitad de una evaluación larga, cerrar
        // la ventana no debe bloquearse; el proceso termina igualmente.
        drop(self.thread.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for<O>(w: &Latest<u32, O>, n: usize) -> Vec<O>
    where
        O: Send + 'static,
    {
        let start = Instant::now();
        let mut out = Vec::new();
        while out.len() < n && start.elapsed() < Duration::from_secs(5) {
            out.extend(w.results());
            std::thread::sleep(Duration::from_millis(2));
        }
        out
    }

    #[test]
    fn runs_jobs_and_skips_stale_ones() {
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate = Mutex::new(gate_rx);
        let w = Latest::spawn("prueba", None, move |x: u32| {
            if x == 1 {
                // El primer trabajo espera a que lleguen los siguientes.
                let _ = gate.lock().unwrap().recv();
            }
            x * 10
        });
        w.submit(1);
        std::thread::sleep(Duration::from_millis(20));
        w.submit(2);
        w.submit(3);
        gate_tx.send(()).unwrap();
        let out = wait_for(&w, 2);
        assert_eq!(out, vec![10, 30], "el 2 se sustituyó por el 3");
    }
}
