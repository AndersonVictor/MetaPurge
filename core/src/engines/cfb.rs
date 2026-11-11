//! Motor para Office 97-2003 (doc, xls, ppt) y cualquier otro contenedor
//! CFB/OLE2.
//!
//! Un CFB es un sistema de archivos en miniatura dentro de un archivo:
//! almacenamientos (carpetas), flujos (archivos) y una tabla de asignación de
//! sectores. Los metadatos estándar viven en flujos cuyo nombre empieza por el
//! byte `0x05`, el prefijo que la norma reserva para los **conjuntos de
//! propiedades**: `\x05SummaryInformation` tiene el autor, el título y las
//! fechas; `\x05DocumentSummaryInformation`, la empresa, el responsable y las
//! propiedades personalizadas.
//!
//! Dos cosas que este formato obliga a hacer y que no hacen falta en los
//! demás:
//!
//! **Los sectores liberados no se vacían.** Quitar un flujo marca sus sectores
//! como libres en la tabla, pero los bytes siguen ahí: el autor seguiría
//! legible con un editor hexadecimal. Por eso cada flujo se sobrescribe con
//! ceros **antes** de quitarlo.
//!
//! **Cada aplicación guarda además el usuario en su propio flujo.** Excel lo
//! mete en un registro `WriteAccess` dentro de `Workbook`, y PowerPoint en el
//! flujo `Current User`. Los dos se tratan aquí, siempre sin cambiar ninguna
//! longitud: se blanquea el contenido en el sitio, así que la estructura del
//! archivo queda exactamente como estaba.
//!
//! Lo que **no** se toca es lo que Word guarda en su tabla interna: la lista
//! de las últimas diez veces que se guardó el documento, con nombre y ruta
//! completa, y la tabla de autores de los cambios registrados. Están dentro
//! del flujo `WordDocument`, referenciadas por desplazamientos del FIB, y
//! reescribirlas a ciegas es la mejor manera de romper un documento. El
//! informe lo dice en voz alta en vez de dejar creer que el archivo quedó
//! limpio.

use super::{Cleaned, EngineError};
use crate::report::{CleanReport, RemovedField};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::SystemTime;

/// Prefijo que la norma CFB reserva para los conjuntos de propiedades.
const PREFIJO_PROPIEDADES: char = '\u{5}';

/// Identificador del registro `WriteAccess` de Excel: el nombre con el que se
/// abrió el libro por última vez.
const BIFF_WRITE_ACCESS: u16 = 0x005C;

/// Limpia un contenedor CFB completo.
pub fn clean(bytes: &[u8]) -> Result<Cleaned, EngineError> {
    let mut comp = cfb::CompoundFile::open(Cursor::new(bytes.to_vec()))
        .map_err(|e| EngineError::Malformed(format!("no se pudo leer el contenedor: {e}")))?;

    let mut report = CleanReport::new("cfb");

    // Recorrer antes de tocar nada: el iterador presta el contenedor entero.
    let mut propiedades: Vec<PathBuf> = Vec::new();
    let mut almacenamientos: Vec<PathBuf> = Vec::new();
    let mut flujos: Vec<PathBuf> = Vec::new();

    for entrada in comp.walk() {
        let ruta = entrada.path().to_path_buf();
        if entrada.is_storage() {
            almacenamientos.push(ruta);
            continue;
        }
        let nombre = entrada.name().to_string();
        flujos.push(ruta.clone());
        if nombre.starts_with(PREFIJO_PROPIEDADES) {
            propiedades.push(ruta);
        }
    }

    // --- 1. Conjuntos de propiedades: leer, contar y vaciar.
    for ruta in &propiedades {
        let datos = leer_flujo(&mut comp, ruta).unwrap_or_default();
        let donde = ruta.to_string_lossy().replace('\u{5}', "");
        report.removed.extend(describir_propiedades(&datos, &donde));

        if let Err(e) = vaciar_y_quitar(&mut comp, ruta) {
            report.warn(format!("no se pudo quitar «{donde}»: {e}"));
        }
    }

    // --- 2. El usuario que cada aplicación guarda por su cuenta.
    for ruta in &flujos {
        if propiedades.contains(ruta) {
            continue;
        }
        match ruta.file_name().and_then(|n| n.to_str()) {
            Some("Workbook") | Some("Book") => blanquear(&mut comp, ruta, &mut report, excel),
            Some("Current User") => blanquear(&mut comp, ruta, &mut report, powerpoint),
            _ => {}
        }
    }

    // --- 3. Fechas de los almacenamientos.
    //
    // La norma exige que los flujos lleven fecha cero, pero los
    // almacenamientos sí la guardan, y ahí queda cuándo se creó el documento.
    for ruta in &almacenamientos {
        let _ = comp.set_created_time(ruta, SystemTime::UNIX_EPOCH);
        let _ = comp.set_modified_time(ruta, SystemTime::UNIX_EPOCH);
    }

    if flujos.iter().any(|r| r.file_name().and_then(|n| n.to_str()) == Some("WordDocument")) {
        report.warn(
            "Word 97-2003 guarda dentro del documento la lista de los últimos \
             diez guardados, con nombre de usuario y ruta completa, y la tabla \
             de autores de los cambios registrados. Eso no se puede reescribir \
             sin riesgo de romper el archivo: para quitarlo de verdad, ábrelo y \
             guárdalo como .docx",
        );
    }

    comp.flush().map_err(|e| EngineError::Corrupted(e.to_string()))?;
    let bytes_nuevos = comp.into_inner().into_inner();

    // Comprobación propia, con el original aún intacto: el contenedor tiene
    // que seguir abriéndose y conservando todos los flujos que no quitamos.
    let revisado = cfb::CompoundFile::open(Cursor::new(bytes_nuevos.clone()))
        .map_err(|e| EngineError::Corrupted(format!("el contenedor resultante no abre: {e}")))?;
    let quedan = revisado.walk().filter(|e| e.is_stream()).count();
    let esperados = flujos.len() - propiedades.len();
    if quedan != esperados {
        return Err(EngineError::Corrupted(format!(
            "esperaba {esperados} flujos en el resultado y hay {quedan}"
        )));
    }

    report.bytes_before = bytes.len() as u64;
    report.bytes_after = bytes_nuevos.len() as u64;
    Ok(Cleaned { bytes: bytes_nuevos, report })
}

/// Comprueba que unos bytes siguen siendo un contenedor CFB abrible.
pub fn verify(bytes: &[u8]) -> Result<(), EngineError> {
    cfb::CompoundFile::open(Cursor::new(bytes.to_vec()))
        .map(|_| ())
        .map_err(|e| EngineError::Corrupted(format!("el contenedor resultante no abre: {e}")))
}

// ------------------------------------------------------------------ flujos

type Comp = cfb::CompoundFile<Cursor<Vec<u8>>>;

fn leer_flujo(comp: &mut Comp, ruta: &PathBuf) -> std::io::Result<Vec<u8>> {
    let mut flujo = comp.open_stream(ruta)?;
    let mut datos = Vec::with_capacity(flujo.len() as usize);
    flujo.read_to_end(&mut datos)?;
    Ok(datos)
}

/// Sobrescribe un flujo con ceros y después lo quita.
///
/// El orden importa: `remove_stream` solo marca los sectores como libres, no
/// los borra. Sin la pasada de ceros, el nombre del autor seguiría dentro del
/// archivo aunque ya no hubiese nada apuntándolo.
fn vaciar_y_quitar(comp: &mut Comp, ruta: &PathBuf) -> std::io::Result<()> {
    {
        let mut flujo = comp.open_stream(ruta)?;
        let largo = flujo.len();
        flujo.seek(SeekFrom::Start(0))?;
        // De 64 KiB en 64 KiB: un conjunto de propiedades es pequeño, pero
        // esto también vale para los que no lo son.
        let bloque = vec![0u8; 64 * 1024];
        let mut escritos = 0u64;
        while escritos < largo {
            let cuanto = ((largo - escritos) as usize).min(bloque.len());
            flujo.write_all(&bloque[..cuanto])?;
            escritos += cuanto as u64;
        }
        flujo.flush()?;
    }
    comp.remove_stream(ruta)
}

/// Aplica una transformación **de la misma longitud** a un flujo.
///
/// La restricción no es casual: estos flujos llevan desplazamientos internos
/// hacia sus propias partes. Cambiar una longitud obligaría a recalcularlos
/// todos, y equivocarse en uno deja el archivo irrecuperable.
fn blanquear<F>(comp: &mut Comp, ruta: &PathBuf, report: &mut CleanReport, arreglo: F)
where
    F: Fn(&mut [u8]) -> Option<RemovedField>,
{
    let Ok(mut datos) = leer_flujo(comp, ruta) else { return };
    let antes = datos.len();

    let Some(campo) = arreglo(&mut datos) else { return };
    debug_assert_eq!(antes, datos.len(), "el blanqueo no puede cambiar la longitud");

    let escrito = comp.open_stream(ruta).and_then(|mut f| {
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&datos)?;
        f.flush()
    });

    match escrito {
        Ok(()) => report.push(campo),
        Err(e) => report.warn(format!("no se pudo reescribir «{}»: {e}", ruta.display())),
    }
}

/// Blanquea el registro `WriteAccess` del libro de Excel.
///
/// Un flujo BIFF es una ristra de registros `id (2) + largo (2) + datos`. El
/// `WriteAccess` ocupa 112 bytes rellenos de espacios, así que se puede dejar
/// como una cadena vacía con el mismo relleno: longitud idéntica, registro
/// válido, nombre fuera.
fn excel(datos: &mut [u8]) -> Option<RemovedField> {
    let mut i = 0usize;
    while i + 4 <= datos.len() {
        let id = u16::from_le_bytes([datos[i], datos[i + 1]]);
        let largo = u16::from_le_bytes([datos[i + 2], datos[i + 3]]) as usize;
        let cuerpo = i + 4;
        if cuerpo + largo > datos.len() {
            break;
        }

        if id == BIFF_WRITE_ACCESS && largo >= 3 {
            let campo = &mut datos[cuerpo..cuerpo + largo];
            let nombre = nombre_biff(campo);

            // Un registro ya blanqueado no se vuelve a contar: el informe de
            // una segunda pasada diría que había un nombre que no había.
            if nombre.as_deref().unwrap_or("").is_empty() {
                return None;
            }
            // `cch = 0`, `flags = 0` (cadena de 8 bits) y el resto a espacios,
            // que es justo con lo que Excel rellena este registro.
            campo[..3].fill(0);
            campo[3..].fill(b' ');
            return Some(match nombre {
                Some(n) => RemovedField::with_value(
                    "Nombre de usuario de Excel",
                    "registro WriteAccess",
                    n,
                ),
                None => RemovedField::new("Nombre de usuario de Excel", "registro WriteAccess"),
            });
        }

        i = cuerpo + largo;
    }
    None
}

/// Lee la cadena `XLUnicodeString` del `WriteAccess`, para el informe.
fn nombre_biff(campo: &[u8]) -> Option<String> {
    let cch = u16::from_le_bytes([campo[0], campo[1]]) as usize;
    let ancho = campo[2] & 1 == 1;
    let cuerpo = &campo[3..];

    if ancho {
        let bytes = cuerpo.get(..cch * 2)?;
        let unidades: Vec<u16> =
            bytes.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        Some(String::from_utf16_lossy(&unidades))
    } else {
        let bytes = cuerpo.get(..cch)?;
        Some(bytes.iter().map(|&b| b as char).collect())
    }
}

/// Blanquea el nombre de usuario del flujo `Current User` de PowerPoint.
///
/// `CurrentUserAtom` es una cabecera de registro de 8 bytes y, detrás, campos
/// de tamaño fijo. Los desplazamientos van como constantes y no como un
/// `8 + 4 + 4 + …` escrito en la cabeza: equivocarse en dos bytes aquí
/// significa leer `docFileVersion` creyendo que es la longitud del nombre.
///
/// ```text
/// 0   cabecera de registro (8)
/// 8   size (4)
/// 12  headerToken (4)
/// 16  offsetToCurrentEdit (4)
/// 20  lenUserName (2)
/// 22  docFileVersion (2)
/// 24  majorVersion (1) + minorVersion (1) + unused (2)
/// 28  ansiUserName (lenUserName), y detrás el mismo nombre en UTF-16
/// ```
///
/// `lenUserName` se deja como está y solo se ponen a cero los bytes del
/// nombre: así `offsetToCurrentEdit`, que apunta al flujo de la presentación,
/// sigue siendo válido.
fn powerpoint(datos: &mut [u8]) -> Option<RemovedField> {
    const LEN_USER_NAME: usize = 20;
    const ANSI_USER_NAME: usize = 28;

    let crudo = datos.get(LEN_USER_NAME..LEN_USER_NAME + 2)?;
    let largo = u16::from_le_bytes([crudo[0], crudo[1]]) as usize;
    if largo == 0 {
        return None;
    }

    // Si las cuentas no cuadran, el flujo no tiene la forma que esperábamos:
    // mejor no tocarlo que dejar una presentación que no abre.
    let ansi = datos.get(ANSI_USER_NAME..ANSI_USER_NAME + largo)?;
    let nombre: String = ansi.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    if nombre.trim().is_empty() {
        // Ya estaba blanqueado: una segunda pasada no debe volver a contarlo.
        return None;
    }

    // Detrás del nombre en ANSI viene el mismo nombre en UTF-16, que ocupa el
    // doble. Si el flujo acaba antes, se blanquea hasta donde llegue.
    let fin = (ANSI_USER_NAME + largo * 3).min(datos.len());
    datos[ANSI_USER_NAME..fin].fill(0);

    Some(RemovedField::with_value(
        "Último usuario de PowerPoint",
        "flujo Current User",
        nombre,
    ))
}

// ----------------------------------------------- conjuntos de propiedades

/// Propiedades de `\x05SummaryInformation`, por identificador.
const SUMMARY: [(u32, &str); 12] = [
    (2, "Título"),
    (3, "Asunto"),
    (4, "Autor"),
    (5, "Palabras clave"),
    (6, "Comentarios"),
    (7, "Plantilla"),
    (8, "Última modificación por"),
    (9, "Número de revisión"),
    (10, "Tiempo total de edición"),
    (11, "Última impresión"),
    (12, "Fecha de creación"),
    (13, "Fecha de modificación"),
];

/// Propiedades de `\x05DocumentSummaryInformation`.
const DOC_SUMMARY: [(u32, &str); 6] = [
    (2, "Categoría"),
    (3, "Destino de la presentación"),
    (14, "Responsable"),
    (15, "Empresa"),
    (23, "Estado del contenido"),
    (25, "Versión del documento"),
];

/// Lee un conjunto de propiedades y describe lo que contenía.
///
/// El formato es el mismo para los dos flujos: cabecera de 28 bytes, una tabla
/// de secciones, y dentro de cada sección una tabla de `(identificador,
/// desplazamiento)` seguida de los valores. Los identificadores se repiten
/// entre flujos con significados distintos, así que qué tabla de nombres usar
/// se decide por el nombre del flujo.
fn describir_propiedades(datos: &[u8], donde: &str) -> Vec<RemovedField> {
    let nombres: &[(u32, &str)] =
        if donde.contains("DocumentSummary") { &DOC_SUMMARY } else { &SUMMARY };

    let mut campos = Vec::new();
    let Some(secciones) = secciones(datos) else { return campos };

    if secciones.len() > 1 && !nombres.is_empty() && donde.contains("DocumentSummary") {
        // La segunda sección de DocumentSummaryInformation es el diccionario
        // de propiedades personalizadas: nombres que puso quien creó el
        // documento, y que por eso mismo suelen ser los más específicos.
        campos.push(RemovedField::new("Propiedades personalizadas", donde.to_string()));
    }

    let Some(&seccion) = secciones.first() else { return campos };
    for (id, valor) in propiedades(datos, seccion) {
        let Some((_, etiqueta)) = nombres.iter().find(|(k, _)| *k == id) else { continue };
        match texto_propiedad(datos, valor, id) {
            Some(t) if !t.trim().is_empty() => {
                campos.push(RemovedField::with_value(*etiqueta, donde.to_string(), t))
            }
            _ => campos.push(RemovedField::new(*etiqueta, donde.to_string())),
        }
    }
    campos
}

/// Desplazamientos de cada sección del conjunto de propiedades.
fn secciones(datos: &[u8]) -> Option<Vec<usize>> {
    // Orden de bytes: siempre `FE FF` (little-endian) en la práctica.
    if u16::from_le_bytes([*datos.first()?, *datos.get(1)?]) != 0xFFFE {
        return None;
    }
    let cuantas = u32le(datos, 24)? as usize;
    if cuantas == 0 || cuantas > 8 {
        return None;
    }
    // Cada entrada son 16 bytes de FMTID más 4 de desplazamiento.
    (0..cuantas).map(|i| u32le(datos, 28 + i * 20 + 16).map(|v| v as usize)).collect()
}

/// `(identificador, desplazamiento absoluto del valor)` de cada propiedad.
fn propiedades(datos: &[u8], seccion: usize) -> Vec<(u32, usize)> {
    let Some(cuantas) = u32le(datos, seccion + 4) else { return Vec::new() };
    // Un conjunto de propiedades legítimo no pasa de unos cientos.
    let cuantas = (cuantas as usize).min(4096);

    (0..cuantas)
        .filter_map(|i| {
            let base = seccion + 8 + i * 8;
            let id = u32le(datos, base)?;
            let desp = u32le(datos, base + 4)? as usize;
            Some((id, seccion + desp))
        })
        .collect()
}

/// Convierte un valor de propiedad en texto para el informe.
fn texto_propiedad(datos: &[u8], en: usize, id: u32) -> Option<String> {
    const VT_I2: u32 = 0x0002;
    const VT_I4: u32 = 0x0003;
    const VT_LPSTR: u32 = 0x001E;
    const VT_LPWSTR: u32 = 0x001F;
    const VT_FILETIME: u32 = 0x0040;
    /// El identificador 10 es `TotalEditTime`: un `FILETIME` que no es una
    /// fecha sino una duración.
    const TOTAL_EDIT_TIME: u32 = 10;

    let tipo = u32le(datos, en)?;
    let cuerpo = en + 4;

    match tipo {
        VT_I2 => Some(u16::from_le_bytes([*datos.get(cuerpo)?, *datos.get(cuerpo + 1)?]).to_string()),
        VT_I4 => Some(u32le(datos, cuerpo)?.to_string()),

        VT_LPSTR => {
            let largo = u32le(datos, cuerpo)? as usize;
            let bytes = datos.get(cuerpo + 4..cuerpo + 4 + largo)?;
            // Terminador nulo incluido en la longitud.
            Some(bytes.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect())
        }

        VT_LPWSTR => {
            let caracteres = u32le(datos, cuerpo)? as usize;
            let bytes = datos.get(cuerpo + 4..cuerpo + 4 + caracteres * 2)?;
            let unidades: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .take_while(|&u| u != 0)
                .collect();
            Some(String::from_utf16_lossy(&unidades))
        }

        VT_FILETIME => {
            let bajo = u32le(datos, cuerpo)? as u64;
            let alto = u32le(datos, cuerpo + 4)? as u64;
            let ft = (alto << 32) | bajo;
            if ft == 0 {
                return None;
            }
            if id == TOTAL_EDIT_TIME {
                return Some(format!("{} minutos de edición", ft / 10_000_000 / 60));
            }
            Some(fecha(ft))
        }

        _ => None,
    }
}

fn u32le(datos: &[u8], en: usize) -> Option<u32> {
    let b = datos.get(en..en + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Formatea un `FILETIME` como fecha legible.
///
/// Un `FILETIME` cuenta intervalos de 100 ns desde 1601. La conversión a
/// calendario se hace con la aritmética de días de Howard Hinnant, que no
/// necesita tablas ni una dependencia de fechas entera para esto.
fn fecha(ft: u64) -> String {
    /// Días entre 1601-01-01 y 1970-01-01.
    const DIAS_1601_A_1970: i64 = 134_774;

    let segundos = (ft / 10_000_000) as i64;
    let dias = segundos / 86_400 - DIAS_1601_A_1970;
    let hora = segundos % 86_400;

    let z = dias + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;

    let dia = doy - (153 * mp + 2) / 5 + 1;
    let mes = if mp < 10 { mp + 3 } else { mp - 9 };
    let anio = yoe as i64 + era * 400 + i64::from(mes <= 2);

    format!(
        "{anio:04}-{mes:02}-{dia:02} {:02}:{:02}:{:02}",
        hora / 3600,
        (hora % 3600) / 60,
        hora % 60
    )
}
