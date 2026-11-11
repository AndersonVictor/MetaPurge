//! Tipos de resultado: qué se borró de cada archivo y en qué estado quedó.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Un campo de metadatos que se eliminó, con su valor anterior.
///
/// Guardamos el valor para poder mostrarle al usuario *qué* estaba filtrando
/// su archivo. Es la diferencia entre "18 campos borrados" y
/// "borrado: GPS 40.4168,-3.7038".
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedField {
    /// Nombre legible: `Autor`, `GPS`, `Ruta de plantilla`.
    pub label: String,
    /// Dónde vivía: `docProps/core.xml`, `word/media/image1.jpeg (EXIF)`.
    pub location: String,
    /// Valor anterior, truncado. `None` si era binario o irrelevante.
    pub previous: Option<String>,
}

impl RemovedField {
    pub fn new(label: impl Into<String>, location: impl Into<String>) -> Self {
        Self { label: label.into(), location: location.into(), previous: None }
    }

    pub fn with_value(
        label: impl Into<String>,
        location: impl Into<String>,
        value: impl AsRef<str>,
    ) -> Self {
        Self {
            label: label.into(),
            location: location.into(),
            previous: Some(truncate(value.as_ref(), 120)),
        }
    }
}

/// Recorta a `max` caracteres (no bytes: no partimos un carácter UTF-8 a la mitad).
fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}…")
}

/// Resultado de limpiar un archivo.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanReport {
    pub removed: Vec<RemovedField>,
    /// Avisos no fatales: una parte que no supimos parsear, un motor en reserva.
    pub warnings: Vec<String>,
    /// Motor que hizo el trabajo: `ooxml`, `jpeg`, `pdf`, `exiftool`.
    pub engine: String,
    pub bytes_before: u64,
    pub bytes_after: u64,
    /// Ruta del respaldo en cuarentena, para el botón Restaurar.
    pub backup: Option<PathBuf>,
}

impl CleanReport {
    pub fn new(engine: impl Into<String>) -> Self {
        Self { engine: engine.into(), ..Default::default() }
    }

    pub fn push(&mut self, field: RemovedField) {
        self.removed.push(field);
    }

    pub fn warn(&mut self, msg: impl Into<String>) {
        self.warnings.push(msg.into());
    }

    pub fn count(&self) -> usize {
        self.removed.len()
    }

    /// `true` si no había nada que borrar: el archivo ya estaba limpio.
    pub fn is_noop(&self) -> bool {
        self.removed.is_empty()
    }
}

/// Estado de un archivo en la cola. Se serializa tal cual hacia la UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FileState {
    Queued,
    Detecting,
    /// Otro programa lo tiene abierto. `holders` son los nombres de proceso.
    Locked { holders: Vec<String> },
    /// Esperando a que se libere; seguimos vigilando.
    Watching { holders: Vec<String>, attempts: u32 },
    BackingUp,
    Cleaning { progress: f32 },
    Verifying,
    Clean { report: Box<CleanReport> },
    Error { message: String },
    Cancelled,
}

impl FileState {
    /// Un estado terminal ya no vuelve al pool de trabajadores.
    pub fn is_terminal(&self) -> bool {
        matches!(self, FileState::Clean { .. } | FileState::Error { .. } | FileState::Cancelled)
    }
}

/// Mensaje que el núcleo empuja al canal; la UI los agrupa en lotes de 16 ms.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateChange {
    pub id: u64,
    pub state: FileState,
}
