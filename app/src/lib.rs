//! Puente entre el núcleo y la ventana.
//!
//! Aquí no hay lógica de limpieza: solo traducción entre los mensajes del
//! núcleo y los eventos que entiende la interfaz. Todo lo que de verdad toca
//! archivos vive en `mdclean-core`.

mod pump;

use mdclean_core::atomic::{BackupEntry, DatePolicy, Quarantine};
use mdclean_core::engines::exiftool;
use mdclean_core::{detect, Job, Settings};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

/// Lo que la interfaz necesita para pintar una tarjeta recién encolada.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedFile {
    pub id: u64,
    pub path: PathBuf,
    /// Nombre de archivo suelto, que es lo que se muestra.
    pub name: String,
    pub size: u64,
    /// Etiqueta del tipo detectado: `Word`, `JPEG`, `PDF`.
    pub kind: String,
    /// `false` si lo va a atender ExifTool en vez de un motor nativo.
    pub native: bool,
}

/// Ajustes tal como los manda y recibe la interfaz.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSettings {
    pub dates: DatePolicy,
    pub retention_days: u64,
    pub max_size_mb: u64,
}

impl From<&Settings> for UiSettings {
    fn from(s: &Settings) -> Self {
        Self {
            dates: s.dates,
            retention_days: s.retention_days,
            max_size_mb: s.max_size / (1024 * 1024),
        }
    }
}

pub struct AppState {
    settings: Mutex<Settings>,
    quarantine: Quarantine,
    next_id: AtomicU64,
    /// Rutas que llegaron por línea de comandos: «Abrir con», «Enviar a» o
    /// archivos soltados sobre el icono del ejecutable. La interfaz las pide
    /// una vez al arrancar y las encola como si las hubieran arrastrado.
    initial_paths: Mutex<Vec<PathBuf>>,
}

impl AppState {
    fn new() -> std::io::Result<Self> {
        let settings = Settings::default();
        let quarantine = Quarantine::default_location(settings.retention_days)?;

        // Solo lo que exista y sea un archivo: un argumento que no lo sea no
        // es un error, es que no era para nosotros.
        let initial_paths =
            std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();

        Ok(Self {
            settings: Mutex::new(settings),
            quarantine,
            next_id: AtomicU64::new(1),
            initial_paths: Mutex::new(initial_paths),
        })
    }
}

// ------------------------------------------------------------------ comandos

/// Prepara las tarjetas de los archivos soltados, sin tocarlos todavía.
///
/// Se separa de [`start`] a propósito: la interfaz pinta la cola completa de
/// inmediato y el usuario ve qué va a pasar antes de que empiece a pasar.
#[tauri::command]
fn enqueue(paths: Vec<PathBuf>, state: State<'_, AppState>) -> Vec<QueuedFile> {
    paths
        .into_iter()
        .filter(|p| p.is_file())
        .map(|path| {
            let id = state.next_id.fetch_add(1, Ordering::Relaxed);
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            // Si la detección falla aquí, el motor lo volverá a intentar y
            // reportará el error de verdad; para la tarjeta basta "Otro".
            let kind = detect::detect(&path).unwrap_or(detect::Kind::Other);

            QueuedFile {
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string()),
                id,
                path,
                size,
                kind: kind.label().to_string(),
                native: kind.is_native(),
            }
        })
        .collect()
}

/// Arranca la limpieza de la cola. Vuelve en el acto: el trabajo va en hilos
/// aparte y el avance llega por el evento `progress`.
#[tauri::command]
fn start(files: Vec<QueuedFile>, app: AppHandle, state: State<'_, AppState>) {
    let jobs: Vec<Job> =
        files.into_iter().map(|f| Job { id: f.id, path: f.path }).collect();
    if jobs.is_empty() {
        return;
    }

    let settings = state.settings.lock().expect("ajustes envenenados").clone();
    let quarantine = state.quarantine.clone();
    let (tx, rx) = crossbeam_channel::unbounded();

    // El amortiguador agrupa los cambios y los emite cada 16 ms.
    pump::spawn(app, rx);

    std::thread::spawn(move || {
        mdclean_core::run_batch(jobs, settings, quarantine, tx);
    });
}

/// Devuelve un archivo a su estado original desde la cuarentena.
///
/// Se identifica por la ruta del respaldo, no por el id de la tarjeta: el
/// manifiesto es la fuente de verdad y sigue ahí tras cerrar la app, así que
/// restaurar funciona igual en la sesión siguiente.
#[tauri::command]
fn restore(backup: PathBuf, state: State<'_, AppState>) -> Result<(), String> {
    let entries = state.quarantine.entries().map_err(|e| e.to_string())?;
    let entry = entries
        .into_iter()
        .rev()
        .find(|e| e.backup == backup)
        .ok_or_else(|| "ese respaldo no está en el manifiesto".to_string())?;

    state.quarantine.restore(&entry).map_err(|e| e.to_string())
}

/// Lista los respaldos del manifiesto, para la pantalla de cuarentena.
#[tauri::command]
fn backups(state: State<'_, AppState>) -> Result<Vec<BackupEntry>, String> {
    state.quarantine.entries().map_err(|e| e.to_string())
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> UiSettings {
    UiSettings::from(&*state.settings.lock().expect("ajustes envenenados"))
}

#[tauri::command]
fn set_settings(next: UiSettings, state: State<'_, AppState>) {
    let mut settings = state.settings.lock().expect("ajustes envenenados");
    settings.dates = next.dates;
    settings.retention_days = next.retention_days;
    settings.max_size = next.max_size_mb.saturating_mul(1024 * 1024);
}

/// Ruta de la carpeta de cuarentena, para el botón que la abre.
#[tauri::command]
fn quarantine_path(state: State<'_, AppState>) -> PathBuf {
    state.quarantine.root().to_path_buf()
}

/// Rutas recibidas por línea de comandos. Se entregan una sola vez.
#[tauri::command]
fn initial_paths(state: State<'_, AppState>) -> Vec<PathBuf> {
    std::mem::take(&mut *state.initial_paths.lock().expect("rutas iniciales envenenadas"))
}

/// `true` si hay un ExifTool utilizable.
///
/// La interfaz lo consulta para avisar **antes** de empezar cuando en la cola
/// hay formatos sin motor nativo, en vez de dejar que fallen uno a uno.
#[tauri::command]
fn exiftool_ready() -> bool {
    exiftool::available()
}

// ------------------------------------------------------------------- arranque

/// Monta y arranca la aplicación.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // Dónde quedó la copia empaquetada de ExifTool. El núcleo no
            // conoce Tauri, así que la ruta se la tenemos que dar nosotros;
            // si no está, él mismo prueba el PATH y la variable de entorno.
            if let Ok(dir) = app.path().resource_dir() {
                exiftool::set_binary(dir.join("resources/exiftool/exiftool.exe"));
            }

            let state = AppState::new()?;

            // Barrido de arranque: respaldos vencidos y temporales que dejó
            // un cierre a lo bruto. Va aquí y no al salir porque el caso que
            // genera la basura es justo el que no ejecuta código de salida.
            let swept = mdclean_core::startup_sweep(&state.quarantine, &[]);
            if swept.0 > 0 || swept.1 > 0 {
                eprintln!("barrido de arranque: {} respaldos, {} temporales", swept.0, swept.1);
            }

            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            enqueue,
            start,
            restore,
            backups,
            get_settings,
            set_settings,
            quarantine_path,
            exiftool_ready,
            initial_paths
        ])
        .build(tauri::generate_context!())
        .expect("no se pudo arrancar la ventana")
        .run(|_app, event| {
            // Los ExifTool de reserva se quedan vivos entre tandas a
            // propósito. Al salir hay que pedirles que cierren: si no, los
            // mata el sistema, que funciona igual pero deja rastro en el
            // registro de sucesos.
            if matches!(event, tauri::RunEvent::Exit) {
                exiftool::shutdown();
            }
        });
}
