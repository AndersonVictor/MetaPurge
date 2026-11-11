//! Motores de limpieza, uno por familia de formato.
//!
//! Todos cumplen el mismo contrato: reciben los bytes del archivo y devuelven
//! los bytes limpios más el informe de lo borrado. Trabajar sobre `&[u8]` y no
//! sobre rutas es deliberado: el motor no puede tocar el disco, así que no
//! puede saltarse la escritura atómica de [`crate::atomic`] por accidente.

pub mod cfb;
pub mod exiftool;
pub mod image;
pub mod odf;
pub mod ooxml;
pub mod pdf;
pub mod xml;

use crate::detect::Kind;
use crate::report::CleanReport;

/// Salida de un motor: bytes nuevos e informe.
pub struct Cleaned {
    pub bytes: Vec<u8>,
    pub report: CleanReport,
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("el archivo está dañado o no es del tipo detectado: {0}")]
    Malformed(String),
    #[error("este formato todavía no tiene motor nativo")]
    Unsupported,
    #[error("este formato lo limpia ExifTool, que no está instalado")]
    MissingExifTool,
    #[error("el resultado no superó la comprobación: {0}")]
    Corrupted(String),
    #[error("fallo de E/S interna: {0}")]
    Io(#[from] std::io::Error),
}

/// Despacha al motor que corresponda al tipo detectado.
///
/// Atajo de [`run_named`] para los formatos nativos, que no necesitan saber
/// cómo se llamaba el archivo.
pub fn run(kind: Kind, bytes: &[u8]) -> Result<Cleaned, EngineError> {
    run_named(kind, bytes, "")
}

/// Como [`run`], diciendo además la extensión del archivo original.
///
/// La extensión solo le hace falta a la reserva de ExifTool, que decide el
/// formato por ella: un HEIC renombrado a `.bin` no se limpiaría. Los motores
/// nativos no la miran — el tipo ya viene decidido por el contenido.
pub fn run_named(kind: Kind, bytes: &[u8], ext: &str) -> Result<Cleaned, EngineError> {
    match kind {
        Kind::Docx | Kind::Xlsx | Kind::Pptx => ooxml::clean(kind, bytes),
        Kind::Odf => odf::clean(bytes),
        Kind::Pdf => pdf::clean(bytes),
        Kind::Cfb => cfb::clean(bytes),
        Kind::Jpeg | Kind::Png | Kind::WebP | Kind::Gif => imagen_suelta(kind, bytes),
        // TIFF y los RAW van a ExifTool: un motor TIFF genérico escrito por
        // nosotros rompería la imagen principal de un .cr2 o un .nef.
        Kind::Tiff | Kind::Other => exiftool::clean(bytes, ext),
        // Un ZIP que no es ningún paquete conocido sigue sin motor propio.
        otro => Ok(identity(otro, bytes)),
    }
}

/// Imagen suelta, no incrustada en un documento.
fn imagen_suelta(kind: Kind, bytes: &[u8]) -> Result<Cleaned, EngineError> {
    let Some(limpia) = image::clean(bytes, "la imagen") else {
        return Err(EngineError::Malformed("cabecera de imagen no reconocida".into()));
    };

    let mut report = CleanReport::new(kind.engine());
    report.bytes_before = bytes.len() as u64;
    report.bytes_after = limpia.bytes.len() as u64;
    report.removed = limpia.removed;

    Ok(Cleaned { bytes: limpia.bytes, report })
}

/// Motor de identidad: devuelve los mismos bytes y un informe vacío.
///
/// Existe para probar toda la tubería de reemplazo —respaldo, temporal,
/// intercambio atómico, flujos alternos— sin que ningún parser pueda ser la
/// causa de un fallo. Si algo se rompe con este motor, el problema está en la
/// tubería y no en el formato.
pub fn identity(kind: Kind, bytes: &[u8]) -> Cleaned {
    let mut report = CleanReport::new(kind.engine());
    report.bytes_before = bytes.len() as u64;
    report.bytes_after = bytes.len() as u64;
    report.warn(format!("motor «{}» todavía sin implementar: archivo sin cambios", kind.engine()));
    Cleaned { bytes: bytes.to_vec(), report }
}

/// Comprueba que los bytes limpios siguen siendo un archivo válido.
///
/// Se ejecuta **antes** del intercambio atómico, con el original todavía
/// intacto en disco. Es la última red: si un motor produjo un paquete roto,
/// aquí se detecta y el archivo del usuario no se toca.
///
/// Solo tiene sentido sobre bytes que un motor haya cambiado de verdad. Si el
/// resultado es idéntico a la entrada, lo que diría esto es si el archivo del
/// usuario ya venía roto — algo que no hemos causado y que no vamos a
/// arreglar, así que [`crate::clean_file`] ni la llama.
///
/// Para los formatos ZIP la comprobación es real, no simbólica: se lee cada
/// entrada entera, lo que obliga a validar su CRC. Un rewrite que haya
/// descuadrado una longitud o un checksum no pasa de aquí. Para PDF y CFB se
/// vuelve a abrir el archivo y se comprueba que siga teniendo lo que tenía.
pub fn verify(kind: Kind, bytes: &[u8]) -> Result<(), EngineError> {
    match kind {
        Kind::Docx | Kind::Xlsx | Kind::Pptx | Kind::Odf | Kind::Zip => verify_zip(bytes),
        Kind::Pdf => pdf::verify(bytes),
        Kind::Cfb => cfb::verify(bytes),
        _ => Ok(()),
    }
}

fn verify_zip(bytes: &[u8]) -> Result<(), EngineError> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| EngineError::Corrupted(format!("el ZIP resultante no se puede abrir: {e}")))?;

    for i in 0..archive.len() {
        let mut entrada = archive
            .by_index(i)
            .map_err(|e| EngineError::Corrupted(format!("entrada {i} ilegible: {e}")))?;

        // Leer hasta el final es lo que dispara la validación del CRC.
        std::io::copy(&mut entrada, &mut std::io::sink())
            .map_err(|e| EngineError::Corrupted(format!("CRC o datos inválidos en {i}: {e}")))?;
    }
    Ok(())
}
