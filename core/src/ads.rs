//! Flujos de datos alternos (ADS) de NTFS.
//!
//! Un archivo descargado de internet arrastra `:Zone.Identifier`, un flujo
//! oculto que guarda la URL exacta de origen y el host de referencia. No
//! aparece en ninguna propiedad del archivo, ningún visor de metadatos
//! corriente lo muestra, y sobrevive a cualquier limpieza de EXIF o de
//! `docProps`. Para una limpieza forense hay que borrarlo explícitamente.
//!
//! Importante: `ReplaceFileW` **copia los flujos alternos del archivo
//! original al de reemplazo**. Es decir, el intercambio atómico reintroduce
//! el Zone.Identifier que acabábamos de dejar fuera. Por eso el borrado va
//! *después* del intercambio, nunca antes.

use crate::report::RemovedField;
use crate::wide::{from_wide_fixed, to_wide, to_wide_path};
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    DeleteFileW, FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
    WIN32_FIND_STREAM_DATA,
};

/// Un flujo alterno encontrado en el archivo.
#[derive(Debug, Clone)]
pub struct Stream {
    /// Nombre tal cual lo devuelve Win32: `:Zone.Identifier:$DATA`.
    pub raw_name: String,
    pub size: i64,
}

impl Stream {
    /// Nombre limpio sin los adornos de Win32: `Zone.Identifier`.
    pub fn name(&self) -> &str {
        self.raw_name.trim_start_matches(':').trim_end_matches(":$DATA")
    }
}

/// Enumera los flujos alternos del archivo, excluyendo el flujo principal.
///
/// El flujo de datos normal se llama `::$DATA` y no es un ADS: lo filtramos.
pub fn list(path: &Path) -> Vec<Stream> {
    let wide = to_wide_path(path);
    let mut data = WIN32_FIND_STREAM_DATA::default();

    // SAFETY: `wide` está terminado en NUL y vive durante toda la llamada;
    // `data` es un struct válido del tamaño que espera FindStreamInfoStandard.
    let handle = unsafe {
        FindFirstStreamW(
            PCWSTR(wide.as_ptr()),
            FindStreamInfoStandard,
            &mut data as *mut _ as *mut core::ffi::c_void,
            None,
        )
    };

    let Ok(handle) = handle else { return Vec::new() };
    if handle == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    // A partir de aquí el handle debe cerrarse en todas las salidas.
    let guard = FindGuard(handle);

    let mut streams = Vec::new();
    loop {
        let raw_name = from_wide_fixed(&data.cStreamName);
        if raw_name != "::$DATA" && !raw_name.is_empty() {
            streams.push(Stream { raw_name, size: data.StreamSize });
        }
        // SAFETY: handle válido (lo mantiene `guard`) y `data` sigue vivo.
        if unsafe { FindNextStreamW(guard.0, &mut data as *mut _ as *mut core::ffi::c_void) }
            .is_err()
        {
            break;
        }
    }
    streams
}

/// Borra todos los flujos alternos del archivo y describe lo eliminado.
///
/// Se llama **después** del intercambio atómico, porque `ReplaceFileW`
/// reintroduce los flujos del original.
pub fn purge(path: &Path) -> Vec<RemovedField> {
    let mut removed = Vec::new();

    for stream in list(path) {
        let name = stream.name().to_string();
        // El valor del Zone.Identifier es texto INI y contiene la URL de
        // descarga: merece la pena mostrárselo al usuario.
        let previous = if name.eq_ignore_ascii_case("Zone.Identifier") {
            read_zone_url(path, &stream.raw_name)
        } else {
            None
        };

        if delete_stream(path, &stream.raw_name) {
            removed.push(match previous {
                Some(url) => RemovedField::with_value(
                    "Origen de descarga",
                    format!("flujo NTFS {name}"),
                    url,
                ),
                None => RemovedField::new(
                    format!("Flujo alterno «{name}»"),
                    format!("{} bytes", stream.size),
                ),
            });
        }
    }
    removed
}

/// Borra un flujo concreto. `DeleteFileW` sobre `ruta:flujo` borra solo el
/// flujo, no el archivo — siempre que el nombre del flujo no esté vacío.
fn delete_stream(path: &Path, raw_name: &str) -> bool {
    if raw_name.is_empty() || raw_name == "::$DATA" {
        return false;
    }
    let target = format!("{}{}", path.display(), raw_name);
    let wide = to_wide(std::ffi::OsStr::new(&target));
    // SAFETY: `wide` está terminado en NUL y vive durante la llamada.
    unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) }.is_ok()
}

/// Extrae la URL de origen del contenido INI del Zone.Identifier.
fn read_zone_url(path: &Path, raw_name: &str) -> Option<String> {
    let target = format!("{}{}", path.display(), raw_name);
    let content = std::fs::read_to_string(target).ok()?;
    content
        .lines()
        .find_map(|l| l.strip_prefix("HostUrl=").or_else(|| l.strip_prefix("ReferrerUrl=")))
        .map(|u| u.trim().to_string())
}

/// Cierra el handle de búsqueda aunque salgamos por un camino de error.
struct FindGuard(HANDLE);

impl Drop for FindGuard {
    fn drop(&mut self) {
        // SAFETY: el handle vino de FindFirstStreamW y no se ha cerrado antes.
        let _ = unsafe { FindClose(self.0) };
    }
}
