//! Generadores de archivos «sucios» para las pruebas de los motores.
//!
//! Se construyen a mano en lugar de guardar binarios en el repositorio: así
//! cada metadato que se comprueba está escrito aquí, a la vista, y no
//! escondido dentro de un .docx opaco que nadie sabe de dónde salió.

#![allow(dead_code)]

pub mod formatos;

use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

/// JPEG mínimo pero bien formado, con EXIF, comentario y JFIF.
///
/// No es una imagen decodificable —no hace falta— pero sí una cadena de
/// segmentos válida, que es justo lo que recorre el motor.
pub fn jpeg_sucio() -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8]; // SOI

    // APP0 / JFIF: densidad de píxeles. Se queda.
    seg(&mut v, 0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0");
    // APP1 / EXIF: cámara, fecha y GPS. Se va.
    seg(&mut v, 0xE1, b"Exif\0\0MM\0*\0\0\0\x08GPSLatitude 40.4168 CameraSerial 12345");
    // APP1 / XMP. Se va.
    seg(&mut v, 0xE1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta>autor</x:xmpmeta>");
    // APP13 / IPTC de Photoshop. Se va.
    seg(&mut v, 0xED, b"Photoshop 3.0\0 autor-iptc");
    // APP2 con perfil ICC: afecta a cómo se ve. Se queda.
    seg(&mut v, 0xE2, b"ICC_PROFILE\0\x01\x01perfil");
    // Comentario. Se va.
    seg(&mut v, 0xFE, b"hecho con una camara concreta");

    // SOF0 y SOS, para que parezca un JPEG de verdad.
    seg(&mut v, 0xC0, &[0x08, 0, 1, 0, 1, 1, 1, 0x11, 0]);
    v.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
    v.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // datos de entropía
    v.extend_from_slice(&[0xFF, 0xD9]); // EOI
    v
}

/// Añade un segmento `FF <marcador> <largo> <carga>`.
fn seg(v: &mut Vec<u8>, marcador: u8, carga: &[u8]) {
    v.push(0xFF);
    v.push(marcador);
    let largo = (carga.len() + 2) as u16;
    v.extend_from_slice(&largo.to_be_bytes());
    v.extend_from_slice(carga);
}

/// PNG con texto, fecha y EXIF, más los trozos que deben sobrevivir.
pub fn png_sucio() -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    trozo(&mut v, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    trozo(&mut v, b"gAMA", &[0, 1, 0x86, 0xA0]); // gamma: se queda
    trozo(&mut v, b"tEXt", b"Software\0Adobe Photoshop 25.0");
    trozo(&mut v, b"tEXt", b"Author\0Juan Perez");
    trozo(&mut v, b"tIME", &[0x07, 0xE8, 1, 1, 0, 0, 0]);
    trozo(&mut v, b"eXIf", b"MM\0*GPS");
    trozo(&mut v, b"IDAT", &[0x78, 0x9C, 0x63, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01]);
    trozo(&mut v, b"IEND", &[]);
    v
}

fn trozo(v: &mut Vec<u8>, tipo: &[u8; 4], datos: &[u8]) {
    v.extend_from_slice(&(datos.len() as u32).to_be_bytes());
    v.extend_from_slice(tipo);
    v.extend_from_slice(datos);
    // El CRC no se valida en nuestras pruebas; basta con que ocupe su sitio.
    v.extend_from_slice(&[0, 0, 0, 0]);
}

/// Texto visible del documento de prueba. Debe sobrevivir intacto.
pub const TEXTO_VISIBLE: &str = "El informe trimestral confirma la tendencia.";

/// Un `.docx` con todos los metadatos que el motor debe quitar.
pub fn docx_sucio() -> Vec<u8> {
    let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
    // Fecha reciente a propósito: así la prueba puede comprobar que el motor
    // la normaliza a 1980 en todas las entradas.
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::from_date_and_time(2024, 6, 15, 14, 30, 0).unwrap());

    let mut add = |nombre: &str, datos: &[u8]| {
        zw.start_file(nombre, opts).unwrap();
        zw.write_all(datos).unwrap();
    };

    add(
        "[Content_Types].xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="jpeg" ContentType="image/jpeg"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
<Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
<Override PartName="/word/people.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.people+xml"/>
<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
<Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
<Override PartName="/docProps/thumbnail.jpeg" ContentType="image/jpeg"/>
</Types>"#,
    );

    add(
        "_rels/.rels",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="docProps/thumbnail.jpeg"/>
</Relationships>"#,
    );

    add(
        "docProps/core.xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/">
<dc:title>Informe confidencial Q2</dc:title>
<dc:subject>Resultados internos</dc:subject>
<dc:creator>Juan Perez Garcia</dc:creator>
<cp:keywords>confidencial, interno</cp:keywords>
<dc:description>No distribuir fuera del comite</dc:description>
<cp:lastModifiedBy>Maria Lopez</cp:lastModifiedBy>
<cp:revision>17</cp:revision>
<dcterms:created>2024-01-10T08:15:00Z</dcterms:created>
<dcterms:modified>2024-06-15T14:30:00Z</dcterms:modified>
<cp:lastPrinted>2024-06-14T09:00:00Z</cp:lastPrinted>
</cp:coreProperties>"#,
    );

    add(
        "docProps/app.xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
<Application>Microsoft Office Word</Application>
<AppVersion>16.0000</AppVersion>
<Company>Acme Consultoria SL</Company>
<Manager>Director Financiero</Manager>
<Template>PlantillaConfidencial.dotx</Template>
<TotalTime>842</TotalTime>
</Properties>"#,
    );

    add("docProps/thumbnail.jpeg", &jpeg_sucio());
    add("word/media/image1.jpeg", &jpeg_sucio());

    add(
        "word/_rels/document.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.jpeg"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://ejemplo.invalid/publico" TargetMode="External"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/people" Target="people.xml"/>
</Relationships>"#,
    );

    add(
        "word/_rels/settings.xml.rels",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/attachedTemplate" Target="file:///\servidor-interno\Plantillas\Confidencial.dotx" TargetMode="External"/>
</Relationships>"#,
    );

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
<w:body>
<w:p w:rsidR="00A12B34" w:rsidRDefault="00A12B34" w:rsidP="00C56D78" w14:paraId="1A2B3C4D">
<w:r w:rsidR="00A12B34"><w:t>{TEXTO_VISIBLE}</w:t></w:r>
</w:p>
<w:p w:rsidR="00EE11FF">
<w:ins w:id="1" w:author="Maria Lopez" w:date="2024-06-15T14:30:00Z">
<w:r><w:t> Revisado.</w:t></w:r>
</w:ins>
</w:p>
<w:sectPr w:rsidR="00A12B34" w:rsidSect="00991122"/>
</w:body>
</w:document>"#
    );
    add("word/document.xml", document.as_bytes());

    add(
        "word/settings.xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<w:zoom w:percent="100"/>
<w:proofState w:spelling="clean" w:grammar="clean"/>
<w:attachedTemplate r:id="rId1"/>
<w:defaultTabStop w:val="708"/>
<w:rsids><w:rsidRoot w:val="00A12B34"/><w:rsid w:val="00A12B34"/><w:rsid w:val="00C56D78"/><w:rsid w:val="00EE11FF"/></w:rsids>
</w:settings>"#,
    );

    add(
        "word/people.xml",
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w15:people xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">
<w15:person w15:author="Maria Lopez"><w15:presenceInfo w15:providerId="AD" w15:userId="mlopez@acme.local"/></w15:person>
</w15:people>"#,
    );

    zw.finish().unwrap().into_inner()
}
