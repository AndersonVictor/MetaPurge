//! Generadores de PDF, OpenDocument y Office 97-2003 sucios.
//!
//! Igual que los de [`super`], se construyen byte a byte en lugar de guardar
//! binarios opacos en el repositorio. En estos tres formatos eso es más
//! importante todavía: el PDF se arma con su tabla de referencias cruzadas
//! calculada a mano y el conjunto de propiedades de Office con su cabecera y
//! su tabla de desplazamientos, así que las pruebas comprueban los motores
//! contra la estructura que manda la norma, no contra lo que escribiría la
//! misma biblioteca que luego los lee.

#![allow(dead_code)]

use super::{jpeg_sucio, png_sucio, TEXTO_VISIBLE};
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

// ----------------------------------------------------------------------- PDF

/// Un PDF con metadatos en los cuatro escondites del formato: `/Info`, XMP,
/// `/PieceInfo` y un comentario firmado con nombre y fecha.
pub fn pdf_sucio() -> Vec<u8> {
    let contenido = format!("BT /F1 12 Tf 20 40 Td ({TEXTO_VISIBLE}) Tj ET");

    let xmp = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/">
<dc:creator><rdf:Seq><rdf:li>Juan Perez Garcia</rdf:li></rdf:Seq></dc:creator>
<xmpMM:DocumentID>uuid:1a2b3c4d-5e6f-7a8b-9c0d</xmpMM:DocumentID>
</rdf:Description></rdf:RDF></x:xmpmeta>
<?xpacket end="w"?>"#;

    let privado = "datos privados de Acme App, con la ruta del borrador: C:/Users/jperez";

    let cuerpos: Vec<String> = vec![
        // 1: catálogo, con XMP y datos privados colgando.
        "<< /Type /Catalog /Pages 2 0 R /Metadata 6 0 R \
         /PieceInfo << /AcmeApp << /Private 7 0 R /LastModified (D:20240615143000) >> >> >>"
            .to_string(),
        // 2: árbol de páginas.
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        // 3: la única página, con su comentario.
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 120] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> /Annots [8 0 R] >>"
            .to_string(),
        // 4: el contenido visible, que debe sobrevivir intacto.
        flujo(&contenido),
        // 5: la fuente, que tampoco se toca.
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        // 6: el paquete XMP.
        flujo_con(xmp, "/Type /Metadata /Subtype /XML"),
        // 7: los datos privados de la aplicación.
        flujo(privado),
        // 8: un comentario con autor, fecha e identificador.
        "<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /T (Maria Lopez) \
         /Contents (Revisar este parrafo antes de enviar) /M (D:20240615143000) \
         /NM (comentario-abc-123) >>"
            .to_string(),
        // 9: el diccionario de información, con una propiedad personalizada.
        "<< /Title (Informe confidencial Q2) /Author (Juan Perez Garcia) \
         /Subject (Resultados internos) /Keywords (confidencial, interno) \
         /Creator (Microsoft Word) /Producer (Acme PDF 3.0) \
         /CreationDate (D:20240110081500Z) /ModDate (D:20240615143000Z) \
         /Company (Acme Consultoria SL) /Trapped /False >>"
            .to_string(),
    ];

    armar_pdf(&cuerpos)
}

/// Un flujo sin diccionario propio más allá de su longitud.
fn flujo(datos: &str) -> String {
    flujo_con(datos, "")
}

fn flujo_con(datos: &str, extra: &str) -> String {
    format!("<< {extra} /Length {} >>\nstream\n{datos}\nendstream", datos.len())
}

/// Monta el archivo con su cabecera, su tabla de referencias y su tráiler.
///
/// La tabla `xref` lleva el desplazamiento exacto de cada objeto, y cada
/// entrada ocupa 20 bytes contados: es la parte del formato donde un byte de
/// más deja el archivo ilegible, así que se calcula y no se adivina.
fn armar_pdf(cuerpos: &[String]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    // La segunda línea con bytes altos es la marca que pide PDF/A para que
    // las herramientas traten el archivo como binario.
    out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = Vec::with_capacity(cuerpos.len());
    for (i, cuerpo) in cuerpos.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(cuerpo.as_bytes());
        out.extend_from_slice(b"\nendobj\n");
    }

    let xref = out.len();
    let total = cuerpos.len() + 1;
    out.extend_from_slice(format!("xref\n0 {total}\n").as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }

    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {total} /Root 1 0 R /Info {} 0 R \
             /ID [<1A2B3C4D5E6F7A8B9C0D1E2F3A4B5C6D> \
             <1A2B3C4D5E6F7A8B9C0D1E2F3A4B5C6D>] >>\nstartxref\n{xref}\n%%EOF\n",
            cuerpos.len()
        )
        .as_bytes(),
    );
    out
}

// ---------------------------------------------------------------- OpenDocument

/// Un `.odt` con metadatos en `meta.xml`, `settings.xml` y `content.xml`.
pub fn odt_sucio() -> Vec<u8> {
    let mut zw = ZipWriter::new(Cursor::new(Vec::new()));

    // Fecha reciente a propósito: la prueba comprueba que se normaliza.
    let reciente = DateTime::from_date_and_time(2024, 6, 15, 14, 30, 0).unwrap();
    let crudo = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(reciente);
    let comprimido = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(reciente);

    // `mimetype` tiene que ser la primera entrada y estar sin comprimir.
    zw.start_file("mimetype", crudo).unwrap();
    zw.write_all(b"application/vnd.oasis.opendocument.text").unwrap();

    let mut add = |nombre: &str, datos: &[u8]| {
        zw.start_file(nombre, comprimido).unwrap();
        zw.write_all(datos).unwrap();
    };

    add(
        "META-INF/manifest.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">
<manifest:file-entry manifest:full-path="/" manifest:version="1.3" manifest:media-type="application/vnd.oasis.opendocument.text"/>
<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
<manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/>
<manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/>
<manifest:file-entry manifest:full-path="settings.xml" manifest:media-type="text/xml"/>
<manifest:file-entry manifest:full-path="Thumbnails/thumbnail.png" manifest:media-type="image/png"/>
<manifest:file-entry manifest:full-path="Pictures/imagen.jpg" manifest:media-type="image/jpeg"/>
</manifest:manifest>"#,
    );

    add(
        "meta.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" office:version="1.3">
<office:meta>
<meta:creation-date>2024-01-10T08:15:00</meta:creation-date>
<meta:initial-creator>Juan Perez Garcia</meta:initial-creator>
<dc:creator>Maria Lopez</dc:creator>
<dc:date>2024-06-15T14:30:00</dc:date>
<dc:title>Informe confidencial Q2</dc:title>
<dc:subject>Resultados internos</dc:subject>
<dc:description>No distribuir fuera del comite</dc:description>
<meta:keyword>confidencial</meta:keyword>
<meta:editing-cycles>17</meta:editing-cycles>
<meta:editing-duration>PT8H42M</meta:editing-duration>
<meta:generator>LibreOffice/24.2.1.2$Windows_X86_64</meta:generator>
<meta:printed-by>Director Financiero</meta:printed-by>
<meta:print-date>2024-06-14T09:00:00</meta:print-date>
<meta:template xlink:href="smb://servidor-interno/Plantillas/Confidencial.ott" xlink:title="Confidencial"/>
<meta:document-statistic meta:page-count="12" meta:word-count="3480"/>
<meta:user-defined meta:name="Centro de coste">CC-4412</meta:user-defined>
</office:meta>
</office:document-meta>"#,
    );

    add(
        "settings.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-settings xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" office:version="1.3">
<office:settings>
<config:config-item-set config:name="ooo:configuration-settings">
<config:config-item config:name="PrinterName" config:type="string">HP LaserJet de Contabilidad</config:config-item>
<config:config-item config:name="PrinterSetup" config:type="base64Binary">SFAgTGFzZXJKZXQgZGUgQ29udGFiaWxpZGFk</config:config-item>
<config:config-item config:name="BuildId" config:type="string">24.2.1.2(ab12cd34)</config:config-item>
<config:config-item config:name="ColorTableURL" config:type="string">file:///C:/Users/jperez/AppData/Roaming/colores.soc</config:config-item>
<config:config-item config:name="LinkUpdateMode" config:type="short">1</config:config-item>
<config:config-item config:name="PrintAnnotationMode" config:type="short">0</config:config-item>
</config:config-item-set>
</office:settings>
</office:document-settings>"#,
    );

    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" office:version="1.3">
<office:body><office:text>
<text:tracked-changes>
<text:changed-region text:id="ct1">
<text:insertion><office:change-info><dc:creator>Maria Lopez</dc:creator><dc:date>2024-06-15T14:30:00</dc:date></office:change-info></text:insertion>
</text:changed-region>
</text:tracked-changes>
<text:p text:style-name="Standard">{TEXTO_VISIBLE}</text:p>
<text:p>Con comentario<office:annotation office:name="__Annotation__1">
<dc:creator>Juan Perez Garcia</dc:creator><dc:date>2024-06-14T11:05:00</dc:date>
<meta:date-string>14/06/2024</meta:date-string>
<text:p>Revisar este parrafo antes de enviar</text:p>
</office:annotation></text:p>
<text:p><text:creator>campo de autor insertado a proposito</text:creator></text:p>
</office:text></office:body>
</office:document-content>"#
    );
    add("content.xml", content.as_bytes());

    add(
        "styles.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" office:version="1.3">
<office:styles><style:style style:name="Standard" style:family="paragraph"/></office:styles>
</office:document-styles>"#,
    );

    add("Thumbnails/thumbnail.png", &png_sucio());
    add("Pictures/imagen.jpg", &jpeg_sucio());

    zw.finish().unwrap().into_inner()
}

// ------------------------------------------------------------ Office 97-2003

/// `FILETIME` de 2024-01-10 08:15:00 UTC, en intervalos de 100 ns desde 1601.
///
/// Escrito como constante para que la prueba pueda comprobar que el motor lo
/// convierte a la fecha correcta y no solo que «hay algo».
pub const CREADO_FILETIME: u64 = 133_493_481_000_000_000;

/// Un valor de un conjunto de propiedades OLE.
pub enum Prop {
    /// `VT_LPSTR`: cadena de 8 bits con terminador nulo.
    Texto(&'static str),
    /// `VT_FILETIME`.
    Fecha(u64),
    /// `VT_I4`.
    Entero(u32),
}

/// Un `.xls` con los dos conjuntos de propiedades y el nombre de usuario que
/// Excel guarda aparte, en el registro `WriteAccess` del flujo `Workbook`.
pub fn xls_sucio() -> Vec<u8> {
    let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();

    let summary = conjunto_de_propiedades(
        FMTID_SUMMARY,
        &[
            (2, Prop::Texto("Informe confidencial Q2")),
            (3, Prop::Texto("Resultados internos")),
            (4, Prop::Texto("Juan Perez Garcia")),
            (5, Prop::Texto("confidencial, interno")),
            (8, Prop::Texto("Maria Lopez")),
            (9, Prop::Texto("17")),
            (10, Prop::Fecha(8 * 60 * 60 * 10_000_000)),
            (12, Prop::Fecha(CREADO_FILETIME)),
        ],
    );
    escribir(&mut comp, "/\u{5}SummaryInformation", &summary);

    let doc_summary = conjunto_de_propiedades(
        FMTID_DOC_SUMMARY,
        &[
            (2, Prop::Texto("Informes internos")),
            (14, Prop::Texto("Director Financiero")),
            (15, Prop::Texto("Acme Consultoria SL")),
            (17, Prop::Entero(3480)),
        ],
    );
    escribir(&mut comp, "/\u{5}DocumentSummaryInformation", &doc_summary);

    escribir(&mut comp, "/Workbook", &workbook_biff());

    // Un almacenamiento con fecha, para comprobar que se normaliza.
    comp.create_storage("/_VBA_PROJECT_CUR").unwrap();
    comp.set_created_time("/_VBA_PROJECT_CUR", std::time::SystemTime::now()).unwrap();

    comp.flush().unwrap();
    comp.into_inner().into_inner()
}

fn escribir(comp: &mut cfb::CompoundFile<Cursor<Vec<u8>>>, ruta: &str, datos: &[u8]) {
    let mut flujo = comp.create_stream(ruta).unwrap();
    flujo.write_all(datos).unwrap();
    flujo.flush().unwrap();
}

/// Usuario que PowerPoint deja en su flujo `Current User`.
pub const USUARIO_POWERPOINT: &str = "Maria Lopez";

/// Un `.ppt` con el conjunto de propiedades y el `CurrentUserAtom`.
pub fn ppt_sucio() -> Vec<u8> {
    let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();

    let summary = conjunto_de_propiedades(
        FMTID_SUMMARY,
        &[(4, Prop::Texto("Juan Perez Garcia")), (12, Prop::Fecha(CREADO_FILETIME))],
    );
    escribir(&mut comp, "/\u{5}SummaryInformation", &summary);
    escribir(&mut comp, "/PowerPoint Document", b"contenido de las diapositivas");
    escribir(&mut comp, "/Current User", &current_user_atom(USUARIO_POWERPOINT));

    comp.flush().unwrap();
    comp.into_inner().into_inner()
}

/// `CurrentUserAtom` con los campos en los desplazamientos que manda MS-PPT.
///
/// Se monta a mano por la misma razón que el conjunto de propiedades: si el
/// fixture se generase con el mismo código que lo lee, un desplazamiento mal
/// puesto cuadraría consigo mismo y la prueba pasaría estando mal.
fn current_user_atom(usuario: &str) -> Vec<u8> {
    let ansi = usuario.as_bytes();
    let mut v = vec![0u8; 28];

    // Cabecera de registro: tipo 0x0FF6 (CurrentUserAtom).
    v[0..2].copy_from_slice(&0x0000_u16.to_le_bytes()); // versión e instancia
    v[2..4].copy_from_slice(&0x0FF6_u16.to_le_bytes());
    v[4..8].copy_from_slice(&((20 + ansi.len() * 3) as u32).to_le_bytes());

    v[8..12].copy_from_slice(&20_u32.to_le_bytes()); // size
    v[12..16].copy_from_slice(&0xE391_C05F_u32.to_le_bytes()); // headerToken
    v[16..20].copy_from_slice(&0x0000_02A0_u32.to_le_bytes()); // offsetToCurrentEdit
    v[20..22].copy_from_slice(&(ansi.len() as u16).to_le_bytes()); // lenUserName
    v[22..24].copy_from_slice(&0x0000_u16.to_le_bytes()); // docFileVersion
    v[24] = 3; // majorVersion
    v[25] = 0; // minorVersion

    v.extend_from_slice(ansi);
    for c in usuario.chars() {
        v.extend_from_slice(&(c as u16).to_le_bytes());
    }
    v
}

/// Nombre de usuario que Excel escribe en `WriteAccess`.
pub const USUARIO_EXCEL: &str = "Juan Perez Garcia";

/// Un flujo BIFF mínimo: `BOF`, `WriteAccess` y `EOF`.
///
/// El `WriteAccess` ocupa siempre 112 bytes de datos: una cadena corta y el
/// resto a espacios. Esa longitud fija es lo que permite blanquearlo sin tocar
/// la estructura del flujo.
fn workbook_biff() -> Vec<u8> {
    let mut v = Vec::new();

    // BOF de un libro BIFF8.
    registro(&mut v, 0x0809, &[0x00, 0x06, 0x05, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

    let mut acceso = vec![0u8; 112];
    let nombre = USUARIO_EXCEL.as_bytes();
    acceso[0..2].copy_from_slice(&(nombre.len() as u16).to_le_bytes());
    acceso[2] = 0; // cadena de 8 bits
    acceso[3..3 + nombre.len()].copy_from_slice(nombre);
    for b in &mut acceso[3 + nombre.len()..] {
        *b = b' ';
    }
    registro(&mut v, 0x005C, &acceso);

    // Una hoja con una celda de texto, que es contenido y no se toca.
    registro(&mut v, 0x0204, b"\x00\x00\x00\x00\x00\x00\x0c\x00El informe");
    registro(&mut v, 0x000A, &[]);
    v
}

fn registro(v: &mut Vec<u8>, id: u16, datos: &[u8]) {
    v.extend_from_slice(&id.to_le_bytes());
    v.extend_from_slice(&(datos.len() as u16).to_le_bytes());
    v.extend_from_slice(datos);
}

const FMTID_SUMMARY: [u8; 16] = [
    0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9,
];
const FMTID_DOC_SUMMARY: [u8; 16] = [
    0x02, 0xD5, 0xCD, 0xD5, 0x9C, 0x2E, 0x1B, 0x10, 0x93, 0x97, 0x08, 0x00, 0x2B, 0x2C, 0xF9, 0xAE,
];

/// Monta un conjunto de propiedades OLE con una sola sección.
///
/// Cabecera de 28 bytes, tabla de secciones, y dentro de la sección una tabla
/// de `(identificador, desplazamiento)` seguida de los valores alineados a
/// cuatro bytes. Los desplazamientos van **relativos al inicio de la
/// sección**, que es el detalle en el que es fácil equivocarse.
pub fn conjunto_de_propiedades(fmtid: [u8; 16], props: &[(u32, Prop)]) -> Vec<u8> {
    let inicio_valores = 8 + props.len() * 8;
    let mut tabla = Vec::new();
    let mut valores = Vec::new();

    for (id, prop) in props {
        tabla.extend_from_slice(&id.to_le_bytes());
        tabla.extend_from_slice(&((inicio_valores + valores.len()) as u32).to_le_bytes());
        valores.extend_from_slice(&codificar(prop));
        while valores.len() % 4 != 0 {
            valores.push(0);
        }
    }

    let tamano = (8 + tabla.len() + valores.len()) as u32;

    let mut out = Vec::new();
    out.extend_from_slice(&0xFFFE_u16.to_le_bytes()); // orden de bytes
    out.extend_from_slice(&0x0000_u16.to_le_bytes()); // versión
    out.extend_from_slice(&0x0002_0A05_u32.to_le_bytes()); // versión del sistema
    out.extend_from_slice(&[0u8; 16]); // CLSID
    out.extend_from_slice(&1_u32.to_le_bytes()); // una sección
    out.extend_from_slice(&fmtid);
    out.extend_from_slice(&48_u32.to_le_bytes()); // dónde empieza la sección

    out.extend_from_slice(&tamano.to_le_bytes());
    out.extend_from_slice(&(props.len() as u32).to_le_bytes());
    out.extend_from_slice(&tabla);
    out.extend_from_slice(&valores);
    out
}

fn codificar(prop: &Prop) -> Vec<u8> {
    let mut v = Vec::new();
    match prop {
        Prop::Texto(s) => {
            v.extend_from_slice(&0x001E_u32.to_le_bytes());
            // La longitud incluye el terminador nulo.
            v.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
            v.extend_from_slice(s.as_bytes());
            v.push(0);
        }
        Prop::Fecha(ft) => {
            v.extend_from_slice(&0x0040_u32.to_le_bytes());
            v.extend_from_slice(&ft.to_le_bytes());
        }
        Prop::Entero(n) => {
            v.extend_from_slice(&0x0003_u32.to_le_bytes());
            v.extend_from_slice(&n.to_le_bytes());
        }
    }
    v
}
