//! Conversión de rutas de Rust a cadenas anchas de Win32.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// Convierte a UTF-16 terminado en NUL, listo para `PCWSTR`.
pub fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Como [`to_wide`], pero añade el prefijo `\?\` para rutas largas.
///
/// Sin este prefijo, Win32 corta en MAX_PATH (260 caracteres) y
/// `ReplaceFileW` falla con rutas profundas — justo las que genera OneDrive
/// con carpetas sincronizadas anidadas. Solo se aplica a rutas absolutas y
/// sin componentes relativos, que es la condición que exige Win32: el prefijo
/// desactiva toda normalización, así que un `..` dentro dejaría de resolverse.
pub fn to_wide_path(path: &Path) -> Vec<u16> {
    let s = path.as_os_str();

    let needs_prefix = s.len() > 240
        && path.is_absolute()
        && !path.to_string_lossy().starts_with(r"\?\")
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir));

    if needs_prefix {
        let mut wide: Vec<u16> = r"\?\".encode_utf16().collect();
        wide.extend(s.encode_wide());
        wide.push(0);
        wide
    } else {
        to_wide(s)
    }
}

/// Lee una cadena ancha de longitud fija (campo de struct Win32) hasta el NUL.
pub fn from_wide_fixed(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
