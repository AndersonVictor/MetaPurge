//! Limpieza de imágenes sin recodificar.
//!
//! Ninguno de estos motores descomprime los píxeles: reordenan y descartan
//! bloques del contenedor. Una foto de 12 MP pasa por aquí sin perder un
//! solo bit de calidad y sin pagar el coste de volver a comprimir.
//!
//! Qué se conserva, y por qué: todo lo que afecta a **cómo se ve** la imagen
//! —perfiles de color, gamma, transparencia, cuadros de animación— se queda.
//! Lo que se va es lo que describe de dónde salió: EXIF (con el GPS y el
//! modelo de cámara dentro), XMP, IPTC, comentarios y marcas de tiempo.

use crate::report::RemovedField;

/// Resultado de limpiar una imagen incrustada.
pub struct CleanedImage {
    pub bytes: Vec<u8>,
    /// Qué bloques se quitaron, ya en lenguaje de informe.
    pub removed: Vec<RemovedField>,
}

/// Limpia la imagen si reconocemos el formato.
///
/// Devuelve `None` si no es un formato que sepamos tratar, para que el
/// llamante la copie tal cual en vez de arriesgarse a romperla.
pub fn clean(bytes: &[u8], donde: &str) -> Option<CleanedImage> {
    let limpio = match bytes {
        [0xFF, 0xD8, 0xFF, ..] => jpeg(bytes),
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => png(bytes),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(bytes),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => gif(bytes),
        _ => return None,
    }?;

    // Si no se quitó nada, no gastamos una entrada del informe por imagen.
    if limpio.1.is_empty() {
        return Some(CleanedImage { bytes: limpio.0, removed: Vec::new() });
    }

    let removed = limpio
        .1
        .into_iter()
        .map(|etiqueta| RemovedField::new(etiqueta, donde.to_string()))
        .collect();

    Some(CleanedImage { bytes: limpio.0, removed })
}

/// `(bytes limpios, etiquetas de lo quitado)`
type Salida = Option<(Vec<u8>, Vec<String>)>;

// ---------------------------------------------------------------------- JPEG

/// Recorre los segmentos del JPEG y deja fuera los de metadatos.
///
/// Un JPEG es una cadena de segmentos `FF xx` con longitud propia. Los
/// marcadores de aplicación `APPn` son el cajón donde todo el mundo mete sus
/// cosas: APP1 lleva el EXIF (con GPS y número de serie de la cámara) y el
/// XMP; APP13 el IPTC de Photoshop. Se van.
///
/// Se quedan tres: APP0 (JFIF, densidad de píxeles), APP2 cuando lleva un
/// perfil ICC, y APP14 (Adobe), porque sin él un JPEG CMYK se ve con los
/// colores invertidos.
fn jpeg(bytes: &[u8]) -> Salida {
    let mut out = Vec::with_capacity(bytes.len());
    let mut quitados = Vec::new();
    out.extend_from_slice(&[0xFF, 0xD8]); // SOI

    let mut i = 2;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            // Relleno o archivo malformado: copiamos el resto y salimos.
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        let marcador = bytes[i + 1];

        // Marcadores sin carga útil.
        if marcador == 0xD8 || (0xD0..=0xD7).contains(&marcador) || marcador == 0x01 {
            out.extend_from_slice(&bytes[i..i + 2]);
            i += 2;
            continue;
        }
        if marcador == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            break;
        }

        if i + 3 >= bytes.len() {
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        let largo = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if largo < 2 || i + 2 + largo > bytes.len() {
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        let segmento = &bytes[i..i + 2 + largo];
        let carga = &bytes[i + 4..i + 2 + largo];

        // SOS: a partir de aquí vienen los datos comprimidos hasta EOI.
        // No hay más metadatos que buscar, así que copiamos el resto de
        // golpe en lugar de intentar interpretar bytes de entropía.
        if marcador == 0xDA {
            out.extend_from_slice(&bytes[i..]);
            break;
        }

        match etiqueta_jpeg(marcador, carga) {
            Some(etiqueta) => quitados.push(etiqueta),
            None => out.extend_from_slice(segmento),
        }
        i += 2 + largo;
    }

    Some((out, quitados))
}

/// Devuelve la etiqueta si el segmento hay que tirarlo; `None` si se queda.
fn etiqueta_jpeg(marcador: u8, carga: &[u8]) -> Option<String> {
    match marcador {
        0xE1 => Some(
            if carga.starts_with(b"Exif") {
                "EXIF (cámara, fecha y GPS)"
            } else {
                "XMP"
            }
            .to_string(),
        ),
        // APP2 solo se queda si de verdad es un perfil ICC.
        0xE2 if !carga.starts_with(b"ICC_PROFILE") => Some("APP2".to_string()),
        0xED => Some("IPTC / Photoshop".to_string()),
        0xEC => Some("Ducky (Photoshop «guardar para web»)".to_string()),
        0xFE => Some("Comentario".to_string()),
        // El resto de APPn que no sean JFIF (E0), ICC (E2) ni Adobe (EE).
        0xE3..=0xEB | 0xEF => Some(format!("APP{}", marcador - 0xE0)),
        _ => None,
    }
}

// ----------------------------------------------------------------------- PNG

/// Reescribe el PNG dejando fuera los trozos de texto y fecha.
///
/// Un PNG es una lista de trozos con nombre de cuatro letras. Los que
/// interesan aquí son `tEXt`/`zTXt`/`iTXt` (donde Photoshop y compañía
/// escriben autor, software y a veces el XMP entero), `tIME` (última
/// modificación) y `eXIf`. Todo lo demás se copia, incluidos los trozos
/// desconocidos: si no sabemos qué hace uno, quitarlo es más arriesgado que
/// dejarlo.
fn png(bytes: &[u8]) -> Salida {
    let mut out = Vec::with_capacity(bytes.len());
    let mut quitados = Vec::new();
    out.extend_from_slice(&bytes[..8]); // firma

    let mut i = 8;
    while i + 8 <= bytes.len() {
        let largo = u32::from_be_bytes(bytes[i..i + 4].try_into().ok()?) as usize;
        let tipo = &bytes[i + 4..i + 8];
        // 4 de longitud + 4 de tipo + datos + 4 de CRC.
        let fin = i.checked_add(12)?.checked_add(largo)?;
        if fin > bytes.len() {
            // Trozo truncado: copiamos lo que quede y paramos.
            out.extend_from_slice(&bytes[i..]);
            break;
        }

        match tipo {
            b"tEXt" | b"zTXt" | b"iTXt" => {
                // La clave del texto va antes del primer NUL y es legible:
                // «Software», «Author», «Comment»…
                let datos = &bytes[i + 8..i + 8 + largo];
                let clave = datos
                    .split(|&b| b == 0)
                    .next()
                    .and_then(|k| std::str::from_utf8(k).ok())
                    .filter(|k| !k.is_empty())
                    .unwrap_or("texto");
                quitados.push(format!("Texto PNG «{clave}»"));
            }
            b"tIME" => quitados.push("Fecha de modificación".to_string()),
            b"eXIf" => quitados.push("EXIF".to_string()),
            _ => out.extend_from_slice(&bytes[i..fin]),
        }

        if tipo == b"IEND" {
            break;
        }
        i = fin;
    }

    Some((out, quitados))
}

// ---------------------------------------------------------------------- WebP

/// Quita los trozos EXIF y XMP de un WebP extendido.
///
/// El detalle que se escapa fácil: en un WebP con cabecera `VP8X`, la
/// presencia de EXIF y XMP está anunciada por dos bits de banderas. Si se
/// borran los trozos y se dejan los bits puestos, los descodificadores
/// estrictos consideran el archivo inválido. Hay que apagarlos también.
fn webp(bytes: &[u8]) -> Salida {
    if bytes.len() < 12 {
        return None;
    }
    let mut cuerpo = Vec::with_capacity(bytes.len());
    let mut quitados = Vec::new();

    let mut i = 12; // "RIFF" + tamaño + "WEBP"
    while i + 8 <= bytes.len() {
        let tipo = &bytes[i..i + 4];
        let largo = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        // Los trozos RIFF se rellenan a tamaño par.
        let con_relleno = largo + (largo & 1);
        let fin = i.checked_add(8)?.checked_add(con_relleno)?;
        if fin > bytes.len() {
            cuerpo.extend_from_slice(&bytes[i..]);
            break;
        }

        match tipo {
            b"EXIF" => quitados.push("EXIF".to_string()),
            b"XMP " => quitados.push("XMP".to_string()),
            _ => {
                let desde = cuerpo.len();
                cuerpo.extend_from_slice(&bytes[i..fin]);
                // Apagar los bits de EXIF (0x08) y XMP (0x04) del VP8X.
                if tipo == b"VP8X" && cuerpo.len() > desde + 8 {
                    cuerpo[desde + 8] &= !0x0C;
                }
            }
        }
        i = fin;
    }

    if quitados.is_empty() {
        return Some((bytes.to_vec(), quitados));
    }

    // Cabecera RIFF con el tamaño nuevo: "WEBP" + los trozos que quedan.
    let mut out = Vec::with_capacity(cuerpo.len() + 12);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((cuerpo.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&cuerpo);
    Some((out, quitados))
}

// ------------------------------------------------------------------------ GIF

/// Quita comentarios y extensiones de aplicación de un GIF.
///
/// Se conserva la extensión `NETSCAPE2.0`, que es la que hace que un GIF
/// animado se repita: quitarla cambiaría cómo se ve. Las demás extensiones
/// de aplicación son firmas de la herramienta que lo generó.
fn gif(bytes: &[u8]) -> Salida {
    let mut out = Vec::with_capacity(bytes.len());
    let mut quitados = Vec::new();

    // Cabecera de 13 bytes, más la tabla global de color si la hay.
    if bytes.len() < 13 {
        return None;
    }
    let mut i = 13;
    let campos = bytes[10];
    if campos & 0x80 != 0 {
        i += 3 * (1 << ((campos & 0x07) + 1));
    }
    if i > bytes.len() {
        return None;
    }
    out.extend_from_slice(&bytes[..i]);

    while i < bytes.len() {
        match bytes[i] {
            // Extensión: 0x21, etiqueta, y luego sub-bloques.
            0x21 if i + 1 < bytes.len() => {
                let etiqueta = bytes[i + 1];
                let fin = fin_subbloques(bytes, i + 2)?;
                let bloque = &bytes[i..fin];

                let fuera = match etiqueta {
                    0xFE => {
                        quitados.push("Comentario".to_string());
                        true
                    }
                    0xFF => {
                        // Los 11 bytes tras la longitud son el identificador.
                        let id = bytes.get(i + 3..i + 14).unwrap_or(b"");
                        if id.starts_with(b"NETSCAPE") {
                            false
                        } else {
                            let nombre = String::from_utf8_lossy(&id[..id.len().min(8)]);
                            quitados.push(format!("Extensión «{}»", nombre.trim()));
                            true
                        }
                    }
                    _ => false,
                };
                if !fuera {
                    out.extend_from_slice(bloque);
                }
                i = fin;
            }
            // Descriptor de imagen y trailer: se copia lo que queda tal cual.
            _ => {
                out.extend_from_slice(&bytes[i..]);
                break;
            }
        }
    }

    Some((out, quitados))
}

/// Final de una cadena de sub-bloques GIF, incluido el bloque terminador 0.
fn fin_subbloques(bytes: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let largo = *bytes.get(i)? as usize;
        i += 1;
        if largo == 0 {
            return Some(i);
        }
        i = i.checked_add(largo)?;
        if i > bytes.len() {
            return None;
        }
    }
}
