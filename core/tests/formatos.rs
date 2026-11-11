//! Pruebas de los motores de PDF, OpenDocument y Office 97-2003.
//!
//! El patrón es el mismo que en `engines.rs`: cada prueba comprueba a la vez
//! que el dato se fue y que el archivo sigue siendo válido. En estos tres
//! formatos lo segundo pesa más todavía, porque los tres se reescriben
//! enteros: el PDF rehace su tabla de referencias cruzadas, el ODF su ZIP y el
//! CFB su tabla de sectores.

mod common;

use common::formatos::{
    odt_sucio, pdf_sucio, ppt_sucio, xls_sucio, CREADO_FILETIME, USUARIO_EXCEL,
    USUARIO_POWERPOINT,
};
use common::TEXTO_VISIBLE;
use mdclean_core::detect::Kind;
use mdclean_core::engines;
use mdclean_core::report::CleanReport;
use std::collections::BTreeSet;
use std::io::{Cursor, Read};

/// Busca una línea del informe por su etiqueta, con un error útil si falta.
fn busca<'a>(report: &'a CleanReport, etiqueta: &str) -> &'a mdclean_core::report::RemovedField {
    report.removed.iter().find(|c| c.label.contains(etiqueta)).unwrap_or_else(|| {
        panic!(
            "el informe no menciona «{etiqueta}». Tiene: {:?}",
            report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
        )
    })
}

/// Todo el archivo como texto, para buscar datos que deberían haberse ido.
fn como_texto(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Comprueba que ninguno de esos datos sobrevive en los bytes del archivo.
fn nada_de(bytes: &[u8], datos: &[&str], donde: &str) {
    let texto = como_texto(bytes);
    for dato in datos {
        assert!(!texto.contains(dato), "«{dato}» sigue dentro {donde}");
    }
}

// --------------------------------------------------------------------- PDF

fn limpiar_pdf() -> (Vec<u8>, CleanReport) {
    let limpio = engines::run(Kind::Pdf, &pdf_sucio()).expect("el motor PDF debería poder");
    (limpio.bytes, limpio.report)
}

#[test]
fn el_pdf_sigue_abriendose_con_sus_paginas() {
    let (limpio, _) = limpiar_pdf();
    assert!(engines::verify(Kind::Pdf, &limpio).is_ok(), "el resultado debe seguir siendo un PDF");

    let doc = lopdf::Document::load_mem(&limpio).expect("debería cargar");
    assert_eq!(doc.get_pages().len(), 1, "la página no puede desaparecer");
    assert!(doc.catalog().is_ok(), "el catálogo tiene que seguir ahí");
}

#[test]
fn el_texto_visible_del_pdf_no_se_toca() {
    let (limpio, _) = limpiar_pdf();
    assert!(
        como_texto(&limpio).contains(TEXTO_VISIBLE),
        "el flujo de contenido es lo que se ve en pantalla: no se toca"
    );
}

#[test]
fn ningun_dato_personal_sobrevive_en_el_pdf() {
    // La prueba más dura del motor: los cuatro escondites a la vez. Si alguno
    // de estos valores aparece todavía en el archivo, se nos escapó uno.
    let (limpio, _) = limpiar_pdf();
    nada_de(
        &limpio,
        &[
            // /Info, propiedad personalizada incluida.
            "Juan Perez Garcia",
            "Informe confidencial Q2",
            "Resultados internos",
            "Microsoft Word",
            "Acme PDF 3.0",
            "Acme Consultoria SL",
            "D:20240110081500",
            // XMP.
            "xmpmeta",
            "uuid:1a2b3c4d",
            // Datos privados de la aplicación.
            "datos privados de Acme App",
            "C:/Users/jperez",
            // Autor y fecha del comentario.
            "Maria Lopez",
            "comentario-abc-123",
        ],
        "en el PDF limpio",
    );
}

#[test]
fn el_comentario_del_pdf_se_queda_pero_anonimo() {
    // El texto de una anotación es contenido del documento, igual que un
    // cambio registrado en Word: lo que se va es quién y cuándo.
    let (limpio, _) = limpiar_pdf();
    let texto = como_texto(&limpio);

    assert!(texto.contains("Revisar este parrafo"), "el texto del comentario debe quedarse");
    assert!(texto.contains("/Annot"), "la anotación sigue siendo una anotación");
}

#[test]
fn el_identificador_del_pdf_queda_a_ceros() {
    let (limpio, _) = limpiar_pdf();
    let doc = lopdf::Document::load_mem(&limpio).unwrap();

    let id = doc.trailer.get(b"ID").expect("el /ID debe seguir existiendo").as_array().unwrap();
    for mitad in id {
        assert!(
            mitad.as_str().unwrap().iter().all(|&b| b == 0),
            "las dos mitades del /ID tienen que quedar a cero"
        );
    }
}

#[test]
fn el_pdf_conserva_lo_que_afecta_a_como_se_ve() {
    let (limpio, _) = limpiar_pdf();
    let texto = como_texto(&limpio);

    assert!(texto.contains("/Helvetica"), "la fuente hace falta para dibujar la página");
    assert!(texto.contains("/MediaBox"), "el tamaño de página tampoco es un metadato");
    // `/Trapped` describe la preparación para imprenta, como un perfil ICC en
    // una imagen: no dice quién hizo el archivo.
    assert!(texto.contains("/Trapped"), "lo de imprenta se queda");
}

#[test]
fn el_informe_del_pdf_dice_que_habia_y_donde() {
    let (_, report) = limpiar_pdf();

    assert_eq!(report.engine, "pdf");
    assert_eq!(busca(&report, "Autor").previous.as_deref(), Some("Juan Perez Garcia"));
    assert_eq!(busca(&report, "Título").previous.as_deref(), Some("Informe confidencial Q2"));
    assert_eq!(busca(&report, "Generador del PDF").previous.as_deref(), Some("Acme PDF 3.0"));
    assert_eq!(busca(&report, "Fecha de creación").previous.as_deref(), Some("20240110081500Z"));
    // La propiedad personalizada no está en ninguna lista: tiene que salir por
    // su propio nombre.
    assert_eq!(busca(&report, "Company").previous.as_deref(), Some("Acme Consultoria SL"));
    assert_eq!(busca(&report, "Autor del comentario").previous.as_deref(), Some("Maria Lopez"));

    busca(&report, "Metadatos XMP");
    busca(&report, "Datos privados de la aplicación");
    busca(&report, "Identificador del archivo");
}

#[test]
fn limpiar_dos_veces_un_pdf_no_encuentra_nada_la_segunda() {
    let (limpio, _) = limpiar_pdf();
    let segunda = engines::run(Kind::Pdf, &limpio).unwrap();

    assert!(
        segunda.report.removed.is_empty(),
        "la segunda pasada no debería encontrar nada: {:?}",
        segunda.report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
    );
}

#[test]
fn un_pdf_protegido_con_contrasena_se_deja_en_paz() {
    // Descifrarlo para limpiarlo le quitaría al archivo su protección sin que
    // nadie lo haya pedido: un cambio más grave que el metadato.
    let mut sucio = pdf_sucio();
    let tracker = b"/Encrypt 99 0 R ";
    let en = sucio.windows(8).position(|w| w == b"trailer\n").unwrap() + 10;
    sucio.splice(en..en, tracker.iter().copied());

    // No exigimos que falle por el camino del cifrado en concreto: lo que no
    // puede pasar es que devuelva un PDF con la protección quitada.
    if let Ok(limpio) = engines::run(Kind::Pdf, &sucio) {
        assert!(
            como_texto(&limpio.bytes).contains("/Encrypt"),
            "si lo limpia, no puede ser quitándole el cifrado"
        );
    }
}

#[test]
fn un_pdf_roto_no_hace_entrar_en_panico() {
    let sucio = pdf_sucio();
    for corte in [1, 9, 40, 120, 400, sucio.len() / 2, sucio.len() - 1] {
        let _ = engines::run(Kind::Pdf, &sucio[..corte]);
        let _ = engines::verify(Kind::Pdf, &sucio[..corte]);
    }
    let _ = engines::run(Kind::Pdf, b"%PDF-1.7 y nada mas");
}

// ------------------------------------------------------------- OpenDocument

fn limpiar_odt() -> (Vec<u8>, CleanReport) {
    let limpio = engines::run(Kind::Odf, &odt_sucio()).expect("el motor ODF debería poder");
    (limpio.bytes, limpio.report)
}

fn entradas(zip: &[u8]) -> BTreeSet<String> {
    let archive = zip::ZipArchive::new(Cursor::new(zip)).expect("debería seguir siendo un ZIP");
    archive.file_names().flatten().map(|n| n.into_owned()).collect()
}

fn parte(zip: &[u8], nombre: &str) -> String {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut entrada = archive.by_name(nombre).unwrap_or_else(|_| panic!("falta {nombre}"));
    let mut s = String::new();
    entrada.read_to_string(&mut s).unwrap();
    s
}

#[test]
fn el_odt_sigue_siendo_un_paquete_valido() {
    let (limpio, _) = limpiar_odt();
    assert!(engines::verify(Kind::Odf, &limpio).is_ok(), "el ZIP resultante debe ser legible");
}

#[test]
fn el_mimetype_sigue_primero_y_sin_comprimir() {
    // Lo exige la norma: es como un lector reconoce un ODF sin descomprimir
    // nada. Si se recomprime o cambia de sitio, el paquete deja de valer.
    let (limpio, _) = limpiar_odt();
    let mut archive = zip::ZipArchive::new(Cursor::new(&limpio[..])).unwrap();

    let primera = archive.by_index_raw(0).unwrap();
    assert_eq!(primera.name().unwrap().as_ref(), "mimetype", "mimetype tiene que ser la primera");
    assert_eq!(
        primera.compression(),
        zip::CompressionMethod::Stored,
        "mimetype tiene que estar sin comprimir"
    );
    drop(primera);

    let mut mime = String::new();
    archive.by_name("mimetype").unwrap().read_to_string(&mut mime).unwrap();
    assert_eq!(mime, "application/vnd.oasis.opendocument.text");
}

#[test]
fn el_meta_del_odt_queda_vacio_pero_presente() {
    // Vaciarlo en vez de borrarlo mantiene el manifiesto coherente sin tener
    // que reescribirlo.
    let (limpio, _) = limpiar_odt();
    assert!(entradas(&limpio).contains("meta.xml"), "meta.xml debe seguir existiendo");

    let meta = parte(&limpio, "meta.xml");
    assert!(meta.contains("office:document-meta"), "la raíz y sus atributos se quedan");
    assert!(meta.contains("office:meta"), "el contenedor también");
    assert!(!meta.contains("initial-creator"), "pero nada de lo que había dentro");
    assert!(!meta.contains("editing-duration"));
}

#[test]
fn ningun_dato_personal_sobrevive_en_el_odt() {
    let (limpio, _) = limpiar_odt();
    let mut todo = String::new();
    for nombre in entradas(&limpio) {
        let mut archive = zip::ZipArchive::new(Cursor::new(&limpio[..])).unwrap();
        let mut datos = Vec::new();
        archive.by_name(&nombre).unwrap().read_to_end(&mut datos).unwrap();
        todo.push_str(&String::from_utf8_lossy(&datos));
    }

    for dato in [
        "Juan Perez Garcia",
        "Maria Lopez",
        "Director Financiero",
        "Informe confidencial Q2",
        "No distribuir fuera del comite",
        "CC-4412",
        "servidor-interno",
        "LibreOffice/24.2.1.2",
        "HP LaserJet de Contabilidad",
        "24.2.1.2(ab12cd34)",
        "C:/Users/jperez",
        "GPSLatitude",
    ] {
        assert!(!todo.contains(dato), "«{dato}» sigue dentro del documento limpio");
    }
}

#[test]
fn el_comentario_del_odt_se_queda_pero_anonimo() {
    let (limpio, _) = limpiar_odt();
    let content = parte(&limpio, "content.xml");

    assert!(content.contains(TEXTO_VISIBLE), "el texto del documento no se toca");
    assert!(
        content.contains("Revisar este parrafo antes de enviar"),
        "el texto del comentario es contenido del documento"
    );
    assert!(content.contains("office:annotation"), "el comentario sigue siendo un comentario");
    assert!(content.contains("text:changed-region"), "el cambio registrado también se queda");
    assert!(!content.contains("dc:creator"), "pero sin quién lo escribió");
    assert!(!content.contains("date-string"), "ni cuándo");

    // Y un campo de autor que el usuario insertó a propósito en el texto no es
    // lo mismo que el `dc:creator` de un comentario: ese se queda.
    assert!(
        content.contains("campo de autor insertado a proposito"),
        "los campos del cuerpo del texto son contenido"
    );
}

#[test]
fn el_odt_pierde_la_impresora_pero_no_las_preferencias() {
    let (limpio, _) = limpiar_odt();
    let settings = parte(&limpio, "settings.xml");

    assert!(!settings.contains("PrinterName"), "el nombre de la impresora se va");
    assert!(!settings.contains("PrinterSetup"), "y su configuración binaria");
    assert!(!settings.contains("BuildId"), "y la versión exacta de la suite");
    assert!(!settings.contains("ColorTableURL"), "y las rutas locales de la instalación");

    assert!(settings.contains("LinkUpdateMode"), "lo que eligió el usuario se queda");
    assert!(settings.contains("PrintAnnotationMode"), "y las preferencias de impresión");
}

#[test]
fn el_odt_pierde_la_miniatura_y_el_manifiesto_lo_refleja() {
    let (limpio, _) = limpiar_odt();

    assert!(
        !entradas(&limpio).iter().any(|n| n.starts_with("Thumbnails/")),
        "la miniatura de la primera página debe desaparecer"
    );
    let manifest = parte(&limpio, "META-INF/manifest.xml");
    assert!(
        !manifest.contains("Thumbnails"),
        "una entrada del manifiesto sin archivo detrás hace que el paquete \
         se declare dañado"
    );
    assert!(manifest.contains("content.xml"), "el resto del manifiesto sigue igual");
}

#[test]
fn la_imagen_del_odt_pierde_su_exif() {
    let (limpio, _) = limpiar_odt();
    let mut archive = zip::ZipArchive::new(Cursor::new(&limpio[..])).unwrap();
    let mut imagen = Vec::new();
    archive.by_name("Pictures/imagen.jpg").unwrap().read_to_end(&mut imagen).unwrap();

    let texto = como_texto(&imagen);
    assert!(!texto.contains("Exif"), "el EXIF de la foto incrustada se va");
    assert!(texto.contains("JFIF"), "la densidad de píxeles se queda");
    assert!(texto.contains("ICC_PROFILE"), "el perfil de color también");
}

#[test]
fn las_fechas_del_odt_quedan_normalizadas() {
    let (limpio, _) = limpiar_odt();
    let mut archive = zip::ZipArchive::new(Cursor::new(&limpio[..])).unwrap();

    for i in 0..archive.len() {
        let entrada = archive.by_index(i).unwrap();
        let fecha = entrada.last_modified().expect("toda entrada lleva fecha");
        assert_eq!(
            fecha.year(),
            1980,
            "«{}» conserva su fecha y delata cuándo se editó",
            entrada.name().unwrap_or_default()
        );
    }
}

#[test]
fn el_informe_del_odt_dice_que_habia() {
    let (_, report) = limpiar_odt();

    assert_eq!(report.engine, "odf");
    assert_eq!(busca(&report, "Autor").previous.as_deref(), Some("Juan Perez Garcia"));
    assert_eq!(busca(&report, "Última modificación por").previous.as_deref(), Some("Maria Lopez"));
    assert_eq!(busca(&report, "Veces que se ha guardado").previous.as_deref(), Some("17"));
    assert_eq!(busca(&report, "Tiempo total de edición").previous.as_deref(), Some("PT8H42M"));
    assert_eq!(busca(&report, "Propiedad personalizada").previous.as_deref(), Some("CC-4412"));
    assert!(busca(&report, "Plantilla").previous.as_deref().unwrap().contains("servidor-interno"));

    busca(&report, "Nombre de la impresora");
    busca(&report, "Estadísticas del documento");
    busca(&report, "Miniatura de la primera página");
    busca(&report, "Autor de un cambio o comentario");
}

#[test]
fn limpiar_dos_veces_un_odt_no_encuentra_nada_la_segunda() {
    let (limpio, _) = limpiar_odt();
    let segunda = engines::run(Kind::Odf, &limpio).unwrap();

    assert!(
        segunda.report.removed.is_empty(),
        "la segunda pasada no debería encontrar nada: {:?}",
        segunda.report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
    );
}

// ------------------------------------------------------------ Office 97-2003

fn limpiar_xls() -> (Vec<u8>, CleanReport) {
    let limpio = engines::run(Kind::Cfb, &xls_sucio()).expect("el motor CFB debería poder");
    (limpio.bytes, limpio.report)
}

fn flujo(cfb: &[u8], ruta: &str) -> Vec<u8> {
    let mut comp = cfb::CompoundFile::open(Cursor::new(cfb.to_vec())).unwrap();
    let mut datos = Vec::new();
    comp.open_stream(ruta).unwrap().read_to_end(&mut datos).unwrap();
    datos
}

#[test]
fn el_cfb_sigue_abriendose_sin_sus_propiedades() {
    let (limpio, _) = limpiar_xls();
    assert!(engines::verify(Kind::Cfb, &limpio).is_ok(), "el contenedor debe seguir abriéndose");

    let comp = cfb::CompoundFile::open(Cursor::new(limpio.clone())).unwrap();
    let nombres: Vec<String> =
        comp.walk().filter(|e| e.is_stream()).map(|e| e.name().to_string()).collect();

    assert!(nombres.contains(&"Workbook".to_string()), "el libro no se toca");
    assert!(
        !nombres.iter().any(|n| n.contains("SummaryInformation")),
        "los conjuntos de propiedades tienen que desaparecer: {nombres:?}"
    );
}

#[test]
fn ningun_dato_personal_sobrevive_en_el_cfb() {
    // Esta es la prueba que justifica la pasada de ceros: `remove_stream` solo
    // marca los sectores como libres, no los borra, así que sin sobrescribir
    // el nombre del autor seguiría legible en el archivo entero.
    let (limpio, _) = limpiar_xls();
    nada_de(
        &limpio,
        &[
            "Juan Perez Garcia",
            "Maria Lopez",
            "Acme Consultoria SL",
            "Director Financiero",
            "Informe confidencial Q2",
            "Informes internos",
        ],
        "en el archivo limpio (los sectores liberados conservan los bytes)",
    );
}

#[test]
fn el_libro_de_excel_pierde_el_usuario_y_conserva_sus_celdas() {
    let (limpio, _) = limpiar_xls();
    let antes = flujo(&xls_sucio(), "/Workbook");
    let despues = flujo(&limpio, "/Workbook");

    assert_eq!(
        antes.len(),
        despues.len(),
        "blanquear no puede cambiar la longitud: el flujo lleva \
         desplazamientos internos hacia sus propias partes"
    );
    assert!(como_texto(&antes).contains(USUARIO_EXCEL), "el fixture tenía el nombre");
    assert!(!como_texto(&despues).contains(USUARIO_EXCEL), "y el resultado no");
    assert!(como_texto(&despues).contains("El informe"), "la celda de texto es contenido");
}

#[test]
fn las_fechas_de_los_almacenamientos_quedan_normalizadas() {
    let (limpio, _) = limpiar_xls();
    let comp = cfb::CompoundFile::open(Cursor::new(limpio)).unwrap();

    for entrada in comp.walk().filter(|e| e.is_storage()) {
        assert_eq!(
            entrada.created(),
            std::time::SystemTime::UNIX_EPOCH,
            "«{}» conserva su fecha de creación",
            entrada.name()
        );
    }
}

#[test]
fn el_informe_del_cfb_dice_que_habia_y_con_que_fecha() {
    let (_, report) = limpiar_xls();

    assert_eq!(report.engine, "cfb");
    assert_eq!(busca(&report, "Autor").previous.as_deref(), Some("Juan Perez Garcia"));
    assert_eq!(busca(&report, "Última modificación por").previous.as_deref(), Some("Maria Lopez"));
    assert_eq!(busca(&report, "Empresa").previous.as_deref(), Some("Acme Consultoria SL"));
    assert_eq!(busca(&report, "Responsable").previous.as_deref(), Some("Director Financiero"));
    assert_eq!(busca(&report, "Nombre de usuario de Excel").previous.as_deref(), Some(USUARIO_EXCEL));

    // La conversión del FILETIME se comprueba contra un valor concreto: es
    // aritmética a mano y un error de un día pasaría desapercibido.
    assert_eq!(
        busca(&report, "Fecha de creación").previous.as_deref(),
        Some("2024-01-10 08:15:00"),
        "el FILETIME {CREADO_FILETIME} es 2024-01-10 08:15:00 UTC"
    );
    assert_eq!(
        busca(&report, "Tiempo total de edición").previous.as_deref(),
        Some("480 minutos de edición")
    );
}

#[test]
fn limpiar_dos_veces_un_cfb_no_encuentra_nada_la_segunda() {
    let (limpio, _) = limpiar_xls();
    let segunda = engines::run(Kind::Cfb, &limpio).unwrap();

    assert!(
        segunda.report.removed.is_empty(),
        "la segunda pasada no debería encontrar nada: {:?}",
        segunda.report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
    );
}

#[test]
fn un_documento_de_word_viejo_avisa_de_lo_que_no_se_puede_quitar() {
    // Word 97-2003 guarda el histórico de guardados y la tabla de autores
    // dentro de su propio flujo, referenciados por desplazamientos del FIB.
    // Reescribir eso a ciegas rompe el documento: el informe lo dice en vez
    // de dejar creer que el archivo quedó limpio.
    let mut comp = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    {
        use std::io::Write;
        let mut flujo = comp.create_stream("/WordDocument").unwrap();
        flujo.write_all(&[0xEC, 0xA5, 0xC1, 0x00]).unwrap();
        flujo.flush().unwrap();
    }
    comp.flush().unwrap();
    let doc = comp.into_inner().into_inner();

    let limpio = engines::run(Kind::Cfb, &doc).unwrap();
    assert!(
        limpio.report.warnings.iter().any(|w| w.contains(".docx")),
        "debe decir qué hacer para quitarlo de verdad: {:?}",
        limpio.report.warnings
    );
}

#[test]
fn la_presentacion_pierde_su_ultimo_usuario() {
    let limpio = engines::run(Kind::Cfb, &ppt_sucio()).expect("el motor CFB debería poder");

    let antes = flujo(&ppt_sucio(), "/Current User");
    let despues = flujo(&limpio.bytes, "/Current User");

    assert_eq!(
        antes.len(),
        despues.len(),
        "`offsetToCurrentEdit` apunta dentro del archivo: la longitud no se toca"
    );
    assert!(como_texto(&antes).contains(USUARIO_POWERPOINT), "el fixture tenía el nombre");
    assert!(!como_texto(&despues).contains(USUARIO_POWERPOINT), "y el resultado no");

    // El nombre también viene repetido en UTF-16 justo detrás del ANSI.
    let utf16: Vec<u8> =
        USUARIO_POWERPOINT.chars().flat_map(|c| (c as u16).to_le_bytes()).collect();
    assert!(
        !despues.windows(utf16.len()).any(|w| w == utf16.as_slice()),
        "la copia en UTF-16 del nombre también tiene que irse"
    );

    // Y los campos fijos de delante siguen donde estaban.
    assert_eq!(&despues[12..16], &antes[12..16], "headerToken");
    assert_eq!(&despues[16..20], &antes[16..20], "offsetToCurrentEdit");
    assert_eq!(&despues[20..22], &antes[20..22], "lenUserName");

    assert_eq!(
        busca(&limpio.report, "Último usuario de PowerPoint").previous.as_deref(),
        Some(USUARIO_POWERPOINT)
    );
    nada_de(&limpio.bytes, &[USUARIO_POWERPOINT, "Juan Perez Garcia"], "en el .ppt limpio");
}

#[test]
fn limpiar_dos_veces_un_ppt_no_encuentra_nada_la_segunda() {
    let primera = engines::run(Kind::Cfb, &ppt_sucio()).unwrap();
    let segunda = engines::run(Kind::Cfb, &primera.bytes).unwrap();

    assert!(
        segunda.report.removed.is_empty(),
        "la segunda pasada no debería encontrar nada: {:?}",
        segunda.report.removed.iter().map(|c| &c.label).collect::<Vec<_>>()
    );
}

#[test]
fn un_cfb_roto_no_hace_entrar_en_panico() {
    let sucio = xls_sucio();
    for corte in [8, 64, 512, 1024, sucio.len() / 2, sucio.len() - 1] {
        let _ = engines::run(Kind::Cfb, &sucio[..corte]);
        let _ = engines::verify(Kind::Cfb, &sucio[..corte]);
    }
}
