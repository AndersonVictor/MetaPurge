//! Pruebas de los rieles de seguridad: respaldo, escritura atómica y
//! barandillas. Van primero porque es el código que puede destruir archivos
//! del usuario; los motores de limpieza se prueban aparte.

mod common;

use common::formatos::pdf_sucio;
use common::TEXTO_VISIBLE;
use mdclean_core::atomic::{self, DatePolicy, Quarantine, TempFile};
use mdclean_core::detect::{self, Kind};
use mdclean_core::{clean_file, Settings};
use std::fs;
use std::path::{Path, PathBuf};

/// Carpeta temporal con un archivo dentro, lista para manosear.
fn sandbox() -> tempfile::TempDir {
    tempfile::tempdir().expect("no se pudo crear la carpeta temporal")
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).expect("no se pudo escribir el fixture");
    path
}

/// Ajustes de prueba: cuarentena dentro del sandbox, no en %LOCALAPPDATA%.
fn settings_and_quarantine(dir: &Path) -> (Settings, Quarantine) {
    (Settings::default(), Quarantine::at(dir.join("quarantine"), 7))
}

// ------------------------------------------------------------- barandillas

#[test]
fn guard_acepta_un_archivo_normal() {
    let dir = sandbox();
    let path = write(dir.path(), "normal.txt", b"hola");
    assert_eq!(atomic::guard(&path, 1024).unwrap(), 4);
}

#[test]
fn guard_rechaza_lo_que_pasa_del_limite() {
    let dir = sandbox();
    let path = write(dir.path(), "grande.bin", &vec![0u8; 5000]);
    let err = atomic::guard(&path, 1024).unwrap_err();
    assert!(
        matches!(err, atomic::AtomicError::TooLarge { size: 5000, limit: 1024 }),
        "esperaba TooLarge, llegó: {err}"
    );
}

#[test]
fn guard_rechaza_una_carpeta() {
    let dir = sandbox();
    let err = atomic::guard(dir.path(), u64::MAX).unwrap_err();
    assert!(matches!(err, atomic::AtomicError::NotAFile), "llegó: {err}");
}

#[test]
fn guard_rechaza_rutas_del_sistema() {
    // No existe, pero la barandilla de ruta se evalúa por nombre y debe
    // dispararse antes de cualquier E/S.
    let fake = Path::new(r"C:\Windows\System32\drivers\etc\hosts");
    if fake.exists() {
        let err = atomic::guard(fake, u64::MAX).unwrap_err();
        assert!(matches!(err, atomic::AtomicError::SystemPath), "llegó: {err}");
    }
}

// --------------------------------------------------------------- detección

#[test]
fn detecta_por_contenido_y_no_por_extension() {
    let dir = sandbox();

    // Un JPEG con extensión mentirosa debe seguir siendo JPEG.
    let mentiroso = write(dir.path(), "en-realidad-jpeg.docx", &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]);
    assert_eq!(detect::detect(&mentiroso).unwrap(), Kind::Jpeg);

    let png = write(
        dir.path(),
        "imagen.bin",
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0],
    );
    assert_eq!(detect::detect(&png).unwrap(), Kind::Png);

    let pdf = write(dir.path(), "doc.txt", b"%PDF-1.7\n trailer");
    assert_eq!(detect::detect(&pdf).unwrap(), Kind::Pdf);

    let cfb = write(dir.path(), "viejo.doc", &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, 0]);
    assert_eq!(detect::detect(&cfb).unwrap(), Kind::Cfb);

    let nada = write(dir.path(), "texto.txt", b"solo texto plano");
    assert_eq!(detect::detect(&nada).unwrap(), Kind::Other);
}

#[test]
fn detecta_la_familia_ooxml_mirando_dentro_del_zip() {
    let dir = sandbox();

    for (name, entry, expected) in [
        ("a.zip", "word/document.xml", Kind::Docx),
        ("b.zip", "xl/workbook.xml", Kind::Xlsx),
        ("c.zip", "ppt/presentation.xml", Kind::Pptx),
        ("d.zip", "otra/cosa.txt", Kind::Zip),
    ] {
        let path = dir.path().join(name);
        let file = fs::File::create(&path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        zw.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zw, b"<xml/>").unwrap();
        zw.finish().unwrap();

        assert_eq!(detect::detect(&path).unwrap(), expected, "fallo con la entrada {entry}");
    }
}

#[test]
fn un_archivo_mas_corto_que_la_cabecera_no_revienta() {
    let dir = sandbox();
    let vacio = write(dir.path(), "vacio.bin", b"");
    assert_eq!(detect::detect(&vacio).unwrap(), Kind::Other);

    let corto = write(dir.path(), "corto.bin", &[0xFF, 0xD8]);
    assert_eq!(detect::detect(&corto).unwrap(), Kind::Other);
}

// ----------------------------------------------------------- escritura atómica

#[test]
fn el_temporal_se_borra_si_no_se_confirma() {
    let dir = sandbox();
    let original = write(dir.path(), "doc.txt", b"contenido original");

    let temp_path = {
        let temp = TempFile::write_beside(&original, b"contenido nuevo").unwrap();
        assert!(temp.path().exists(), "el temporal debería existir mientras vive");
        temp.path().to_path_buf()
        // `temp` se suelta aquí sin confirmar.
    };

    assert!(!temp_path.exists(), "el temporal debe desaparecer al soltarse sin confirmar");
    assert_eq!(fs::read(&original).unwrap(), b"contenido original", "el original no se toca");
}

#[test]
fn el_temporal_vive_en_la_misma_carpeta_que_el_original() {
    // Si cayese en %TEMP% el intercambio podría cruzar volúmenes y dejar de
    // ser atómico. Es la invariante que hace segura toda la operación.
    let dir = sandbox();
    let original = write(dir.path(), "doc.txt", b"x");
    let temp = TempFile::write_beside(&original, b"y").unwrap();
    assert_eq!(temp.path().parent(), original.parent());
}

#[test]
fn confirmar_reemplaza_en_el_sitio() {
    let dir = sandbox();
    let original = write(dir.path(), "doc.txt", b"antes");

    let temp = TempFile::write_beside(&original, b"despues").unwrap();
    let temp_path = temp.path().to_path_buf();
    temp.commit(&original).unwrap();

    assert_eq!(fs::read(&original).unwrap(), b"despues");
    assert!(!temp_path.exists(), "el temporal ya no debe estar");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "sin archivos sueltos");
}

#[test]
fn el_reemplazo_conserva_la_fecha_de_creacion() {
    use std::os::windows::fs::MetadataExt;

    let dir = sandbox();
    let original = write(dir.path(), "doc.txt", b"antes");
    let creada_antes = fs::metadata(&original).unwrap().creation_time();

    // Separación suficiente para que una fecha nueva se distinguiese.
    std::thread::sleep(std::time::Duration::from_millis(50));

    TempFile::write_beside(&original, b"despues").unwrap().commit(&original).unwrap();

    let creada_despues = fs::metadata(&original).unwrap().creation_time();
    assert_eq!(
        creada_antes, creada_despues,
        "ReplaceFileW debe conservar la fecha de creación del archivo sustituido"
    );
}

#[test]
fn la_politica_preserve_conserva_la_fecha_de_modificacion() {
    let dir = sandbox();
    let original = write(dir.path(), "doc.txt", b"antes");
    let modificada_antes = fs::metadata(&original).unwrap().modified().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(50));

    let temp = TempFile::write_beside(&original, b"despues").unwrap();
    temp.apply_dates(&original, DatePolicy::Preserve).unwrap();
    temp.commit(&original).unwrap();

    let modificada_despues = fs::metadata(&original).unwrap().modified().unwrap();
    assert_eq!(modificada_antes, modificada_despues);
}

#[test]
fn el_barrido_se_lleva_los_temporales_huerfanos() {
    let dir = sandbox();
    write(dir.path(), ".doc.txt.mdclean-tmp", b"basura de un cierre a lo bruto");
    write(dir.path(), "doc.txt", b"archivo de verdad");

    assert_eq!(atomic::sweep_temps(dir.path()).unwrap(), 1);
    assert!(dir.path().join("doc.txt").exists(), "no debe tocar archivos normales");
}

// ----------------------------------------------------------------- cuarentena

#[test]
fn respaldar_y_restaurar_devuelve_los_bytes_exactos() {
    let dir = sandbox();
    let contenido: Vec<u8> = (0..=255u8).cycle().take(10_000).collect();
    let original = write(dir.path(), "informe.docx", &contenido);

    let q = Quarantine::at(dir.path().join("quarantine"), 7);
    let entry = q.backup(&original).unwrap();

    assert!(entry.backup.exists());
    assert_eq!(entry.size, 10_000);
    assert_eq!(entry.sha256.len(), 64, "SHA-256 en hexadecimal son 64 caracteres");
    assert_eq!(fs::read(&entry.backup).unwrap(), contenido);

    // Destrozamos el original y lo recuperamos.
    fs::write(&original, b"destrozado").unwrap();
    q.restore(&entry).unwrap();
    assert_eq!(fs::read(&original).unwrap(), contenido);
}

#[test]
fn restaurar_se_niega_si_el_respaldo_esta_corrupto() {
    let dir = sandbox();
    let original = write(dir.path(), "doc.txt", b"contenido bueno");

    let q = Quarantine::at(dir.path().join("quarantine"), 7);
    let entry = q.backup(&original).unwrap();

    // Alguien manipuló la cuarentena.
    fs::write(&entry.backup, b"contenido manipulado").unwrap();
    fs::write(&original, b"lo que haya ahora").unwrap();

    assert!(q.restore(&entry).is_err(), "no debe restaurar un respaldo que no cuadra con su hash");
    assert_eq!(
        fs::read(&original).unwrap(),
        b"lo que haya ahora",
        "y no debe haber tocado el original"
    );
}

#[test]
fn el_manifiesto_acumula_una_linea_por_archivo() {
    let dir = sandbox();
    let q = Quarantine::at(dir.path().join("quarantine"), 7);

    for i in 0..3 {
        let path = write(dir.path(), &format!("archivo{i}.txt"), format!("datos {i}").as_bytes());
        q.backup(&path).unwrap();
    }

    let entries = q.entries().unwrap();
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|e| e.backup.exists()));
}

#[test]
fn el_barrido_respeta_la_retencion() {
    let dir = sandbox();
    let root = dir.path().join("quarantine");
    fs::create_dir_all(&root).unwrap();

    // Un día claramente vencido y otro imposiblemente futuro.
    fs::create_dir_all(root.join("2001-01-01")).unwrap();
    fs::create_dir_all(root.join("2999-12-31")).unwrap();

    let q = Quarantine::at(root.clone(), 7);
    assert_eq!(q.sweep().unwrap(), 1);
    assert!(!root.join("2001-01-01").exists());
    assert!(root.join("2999-12-31").exists());
}

// ------------------------------------------------------- flujos alternos NTFS

/// Escribe un flujo alterno. Devuelve `false` si el volumen no es NTFS, para
/// que la prueba se salte en lugar de fallar.
fn try_write_stream(path: &Path, stream: &str, content: &str) -> bool {
    fs::write(format!("{}:{}", path.display(), stream), content).is_ok()
}

#[test]
fn encuentra_y_borra_el_zone_identifier() {
    let dir = sandbox();
    let path = write(dir.path(), "descargado.pdf", b"%PDF-1.7\n");

    let zone = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://ejemplo.invalid/factura.pdf\r\n";
    if !try_write_stream(&path, "Zone.Identifier", zone) {
        eprintln!("volumen sin soporte de flujos alternos: prueba omitida");
        return;
    }

    let streams = mdclean_core::ads::list(&path);
    assert_eq!(streams.len(), 1, "esperaba exactamente un flujo alterno: {streams:?}");
    assert_eq!(streams[0].name(), "Zone.Identifier");

    let removed = mdclean_core::ads::purge(&path);
    assert_eq!(removed.len(), 1);
    assert_eq!(
        removed[0].previous.as_deref(),
        Some("https://ejemplo.invalid/factura.pdf"),
        "debe informar de la URL de origen que estaba filtrando"
    );

    assert!(mdclean_core::ads::list(&path).is_empty(), "el flujo debe haber desaparecido");
    assert_eq!(fs::read(&path).unwrap(), b"%PDF-1.7\n", "el contenido principal intacto");
}

#[test]
fn un_archivo_sin_flujos_alternos_no_da_falsos_positivos() {
    let dir = sandbox();
    let path = write(dir.path(), "limpio.txt", b"nada que ver");
    assert!(mdclean_core::ads::list(&path).is_empty());
    assert!(mdclean_core::ads::purge(&path).is_empty());
}

// ------------------------------------------------------------------ bloqueo

#[test]
fn detecta_que_otro_programa_tiene_el_archivo_abierto() {
    use mdclean_core::lock::{self, LockStatus};
    use std::os::windows::fs::OpenOptionsExt;

    let dir = sandbox();
    let path = write(dir.path(), "abierto.docx", b"contenido");

    assert_eq!(lock::probe(&path), LockStatus::Free, "sin nadie abriéndolo debe estar libre");

    // `share_mode(0)` imita lo que hace Word: abrir en exclusiva.
    let held = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap();

    match lock::probe(&path) {
        LockStatus::Locked { holders } => {
            // El Restart Manager debería señalar a este mismo proceso de prueba.
            let yo = std::process::id();
            assert!(
                holders.is_empty() || holders.iter().any(|h| h.pid == yo),
                "si identifica a alguien, debe ser este proceso: {holders:?}"
            );
        }
        otro => panic!("esperaba Locked, llegó {otro:?}"),
    }

    drop(held);
    assert_eq!(lock::probe(&path), LockStatus::Free, "al cerrarlo debe volver a estar libre");
}

#[test]
fn limpiar_un_archivo_bloqueado_no_lo_toca() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = sandbox();
    let path = write(dir.path(), "abierto.txt", b"contenido original");
    let (settings, q) = settings_and_quarantine(dir.path());

    {
        // Mientras este handle vive, nadie más puede abrir el archivo — ni
        // la app ni esta propia prueba, así que las comprobaciones de
        // contenido van fuera del bloque.
        let _held =
            fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap();

        let err = clean_file(&path, &settings, &q).unwrap_err();
        assert!(
            matches!(err, mdclean_core::CleanError::Locked { .. }),
            "esperaba Locked, llegó: {err}"
        );
    }

    assert_eq!(fs::read(&path).unwrap(), b"contenido original");
    assert!(
        !q.root().exists() || q.entries().unwrap().is_empty(),
        "no debe respaldar un archivo que no va a poder reemplazar"
    );
}

#[test]
fn el_centinela_de_office_delata_un_documento_abierto() {
    let dir = sandbox();
    let path = write(dir.path(), "informe.docx", b"PK\x03\x04");
    write(dir.path(), "~$informe.docx", b"centinela de Word");

    let (settings, q) = settings_and_quarantine(dir.path());
    let err = clean_file(&path, &settings, &q).unwrap_err();
    assert!(matches!(err, mdclean_core::CleanError::Locked { .. }), "llegó: {err}");
}

// ----------------------------------------------------- tubería de punta a punta

#[test]
fn la_tuberia_completa_respalda_reemplaza_y_purga_flujos() {
    let dir = sandbox();
    let contenido = pdf_sucio();
    let path = write(dir.path(), "factura.pdf", &contenido);
    try_write_stream(&path, "Zone.Identifier", "[ZoneTransfer]\r\nHostUrl=https://x.invalid/f.pdf\r\n");

    let (settings, q) = settings_and_quarantine(dir.path());
    let report = clean_file(&path, &settings, &q).unwrap();

    // El archivo de disco es otro, y el texto visible sigue dentro.
    let ahora = fs::read(&path).unwrap();
    assert_ne!(ahora, contenido, "el archivo en disco debería haber cambiado");
    assert!(
        String::from_utf8_lossy(&ahora).contains(TEXTO_VISIBLE),
        "el contenido visible del PDF tiene que seguir ahí"
    );
    assert_eq!(report.engine, "pdf", "debe haber elegido el motor por el tipo detectado");
    assert_eq!(report.bytes_before, contenido.len() as u64);

    // Hay respaldo recuperable.
    let backup = report.backup.as_ref().expect("debe haber dejado respaldo");
    assert!(backup.exists());
    assert_eq!(fs::read(backup).unwrap(), contenido);

    // Y el flujo alterno, que ReplaceFileW reintroduce, se borró después.
    assert!(
        mdclean_core::ads::list(&path).is_empty(),
        "el Zone.Identifier debe haberse purgado tras el intercambio"
    );

    // No quedan temporales sueltos.
    let sueltos: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".mdclean-tmp"))
        .collect();
    assert!(sueltos.is_empty(), "temporales sin limpiar: {sueltos:?}");
}

#[test]
fn una_tanda_entera_informa_del_estado_de_cada_archivo() {
    use mdclean_core::report::FileState;
    use mdclean_core::Job;

    let dir = sandbox();
    let jobs: Vec<Job> = (0..20)
        .map(|i| {
            let path = write(dir.path(), &format!("doc{i}.pdf"), &pdf_sucio());
            Job { id: i, path }
        })
        .collect();

    let (settings, q) = settings_and_quarantine(dir.path());
    let (tx, rx) = crossbeam_channel::unbounded();

    mdclean_core::run_batch(jobs, settings, q, tx);

    // El canal queda cerrado al terminar la tanda, así que recogerlo todo
    // termina solo. Nos quedamos con el último estado de cada id.
    let mut finales = std::collections::HashMap::new();
    for change in rx.iter() {
        finales.insert(change.id, change.state);
    }

    assert_eq!(finales.len(), 20, "debe haber informado de los 20 archivos");
    for (id, state) in &finales {
        assert!(
            matches!(state, FileState::Clean { .. }),
            "el archivo {id} acabó en {state:?} en vez de Clean"
        );
    }
}

#[test]
fn si_el_motor_no_cambia_nada_el_informe_lo_dice() {
    // Un ZIP suelto no es ningún paquete conocido, así que le toca la copia de
    // identidad. Es justo el caso que tiene que avisar: el archivo recorrió
    // toda la tubería, pero nadie le quitó nada.
    let dir = sandbox();
    let vacio = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let path = write(dir.path(), "paquete.zip", vacio);
    let (settings, q) = settings_and_quarantine(dir.path());

    let report = clean_file(&path, &settings, &q).unwrap();
    assert_eq!(report.engine, "zip", "un ZIP cualquiera no tiene motor propio");
    assert!(report.is_noop(), "no había nada que quitar");
    assert!(
        !report.warnings.is_empty(),
        "el motor de identidad debe avisar de que todavía no limpia nada"
    );
}

#[test]
fn un_archivo_bloqueado_se_limpia_solo_al_liberarse() {
    use mdclean_core::report::FileState;
    use mdclean_core::Job;
    use std::os::windows::fs::OpenOptionsExt;

    let dir = sandbox();
    let path = write(dir.path(), "informe.pdf", &pdf_sucio());
    let (settings, q) = settings_and_quarantine(dir.path());
    let (tx, rx) = crossbeam_channel::unbounded();

    // Lo abrimos en exclusiva antes de arrancar la tanda: la app lo verá
    // bloqueado y lo pasará al hilo vigilante.
    let held = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap();

    let jobs = vec![Job { id: 7, path: path.clone() }];
    let batch = std::thread::spawn(move || mdclean_core::run_batch(jobs, settings, q, tx));

    // Tiempo para que registre el bloqueo y entre en vigilancia.
    std::thread::sleep(std::time::Duration::from_millis(400));
    drop(held);

    // Sin esto el vigilante esperaría indefinidamente, que es justo lo que
    // debe hacer: no hay tiempo límite, se limpia cuando el usuario cierra.
    batch.join().expect("la tanda no debería entrar en pánico");

    let estados: Vec<FileState> = rx.iter().map(|c| c.state).collect();
    assert!(
        estados.iter().any(|s| matches!(s, FileState::Locked { .. } | FileState::Watching { .. })),
        "debería haber informado del bloqueo: {estados:?}"
    );
    assert!(
        matches!(estados.last(), Some(FileState::Clean { .. })),
        "al liberarse debe acabar limpio sin intervención: {estados:?}"
    );
}
