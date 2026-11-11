//! Motor para OpenDocument (odt, ods, odp, odg).
//!
//! Un ODF también es un ZIP, pero su reparto de metadatos no se parece al de
//! OOXML. Aquí casi todo está en cuatro archivos fijos:
//!
//! - `meta.xml`: autor inicial, último autor, fechas, **cuántas veces se ha
//!   guardado** y **cuánto tiempo se ha estado editando**;
//! - `settings.xml`: nombre de la impresora y su `DEVMODE` en base64, más las
//!   rutas locales de las paletas y tablas de la instalación;
//! - `content.xml` y `styles.xml`: el autor y la fecha de cada cambio
//!   registrado y de cada comentario;
//! - `Thumbnails/thumbnail.png`: una miniatura de la primera página.
//!
//! Dos detalles del formato manda la norma y no se pueden perder de vista.
//! `mimetype` tiene que seguir siendo la **primera** entrada y estar sin
//! comprimir — por eso se copia en crudo, sin pasar por el recompresor. Y
//! `META-INF/manifest.xml` enumera todos los archivos del paquete: lo que se
//! quite del ZIP hay que quitarlo también de ahí.
//!
//! `meta.xml` no se borra, se **vacía**. El manifiesto lo declara y LibreOffice
//! lo espera; dejar el contenedor abierto y sin nada dentro quita el dato sin
//! tocar la estructura del paquete.

use super::image;
use super::xml::{self, Within};
use super::{Cleaned, EngineError};
use crate::report::{CleanReport, RemovedField};
use quick_xml::events::{BytesEnd, Event};
use quick_xml::name::QName;
use quick_xml::{Reader, Writer};
use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Ajustes de `settings.xml` que son identidad y no preferencia.
///
/// `PrinterSetup` es el más valioso de todos: un `DEVMODE` de Windows en
/// base64 con el nombre de la impresora, el del controlador y a veces el del
/// servidor de impresión de la empresa.
const AJUSTES_FUERA: [(&str, &str); 4] = [
    ("PrinterName", "Nombre de la impresora"),
    ("PrinterSetup", "Configuración binaria de la impresora"),
    ("PrinterPaperFromSetup", "Bandeja de papel de la impresora"),
    ("BuildId", "Versión exacta de la suite de oficina"),
];

/// Hijos que solo son metadato dentro de su contenedor.
///
/// El texto de un comentario se queda: es contenido del documento, igual que
/// un cambio registrado en Word. Lo que se va es quién lo escribió y cuándo.
const CONTEXTOS: [Within<'static>; 2] = [
    Within { container: "change-info", drop_children: &["creator", "date"] },
    Within { container: "annotation", drop_children: &["creator", "date", "date-string"] },
];

/// Qué hacer con cada entrada del ZIP.
enum Accion {
    /// Copia cruda, sin descomprimir. También es el caso de `mimetype`, que
    /// tiene que salir exactamente como entró.
    Copiar,
    Manifiesto,
    Meta,
    Ajustes,
    Contenido,
    Imagen,
}

/// `true` si el nombre es ese archivo, también dentro de un subdocumento
/// incrustado (`Object 1/meta.xml`).
fn es(nombre: &str, archivo: &str) -> bool {
    nombre == archivo || nombre.ends_with(&format!("/{archivo}"))
}

fn decidir(nombre: &str) -> Accion {
    if nombre == "META-INF/manifest.xml" {
        Accion::Manifiesto
    } else if es(nombre, "meta.xml") {
        Accion::Meta
    } else if es(nombre, "settings.xml") {
        Accion::Ajustes
    } else if es(nombre, "content.xml") || es(nombre, "styles.xml") {
        Accion::Contenido
    } else if nombre.contains("Pictures/") {
        Accion::Imagen
    } else {
        Accion::Copiar
    }
}

/// `true` si la entrada es la miniatura del documento.
///
/// Es una captura de la primera página: en un informe con membrete, basta
/// para saber de qué organización salió sin abrir el archivo.
fn es_miniatura(nombre: &str) -> bool {
    nombre.starts_with("Thumbnails/") || nombre.contains("/Thumbnails/")
}

/// Limpia un paquete OpenDocument completo.
pub fn clean(bytes: &[u8]) -> Result<Cleaned, EngineError> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| EngineError::Malformed(e.to_string()))?;

    let nombres: Vec<String> = archive.file_names().flatten().map(|n| n.into_owned()).collect();
    let fuera: BTreeSet<String> =
        nombres.iter().filter(|n| es_miniatura(n)).cloned().collect();

    let mut report = CleanReport::new("odf");

    if nombres.iter().any(|n| n.contains("documentsignatures")) {
        report.warn(
            "el documento estaba firmado digitalmente: al cambiar su contenido \
             la firma deja de validar",
        );
    }
    for nombre in &fuera {
        report.push(RemovedField::new("Miniatura de la primera página", nombre.clone()));
    }

    let mut writer = ZipWriter::new(Cursor::new(Vec::with_capacity(bytes.len())));

    // Fecha fija en todas las entradas: la cabecera del ZIP guarda una marca
    // de tiempo por archivo, y sin normalizarla el paquete sigue diciendo a
    // qué hora se editó cada parte.
    let epoca = DateTime::default();
    let xml_opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(epoca);
    let media_opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(epoca);

    for (i, nombre) in nombres.iter().enumerate() {
        if fuera.contains(nombre) {
            continue;
        }

        let accion = decidir(nombre);
        if matches!(accion, Accion::Copiar) {
            let entrada =
                archive.by_index_raw(i).map_err(|e| EngineError::Malformed(e.to_string()))?;
            writer
                .raw_copy_file_touch(entrada, epoca, None)
                .map_err(|e| EngineError::Malformed(e.to_string()))?;
            continue;
        }

        let datos = leer(&mut archive, nombre).unwrap_or_default();
        let (nuevos, es_media) = aplicar(accion, nombre, &datos, &fuera, &mut report);

        let opts = if es_media { media_opts } else { xml_opts };
        writer.start_file(nombre, opts).map_err(|e| EngineError::Malformed(e.to_string()))?;
        std::io::Write::write_all(&mut writer, &nuevos)?;
    }

    let bytes_nuevos =
        writer.finish().map_err(|e| EngineError::Malformed(e.to_string()))?.into_inner();

    report.bytes_before = bytes.len() as u64;
    report.bytes_after = bytes_nuevos.len() as u64;
    Ok(Cleaned { bytes: bytes_nuevos, report })
}

/// Lee una entrada descomprimida. `None` si no está o no se puede leer.
fn leer(archive: &mut ZipArchive<Cursor<&[u8]>>, nombre: &str) -> Option<Vec<u8>> {
    let mut entrada = archive.by_name(nombre).ok()?;
    let mut datos = Vec::with_capacity(entrada.size() as usize);
    entrada.read_to_end(&mut datos).ok()?;
    Some(datos)
}

/// Transforma una entrada según la acción. Devuelve `(bytes, es_media)`.
fn aplicar(
    accion: Accion,
    nombre: &str,
    datos: &[u8],
    fuera: &BTreeSet<String>,
    report: &mut CleanReport,
) -> (Vec<u8>, bool) {
    match accion {
        Accion::Copiar => (datos.to_vec(), false),

        Accion::Manifiesto => (recoser_manifiesto(datos, fuera), false),

        Accion::Meta => {
            report.removed.extend(describir_meta(datos, nombre));
            (vaciar_contenedor(datos, "meta"), false)
        }

        Accion::Ajustes => {
            let (nuevo, campos) = limpiar_ajustes(datos, nombre);
            report.removed.extend(campos);
            (nuevo, false)
        }

        Accion::Contenido => match xml::scrub_within(datos, &CONTEXTOS) {
            Ok(limpio) => {
                resumir(report, nombre, &limpio);
                (limpio.xml, false)
            }
            Err(e) => {
                // Una parte que no parsea se copia intacta: es preferible un
                // metadato superviviente a un documento que no abre.
                report.warn(format!("{nombre} no se pudo analizar ({e}); se deja igual"));
                (datos.to_vec(), false)
            }
        },

        Accion::Imagen => match image::clean(datos, nombre) {
            Some(limpia) => {
                report.removed.extend(limpia.removed);
                (limpia.bytes, true)
            }
            None => (datos.to_vec(), true),
        },
    }
}

// --------------------------------------------------------------- meta.xml

/// Nombres de `meta.xml` y cómo se llaman de cara al usuario.
const CAMPOS_META: [(&str, &str); 14] = [
    ("title", "Título"),
    ("description", "Descripción"),
    ("subject", "Asunto"),
    ("keyword", "Palabras clave"),
    ("initial-creator", "Autor"),
    ("creator", "Última modificación por"),
    ("creation-date", "Fecha de creación"),
    ("date", "Fecha de modificación"),
    ("printed-by", "Impreso por"),
    ("print-date", "Fecha de impresión"),
    ("editing-cycles", "Veces que se ha guardado"),
    ("editing-duration", "Tiempo total de edición"),
    ("generator", "Aplicación de origen"),
    ("user-defined", "Propiedad personalizada"),
];

/// Lee `meta.xml` antes de vaciarlo, para poder enseñar lo que había.
fn describir_meta(datos: &[u8], nombre: &str) -> Vec<RemovedField> {
    let mut campos: Vec<RemovedField> = xml::texts(datos, &CAMPOS_META)
        .into_iter()
        .map(|(etiqueta, valor)| RemovedField::with_value(etiqueta, nombre.to_string(), valor))
        .collect();

    // `meta:template` guarda su valor en un atributo, no en el texto: suele
    // ser la ruta completa de la plantilla, de red incluida.
    let (_, plantillas) = xml::drop_elements_if(datos, "template", |e| xml::attr(e, "href"));
    for href in plantillas {
        campos.push(RemovedField::with_value("Plantilla", nombre.to_string(), href));
    }

    let (_, estadisticas) = xml::drop_elements_if(datos, "document-statistic", |_| {
        Some(String::from("presente"))
    });
    if !estadisticas.is_empty() {
        campos.push(RemovedField::new(
            "Estadísticas del documento (páginas, palabras, caracteres)",
            nombre.to_string(),
        ));
    }

    campos
}

/// Deja un elemento abierto y sin nada dentro, con sus atributos intactos.
///
/// Es la forma menos invasiva de vaciar `<office:meta>`: no hay que saber qué
/// hijos puede llevar —y `meta:user-defined` permite los que quiera quien
/// genere el archivo— ni reconstruir las declaraciones de espacios de nombres
/// del documento.
fn vaciar_contenedor(xml: &[u8], contenedor: &str) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(xml) else { return xml.to_vec() };
    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new(Vec::with_capacity(xml.len()));

    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,

            Ok(Event::Start(e)) if xml::local_name(e.name()) == contenedor => {
                let nombre = e.name().into_inner().to_owned();
                let _ = writer.write_event(Event::Start(e));
                if reader.read_to_end(QName(&nombre)).is_err() {
                    break;
                }
                let _ = writer.write_event(Event::End(BytesEnd::new(nombre)));
            }

            Ok(otro) => {
                let _ = writer.write_event(otro);
            }
        }
    }

    writer.into_inner()
}

// ----------------------------------------------------------- settings.xml

/// Quita de `settings.xml` los ajustes que identifican la máquina.
///
/// Lo que se queda son las preferencias del documento —modo de actualización
/// de enlaces, unidades, si se imprimen las notas—, que el usuario eligió a
/// propósito y no dicen nada de él.
fn limpiar_ajustes(datos: &[u8], nombre: &str) -> (Vec<u8>, Vec<RemovedField>) {
    let mut campos = Vec::new();

    let (nuevo, _) = xml::drop_elements_if(datos, "config-item", |e| {
        let clave = xml::attr(e, "name").unwrap_or_default();

        // Los ajustes cuyo nombre acaba en `URL` guardan rutas locales de la
        // instalación (`file:///C:/Users/<tu nombre>/...`): la lista de los
        // que existen depende de la versión, así que se van por la forma del
        // nombre y no por una enumeración que se quedaría corta.
        let etiqueta = match AJUSTES_FUERA.iter().find(|(k, _)| *k == clave) {
            Some((_, etiqueta)) => (*etiqueta).to_string(),
            None if clave.ends_with("URL") => format!("Ruta local de la instalación ({clave})"),
            None => return None,
        };

        campos.push(RemovedField::new(etiqueta, nombre.to_string()));
        Some(clave)
    });

    (nuevo, campos)
}

// --------------------------------------------------------------- manifiesto

/// Quita del manifiesto las entradas de los archivos que ya no están.
///
/// Una entrada que apunta a un archivo inexistente hace que LibreOffice avise
/// de que el paquete está dañado, aunque todo lo demás esté bien.
fn recoser_manifiesto(datos: &[u8], fuera: &BTreeSet<String>) -> Vec<u8> {
    let (nuevo, _) = xml::drop_elements_if(datos, "file-entry", |e| {
        let ruta = xml::attr(e, "full-path").unwrap_or_default();
        // El manifiesto lista también la carpeta, con la barra final.
        let miniatura = es_miniatura(&ruta) || ruta.trim_end_matches('/').ends_with("Thumbnails");
        (fuera.contains(&ruta) || miniatura).then_some(ruta)
    });
    nuevo
}

/// Convierte los recuentos del bisturí contextual en líneas de informe.
fn resumir(report: &mut CleanReport, nombre: &str, limpio: &xml::Scrubbed) {
    let legible = |clave: &str| match clave {
        "creator" => "Autor de un cambio o comentario",
        "date" | "date-string" => "Fecha de un cambio o comentario",
        _ => "Dato de autoría",
    };

    for (clave, n) in &limpio.elements {
        // Los valores concretos son los nombres de las personas: se enseña el
        // primero, que es lo que de verdad le dice algo al usuario.
        let campo = match limpio.samples.iter().find(|(k, _)| k == clave) {
            Some((_, valor)) => {
                RemovedField::with_value(legible(clave), nombre.to_string(), valor)
            }
            None if *n == 1 => RemovedField::new(legible(clave), nombre.to_string()),
            None => RemovedField::with_value(
                legible(clave),
                nombre.to_string(),
                format!("{n} apariciones"),
            ),
        };
        report.push(campo);
    }
}
