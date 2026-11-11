//! Detección del tipo real por contenido, nunca por extensión.
//!
//! Un `.docx` renombrado a `.jpg` sigue siendo un ZIP con metadatos OOXML
//! dentro. Si confiásemos en la extensión le pasaríamos el motor JPEG y el
//! archivo saldría intacto — y el usuario creyendo que está limpio.

use std::io::{Read, Seek};
use std::path::Path;

/// Familia de formato, que determina el motor de limpieza.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Docx,
    Xlsx,
    Pptx,
    /// OpenDocument (odt/ods/odp): ZIP con `meta.xml`.
    Odf,
    /// ZIP que no es ningún paquete conocido.
    Zip,
    Jpeg,
    Png,
    WebP,
    Gif,
    Tiff,
    Pdf,
    /// Office legado (doc/xls/ppt): contenedor CFB/OLE2.
    Cfb,
    /// Formato no nativo: va a la reserva de ExifTool.
    Other,
}

impl Kind {
    /// Nombre del motor que atiende este tipo. Se muestra en el informe.
    pub fn engine(self) -> &'static str {
        match self {
            Kind::Docx | Kind::Xlsx | Kind::Pptx => "ooxml",
            Kind::Odf => "odf",
            Kind::Zip => "zip",
            Kind::Jpeg => "jpeg",
            Kind::Png => "png",
            Kind::WebP => "webp",
            Kind::Gif => "gif",
            Kind::Tiff => "exiftool",
            Kind::Pdf => "pdf",
            Kind::Cfb => "cfb",
            Kind::Other => "exiftool",
        }
    }

    /// Etiqueta corta para la tarjeta de la UI.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Docx => "Word",
            Kind::Xlsx => "Excel",
            Kind::Pptx => "PowerPoint",
            Kind::Odf => "OpenDocument",
            Kind::Zip => "ZIP",
            Kind::Jpeg => "JPEG",
            Kind::Png => "PNG",
            Kind::WebP => "WebP",
            Kind::Gif => "GIF",
            Kind::Tiff => "TIFF",
            Kind::Pdf => "PDF",
            Kind::Cfb => "Office 97-2003",
            Kind::Other => "Otro",
        }
    }

    /// `true` si lo limpia un motor nativo (sin lanzar ExifTool).
    ///
    /// TIFF entra aquí aunque lo detectemos con precisión: reconocer el
    /// formato no es lo mismo que saber reescribirlo, y un TIFF puede llevar
    /// la imagen en cualquier disposición de tiras y mosaicos.
    pub fn is_native(self) -> bool {
        !matches!(self, Kind::Other | Kind::Tiff)
    }
}

/// Bytes de cabecera que nos bastan para decidir la familia.
const SNIFF_LEN: usize = 32;

/// Detecta el tipo leyendo solo la cabecera y, si es ZIP, su índice.
///
/// No carga el archivo en memoria: lee 32 bytes y, para ZIPs, abre el
/// directorio central (que está al final) sin descomprimir nada.
pub fn detect(path: &Path) -> std::io::Result<Kind> {
    let mut file = std::fs::File::open(path)?;
    let mut head = [0u8; SNIFF_LEN];
    let read = read_up_to(&mut file, &mut head)?;
    let head = &head[..read];

    Ok(match head {
        // ZIP: PK\x03\x04 (normal), PK\x05\x06 (vacío), PK\x07\x08 (spanned).
        [b'P', b'K', 0x03 | 0x05 | 0x07, ..] => {
            file.rewind()?;
            zip_kind(&mut file).unwrap_or(Kind::Zip)
        }
        [0xFF, 0xD8, 0xFF, ..] => Kind::Jpeg,
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Kind::Png,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Kind::WebP,
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Kind::Gif,
        // TIFF: little-endian (II*\0) o big-endian (MM\0*). Cubre también RAW
        // basados en TIFF como CR2 y NEF, pero esos van a ExifTool: tocarlos
        // con un motor TIFF genérico rompe la imagen principal.
        [b'I', b'I', 0x2A, 0x00, ..] | [b'M', b'M', 0x00, 0x2A, ..] => {
            if is_tiff_raw(path) { Kind::Other } else { Kind::Tiff }
        }
        [b'%', b'P', b'D', b'F', b'-', ..] => Kind::Pdf,
        // CFB/OLE2: doc, xls, ppt y también msi.
        [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, ..] => Kind::Cfb,
        _ => Kind::Other,
    })
}

/// Lee hasta llenar `buf`, tolerando archivos más cortos y lecturas parciales.
fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Las extensiones RAW que comparten cabecera con TIFF y NO debemos tocar.
fn is_tiff_raw(path: &Path) -> bool {
    const RAW: [&str; 6] = ["cr2", "nef", "arw", "dng", "orf", "rw2"];
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| RAW.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Distingue qué paquete es un ZIP mirando los nombres de sus entradas.
///
/// Prioriza `mimetype` (ODF lo exige como primera entrada, sin comprimir) y
/// luego los directorios característicos de OOXML. No lee `[Content_Types].xml`
/// porque los nombres del directorio central ya son suficientes y evitan
/// descomprimir.
fn zip_kind<R: Read + Seek>(reader: &mut R) -> Option<Kind> {
    let mut archive = zip::ZipArchive::new(reader).ok()?;

    // ODF declara su tipo en una entrada `mimetype` almacenada en claro.
    if let Ok(mut mime) = archive.by_name("mimetype") {
        let mut s = String::new();
        if mime.read_to_string(&mut s).is_ok() && s.starts_with("application/vnd.oasis.opendocument")
        {
            return Some(Kind::Odf);
        }
    }

    let mut kind = None;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(i) else { continue };
        // En zip 9 el nombre es un Result: una entrada con nombre no-UTF8
        // no nos dice nada del tipo, así que la saltamos.
        let Ok(raw_name) = entry.name() else { continue };
        let name: &str = raw_name.as_ref();
        // El primer directorio característico que aparezca decide.
        if name.starts_with("word/") {
            kind = Some(Kind::Docx);
            break;
        } else if name.starts_with("xl/") {
            kind = Some(Kind::Xlsx);
            break;
        } else if name.starts_with("ppt/") {
            kind = Some(Kind::Pptx);
            break;
        } else if name == "meta.xml" || name.starts_with("META-INF/manifest.xml") {
            kind = Some(Kind::Odf);
        }
    }
    kind
}
