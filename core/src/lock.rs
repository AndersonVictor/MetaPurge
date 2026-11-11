//! Detección de archivos abiertos por otro programa, y espera a que se liberen.
//!
//! La regla de oro de este módulo: **nunca matamos un proceso**. Si el usuario
//! tiene un informe abierto en Word con cambios sin guardar, cerrarle Word a
//! la fuerza le destruye su trabajo — un daño mucho peor que dejar un archivo
//! sin limpiar. Así que avisamos nombrando el programa, vigilamos, y limpiamos
//! en cuanto el archivo quede libre.

use crate::wide::{from_wide_fixed, to_wide_path};
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, ERROR_SUCCESS,
    ERROR_MORE_DATA,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::RestartManager::{
    RmEndSession, RmGetList, RmRegisterResources, RmStartSession, CCH_RM_SESSION_KEY,
    RM_PROCESS_INFO,
};

/// `CreateFileW` toma los derechos de acceso como `u32` pelado, así que
/// usamos los valores crudos en vez de los envoltorios tipados.
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// Quién tiene el archivo abierto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// Nombre del proceso o de la aplicación: `WINWORD.EXE`, `Microsoft Word`.
    pub name: String,
    pub pid: u32,
}

/// Resultado de sondear un archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockStatus {
    /// Se puede abrir en exclusiva: libre para reemplazar.
    Free,
    /// Otro programa lo tiene. `holders` puede venir vacío si el Restart
    /// Manager no supo identificar a nadie (pasa con bloqueos de red).
    Locked { holders: Vec<Holder> },
    /// No se pudo sondear por un motivo distinto a un bloqueo.
    Error { code: u32 },
}

impl LockStatus {
    /// Nombres de los programas, para pintarlos en la tarjeta.
    pub fn holder_names(&self) -> Vec<String> {
        match self {
            LockStatus::Locked { holders } if !holders.is_empty() => {
                holders.iter().map(|h| h.name.clone()).collect()
            }
            LockStatus::Locked { .. } => vec!["otro programa".to_string()],
            _ => Vec::new(),
        }
    }
}

/// Sondea si el archivo está libre para reemplazarse.
///
/// Abrir con `dwShareMode = 0` pide acceso exclusivo: es exactamente la
/// condición que necesita `ReplaceFileW`, así que un sondeo que pasa predice
/// un intercambio que funciona. Comprobar atributos de solo-lectura o pedir
/// permisos no sirve: lo que falla es la compartición.
pub fn probe(path: &Path) -> LockStatus {
    let wide = to_wide_path(path);

    // SAFETY: `wide` termina en NUL y vive durante la llamada. El handle, si
    // se obtiene, se cierra justo después.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };

    match handle {
        Ok(h) => {
            // SAFETY: handle recién obtenido y no cerrado antes.
            let _ = unsafe { CloseHandle(h) };
            LockStatus::Free
        }
        Err(_) => {
            // SAFETY: lectura de un valor por hilo, sin punteros.
            let code = unsafe { GetLastError() };
            if code == ERROR_SHARING_VIOLATION || code == ERROR_LOCK_VIOLATION {
                LockStatus::Locked { holders: holders(path) }
            } else {
                LockStatus::Error { code: code.0 }
            }
        }
    }
}

/// Comprueba el archivo centinela de Office (`~$informe.docx`).
///
/// Office crea ese archivo oculto mientras tiene un documento abierto, y
/// delata el caso en que el documento está abierto pero el bloqueo directo no
/// salta — por ejemplo con un `.xlsx` abierto en modo solo lectura. Devuelve
/// la ruta del centinela si existe.
pub fn office_sentinel(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().to_string();
    // El centinela recorta el nombre a 8.3 cuando es largo, pero el caso
    // habitual es el prefijo directo.
    let sentinel = path.with_file_name(format!("~${name}"));
    sentinel.exists().then_some(sentinel)
}

/// Pregunta al Restart Manager quién tiene el archivo abierto.
///
/// Es la misma API que usa el instalador de Windows para decirte «cierre
/// Word antes de continuar», así que da nombres de aplicación de verdad y no
/// solo PIDs. Si falla en cualquier punto devolvemos una lista vacía: saber
/// que está bloqueado ya es útil aunque no sepamos por quién.
pub fn holders(path: &Path) -> Vec<Holder> {
    let mut session: u32 = 0;
    // La clave de sesión necesita CCH_RM_SESSION_KEY caracteres más el NUL.
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];

    // SAFETY: `key` tiene el tamaño que documenta la API y `session` es un
    // u32 válido de salida.
    let started = unsafe { RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())) };
    if started != ERROR_SUCCESS {
        return Vec::new();
    }
    // A partir de aquí la sesión debe cerrarse por todos los caminos.
    let _session = SessionGuard(session);

    let wide = to_wide_path(path);
    let resources = [PCWSTR(wide.as_ptr())];

    // SAFETY: `resources` apunta a `wide`, que vive hasta el final de la
    // función; el registro no retiene el puntero más allá de la llamada.
    let registered = unsafe { RmRegisterResources(session, Some(&resources), None, None) };
    if registered != ERROR_SUCCESS {
        return Vec::new();
    }

    // Protocolo de dos pasos: la primera llamada sin búfer dice cuántos
    // procesos hay; la segunda los escribe. Entre ambas la lista puede
    // crecer (alguien abre el archivo justo ahora), así que pedimos un poco
    // de holgura y toleramos ERROR_MORE_DATA.
    let mut needed: u32 = 0;
    let mut count: u32 = 0;
    let mut reasons: u32 = 0;

    // SAFETY: punteros a variables locales vivas; `rgaffectedapps` nulo es
    // el modo "solo dime cuántos" que documenta la API.
    let probe = unsafe { RmGetList(session, &mut needed, &mut count, None, &mut reasons) };
    if probe != ERROR_SUCCESS && probe != ERROR_MORE_DATA {
        return Vec::new();
    }
    if needed == 0 {
        return Vec::new();
    }

    let mut infos = vec![RM_PROCESS_INFO::default(); needed as usize + 4];
    count = infos.len() as u32;

    // SAFETY: `infos` tiene al menos `count` elementos inicializados a cero.
    let got = unsafe {
        RmGetList(session, &mut needed, &mut count, Some(infos.as_mut_ptr()), &mut reasons)
    };
    if got != ERROR_SUCCESS {
        return Vec::new();
    }

    infos
        .iter()
        .take(count as usize)
        .map(|info| {
            let name = from_wide_fixed(&info.strAppName);
            Holder {
                name: if name.is_empty() { format!("PID {}", info.Process.dwProcessId) } else { name },
                pid: info.Process.dwProcessId,
            }
        })
        .collect()
}

/// Cierra la sesión del Restart Manager en cualquier camino de salida.
struct SessionGuard(u32);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // SAFETY: la sesión se abrió con RmStartSession y no se cerró antes.
        unsafe {
            let _ = RmEndSession(self.0);
        }
    }
}

// --------------------------------------------------------------- vigilancia

/// Retroceso exponencial para el resondeo, de 250 ms a 2 s.
///
/// Un archivo abierto en Word puede estarlo horas. Sondear cada 250 ms todo
/// ese tiempo es gastar E/S para nada, así que la espera crece hasta un techo
/// de 2 s — suficientemente rápido para que al cerrar Word la limpieza
/// parezca instantánea.
#[derive(Debug, Clone)]
pub struct Backoff {
    current: Duration,
    max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { current: Duration::from_millis(250), max: Duration::from_secs(2) }
    }
}

impl Backoff {
    /// Devuelve la espera actual y la duplica para la siguiente.
    pub fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.current = (self.current * 2).min(self.max);
        delay
    }

    /// Vuelve al intervalo corto, tras un cambio en la carpeta.
    pub fn reset(&mut self) {
        self.current = Duration::from_millis(250);
    }
}
