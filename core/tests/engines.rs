//! Pruebas de los motores de limpieza.
//!
//! El riesgo real de esta parte no es dejarse un metadato: es **corromper el
//! archivo**. Por eso casi todas las pruebas comprueban dos cosas a la vez:
//! que el dato se fue, y que el paquete sigue siendo consistente.

mod common;

use common::{docx_sucio, jpeg_sucio, png_sucio, TEXTO_VISIBLE};
use mdclean_core::detect::Kind;
use mdclean_core::engines;
use std::collections::BTreeSet;
use std::io::{Cursor, Read};

/// Limpia un .docx y devuelve los bytes resultantes más el informe.
fn limpiar_docx() -> (Vec<u8>, mdclean_core::report::CleanReport) {
    let sucio = docx_sucio();
    let limpio = engines::run(Kind::Docx, &sucio).expect("el motor OOXML debería poder con esto");
    (limpio.bytes, limpio.report)
}

/// Nombres de todas las entradas del ZIP.
fn entradas(zip: &[u8]) -> BTreeSet<String> {
    let archive = zip::ZipArchive::new(Cursor::new(zip)).expect("debería seguir siendo un ZIP");
    archive.file_names().flatten().map(|n| n.into_owned()).collect()
}

/// Contenido de una entrada, como texto.
fn parte(zip: &[u8], nombre: &str) -> String {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut entrada = archive.by_name(nombre).unwrap_or_else(|_| panic!("falta {nombre}"));
    let mut s = String::new();
    entrada.read_to_string(&mut s).unwrap();
    s
}

/// Bytes crudos de una entrada.
fn parte_bytes(zip: &[u8], nombre: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut entrada = archive.by_name(nombre).unwrap_or_else(|_| panic!("falta {nombre}"));
    let mut v = Vec::new();
    entrada.read_to_end(&mut v).unwrap();
    v
}

// ------------------------------------------------------------- consistencia

/// Comprueba que el paquete sigue siendo coherente consigo mismo.
///
/// Es la prueba que de verdad predice si Word abrirá el archivo: una
/// relación que apunta a una parte inexistente es error duro, y un
/// `Override` colgando delata que ahí hubo algo.
fn comprobar_opc(zip: &[u8]) {
    let presentes = entradas(zip);

    for nombre in presentes.iter().filter(|n| n.ends_with(".rels")) {
        let base = match nombre.rfind("_rels/") {
            Some(0) | None => String::new(),
            Some(i) => nombre[..i - 1].to_string(),
        };

        for (destino, externo) in relaciones(&parte(zip, nombre)) {
            if externo {
                continue;
            }
            let resuelto = resolver(&base, &destino);
            assert!(
                presentes.contains(&resuelto),
                "{nombre} apunta a «{resuelto}», que ya no existe en el paquete"
            );
        }
    }

    for parte_nombre in overrides(&parte(zip, "[Content_Types].xml")) {
        assert!(
            presentes.contains(&parte_nombre),
            "[Content_Types].xml declara «{parte_nombre}», que ya no existe"
        );
    }
}

/// `(Target, es externo)` de cada `<Relationship>`.
fn relaciones(xml: &str) -> Vec<(String, bool)> {
    atributos_de(xml, "Relationship", "Target")
        .into_iter()
        .zip(atributos_opcionales(xml, "Relationship", "TargetMode"))
        .map(|(t, modo)| (t, modo.as_deref() == Some("External")))
        .collect()
}

/// Nombres de parte de cada `<Override>`, sin la barra inicial.
fn overrides(xml: &str) -> Vec<String> {
    atributos_de(xml, "Override", "PartName")
        .into_iter()
        .map(|p| p.trim_start_matches('/').to_string())
        .collect()
}

fn atributos_de(xml: &str, elemento: &str, clave: &str) -> Vec<String> {
    atributos_opcionales(xml, elemento, clave).into_iter().flatten().collect()
}

fn atributos_opcionales(xml: &str, elemento: &str, clave: &str) -> Vec<Option<String>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut salida = Vec::new();

    while let Ok(ev) = reader.read_event() {
        match ev {
            Event::Eof => break,
            Event::Empty(e) | Event::Start(e) => {
                if e.name().local_name().into_inner() != elemento {
                    continue;
                }
                salida.push(
                    e.attributes()
                        .with_checks(false)
                        .flatten()
                        .find(|a| a.key.local_name().into_inner() == clave)
                        .map(|a| a.value.into_owned()),
                );
            }
            _ => {}
        }
    }
    salida
}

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

// -------------------------------------------------------------------- docx

#[test]
fn el_docx_sigue_siendo_un_paquete_consistente() {
    let (limpio, _) = limpiar_docx();
    comprobar_opc(&limpio);
}

#[test]
fn el_texto_visible_no_se_toca() {
    let (limpio, _) = limpiar_docx();
    let doc = parte(&limpio, "word/document.xml");
    assert!(doc.contains(TEXTO_VISIBLE), "el contenido del documento debe salir intacto");
    assert!(doc.contains("Revisado."), "el texto del cambio registrado también es contenido");
}

#[test]
fn desaparecen_las_propiedades_del_documento() {
    let (limpio, _) = limpiar_docx();
    let nombres = entradas(&limpio);

    for parte_fuera in ["docProps/core.xml", "docProps/app.xml", "docProps/thumbnail.jpeg"] {
        assert!(!nombres.contains(parte_fuera), "{parte_fuera} debería haber desaparecido");
    }
    assert!(!nombres.contains("word/people.xml"), "people.xml identifica a quien comentó");
}

#[test]
fn ningun_dato_personal_sobrevive_en_el_paquete() {
    // La prueba más dura: buscar los valores en crudo por todo el ZIP ya
    // descomprimido, parte por parte. Si alguno aparece, se nos escapó.
    let (limpio, _) = limpiar_docx();
    let mut todo = String::new();
    for nombre in entradas(&limpio) {
        todo.push_str(&String::from_utf8_lossy(&parte_bytes(&limpio, &nombre)));
    }

    for dato in [
        "Juan Perez Garcia",
        "Maria Lopez",
        "Acme Consultoria SL",
        "Director Financiero",
        "Informe confidencial Q2",
        "mlopez@acme.local",
        "servidor-interno",
        "PlantillaConfidencial.dotx",
        "00A12B34",
        "GPSLatitude",
        "CameraSerial",
    ] {
        assert!(!todo.contains(dato), "«{dato}» sigue dentro del documento limpio");
    }
}

#[test]
fn el_cambio_registrado_se_queda_pero_anonimo() {
    let (limpio, _) = limpiar_docx();
    let doc = parte(&limpio, "word/document.xml");

    // El cambio es contenido: se queda.
    assert!(doc.contains("<w:ins"), "la marca de revisión no debe borrarse");
    // Pero `w:author` es obligatorio en el esquema: vaciado, no borrado.
    assert!(doc.contains(r#"w:author="""#), "w:author debe quedar vacío, no desaparecer");
    assert!(!doc.contains("w:date="), "w:date es opcional y sí se puede quitar");
    assert!(doc.contains(r#"w:id="1""#), "w:id también es obligatorio y debe seguir ahí");
}

#[test]
fn desaparecen_las_marcas_de_sesion_de_edicion() {
    let (limpio, _) = limpiar_docx();

    let doc = parte(&limpio, "word/document.xml");
    assert!(!doc.contains("rsid"), "no debe quedar ningún rsid en document.xml");
    assert!(!doc.contains("paraId"), "paraId identifica el párrafo entre sesiones");

    let settings = parte(&limpio, "word/settings.xml");
    assert!(!settings.contains("rsid"), "la tabla de rsids de settings.xml debe irse");
    assert!(!settings.contains("proofState"), "el estado del corrector también");
    assert!(!settings.contains("attachedTemplate"), "la plantilla adjunta también");
    // Y lo que no es metadato se queda.
    assert!(settings.contains("defaultTabStop"), "los ajustes de formato no se tocan");
    assert!(settings.contains("w:zoom"), "el zoom tampoco");
}

#[test]
fn la_imagen_incrustada_pierde_su_exif() {
    let (limpio, _) = limpiar_docx();
    let imagen = parte_bytes(&limpio, "word/media/image1.jpeg");
    let texto = String::from_utf8_lossy(&imagen);

    assert!(!texto.contains("Exif"), "el EXIF de la foto incrustada debe irse");
    assert!(!texto.contains("Photoshop"), "el IPTC también");
    assert!(texto.contains("JFIF"), "el JFIF describe la densidad: se queda");
    assert!(texto.contains("ICC_PROFILE"), "el perfil de color afecta a cómo se ve: se queda");
    assert_eq!(&imagen[..2], &[0xFF, 0xD8], "debe seguir empezando por SOI");
    assert_eq!(&imagen[imagen.len() - 2..], &[0xFF, 0xD9], "y terminando por EOI");
}

#[test]
fn las_fechas_del_zip_quedan_normalizadas() {
    let (limpio, _) = limpiar_docx();
    let mut archive = zip::ZipArchive::new(Cursor::new(&limpio[..])).unwrap();

    for i in 0..archive.len() {
        let entrada = archive.by_index(i).unwrap();
        let fecha = entrada.last_modified().expect("toda entrada lleva fecha");
        assert_eq!(
            fecha.year(),
            1980,
            "la entrada «{}» conserva su fecha original y delata cuándo se editó",
            entrada.name().unwrap_or_default()
        );
    }
}

#[test]
fn la_relacion_externa_legitima_sobrevive() {
    // Un hipervínculo es contenido del documento, no un metadato.
    let (limpio, _) = limpiar_docx();
    let rels = parte(&limpio, "word/_rels/document.xml.rels");
    assert!(rels.contains("https://ejemplo.invalid/publico"), "el hipervínculo debe quedarse");
}

#[test]
fn el_informe_dice_que_se_quito_y_con_que_valor() {
    let (_, report) = limpiar_docx();

    let busca = |etiqueta: &str| {
        report.removed.iter().find(|c| c.label.contains(etiqueta)).unwrap_or_else(|| {
            panic!(
                "el informe no menciona «{etiqueta}». Tiene: {:?}",
                report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
            )
        })
    };

    assert_eq!(busca("Autor").previous.as_deref(), Some("Juan Perez Garcia"));
    assert_eq!(busca("Empresa").previous.as_deref(), Some("Acme Consultoria SL"));
    assert_eq!(busca("Última modificación por").previous.as_deref(), Some("Maria Lopez"));

    let plantilla = busca("Plantilla adjunta");
    assert!(
        plantilla.previous.as_deref().unwrap_or_default().contains("servidor-interno"),
        "debe enseñar la ruta de red que estaba filtrando"
    );

    busca("Marcas de sesión de edición");
    busca("EXIF");
    assert!(report.count() > 12, "esperaba un informe detallado, salieron {}", report.count());
}

#[test]
fn limpiar_dos_veces_no_encuentra_nada_la_segunda() {
    // Idempotencia: si la segunda pasada sigue quitando cosas, es que la
    // primera dejó algo a medias.
    let (limpio, _) = limpiar_docx();
    let segunda = engines::run(Kind::Docx, &limpio).unwrap();

    assert!(
        segunda.report.removed.is_empty(),
        "la segunda pasada no debería encontrar nada: {:?}",
        segunda.report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
    );
    comprobar_opc(&segunda.bytes);
}

// ------------------------------------------------------------------ imágenes

#[test]
fn el_jpeg_suelto_pierde_los_metadatos_y_conserva_el_color() {
    let limpio = engines::run(Kind::Jpeg, &jpeg_sucio()).unwrap();
    let texto = String::from_utf8_lossy(&limpio.bytes);

    assert!(!texto.contains("Exif"), "EXIF fuera");
    assert!(!texto.contains("xmpmeta"), "XMP fuera");
    assert!(!texto.contains("Photoshop"), "IPTC fuera");
    assert!(!texto.contains("hecho con una camara"), "comentario fuera");

    assert!(texto.contains("JFIF"), "JFIF dentro");
    assert!(texto.contains("ICC_PROFILE"), "perfil ICC dentro");
    assert!(limpio.bytes.ends_with(&[0xFF, 0xD9]), "el EOI debe seguir al final");
    assert!(limpio.bytes.len() < jpeg_sucio().len(), "debería haber adelgazado");

    let etiquetas: Vec<&str> = limpio.report.removed.iter().map(|c| c.label.as_str()).collect();
    assert!(etiquetas.iter().any(|e| e.contains("EXIF")), "el informe lo menciona: {etiquetas:?}");
}

#[test]
fn el_png_pierde_texto_y_fecha_pero_no_la_gamma() {
    let limpio = engines::run(Kind::Png, &png_sucio()).unwrap();
    let texto = String::from_utf8_lossy(&limpio.bytes);

    assert!(!texto.contains("Photoshop"), "el software que lo generó debe irse");
    assert!(!texto.contains("Juan Perez"), "el autor también");
    assert!(!texto.contains("tIME"), "la fecha también");
    assert!(!texto.contains("eXIf"), "y el EXIF");

    assert!(texto.contains("IHDR") && texto.contains("IDAT") && texto.contains("IEND"));
    assert!(texto.contains("gAMA"), "la gamma afecta a cómo se ve: se queda");
    assert_eq!(&limpio.bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let etiquetas: Vec<&str> = limpio.report.removed.iter().map(|c| c.label.as_str()).collect();
    assert!(
        etiquetas.iter().any(|e| e.contains("Software")),
        "debe nombrar la clave del texto: {etiquetas:?}"
    );
}

#[test]
fn una_imagen_ya_limpia_sale_igual() {
    let limpio = engines::run(Kind::Jpeg, &jpeg_sucio()).unwrap();
    let otra_vez = engines::run(Kind::Jpeg, &limpio.bytes).unwrap();

    assert_eq!(otra_vez.bytes, limpio.bytes, "una segunda pasada no debe cambiar nada");
    assert!(otra_vez.report.removed.is_empty());
}

#[test]
fn una_imagen_rota_no_hace_entrar_en_panico() {
    // Entradas truncadas en sitios incómodos: mitad de un segmento, mitad de
    // una longitud. Ninguna debe provocar un pánico.
    let sucio = jpeg_sucio();
    for corte in [2, 3, 4, 8, 20, 45, sucio.len() - 1] {
        let _ = engines::run(Kind::Jpeg, &sucio[..corte]);
    }
    let png = png_sucio();
    for corte in [8, 9, 16, 30, png.len() - 1] {
        let _ = engines::run(Kind::Png, &png[..corte]);
    }
}

#[test]
fn un_zip_que_no_es_ooxml_no_se_rompe() {
    let basura = b"PK\x03\x04 esto no es un paquete de Office";
    assert!(engines::run(Kind::Docx, basura).is_err(), "debe fallar limpio, no corromper");
}

// --------------------------------------------------- de punta a punta en disco

#[test]
fn un_docx_en_disco_queda_limpio_y_con_respaldo() {
    use mdclean_core::atomic::Quarantine;
    use mdclean_core::{clean_file, Settings};

    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("informe.docx");
    let sucio = docx_sucio();
    std::fs::write(&ruta, &sucio).unwrap();

    let q = Quarantine::at(dir.path().join("quarantine"), 7);
    let report = clean_file(&ruta, &Settings::default(), &q).unwrap();

    // El archivo de disco es otro, y está limpio.
    let ahora = std::fs::read(&ruta).unwrap();
    assert_ne!(ahora, sucio, "el archivo en disco debería haber cambiado");
    comprobar_opc(&ahora);
    assert!(parte(&ahora, "word/document.xml").contains(TEXTO_VISIBLE));
    assert!(!entradas(&ahora).contains("docProps/core.xml"));

    // El respaldo conserva el original exacto, por si acaso.
    let backup = report.backup.as_ref().expect("debe haber respaldo");
    assert_eq!(std::fs::read(backup).unwrap(), sucio, "el respaldo es el original byte a byte");

    // Y restaurar lo deja como estaba.
    let entrada = q.entries().unwrap().into_iter().find(|e| &e.backup == backup).unwrap();
    q.restore(&entrada).unwrap();
    assert_eq!(std::fs::read(&ruta).unwrap(), sucio, "restaurar devuelve el original");
}

#[test]
fn la_verificacion_caza_un_paquete_roto() {
    let bueno = engines::run(Kind::Docx, &docx_sucio()).unwrap().bytes;
    assert!(engines::verify(Kind::Docx, &bueno).is_ok(), "un paquete sano debe pasar");

    // Un paquete cortado por la mitad conserva cabeceras válidas al
    // principio pero pierde el directorio central: es justo el tipo de daño
    // que la verificación tiene que cazar antes de sustituir el archivo.
    let truncado = &bueno[..bueno.len() / 2];
    assert!(
        engines::verify(Kind::Docx, truncado).is_err(),
        "un paquete truncado no debe pasar la verificación"
    );
}

// ------------------------------------------------------ utilidad de desarrollo

/// Escribe archivos sucios de verdad en disco, para probar la app a mano.
///
/// No es una prueba: va marcada como ignorada y solo se ejecuta a petición.
/// Existe porque comprobar la aplicación arrastrando archivos de verdad es
/// la única manera de ver lo que ve el usuario.
///
/// ```text
/// cargo test -p mdclean-core --test engines -- --ignored --nocapture
/// ```
#[test]
#[ignore = "utilidad: genera archivos de ejemplo, no comprueba nada"]
fn generar_ejemplos_sucios() {
    let dir = std::path::PathBuf::from(
        std::env::var("MDCLEAN_EJEMPLOS").unwrap_or_else(|_| "ejemplos".to_string()),
    );
    std::fs::create_dir_all(&dir).unwrap();

    use common::formatos::{odt_sucio, pdf_sucio, ppt_sucio, xls_sucio};

    for (nombre, datos) in [
        ("informe-sucio.docx", docx_sucio()),
        ("factura-con-autor.pdf", pdf_sucio()),
        ("notas-con-impresora.odt", odt_sucio()),
        ("libro-con-usuario.xls", xls_sucio()),
        ("charla-con-usuario.ppt", ppt_sucio()),
        ("foto-con-gps.jpg", jpeg_sucio()),
        ("captura-con-autor.png", png_sucio()),
    ] {
        let ruta = dir.join(nombre);
        std::fs::write(&ruta, &datos).unwrap();
        println!("{}  ({} bytes)", ruta.display(), datos.len());
    }
}
