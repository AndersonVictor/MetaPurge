//! Amortiguador de eventos hacia la interfaz.
//!
//! El núcleo emite un cambio de estado por cada transición de cada archivo.
//! Con 500 archivos eso son miles de mensajes, y mandar cada uno por IPC a la
//! WebView congela la ventana: el coste no está en el dato, está en cruzar la
//! frontera. Así que se agrupan.
//!
//! El amortiguador hace dos cosas, y la segunda es la que de verdad importa:
//!
//! 1. Emite como mucho un evento cada 16 ms (un fotograma a 60 Hz).
//! 2. **Colapsa por archivo**: si un archivo pasó por `Detecting`,
//!    `BackingUp` y `Cleaning` dentro del mismo fotograma, solo viaja el
//!    último estado. La interfaz solo puede pintar uno, los intermedios no
//!    se verían. Así el lote nunca supera el número de archivos vivos, por
//!    muchas transiciones que ocurran.

use crossbeam_channel::{Receiver, RecvTimeoutError};
use mdclean_core::report::StateChange;
use std::collections::HashMap;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// Un fotograma a 60 Hz.
const FRAME: Duration = Duration::from_millis(16);

/// Arranca el hilo que vacía `rx` y emite el evento `progress`.
pub fn spawn(app: AppHandle, rx: Receiver<StateChange>) {
    std::thread::spawn(move || {
        // Clave = id del archivo, así el último estado sobrescribe al previo.
        let mut lote: HashMap<u64, StateChange> = HashMap::new();

        loop {
            match rx.recv_timeout(FRAME) {
                Ok(change) => {
                    lote.insert(change.id, change);
                    // Seguir vaciando sin dormir: si el núcleo va a tope,
                    // queremos llevarnos todo lo que haya listo de una vez.
                    while let Ok(next) = rx.try_recv() {
                        lote.insert(next.id, next);
                    }
                    emit(&app, &mut lote);
                }
                Err(RecvTimeoutError::Timeout) => emit(&app, &mut lote),
                Err(RecvTimeoutError::Disconnected) => {
                    // La tanda terminó: mandamos lo que quede y avisamos.
                    emit(&app, &mut lote);
                    let _ = app.emit("batch-done", ());
                    break;
                }
            }
        }
    });
}

fn emit(app: &AppHandle, lote: &mut HashMap<u64, StateChange>) {
    if lote.is_empty() {
        return;
    }
    let cambios: Vec<StateChange> = lote.drain().map(|(_, c)| c).collect();
    let _ = app.emit("progress", cambios);
}
