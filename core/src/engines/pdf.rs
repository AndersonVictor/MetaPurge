//! Motor para PDF.
//!
//! Un PDF guarda sus metadatos en cuatro sitios distintos, y casi todas las
//! herramientas se dejan al menos dos:
//!
//! - el **diccionario de información** del tráiler (`/Info`): autor, título,
//!   aplicación de origen y fechas;
//! - el **XMP** (`/Metadata`), un paquete RDF que repite lo anterior y añade
//!   identificadores persistentes de documento y de instancia;
//! - el **`/PieceInfo`**, cajón privado de cada aplicación — Illustrator
//!   llega a guardar ahí el documento original entero;
//! - los **comentarios**, cada uno con el nombre de quien lo escribió y la
//!   fecha exacta.
//!
//! El `/ID` del tráiler es el cuarto escondite y el menos conocido: dos
//! cadenas derivadas de la hora y la ruta del archivo en el momento de
//! crearlo. Correlacionan dos PDF como salidos del mismo sitio.
//!
//! Guardar con `lopdf` reescribe el archivo entero, lo que tiene un efecto
//! secundario deseable: las **actualizaciones incrementales** desaparecen. Un
//! PDF que se ha editado por encima conserva las versiones anteriores de cada
//! página, visibles con cualquier editor hexadecimal; aquí se quedan en el
//! camino. Se escribe con tabla de referencias cruzadas clásica, que entiende
//! cualquier lector: lo que crece es el índice de objetos, no el contenido.

use super::{Cleaned, EngineError};
use crate::report::{CleanReport, RemovedField};
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};
use std::collections::BTreeSet;

/// Dónde se dice que vivía cada cosa, en el informe.
const EN_INFO: &str = "diccionario de información";

/// Claves que se van de **cualquier** diccionario, a cualquier profundidad.
///
/// Van por nombre porque en PDF cada una tiene un único significado: no hay
/// ningún sitio donde `/Metadata` quiera decir otra cosa.
const CLAVES_FUERA: [(&[u8], &str); 3] = [
    (b"Metadata", "Metadatos XMP"),
    (b"PieceInfo", "Datos privados de la aplicación"),
    (b"LastModified", "Fecha de última modificación"),
];

/// Claves de una anotación que son identidad y no contenido.
///
/// `/T` no está aquí porque en una anotación de formulario (`/Subtype
/// /Widget`) no es el autor sino el **nombre del campo**: quitarlo rompería
/// el formulario. Se trata aparte.
const ANOTACION_FUERA: [(&[u8], &str); 3] = [
    (b"M", "Fecha del comentario"),
    (b"CreationDate", "Fecha de creación del comentario"),
    (b"NM", "Identificador único del comentario"),
];

/// Límite de anidamiento del recorrido. Un PDF legítimo no llega ni de lejos;
/// un PDF malicioso con diccionarios encajados hasta el infinito, sí.
const PROFUNDIDAD_MAX: u32 = 64;

/// Limpia un PDF completo.
pub fn clean(bytes: &[u8]) -> Result<Cleaned, EngineError> {
    let mut doc = Document::load_mem(bytes)
        .map_err(|e| EngineError::Malformed(format!("no se pudo leer el PDF: {e}")))?;

    // Un PDF cifrado se deja en paz a propósito. Podríamos descifrarlo con
    // contraseña vacía y volver a guardarlo, pero entonces le quitaríamos al
    // archivo su protección sin que nadie lo haya pedido: un cambio mucho
    // más grave que el metadato que veníamos a borrar.
    if doc.is_encrypted() {
        return Err(EngineError::Malformed(
            "el PDF está protegido con contraseña; quitarle la protección \
             para limpiarlo sería peor que dejarlo"
                .into(),
        ));
    }

    let paginas_antes = doc.get_pages().len();
    let mut report = CleanReport::new("pdf");
    let mut sospechosos = BTreeSet::new();

    vaciar_info(&mut doc, &mut report, &mut sospechosos);
    normalizar_id(&mut doc, &mut report);
    recorrer(&mut doc, &mut report, &mut sospechosos);
    avisar_de_adjuntos(&doc, &mut report);

    // Los objetos que han quedado colgando se borran, o seguirían dentro del
    // archivo con todo su contenido aunque nadie los referencie.
    borrar_huerfanos(&mut doc, &sospechosos);

    let mut salida = Vec::with_capacity(bytes.len());
    doc.save_to(&mut salida)
        .map_err(|e| EngineError::Corrupted(format!("no se pudo reescribir el PDF: {e}")))?;

    // Comprobación propia del motor, con el original aún intacto: reescribir
    // un PDF toca su estructura entera, así que no basta con que vuelva a
    // abrirse — tiene que seguir teniendo las mismas páginas.
    let revisado = Document::load_mem(&salida).map_err(|e| {
        EngineError::Corrupted(format!("el PDF resultante no se puede volver a abrir: {e}"))
    })?;
    let paginas_despues = revisado.get_pages().len();
    if paginas_despues != paginas_antes {
        return Err(EngineError::Corrupted(format!(
            "el PDF tenía {paginas_antes} páginas y el resultado tiene {paginas_despues}"
        )));
    }

    report.bytes_before = bytes.len() as u64;
    report.bytes_after = salida.len() as u64;
    Ok(Cleaned { bytes: salida, report })
}

/// Comprueba que unos bytes siguen siendo un PDF abrible con páginas.
pub fn verify(bytes: &[u8]) -> Result<(), EngineError> {
    let doc = Document::load_mem(bytes)
        .map_err(|e| EngineError::Corrupted(format!("el PDF resultante no abre: {e}")))?;
    if doc.catalog().is_err() {
        return Err(EngineError::Corrupted("el PDF resultante no tiene catálogo".into()));
    }
    if doc.get_pages().is_empty() {
        return Err(EngineError::Corrupted("el PDF resultante no tiene páginas".into()));
    }
    Ok(())
}

// ------------------------------------------------------- diccionario /Info

/// Vacía el diccionario de información y apunta lo que había.
///
/// Se borran **todas** las claves menos `/Trapped`, incluidas las que no
/// están en el estándar: las propiedades personalizadas que añade Word al
/// exportar («Company», «SourceModified») son justo las más delatoras, y una
/// lista cerrada de nombres conocidos las dejaría pasar.
fn vaciar_info(doc: &mut Document, report: &mut CleanReport, sospechosos: &mut BTreeSet<ObjectId>) {
    let Ok(valor) = doc.trailer.get(b"Info").cloned() else { return };

    // `/Info` casi siempre es una referencia, pero el estándar permite que
    // sea el diccionario directamente.
    let info = match valor {
        Object::Reference(id) => match doc.objects.get_mut(&id) {
            Some(Object::Dictionary(d)) => d,
            _ => return,
        },
        Object::Dictionary(_) => match doc.trailer.get_mut(b"Info") {
            Ok(Object::Dictionary(d)) => d,
            _ => return,
        },
        _ => return,
    };

    // `/Trapped` describe cómo se preparó el archivo para imprenta, no quién
    // lo hizo: es el equivalente del perfil de color en una imagen.
    let claves: Vec<Vec<u8>> =
        info.iter().map(|(k, _)| k.clone()).filter(|k| k.as_slice() != b"Trapped").collect();

    for clave in claves {
        let Some(antes) = info.remove(&clave) else { continue };
        // Si el valor era una referencia a un objeto cadena, ese objeto se
        // queda huérfano con el nombre dentro: hay que borrarlo también.
        refs_de(&antes, sospechosos);

        let etiqueta = etiqueta_info(&clave);
        match texto_de(&antes) {
            Some(t) if !t.trim().is_empty() => {
                report.push(RemovedField::with_value(etiqueta, EN_INFO, t))
            }
            _ => report.push(RemovedField::new(etiqueta, EN_INFO)),
        }
    }
}

/// Nombre legible de una clave de `/Info`.
fn etiqueta_info(clave: &[u8]) -> String {
    const CONOCIDAS: [(&[u8], &str); 8] = [
        (b"Title", "Título"),
        (b"Author", "Autor"),
        (b"Subject", "Asunto"),
        (b"Keywords", "Palabras clave"),
        (b"Creator", "Aplicación de origen"),
        (b"Producer", "Generador del PDF"),
        (b"CreationDate", "Fecha de creación"),
        (b"ModDate", "Fecha de modificación"),
    ];

    match CONOCIDAS.iter().find(|(k, _)| *k == clave) {
        Some((_, etiqueta)) => (*etiqueta).to_string(),
        // Propiedad personalizada: el nombre tal cual es la mejor etiqueta.
        None => format!("«{}»", String::from_utf8_lossy(clave)),
    }
}

/// Normaliza el `/ID` del tráiler a ceros.
///
/// No se quita: algunos lectores lo esperan y el cifrado lo usa como semilla.
/// Lo que importa es que deje de ser el que era.
fn normalizar_id(doc: &mut Document, report: &mut CleanReport) {
    let Ok(Object::Array(actual)) = doc.trailer.get(b"ID") else { return };

    // Si ya está a ceros no hay nada que contar: una segunda pasada que
    // siguiese informando de esto le diría al usuario que había algo cuando
    // no lo había.
    let ya_limpio = !actual.is_empty()
        && actual.iter().all(|m| matches!(m.as_str(), Ok(b) if b.iter().all(|&x| x == 0)));
    if ya_limpio {
        return;
    }

    let ceros = Object::String(vec![0u8; 16], StringFormat::Hexadecimal);
    doc.trailer.set("ID", Object::Array(vec![ceros.clone(), ceros]));
    report.push(RemovedField::new("Identificador del archivo (/ID)", "tráiler del PDF"));
}

// -------------------------------------------------------------- el recorrido

/// Recorre todos los objetos quitando claves de metadatos y anonimizando
/// comentarios.
///
/// Va en una sola pasada porque los dos trabajos necesitan lo mismo: entrar
/// en cada diccionario del documento, a cualquier profundidad. Un `/PieceInfo`
/// puede estar en el catálogo, en una página o dentro de un XObject.
fn recorrer(doc: &mut Document, report: &mut CleanReport, sospechosos: &mut BTreeSet<ObjectId>) {
    // Sacar los objetos del documento permite recorrerlos mutables sin pelearse
    // con el préstamo del propio `doc`.
    let mut objetos = std::mem::take(&mut doc.objects);
    for obj in objetos.values_mut() {
        purgar(obj, report, sospechosos, 0);
    }
    doc.objects = objetos;

    let mut trailer = std::mem::take(&mut doc.trailer);
    purgar_dict(&mut trailer, report, sospechosos, 0);
    doc.trailer = trailer;
}

fn purgar(
    obj: &mut Object,
    report: &mut CleanReport,
    sospechosos: &mut BTreeSet<ObjectId>,
    nivel: u32,
) {
    if nivel > PROFUNDIDAD_MAX {
        return;
    }
    match obj {
        Object::Dictionary(d) => purgar_dict(d, report, sospechosos, nivel),
        Object::Stream(s) => purgar_dict(&mut s.dict, report, sospechosos, nivel),
        Object::Array(a) => {
            for e in a.iter_mut() {
                purgar(e, report, sospechosos, nivel + 1);
            }
        }
        _ => {}
    }
}

fn purgar_dict(
    dict: &mut Dictionary,
    report: &mut CleanReport,
    sospechosos: &mut BTreeSet<ObjectId>,
    nivel: u32,
) {
    for (clave, etiqueta) in CLAVES_FUERA {
        if let Some(antes) = dict.remove(clave) {
            refs_de(&antes, sospechosos);
            report.push(RemovedField::new(etiqueta, "estructura del PDF"));
        }
    }

    if dict.has_type(b"Annot") {
        anonimizar_anotacion(dict, report);
    }

    for (_, valor) in dict.iter_mut() {
        purgar(valor, report, sospechosos, nivel + 1);
    }
}

/// Quita de un comentario quién lo escribió y cuándo, dejando lo que dice.
///
/// El texto de una anotación es contenido del documento, igual que un cambio
/// registrado en Word: se queda. Lo que se va es la identidad.
fn anonimizar_anotacion(annot: &mut Dictionary, report: &mut CleanReport) {
    for (clave, etiqueta) in ANOTACION_FUERA {
        if annot.remove(clave).is_some() {
            report.push(RemovedField::new(etiqueta, "comentarios del PDF"));
        }
    }

    // En un `/Widget` la clave `/T` es el nombre del campo del formulario, no
    // el autor. Quitarla dejaría el formulario sin forma de referirse a sus
    // propios campos.
    let es_campo = matches!(annot.get(b"Subtype").and_then(|o| o.as_name()), Ok(b"Widget"));
    if es_campo {
        return;
    }
    if let Some(antes) = annot.remove(b"T") {
        match texto_de(&antes) {
            Some(t) if !t.trim().is_empty() => report.push(RemovedField::with_value(
                "Autor del comentario",
                "comentarios del PDF",
                t,
            )),
            _ => report.push(RemovedField::new("Autor del comentario", "comentarios del PDF")),
        }
    }
}

// ----------------------------------------------------------- objetos colgando

/// Apunta los `ObjectId` que aparecen dentro de un valor, sin resolverlos.
fn refs_de(valor: &Object, fuera: &mut BTreeSet<ObjectId>) {
    match valor {
        Object::Reference(id) => {
            fuera.insert(*id);
        }
        Object::Array(a) => a.iter().for_each(|e| refs_de(e, fuera)),
        Object::Dictionary(d) => d.iter().for_each(|(_, v)| refs_de(v, fuera)),
        Object::Stream(s) => s.dict.iter().for_each(|(_, v)| refs_de(v, fuera)),
        _ => {}
    }
}

/// Borra los objetos que se quedaron sin nadie que los apunte.
///
/// Los candidatos salen de lo que acabamos de quitar, pero antes de borrar se
/// comprueba que **ningún objeto superviviente** los referencie. Sin esa
/// comprobación, un flujo compartido entre un `/PieceInfo` y el contenido real
/// de una página se iría por delante y la página saldría en blanco.
fn borrar_huerfanos(doc: &mut Document, sospechosos: &BTreeSet<ObjectId>) -> usize {
    if sospechosos.is_empty() {
        return 0;
    }

    // Cierre transitivo: si un `/PieceInfo` apuntaba a un diccionario que a su
    // vez apunta a un flujo con los datos privados, los dos sobran.
    let mut candidatos = sospechosos.clone();
    let mut cola: Vec<ObjectId> = candidatos.iter().copied().collect();
    while let Some(id) = cola.pop() {
        let Some(obj) = doc.objects.get(&id) else { continue };
        let mut hijos = BTreeSet::new();
        refs_de(obj, &mut hijos);
        for hijo in hijos {
            if candidatos.insert(hijo) {
                cola.push(hijo);
            }
        }
    }

    let mut vivos = BTreeSet::new();
    refs_de(&Object::Dictionary(doc.trailer.clone()), &mut vivos);
    for (id, obj) in &doc.objects {
        if candidatos.contains(id) {
            continue;
        }
        refs_de(obj, &mut vivos);
    }

    let fuera: Vec<ObjectId> =
        candidatos.iter().copied().filter(|id| !vivos.contains(id)).collect();
    for id in &fuera {
        doc.objects.remove(id);
    }
    fuera.len()
}

/// Avisa de los archivos incrustados, que traen sus propios metadatos dentro.
fn avisar_de_adjuntos(doc: &Document, report: &mut CleanReport) {
    let hay = doc.objects.values().any(|obj| match obj {
        Object::Dictionary(d) => d.has_type(b"Filespec"),
        Object::Stream(s) => s.dict.has_type(b"EmbeddedFile"),
        _ => false,
    });
    if hay {
        report.warn(
            "el PDF lleva archivos adjuntos: su contenido no se ha tocado y \
             puede traer metadatos propios",
        );
    }
}

// ------------------------------------------------------------------- cadenas

/// Convierte un valor de PDF en texto legible para el informe.
///
/// Las cadenas de un PDF vienen en dos codificaciones: UTF-16BE cuando
/// empiezan por la marca de orden de bytes, y PDFDocEncoding (casi Latin-1)
/// el resto del tiempo. Confundirlas convierte «Pérez» en «PÃ©rez».
fn texto_de(valor: &Object) -> Option<String> {
    let bytes = match valor {
        Object::String(b, _) => b.as_slice(),
        Object::Name(b) => b.as_slice(),
        Object::Integer(n) => return Some(n.to_string()),
        _ => return None,
    };

    if let [0xFE, 0xFF, resto @ ..] = bytes {
        let unidades: Vec<u16> =
            resto.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])).collect();
        return Some(String::from_utf16_lossy(&unidades));
    }

    let texto: String = bytes.iter().map(|&b| b as char).collect();
    // Las fechas llegan como `D:20240615143000+02'00'`. El prefijo es ruido
    // de formato, no información.
    Some(texto.strip_prefix("D:").unwrap_or(&texto).to_string())
}
