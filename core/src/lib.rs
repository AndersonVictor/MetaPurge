//! Núcleo de LimpiezaMetadatos: detecta, respalda, limpia y reemplaza.
//!
//! Este crate no conoce Tauri. Se puede probar con `cargo test` sin arrancar
//! ninguna ventana, y sirve igual para una interfaz gráfica que para una CLI.
//! La comunicación hacia fuera es un `crossbeam_channel` de [`StateChange`]:
//! quien escuche decide cómo pintarlo.

// Clippy propone `as_chunks` en lugar de `chunks_exact` con tamaño constante.
// `as_chunks` se estabilizó en Rust 1.88, y este crate declara 1.77: cambiarlo
// subiría la versión mínima casi un año a cambio de nada.
#![allow(clippy::chunks_exact_to_as_chunks)]

pub mod ads;
pub mod atomic;
pub mod detect;
pub mod engines;
pub mod lock;
pub mod report;
pub mod wide;

use atomic::{AtomicError, DatePolicy, Quarantine, TempFile};
use crossbeam_channel::Sender;
use report::{CleanReport, FileState, StateChange};
use std::path::{Path, PathBuf};

/// Ajustes de una tanda de limpieza.
#[derive(Debug, Clone)]
pub struct Settings {
    pub dates: DatePolicy,
    /// Por encima de este tamaño el archivo se rechaza en vez de cargarse
    /// en memoria. La ruta en streaming llega en una fase posterior.
    pub max_size: u64,
    /// Días que se conservan los respaldos antes del barrido.
    pub retention_days: u64,
    /// Si `false`, no se respalda. Solo para pruebas: la interfaz no lo
    /// expone, porque sin respaldo no hay botón Restaurar.
    pub backup: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dates: DatePolicy::default(),
            max_size: atomic::DEFAULT_MAX_IN_MEMORY,
            retention_days: 7,
            backup: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CleanError {
    #[error("{0}")]
    Atomic(#[from] AtomicError),
    #[error("{0}")]
    Engine(#[from] engines::EngineError),
    #[error("lo tiene abierto {}", holders.join(", "))]
    Locked { holders: Vec<String> },
    #[error("fallo de E/S: {0}")]
    Io(#[from] std::io::Error),
}

/// Limpia un archivo reemplazándolo en el sitio.
///
/// Atajo de [`clean_file_with_progress`] para quien no necesita ir
/// enterándose de los pasos intermedios.
pub fn clean_file(
    path: &Path,
    settings: &Settings,
    quarantine: &Quarantine,
) -> Result<CleanReport, CleanError> {
    clean_file_with_progress(path, settings, quarantine, &mut |_| {})
}

/// Limpia un archivo informando de cada paso.
///
/// Es la única función que escribe sobre un archivo del usuario, y hace los
/// pasos en el orden que documenta [`atomic`]. Si devuelve `Err`, el original
/// sigue intacto: todo lo que puede fallar ocurre antes del intercambio.
pub fn clean_file_with_progress(
    path: &Path,
    settings: &Settings,
    quarantine: &Quarantine,
    paso: &mut dyn FnMut(FileState),
) -> Result<CleanReport, CleanError> {
    // 1. Barandillas. Nada de E/S destructiva hasta que esto pasa.
    atomic::guard(path, settings.max_size)?;

    // 2. ¿Lo tiene alguien abierto? Sondear antes de respaldar evita copiar
    //    a la cuarentena un archivo que no vamos a poder reemplazar.
    match lock::probe(path) {
        lock::LockStatus::Free => {}
        status @ lock::LockStatus::Locked { .. } => {
            return Err(CleanError::Locked { holders: status.holder_names() });
        }
        lock::LockStatus::Error { code } => {
            return Err(CleanError::Io(std::io::Error::from_raw_os_error(code as i32)));
        }
    }
    // El centinela de Office delata documentos abiertos cuyo bloqueo directo
    // no salta (hojas abiertas en solo lectura, por ejemplo).
    if let Some(sentinel) = lock::office_sentinel(path) {
        let who = lock::holders(&sentinel);
        let names = if who.is_empty() {
            vec!["Microsoft Office".to_string()]
        } else {
            who.iter().map(|h| h.name.clone()).collect()
        };
        return Err(CleanError::Locked { holders: names });
    }

    // 3. Detectar el tipo real por contenido.
    let kind = detect::detect(path)?;

    // 4. Leer el original una sola vez, y limpiar en memoria. El motor no
    //    puede tocar el disco: trabaja sobre `&[u8]` y devuelve `Vec<u8>`.
    paso(FileState::Cleaning { progress: 0.0 });
    let original = std::fs::read(path)?;
    // La extensión es lo único que le dice a ExifTool de qué formato se trata.
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    let cleaned = engines::run_named(kind, &original, ext)?;

    let mut report = cleaned.report;
    report.bytes_before = original.len() as u64;
    report.bytes_after = cleaned.bytes.len() as u64;

    // 5. Si no cambió ni un byte, no hay nada que escribir ni que comprobar.
    //
    //    No es solo velocidad. Un archivo que ya estaba limpio conserva sus
    //    fechas y sus permisos porque nadie lo sustituye, y la cuarentena no
    //    se llena de copias de archivos que nunca se tocaron — que en una
    //    herramienta de privacidad importa: cada respaldo es una copia más de
    //    los datos del usuario viviendo en otro sitio.
    //
    //    Y la comprobación tampoco corresponde: existe para cazar el daño que
    //    podríamos haber hecho nosotros. Sobre unos bytes que no hemos tocado
    //    solo diría si el archivo del usuario ya venía roto, y eso no es
    //    motivo para darle un error por un archivo que no le hemos cambiado.
    if cleaned.bytes != original {
        // 6. Comprobar el resultado con el original todavía intacto. Si el
        //    motor produjo algo roto, el usuario se queda con su archivo
        //    sucio — infinitamente mejor que quedarse con uno ilegible.
        paso(FileState::Verifying);
        engines::verify(kind, &cleaned.bytes)?;

        // 7. El respaldo, justo antes de la primera escritura. De aquí en
        //    adelante hay una copia recuperable del original.
        paso(FileState::BackingUp);
        if settings.backup {
            report.backup = Some(quarantine.backup_bytes(path, &original)?.backup);
        }

        // 8. Temporal en la misma carpeta, con fsync, e intercambio atómico.
        let temp = TempFile::write_beside(path, &cleaned.bytes)?;
        temp.apply_dates(path, settings.dates)?;
        temp.commit(path)?;
    }

    // 9. Los flujos alternos van al final: `ReplaceFileW` copia los del
    //    original al archivo nuevo, así que borrarlos antes no serviría. Se
    //    purgan también cuando el contenido no cambió — el motor no los ve.
    for removed in ads::purge(path) {
        report.push(removed);
    }

    Ok(report)
}

/// Barrido de arranque: respaldos vencidos y temporales huérfanos.
///
/// Un cierre a lo bruto deja `.algo.mdclean-tmp` por las carpetas. Se limpian
/// al arrancar y no al salir, porque precisamente el caso que los genera es
/// el que no llega a ejecutar código de salida.
pub fn startup_sweep(quarantine: &Quarantine, dirs: &[PathBuf]) -> (usize, usize) {
    let backups = quarantine.sweep().unwrap_or(0);
    let temps = dirs.iter().filter_map(|d| atomic::sweep_temps(d).ok()).sum();
    (backups, temps)
}

// ------------------------------------------------------------- orquestación

use crossbeam_channel::{unbounded, Receiver, TryRecvError};
use rayon::prelude::*;
use std::time::{Duration, Instant};

/// Un archivo de la tanda, con el identificador que usa la interfaz.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub path: PathBuf,
}

/// Procesa la tanda completa y va informando por `tx`.
///
/// Los archivos libres se reparten entre todos los núcleos con `rayon`. Los
/// bloqueados salen del pool y pasan a un **único** hilo vigilante: si se
/// quedasen en el pool, un documento abierto en Word ocuparía un núcleo
/// entero durante horas haciendo nada.
pub fn run_batch(
    jobs: Vec<Job>,
    settings: Settings,
    quarantine: Quarantine,
    tx: Sender<StateChange>,
) {
    let (lock_tx, lock_rx) = unbounded::<Job>();

    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| watch_loop(&lock_rx, &settings, &quarantine, &tx));

        jobs.par_iter().for_each(|job| {
            if let Some(locked) = process(job, &settings, &quarantine, &tx) {
                // El vigilante se encarga desde aquí.
                let _ = lock_tx.send(locked);
            }
        });

        // Cerrar el remitente le dice al vigilante que no llegarán más.
        drop(lock_tx);
        let _ = watcher.join();
    });
}

/// Limpia un archivo e informa de cada transición.
///
/// Devuelve `Some(job)` si el archivo está bloqueado, para que el llamante lo
/// pase al vigilante.
fn process(
    job: &Job,
    settings: &Settings,
    quarantine: &Quarantine,
    tx: &Sender<StateChange>,
) -> Option<Job> {
    let send = |state| {
        let _ = tx.send(StateChange { id: job.id, state });
    };

    send(FileState::Detecting);

    // Los pasos intermedios se reenvían tal cual: son los que hacen que la
    // tarjeta muestre el barrido en vez de saltar de «en cola» a «limpio».
    let mut avisar = |state| {
        let _ = tx.send(StateChange { id: job.id, state });
    };

    match clean_file_with_progress(&job.path, settings, quarantine, &mut avisar) {
        Ok(report) => {
            send(FileState::Clean { report: Box::new(report) });
            None
        }
        Err(CleanError::Locked { holders }) => {
            send(FileState::Locked { holders });
            Some(job.clone())
        }
        Err(err) => {
            send(FileState::Error { message: err.to_string() });
            None
        }
    }
}

/// Un archivo esperando a que lo liberen.
struct Pending {
    job: Job,
    backoff: lock::Backoff,
    /// Cuándo toca volver a sondear.
    next_at: Instant,
    attempts: u32,
}

/// Hilo vigilante: resondea los archivos bloqueados hasta que se liberan.
///
/// Combina dos señales. El `notify` sobre la carpeta padre despierta en
/// cuanto Word escribe o borra su archivo centinela, que es el momento exacto
/// en que el documento se cierra; el resondeo con retroceso exponencial es la
/// red por si el evento no llega (carpetas de red, OneDrive). Sin el primero
/// la limpieza tardaría hasta 2 s en notarse; sin el segundo podría no
/// ocurrir nunca.
fn watch_loop(
    rx: &Receiver<Job>,
    settings: &Settings,
    quarantine: &Quarantine,
    tx: &Sender<StateChange>,
) {
    let mut pending: Vec<Pending> = Vec::new();
    let mut open = true;

    let (fs_tx, fs_rx) = unbounded::<()>();
    let mut watcher = make_fs_watcher(fs_tx);

    while open || !pending.is_empty() {
        // 1. Recoger los recién bloqueados sin bloquearnos.
        loop {
            match rx.try_recv() {
                Ok(job) => {
                    if let Some(parent) = job.path.parent() {
                        watch_dir(&mut watcher, parent);
                    }
                    let holders = lock::probe(&job.path).holder_names();
                    let _ = tx.send(StateChange {
                        id: job.id,
                        state: FileState::Watching { holders, attempts: 0 },
                    });
                    pending.push(Pending {
                        job,
                        backoff: lock::Backoff::default(),
                        next_at: Instant::now() + Duration::from_millis(250),
                        attempts: 0,
                    });
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    open = false;
                    break;
                }
            }
        }

        if pending.is_empty() {
            if !open {
                break;
            }
            // Nada que vigilar: esperamos a que llegue trabajo.
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(job) => {
                    let _ = rx; // el siguiente ciclo lo recogerá
                    pending.push(Pending {
                        job,
                        backoff: lock::Backoff::default(),
                        next_at: Instant::now(),
                        attempts: 0,
                    });
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => open = false,
            }
            continue;
        }

        // 2. Dormir hasta el próximo sondeo, o hasta que la carpeta cambie.
        let now = Instant::now();
        let wait = pending
            .iter()
            .map(|p| p.next_at.saturating_duration_since(now))
            .min()
            .unwrap_or(Duration::from_millis(250));

        if fs_rx.recv_timeout(wait).is_ok() {
            // Algo cambió en la carpeta: el archivo puede haberse liberado
            // ahora mismo, así que volvemos al intervalo corto.
            for p in &mut pending {
                p.backoff.reset();
                p.next_at = Instant::now();
            }
            // Vaciar los eventos acumulados: una ráfaga de 50 cambios no
            // debe provocar 50 rondas de sondeo.
            while fs_rx.try_recv().is_ok() {}
        }

        // 3. Resondear los que les toca.
        let now = Instant::now();
        pending.retain_mut(|p| {
            if p.next_at > now {
                return true;
            }
            p.attempts += 1;

            match clean_file(&p.job.path, settings, quarantine) {
                Ok(report) => {
                    let _ = tx.send(StateChange {
                        id: p.job.id,
                        state: FileState::Clean { report: Box::new(report) },
                    });
                    false
                }
                Err(CleanError::Locked { holders }) => {
                    p.next_at = now + p.backoff.next_delay();
                    let _ = tx.send(StateChange {
                        id: p.job.id,
                        state: FileState::Watching { holders, attempts: p.attempts },
                    });
                    true
                }
                Err(err) => {
                    let _ = tx.send(StateChange {
                        id: p.job.id,
                        state: FileState::Error { message: err.to_string() },
                    });
                    false
                }
            }
        });
    }
}

/// Crea el observador del sistema de archivos. Si falla, seguimos solo con el
/// resondeo: más lento, pero funciona igual.
fn make_fs_watcher(fs_tx: Sender<()>) -> Option<notify::RecommendedWatcher> {
    notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if res.is_ok() {
            let _ = fs_tx.send(());
        }
    })
    .ok()
}

/// Añade una carpeta al observador. Repetir la misma carpeta es inocuo.
fn watch_dir(watcher: &mut Option<notify::RecommendedWatcher>, dir: &Path) {
    use notify::Watcher;
    if let Some(w) = watcher {
        let _ = w.watch(dir, notify::RecursiveMode::NonRecursive);
    }
}
