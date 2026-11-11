//! Bisturí XML compartido por los motores OOXML y ODF.
//!
//! Trabaja en flujo: lee eventos y los vuelve a escribir, descartando los que
//! sobran. No construye un árbol en memoria, así que el coste es lineal y
//! apenas asigna — importa porque un `word/document.xml` de una tesis puede
//! pasar de 10 MB.
//!
//! Escribir de vuelta cada evento tal cual llegó conserva la declaración, las
//! etiquetas vacías y los espacios del original. Eso no es cosmético: Word
//! acepta el archivo precisamente porque solo cambia lo que quisimos cambiar.

use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use quick_xml::{Reader, Writer};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Qué quitar. Todo se compara por **nombre local**, sin el prefijo de
/// espacio de nombres: un `w:rsidR` y un `w14:rsidR` son el mismo metadato, y
/// los prefijos los elige quien generó el archivo.
#[derive(Debug, Default, Clone)]
pub struct Rules<'a> {
    /// Elementos cuyo subárbol entero desaparece.
    pub drop_elements: &'a [&'a str],
    /// Atributos que desaparecen, por nombre exacto.
    pub drop_attrs: &'a [&'a str],
    /// Atributos que desaparecen por prefijo del nombre local (`rsid`).
    pub drop_attr_prefixes: &'a [&'a str],
    /// Atributos que se quedan pero con el valor vaciado.
    ///
    /// Hace falta para los que el esquema declara obligatorios: `w:author`
    /// en un cambio registrado es requerido, así que borrarlo rompería el
    /// archivo. Vaciarlo quita el dato y mantiene el documento válido.
    pub blank_attrs: &'a [&'a str],
    /// Al descartar un elemento, si lleva alguno de estos atributos se
    /// guarda su valor para enseñárselo al usuario en el informe.
    pub capture_attrs: &'a [&'a str],
}

#[derive(Debug, Default)]
pub struct Scrubbed {
    pub xml: Vec<u8>,
    /// nombre local → cuántas veces se quitó.
    pub elements: BTreeMap<String, usize>,
    pub attrs: BTreeMap<String, usize>,
    /// (elemento, valor) de lo que merecía enseñarse.
    pub samples: Vec<(String, String)>,
}

impl Scrubbed {
    /// `true` si no se quitó nada: el XML sale igual que entró.
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty() && self.attrs.is_empty()
    }
}

/// Nombre local de un `QName`, en UTF-8 best effort.
fn local<'a>(name: QName<'a>) -> &'a str {
    name.local_name().into_inner()
}

/// Aplica las reglas y devuelve el XML resultante.
pub fn scrub(xml: &[u8], rules: &Rules) -> Result<Scrubbed, quick_xml::Error> {
    // OOXML siempre es UTF-8; si algún generador exótico mandase otra cosa,
    // devolvemos el original sin tocar en lugar de corromperlo.
    let Ok(text) = std::str::from_utf8(xml) else {
        return Ok(Scrubbed { xml: xml.to_vec(), ..Default::default() });
    };

    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new(Vec::with_capacity(xml.len()));
    let mut out = Scrubbed::default();

    loop {
        match reader.read_event()? {
            Event::Eof => break,

            Event::Start(e) => {
                if rules.drop_elements.contains(&local(e.name())) {
                    note_drop(&mut out, &e, rules);
                    // El nombre hay que copiarlo: `read_to_end` necesita el
                    // QName mientras el evento sigue prestado del origen.
                    let name = e.name().into_inner().to_owned();
                    reader.read_to_end(QName(&name))?;
                } else {
                    writer.write_event(Event::Start(filter_attrs(&e, rules, &mut out)))?;
                }
            }

            Event::Empty(e) => {
                if rules.drop_elements.contains(&local(e.name())) {
                    note_drop(&mut out, &e, rules);
                } else {
                    writer.write_event(Event::Empty(filter_attrs(&e, rules, &mut out)))?;
                }
            }

            other => writer.write_event(other)?,
        }
    }

    out.xml = writer.into_inner();
    Ok(out)
}

/// Apunta un elemento descartado y, si procede, el valor que iba dentro.
fn note_drop(out: &mut Scrubbed, e: &BytesStart<'_>, rules: &Rules) {
    let name = local(e.name()).to_string();
    *out.elements.entry(name.clone()).or_insert(0) += 1;

    if rules.capture_attrs.is_empty() {
        return;
    }
    for attr in e.attributes().with_checks(false).flatten() {
        if rules.capture_attrs.contains(&local(attr.key)) {
            let valor = attr.value.trim();
            if !valor.is_empty() {
                out.samples.push((name.clone(), valor.to_string()));
            }
            break;
        }
    }
}

/// Reconstruye la etiqueta sin los atributos prohibidos.
///
/// Los que se conservan se vuelven a empujar con su valor **tal como estaba
/// escrito en el origen**, sin desescapar y volver a escapar: así un `&amp;`
/// no se convierte en `&amp;amp;` al pasar por aquí.
fn filter_attrs<'a>(
    e: &BytesStart<'a>,
    rules: &Rules,
    out: &mut Scrubbed,
) -> BytesStart<'a> {
    let name = e.name().into_inner().to_owned();
    let mut tag = BytesStart::new(name);
    let mut tocado = false;

    for attr in e.attributes().with_checks(false).flatten() {
        let key = local(attr.key);
        let fuera = rules.drop_attrs.contains(&key)
            || rules.drop_attr_prefixes.iter().any(|p| key.starts_with(p));

        if fuera {
            *out.attrs.entry(key.to_string()).or_insert(0) += 1;
            tocado = true;
            continue;
        }

        let valor = if rules.blank_attrs.contains(&key) && !attr.value.is_empty() {
            *out.attrs.entry(key.to_string()).or_insert(0) += 1;
            tocado = true;
            Cow::Borrowed("")
        } else {
            Cow::Owned(attr.value.into_owned())
        };

        tag.push_attribute(Attribute { key: attr.key, value: valor });
    }

    // Si no se quitó nada, devolver la etiqueta original evita reordenar o
    // renormalizar atributos que no teníamos por qué tocar.
    if tocado {
        tag
    } else {
        e.clone()
    }
}

// ------------------------------------------------- utilidades compartidas

/// Nombre local de un `QName`, para quien no quiera repetir el desenvuelto.
pub fn local_name<'a>(name: QName<'a>) -> &'a str {
    local(name)
}

/// Valor de un atributo por nombre local, ignorando el prefijo.
pub fn attr(e: &BytesStart<'_>, clave: &str) -> Option<String> {
    e.attributes()
        .with_checks(false)
        .flatten()
        .find(|a| local(a.key) == clave)
        .map(|a| a.value.into_owned())
}

/// Quita los `<elemento>` para los que `fuera` devuelve una etiqueta.
///
/// Es el complemento del bisturí de [`scrub`]: aquí la decisión no depende del
/// nombre del elemento sino de sus atributos. Hace falta en los dos motores de
/// paquete —`<Relationship Target="...">` en OOXML, `<config:config-item
/// config:name="PrinterName">` en ODF— y en los dos por el mismo motivo: lo
/// que delata no es la etiqueta, es a qué apunta.
pub fn drop_elements_if<F>(xml: &[u8], elemento: &str, mut fuera: F) -> (Vec<u8>, Vec<String>)
where
    F: FnMut(&BytesStart<'_>) -> Option<String>,
{
    let Ok(text) = std::str::from_utf8(xml) else {
        return (xml.to_vec(), Vec::new());
    };
    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new(Vec::with_capacity(xml.len()));
    let mut quitados = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,

            Ok(Event::Empty(e)) if local(e.name()) == elemento => match fuera(&e) {
                Some(etiqueta) => quitados.push(etiqueta),
                None => {
                    let _ = writer.write_event(Event::Empty(e));
                }
            },

            Ok(Event::Start(e)) if local(e.name()) == elemento => match fuera(&e) {
                Some(etiqueta) => {
                    quitados.push(etiqueta);
                    let nombre = e.name().into_inner().to_owned();
                    if reader.read_to_end(QName(&nombre)).is_err() {
                        break;
                    }
                }
                None => {
                    let _ = writer.write_event(Event::Start(e));
                }
            },

            Ok(otro) => {
                let _ = writer.write_event(otro);
            }
        }
    }

    (writer.into_inner(), quitados)
}

/// Lee el texto de los elementos que interesan, como `(etiqueta, valor)`.
///
/// Se usa **antes** de tirar una parte de metadatos: el usuario merece ver que
/// lo que estaba filtrando era «Autor: Juan Pérez», no un recuento abstracto.
pub fn texts(xml: &[u8], interesan: &[(&str, &str)]) -> Vec<(String, String)> {
    let Ok(text) = std::str::from_utf8(xml) else { return Vec::new() };
    let mut reader = Reader::from_str(text);
    let mut campos = Vec::new();
    let mut actual: Option<(String, String)> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) | Err(_) => break,

            Ok(Event::Start(e)) => {
                let nombre = local(e.name());
                actual = interesan
                    .iter()
                    .find(|(k, _)| *k == nombre)
                    .map(|(_, etiqueta)| ((*etiqueta).to_string(), String::new()));
            }

            Ok(Event::Text(t)) => {
                if let Some((_, acumulado)) = actual.as_mut() {
                    acumulado.push_str(&t);
                }
            }

            Ok(Event::End(_)) => {
                if let Some((etiqueta, valor)) = actual.take() {
                    if !valor.trim().is_empty() {
                        campos.push((etiqueta, valor));
                    }
                }
            }

            _ => {}
        }
    }
    campos
}

/// Hijos que solo desaparecen cuando están dentro de un elemento concreto.
///
/// En ODF un `<dc:creator>` dentro de `<office:change-info>` es el nombre de
/// quien hizo el cambio —metadato— y el mismo elemento en otro sitio puede ser
/// un campo que el usuario insertó a propósito en el texto. Decidir por nombre
/// local a secas, como hace [`Rules`], no distingue los dos casos.
#[derive(Debug, Clone)]
pub struct Within<'a> {
    /// Nombre local del contenedor.
    pub container: &'a str,
    /// Nombres locales de los hijos que se van.
    pub drop_children: &'a [&'a str],
}

/// Aplica las reglas contextuales y devuelve el XML resultante.
pub fn scrub_within(xml: &[u8], reglas: &[Within]) -> Result<Scrubbed, quick_xml::Error> {
    let Ok(text) = std::str::from_utf8(xml) else {
        return Ok(Scrubbed { xml: xml.to_vec(), ..Default::default() });
    };

    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new(Vec::with_capacity(xml.len()));
    let mut out = Scrubbed::default();

    // Cuántos contenedores de cada regla tenemos abiertos ahora mismo, y a
    // qué regla correspondía cada elemento abierto, para descontar al cerrar.
    let mut abiertos = vec![0usize; reglas.len()];
    let mut pila: Vec<Option<usize>> = Vec::new();

    loop {
        match reader.read_event()? {
            Event::Eof => break,

            Event::Start(e) => {
                let nombre = local(e.name());

                if dentro(&abiertos, reglas, nombre) {
                    anotar(&mut out, nombre);
                    let fin = e.name().into_inner().to_owned();
                    // El texto se guarda para el informe: es el dato que el
                    // archivo estaba filtrando.
                    match reader.read_text(QName(&fin)) {
                        Ok(valor) if !valor.trim().is_empty() => {
                            out.samples.push((nombre.to_string(), valor.trim().to_string()));
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                    continue;
                }

                let regla = reglas.iter().position(|r| r.container == nombre);
                if let Some(i) = regla {
                    abiertos[i] += 1;
                }
                pila.push(regla);
                writer.write_event(Event::Start(e))?;
            }

            Event::End(e) => {
                if let Some(Some(i)) = pila.pop() {
                    abiertos[i] = abiertos[i].saturating_sub(1);
                }
                writer.write_event(Event::End(e))?;
            }

            Event::Empty(e) => {
                let nombre = local(e.name());
                if dentro(&abiertos, reglas, nombre) {
                    anotar(&mut out, nombre);
                } else {
                    writer.write_event(Event::Empty(e))?;
                }
            }

            other => writer.write_event(other)?,
        }
    }

    out.xml = writer.into_inner();
    Ok(out)
}

/// `true` si `nombre` hay que quitarlo con los contenedores que hay abiertos.
fn dentro(abiertos: &[usize], reglas: &[Within], nombre: &str) -> bool {
    reglas
        .iter()
        .enumerate()
        .any(|(i, r)| abiertos[i] > 0 && r.drop_children.contains(&nombre))
}

fn anotar(out: &mut Scrubbed, nombre: &str) {
    *out.elements.entry(nombre.to_string()).or_insert(0) += 1;
}
