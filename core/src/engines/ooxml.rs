//! Motor para los paquetes de Office (docx, xlsx, pptx).
//!
//! Un OOXML es un ZIP con partes XML y un grafo de relaciones entre ellas.
//! Quitar una parte no basta: hay que **descoser** sus referencias, o Word
//! abre el archivo con un «contenido no legible». Por cada parte que se va:
//!
//! - desaparece su `<Relationship>` del `.rels` que la apuntaba,
//! - desaparece su `<Override>` de `[Content_Types].xml`.
//!
//! Las partes que no tocamos se copian **sin descomprimir ni recomprimir**
//! (`raw_copy_file_touch`), que es de donde sale la velocidad: en un .docx
//! normal, el XML que editamos es menos del 10 % del paquete.

use super::image;
use super::xml::{self, Rules};
use super::{Cleaned, EngineError};
use crate::detect::Kind;
use crate::report::{CleanReport, RemovedField};
use std::collections::BTreeSet;
use std::io::{Cursor, Read};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Relación de plantilla adjunta: su destino suele ser una ruta de red
/// completa (`\servidor\Plantillas\...`) y delata la organización entera.
const TIPO_PLANTILLA: &str = "/attachedTemplate";

/// ¿Esta parte es metadato puro y se puede tirar?
///
/// Todas son opcionales en el estándar OPC: Word, Excel y PowerPoint abren
/// el archivo sin ellas y las regeneran al guardar.
fn es_metadato(nombre: &str) -> Option<&'static str> {
    // Propiedades del documento, miniatura incluida.
    if nombre.starts_with("docProps/") {
        return Some("Propiedades del documento");
    }
    // Identidades de quienes comentaron.
    if nombre == "word/people.xml" || nombre == "word/commentsIds.xml" {
        return Some("Identidades de los comentarios");
    }
    if nombre.starts_with("xl/revisions/") {
        return Some("Historial de revisiones");
    }
    if nombre == "ppt/revisionInfo.xml" {
        return Some("Información de revisión");
    }
    // Nombre y ruta de red de la impresora con la que se trabajó.
    if nombre.contains("/printerSettings/") {
        return Some("Configuración de impresora");
    }
    None
}

/// Reglas de limpieza del XML, según en qué parte estemos.
fn reglas_de(nombre: &str) -> Option<Rules<'static>> {
    // Partes de Word con marcas de sesión de edición y cambios registrados.
    const PARTES_WORD: [&str; 9] = [
        "document.xml",
        "settings.xml",
        "styles.xml",
        "numbering.xml",
        "footnotes.xml",
        "endnotes.xml",
        "comments.xml",
        "commentsExtended.xml",
        "document2.xml",
    ];

    let hoja = nombre.rsplit('/').next().unwrap_or(nombre);

    if nombre.starts_with("word/")
        && (PARTES_WORD.contains(&hoja)
            || hoja.starts_with("header")
            || hoja.starts_with("footer"))
    {
        return Some(Rules {
            drop_elements: &[
                // Conjunto de identificadores de sesión de edición: cada uno
                // marca una tanda de cambios de una persona concreta.
                "rsids",
                // Estado del corrector: delata si se revisó el documento.
                "proofState",
                // Plantilla adjunta, con su ruta.
                "attachedTemplate",
            ],
            // `w:rsidR`, `w:rsidRPr`, `w:rsidTr`, `w14:paraId`… Todos
            // identifican la sesión y el párrafo de origen.
            drop_attr_prefixes: &["rsid"],
            // `w:date` e `initials` son opcionales en el esquema. `paraId`
            // y `textId` son identificadores persistentes de párrafo: no se
            // reinician entre sesiones, así que permiten correlacionar dos
            // documentos distintos como salidos del mismo original.
            drop_attrs: &["date", "initials", "paraId", "textId", "docId"],
            // `w:author` es **obligatorio** en un cambio registrado: hay que
            // vaciarlo, no borrarlo, o el documento deja de ser válido.
            blank_attrs: &["author"],
            capture_attrs: &["val", "id"],
        });
    }

    if nombre == "xl/workbook.xml" {
        return Some(Rules {
            drop_elements: &[
                // Ruta absoluta del libro: `C:\Users\<tu nombre>\...`.
                // Casi ningún limpiador de metadatos la toca.
                "absPath",
                // Versión exacta de Excel con la que se guardó.
                "fileVersion",
            ],
            capture_attrs: &["url", "appName"],
            ..Rules::default()
        });
    }

    if nombre == "ppt/presProps.xml" {
        return Some(Rules { drop_elements: &["extLst"], ..Rules::default() });
    }

    None
}

/// Resuelve el destino de una relación a nombre de parte absoluto.
///
/// Los destinos de un `A/_rels/B.rels` son relativos a `A/`, y los de
/// `_rels/.rels` a la raíz del paquete. Sin resolverlo bien, el descosido de
/// relaciones falla justo en los archivos con subcarpetas.
fn resolver(base: &str, destino: &str) -> String {
    if let Some(abs) = destino.strip_prefix('/') {
        return abs.to_string();
    }

    let mut partes: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for seg in destino.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                partes.pop();
            }
            otro => partes.push(otro),
        }
    }
    partes.join("/")
}

/// Carpeta base de un archivo `.rels`: `word/_rels/document.xml.rels` → `word`.
fn base_de_rels(nombre: &str) -> &str {
    match nombre.rfind("_rels/") {
        // `_rels/.rels` está en la raíz del paquete.
        Some(0) | None => "",
        // El -1 se come la barra que separa la carpeta de `_rels`.
        Some(i) => &nombre[..i - 1],
    }
}

/// Descose las relaciones que apuntan a partes que ya no existen.
fn recoser_rels(
    xml: &[u8],
    base: &str,
    fuera: &BTreeSet<String>,
) -> (Vec<u8>, Vec<RemovedField>) {
    let mut campos = Vec::new();

    let (nuevo, _) = xml::drop_elements_if(xml, "Relationship", |e| {
        let tipo = xml::attr(e, "Type").unwrap_or_default();
        let destino = xml::attr(e, "Target").unwrap_or_default();

        // La plantilla adjunta se va aunque su destino sea externo: su ruta
        // es justamente el dato que queremos quitar.
        if tipo.ends_with(TIPO_PLANTILLA) {
            campos.push(RemovedField::with_value(
                "Plantilla adjunta",
                "relaciones del paquete",
                &destino,
            ));
            return Some(destino);
        }

        // Las relaciones externas (hipervínculos) apuntan fuera del paquete:
        // no hay parte que descoser y quitarlas rompería los enlaces.
        if xml::attr(e, "TargetMode").as_deref() == Some("External") {
            return None;
        }

        fuera.contains(&resolver(base, &destino)).then_some(destino)
    });

    (nuevo, campos)
}

/// Quita de `[Content_Types].xml` los `Override` de partes que ya no están.
fn recoser_content_types(xml: &[u8], fuera: &BTreeSet<String>) -> Vec<u8> {
    let (nuevo, _) = xml::drop_elements_if(xml, "Override", |e| {
        let parte = xml::attr(e, "PartName").unwrap_or_default();
        // `PartName` siempre lleva barra inicial; los nombres del ZIP no.
        let limpio = parte.trim_start_matches('/').to_string();
        fuera.contains(&limpio).then_some(limpio)
    });
    nuevo
}

/// Lee los textos que interesan de una parte de propiedades y los convierte
/// en líneas de informe. Todas vivían en `docProps`, de ahí la localización fija.
fn campos_de(datos: &[u8], interesan: &[(&str, &str)]) -> Vec<RemovedField> {
    xml::texts(datos, interesan)
        .into_iter()
        .map(|(etiqueta, valor)| RemovedField::with_value(etiqueta, "docProps", valor))
        .collect()
}

/// `docProps/core.xml`: lo que Windows enseña en la pestaña Detalles.
fn describir_core(datos: &[u8]) -> Vec<RemovedField> {
    campos_de(
        datos,
        &[
            ("creator", "Autor"),
            ("lastModifiedBy", "Última modificación por"),
            ("title", "Título"),
            ("subject", "Asunto"),
            ("description", "Comentarios"),
            ("keywords", "Palabras clave"),
            ("category", "Categoría"),
            ("contentStatus", "Estado del contenido"),
            ("revision", "Número de revisión"),
            ("created", "Fecha de creación"),
            ("modified", "Fecha de modificación"),
            ("lastPrinted", "Última impresión"),
        ],
    )
}

/// `docProps/app.xml`: lo que añade la aplicación de Office.
fn describir_app(datos: &[u8]) -> Vec<RemovedField> {
    campos_de(
        datos,
        &[
            ("Company", "Empresa"),
            ("Manager", "Responsable"),
            ("Application", "Aplicación"),
            ("AppVersion", "Versión de la aplicación"),
            ("Template", "Plantilla"),
            ("TotalTime", "Minutos de edición"),
            ("LastAuthor", "Último autor"),
        ],
    )
}

/// Qué hacer con cada entrada del ZIP.
enum Accion {
    /// Copia cruda, sin descomprimir. El caso mayoritario.
    Copiar,
    ContentTypes,
    Rels,
    Xml(Rules<'static>),
    Imagen,
}

fn decidir(nombre: &str) -> Accion {
    if nombre == "[Content_Types].xml" {
        Accion::ContentTypes
    } else if nombre.ends_with(".rels") {
        Accion::Rels
    } else if nombre.contains("/media/") {
        Accion::Imagen
    } else if let Some(reglas) = reglas_de(nombre) {
        Accion::Xml(reglas)
    } else {
        Accion::Copiar
    }
}

/// Lee una parte descomprimida. `None` si no está o no se puede leer.
fn leer(archive: &mut ZipArchive<Cursor<&[u8]>>, nombre: &str) -> Option<Vec<u8>> {
    let mut entrada = archive.by_name(nombre).ok()?;
    let mut datos = Vec::with_capacity(entrada.size() as usize);
    entrada.read_to_end(&mut datos).ok()?;
    Some(datos)
}

/// Limpia un paquete OOXML completo.
pub fn clean(kind: Kind, bytes: &[u8]) -> Result<Cleaned, EngineError> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|e| EngineError::Malformed(e.to_string()))?;

    // `file_names` devuelve Result por entrada: un nombre no-UTF8 no es algo
    // que sepamos reescribir, así que se descarta de la lista y la entrada
    // acabará copiándose cruda.
    let nombres: Vec<String> =
        archive.file_names().flatten().map(|n| n.into_owned()).collect();
    let fuera: BTreeSet<String> =
        nombres.iter().filter(|n| es_metadato(n).is_some()).cloned().collect();

    let mut report = CleanReport::new(kind.engine());

    // --- 1. Leer las propiedades antes de tirarlas, para poder enseñarlas.
    for nombre in &fuera {
        let Some(datos) = leer(&mut archive, nombre) else { continue };
        let campos = match &**nombre {
            "docProps/core.xml" => describir_core(&datos),
            "docProps/app.xml" => describir_app(&datos),
            _ => Vec::new(),
        };

        if campos.is_empty() {
            // Partes sin texto legible (miniatura, ajustes de impresora):
            // una línea que diga qué era y cuánto ocupaba.
            let etiqueta = es_metadato(nombre).unwrap_or("Parte de metadatos");
            report.push(RemovedField::with_value(
                etiqueta,
                nombre.clone(),
                format!("{} bytes", datos.len()),
            ));
        } else {
            report.removed.extend(campos);
        }
    }

    // --- 2. Reescribir el paquete.
    let mut writer = ZipWriter::new(Cursor::new(Vec::with_capacity(bytes.len())));

    // Fecha fija en todas las entradas. Las cabeceras del ZIP guardan una
    // marca de tiempo por entrada: sin normalizarla seguirías publicando a
    // qué hora se editó cada parte del documento.
    let epoca = DateTime::default();
    let xml_opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(epoca);
    // Las imágenes ya vienen comprimidas: volver a deflactarlas es gastar
    // tiempo para no ganar bytes.
    let media_opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(epoca);

    for (i, nombre) in nombres.iter().enumerate() {
        if fuera.contains(nombre) {
            continue;
        }

        match decidir(nombre) {
            Accion::Copiar => {
                let entrada =
                    archive.by_index_raw(i).map_err(|e| EngineError::Malformed(e.to_string()))?;
                writer
                    .raw_copy_file_touch(entrada, epoca, None)
                    .map_err(|e| EngineError::Malformed(e.to_string()))?;
            }

            accion => {
                let datos = leer(&mut archive, nombre).unwrap_or_default();
                let (nuevos, es_media) = aplicar(accion, nombre, &datos, &fuera, &mut report);

                let opts = if es_media { media_opts } else { xml_opts };
                writer
                    .start_file(nombre, opts)
                    .map_err(|e| EngineError::Malformed(e.to_string()))?;
                std::io::Write::write_all(&mut writer, &nuevos)?;
            }
        }
    }

    let bytes_nuevos =
        writer.finish().map_err(|e| EngineError::Malformed(e.to_string()))?.into_inner();

    report.bytes_before = bytes.len() as u64;
    report.bytes_after = bytes_nuevos.len() as u64;

    if nombres.iter().any(|n| n.contains("/embeddings/")) {
        report.warn(
            "el documento lleva objetos incrustados (hojas, presentaciones): \
             su contenido no se ha tocado y puede traer metadatos propios",
        );
    }

    Ok(Cleaned { bytes: bytes_nuevos, report })
}

/// Transforma una parte según la acción. Devuelve `(bytes, es_media)`.
fn aplicar(
    accion: Accion,
    nombre: &str,
    datos: &[u8],
    fuera: &BTreeSet<String>,
    report: &mut CleanReport,
) -> (Vec<u8>, bool) {
    match accion {
        Accion::Copiar => (datos.to_vec(), false),

        Accion::ContentTypes => (recoser_content_types(datos, fuera), false),

        Accion::Rels => {
            let (nuevo, campos) = recoser_rels(datos, base_de_rels(nombre), fuera);
            report.removed.extend(campos);
            (nuevo, false)
        }

        Accion::Xml(reglas) => match xml::scrub(datos, &reglas) {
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

/// Convierte los recuentos del bisturí en líneas de informe legibles.
fn resumir(report: &mut CleanReport, nombre: &str, limpio: &xml::Scrubbed) {
    const NOMBRES: [(&str, &str); 7] = [
        ("rsids", "Identificadores de sesión de edición"),
        ("proofState", "Estado del corrector ortográfico"),
        ("attachedTemplate", "Referencia a plantilla"),
        ("absPath", "Ruta absoluta del libro"),
        ("fileVersion", "Versión exacta de Office"),
        ("extLst", "Extensiones de la aplicación"),
        ("author", "Autor de cambios y comentarios"),
    ];

    let legible = |clave: &str| -> String {
        NOMBRES
            .iter()
            .find(|(k, _)| *k == clave)
            .map(|(_, v)| (*v).to_string())
            .unwrap_or_else(|| format!("«{clave}»"))
    };

    for (clave, n) in &limpio.elements {
        let campo = match limpio.samples.iter().find(|(k, _)| k == clave) {
            Some((_, valor)) => RemovedField::with_value(legible(clave), nombre.to_string(), valor),
            None if *n == 1 => RemovedField::new(legible(clave), nombre.to_string()),
            None => RemovedField::with_value(
                legible(clave),
                nombre.to_string(),
                format!("{n} apariciones"),
            ),
        };
        report.push(campo);
    }

    for (clave, n) in &limpio.attrs {
        // Los rsid salen por millares en un documento con historial: una
        // línea por cada uno sería ilegible.
        let etiqueta = if clave.starts_with("rsid") {
            "Marcas de sesión de edición (rsid)".to_string()
        } else {
            legible(clave)
        };
        report.push(RemovedField::with_value(
            etiqueta,
            nombre.to_string(),
            format!("{n} atributos"),
        ));
    }
}
