//! Reemplazo en el sitio con red de seguridad.
//!
//! El orden de operaciones es la única cosa que impide perder archivos del
//! usuario, así que está fijado aquí y no se decide en ningún otro módulo:
//!
//! 1. Barandillas (enlaces, rutas de sistema, tamaño).
//! 2. Leer el original una vez. Hasta aquí no se ha escrito nada.
//! 3. Respaldo a cuarentena, con SHA-256 y entrada en el manifiesto.
//! 4. Escribir el resultado en un temporal **del mismo volumen**.
//! 5. `fsync` del temporal — si hay un corte aquí, el original está intacto.
//! 6. `ReplaceFileW` (atómico, conserva ACL y fecha de creación).
//! 7. Borrar los flujos alternos que `ReplaceFileW` acaba de reintroducir.
//!
//! Lo que el orden garantiza es que **el respaldo existe antes de la primera
//! escritura**. Los pasos 1 y 2 no tocan el disco del usuario, así que da
//! igual que vayan delante; y si resulta que el archivo ya estaba limpio, los
//! pasos 3 a 6 no llegan a ocurrir.

use crate::wide::to_wide_path;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, FileTimes};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    REPLACEFILE_IGNORE_ACL_ERRORS, REPLACEFILE_IGNORE_MERGE_ERRORS,
};

/// Límite por defecto antes de exigir la ruta en streaming: 2 GiB.
pub const DEFAULT_MAX_IN_MEMORY: u64 = 2 * 1024 * 1024 * 1024;

/// Sufijo del temporal. Empieza por punto para que quede discreto.
const TMP_SUFFIX: &str = ".mdclean-tmp";

#[derive(Debug, thiserror::Error)]
pub enum AtomicError {
    #[error("es un enlace simbólico o punto de reanálisis; se omite por seguridad")]
    ReparsePoint,
    #[error("está en una carpeta protegida del sistema")]
    SystemPath,
    #[error("ocupa {size} bytes, por encima del límite de {limit}")]
    TooLarge { size: u64, limit: u64 },
    #[error("no es un archivo regular")]
    NotAFile,
    #[error("fallo de E/S: {0}")]
    Io(#[from] io::Error),
}

/// Qué hacer con las fechas del archivo tras limpiarlo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DatePolicy {
    /// Por defecto: la fecha pasa a ser «ahora». Coherente con el modo
    /// forense — conservar la fecha original es conservar un metadato.
    #[default]
    NormalizeToNow,
    /// Conserva las fechas originales. Útil si el usuario ordena por fecha.
    Preserve,
}

// ---------------------------------------------------------------- barandillas

/// Comprueba que el archivo se puede reemplazar sin riesgo.
///
/// Se ejecuta antes de tocar nada. Rechazar es siempre preferible a
/// reescribir algo que no entendemos.
pub fn guard(path: &Path, max_size: u64) -> Result<u64, AtomicError> {
    // `symlink_metadata` no sigue el enlace: es justo lo que queremos saber.
    let meta = fs::symlink_metadata(path)?;

    if meta.file_type().is_symlink() {
        return Err(AtomicError::ReparsePoint);
    }
    if !meta.is_file() {
        return Err(AtomicError::NotAFile);
    }

    // Un punto de reanálisis (unión de directorio, marcador de OneDrive
    // "solo en la nube") no es un symlink para Rust pero sí redirige la E/S.
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(AtomicError::ReparsePoint);
        }
    }

    if is_system_path(path) {
        return Err(AtomicError::SystemPath);
    }

    let size = meta.len();
    if size > max_size {
        return Err(AtomicError::TooLarge { size, limit: max_size });
    }
    Ok(size)
}

/// `true` si la ruta cae dentro de una carpeta que no debemos reescribir.
///
/// No es una medida contra un atacante (quien elige los archivos es el propio
/// usuario), sino contra un arrastre accidental de media carpeta `Windows`.
fn is_system_path(path: &Path) -> bool {
    // Comparar componente a componente en vez de buscar subcadenas: así no
    // dependemos de qué separador trae la ruta, y una carpeta del usuario
    // llamada "mis programas" no cuela por coincidencia parcial.
    const PROTECTED: [&str; 5] =
        ["windows", "program files", "program files (x86)", "programdata", "$recycle.bin"];

    path.components().any(|component| {
        let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
        PROTECTED.contains(&name.as_str())
    })
}

// ----------------------------------------------------------------- cuarentena

/// Entrada del manifiesto de cuarentena, una línea JSON por archivo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupEntry {
    /// Ruta original, para el botón Restaurar.
    pub original: PathBuf,
    /// Copia dentro de la cuarentena.
    pub backup: PathBuf,
    /// SHA-256 del original: detecta si la copia se corrompió.
    pub sha256: String,
    pub size: u64,
    /// Momento del respaldo, en segundos Unix.
    pub at: u64,
}

/// Carpeta de respaldos con barrido por retención.
#[derive(Debug, Clone)]
pub struct Quarantine {
    root: PathBuf,
    retention_days: u64,
}

impl Quarantine {
    /// Cuarentena en `%LOCALAPPDATA%\LimpiezaMetadatos\quarantine`.
    pub fn default_location(retention_days: u64) -> io::Result<Self> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("falta la variable LOCALAPPDATA"))?;
        Ok(Self::at(base.join("LimpiezaMetadatos").join("quarantine"), retention_days))
    }

    pub fn at(root: PathBuf, retention_days: u64) -> Self {
        Self { root, retention_days }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Copia el archivo a la cuarentena y registra la entrada.
    ///
    /// El hash se calcula leyendo el original en bloques, sin cargarlo entero
    /// en memoria: un respaldo no debería duplicar el pico de RAM del motor.
    /// Quien ya tenga los bytes a mano debería usar [`Self::backup_bytes`].
    pub fn backup(&self, original: &Path) -> io::Result<BackupEntry> {
        let (sha256, size) = hash_file(original)?;
        self.store(original, sha256, size, &mut |destino| {
            fs::copy(original, destino).map(|_| ())
        })
    }

    /// Respalda un archivo cuyos bytes ya están en memoria.
    ///
    /// Es el camino que usa la limpieza, y ahorra dos lecturas completas del
    /// disco por archivo: el original ya se leyó entero para pasárselo al
    /// motor, así que el hash se calcula sobre esos bytes y la copia se
    /// escribe desde ellos en vez de volver al archivo dos veces más.
    ///
    /// Tiene además una propiedad que la versión en flujo no puede dar: el
    /// respaldo queda byte a byte igual a **lo que se limpió**, que no es lo
    /// mismo que igual a lo que hay en el disco ahora. Entre una lectura y la
    /// siguiente, otro programa puede haber escrito encima.
    pub fn backup_bytes(&self, original: &Path, bytes: &[u8]) -> io::Result<BackupEntry> {
        let sha256 = hash_bytes(bytes);
        self.store(original, sha256, bytes.len() as u64, &mut |destino| {
            fs::write(destino, bytes)
        })
    }

    /// Parte común de los dos respaldos: nombre, copia y manifiesto.
    fn store(
        &self,
        original: &Path,
        sha256: String,
        size: u64,
        escribir: &mut dyn FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<BackupEntry> {
        let dir = self.root.join(day_string(now_secs()));
        fs::create_dir_all(&dir)?;

        // Prefijo del hash + nombre: evita colisiones entre dos archivos
        // distintos con el mismo nombre, y deja el nombre legible.
        let name = original.file_name().unwrap_or_else(|| std::ffi::OsStr::new("sin-nombre"));
        let backup = dir.join(format!("{}-{}", &sha256[..16], name.to_string_lossy()));

        // Si ya existe un respaldo con el mismo hash y nombre, el contenido es
        // idéntico: no hace falta volver a copiarlo.
        if !backup.exists() {
            escribir(&backup)?;
        }

        let entry =
            BackupEntry { original: original.to_path_buf(), backup, sha256, size, at: now_secs() };
        self.append_manifest(&entry)?;
        Ok(entry)
    }

    /// Devuelve el original a su sitio desde el respaldo.
    pub fn restore(&self, entry: &BackupEntry) -> io::Result<()> {
        // Verificar el hash antes de restaurar: si el respaldo se corrompió,
        // restaurarlo sería cambiar un archivo limpio por uno roto.
        let (sha256, _) = hash_file(&entry.backup)?;
        if sha256 != entry.sha256 {
            return Err(io::Error::other("el respaldo no coincide con su hash; no se restaura"));
        }
        if let Some(parent) = entry.original.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&entry.backup, &entry.original)?;
        Ok(())
    }

    /// Añade una línea al manifiesto. El formato JSONL es resistente a
    /// cortes: una línea a medias no invalida las anteriores.
    fn append_manifest(&self, entry: &BackupEntry) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let mut line = serde_json::to_string(entry).map_err(io::Error::other)?;
        line.push('\n');
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("manifest.jsonl"))?;
        f.write_all(line.as_bytes())
    }

    /// Lee el manifiesto completo, saltando líneas corruptas.
    pub fn entries(&self) -> io::Result<Vec<BackupEntry>> {
        let path = self.root.join("manifest.jsonl");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let content = fs::read_to_string(path)?;
        Ok(content.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
    }

    /// Borra las carpetas de días por encima de la retención.
    ///
    /// Agrupar los respaldos por día hace el barrido trivial: basta comparar
    /// el nombre de la carpeta, sin consultar fechas al sistema de archivos.
    pub fn sweep(&self) -> io::Result<usize> {
        if !self.root.exists() {
            return Ok(0);
        }
        let cutoff_day = day_string(now_secs().saturating_sub(self.retention_days * 86_400));

        let mut removed = 0;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            // Con AAAA-MM-DD, el orden lexicográfico es el cronológico.
            if name.len() == 10 && name < cutoff_day {
                fs::remove_dir_all(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

// ------------------------------------------------------------------ temporales

/// Temporal hermano del original, borrado al soltarse si no se confirmó.
///
/// Debe estar en la **misma carpeta** que el original, no en `%TEMP%`: el
/// intercambio solo es atómico dentro del mismo volumen, y `%TEMP%` puede
/// estar en otro disco.
pub struct TempFile {
    path: PathBuf,
    committed: bool,
}

impl TempFile {
    /// Crea el temporal junto a `original` y escribe `contents`.
    ///
    /// Hace `sync_all` antes de devolver: a partir de ese punto los bytes
    /// están en el disco y no solo en la caché de escritura, que es lo que
    /// hace seguro el intercambio posterior.
    pub fn write_beside(original: &Path, contents: &[u8]) -> io::Result<Self> {
        let path = temp_path_for(original);
        let mut file = File::create(&path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(Self { path, committed: false })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Aplica la política de fechas sobre el temporal, antes del intercambio.
    pub fn apply_dates(&self, original: &Path, policy: DatePolicy) -> io::Result<()> {
        if policy == DatePolicy::NormalizeToNow {
            // El temporal ya nació con la fecha de ahora.
            return Ok(());
        }
        let meta = fs::metadata(original)?;
        let mut times = FileTimes::new();
        if let Ok(accessed) = meta.accessed() {
            times = times.set_accessed(accessed);
        }
        if let Ok(modified) = meta.modified() {
            times = times.set_modified(modified);
        }
        File::options().write(true).open(&self.path)?.set_times(times)
    }

    /// Intercambia el temporal por el original. Consume `self`: después de
    /// esto el temporal ya no existe y no hay nada que limpiar.
    pub fn commit(mut self, original: &Path) -> Result<(), AtomicError> {
        replace_in_place(original, &self.path)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.committed {
            // Un fallo aquí solo deja basura; el barrido de arranque la pilla.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// `carpeta/.nombre.ext.mdclean-tmp`
fn temp_path_for(original: &Path) -> PathBuf {
    let dir = original.parent().unwrap_or_else(|| Path::new("."));
    let name = original.file_name().unwrap_or_else(|| std::ffi::OsStr::new("x"));
    dir.join(format!(".{}{}", name.to_string_lossy(), TMP_SUFFIX))
}

/// Borra los temporales huérfanos que dejó un cierre a lo bruto.
pub fn sweep_temps(dir: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') && name.ends_with(TMP_SUFFIX) && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

// ------------------------------------------------------------------ intercambio

/// Sustituye `original` por `replacement` de forma atómica.
///
/// `ReplaceFileW` es la llamada correcta en Windows porque conserva la fecha
/// de creación y las ACL del archivo que sustituye — un `MoveFileExW` pelado
/// las perdería, y el archivo limpio aparecería como "creado ahora" con
/// permisos heredados de la carpeta. Si falla (algunos sistemas de archivos
/// de red no la implementan), caemos a `MoveFileExW`, que sigue siendo
/// atómico aunque pierda esos atributos.
pub fn replace_in_place(original: &Path, replacement: &Path) -> Result<(), AtomicError> {
    let dst = to_wide_path(original);
    let src = to_wide_path(replacement);

    // SAFETY: ambas cadenas terminan en NUL y viven durante la llamada;
    // los dos últimos parámetros son reservados y deben ir nulos.
    let result = unsafe {
        ReplaceFileW(
            PCWSTR(dst.as_ptr()),
            PCWSTR(src.as_ptr()),
            PCWSTR::null(),
            // IGNORE_MERGE_ERRORS: no abortamos porque no se puedan fusionar
            // atributos secundarios. IGNORE_ACL_ERRORS: si no se pueden
            // copiar las ACL, el archivo hereda las de la carpeta, que es el
            // comportamiento normal de cualquier archivo nuevo ahí.
            REPLACEFILE_IGNORE_MERGE_ERRORS | REPLACEFILE_IGNORE_ACL_ERRORS,
            None,
            None,
        )
    };

    if result.is_ok() {
        return Ok(());
    }

    // SAFETY: igual que arriba.
    unsafe {
        MoveFileExW(
            PCWSTR(src.as_ptr()),
            PCWSTR(dst.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| AtomicError::Io(io::Error::from_raw_os_error(e.code().0)))
}

// -------------------------------------------------------------------- utilidad

/// SHA-256 de unos bytes que ya están en memoria.
fn hash_bytes(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes))
}

/// SHA-256 del archivo, leído en bloques de 64 KiB.
fn hash_file(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }

    Ok((hex(hasher.finalize()), total))
}

/// Digest a hexadecimal minúscula.
fn hex(digest: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `AAAA-MM-DD` a partir de segundos Unix, en UTC.
///
/// Implementado a mano (algoritmo de días civiles de Howard Hinnant) para no
/// arrastrar `chrono` al núcleo: el nombre de una carpeta de respaldos no
/// justifica una dependencia más.
fn day_string(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe as i64 + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}
