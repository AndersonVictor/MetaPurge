//! Comportamiento de una tanda completa: qué se escribe, qué no, y a qué ritmo.
//!
//! Las pruebas de `engines.rs` y `formatos.rs` miran dentro de los archivos.
//! Aquí se mira lo de alrededor: cuántas veces se toca el disco, si la
//! cuarentena crece cuando no debería, y si la cola termina entera.

mod common;

use common::docx_sucio;
use common::formatos::{odt_sucio, pdf_sucio, xls_sucio};
use mdclean_core::atomic::Quarantine;
use mdclean_core::report::FileState;
use mdclean_core::{clean_file, Job, Settings};
use std::fs;
use std::path::{Path, PathBuf};

fn sandbox() -> tempfile::TempDir {
    tempfile::tempdir().expect("no se pudo crear la carpeta temporal")
}

fn escribir(dir: &Path, nombre: &str, bytes: &[u8]) -> PathBuf {
    let ruta = dir.join(nombre);
    fs::write(&ruta, bytes).expect("no se pudo escribir el fixture");
    ruta
}

fn ajustes(dir: &Path) -> (Settings, Quarantine) {
    (Settings::default(), Quarantine::at(dir.join("quarantine"), 7))
}

#[test]
fn un_archivo_que_ya_estaba_limpio_no_se_toca_ni_se_respalda() {
    let dir = sandbox();
    let ruta = escribir(dir.path(), "informe.docx", &docx_sucio());
    let (settings, q) = ajustes(dir.path());

    // Primera pasada: sí hay trabajo, así que sí hay respaldo.
    let primera = clean_file(&ruta, &settings, &q).unwrap();
    assert!(primera.backup.is_some(), "la primera pasada cambia el archivo y lo respalda");
    assert_eq!(q.entries().unwrap().len(), 1);

    let bytes = fs::read(&ruta).unwrap();
    let fecha = fs::metadata(&ruta).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    // Segunda pasada: no hay nada que quitar.
    let segunda = clean_file(&ruta, &settings, &q).unwrap();

    assert!(segunda.is_noop(), "no debería encontrar nada: {:?}", segunda.removed);
    assert!(
        segunda.backup.is_none(),
        "respaldar un archivo que no se va a tocar es dejar una copia de más \
         de los datos del usuario"
    );
    assert_eq!(
        q.entries().unwrap().len(),
        1,
        "la cuarentena no debe crecer en una pasada que no escribe"
    );
    assert_eq!(fs::read(&ruta).unwrap(), bytes, "los bytes salen iguales");
    assert_eq!(
        fs::metadata(&ruta).unwrap().modified().unwrap(),
        fecha,
        "sin intercambio no hay fecha nueva: el archivo no se sustituyó"
    );
}

#[test]
fn los_flujos_alternos_se_purgan_aunque_el_contenido_no_cambie() {
    // Un ZIP cualquiera le toca al motor de identidad: el contenido sale
    // igual. Pero el `Zone.Identifier` no lo ve ningún motor —vive fuera del
    // archivo— así que la purga tiene que ocurrir de todas formas.
    let dir = sandbox();
    let vacio = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let ruta = escribir(dir.path(), "paquete.zip", vacio);

    let zona = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://ejemplo.invalid/p.zip\r\n";
    if fs::write(format!("{}:Zone.Identifier", ruta.display()), zona).is_err() {
        eprintln!("volumen sin soporte de flujos alternos: prueba omitida");
        return;
    }

    let (settings, q) = ajustes(dir.path());
    let report = clean_file(&ruta, &settings, &q).unwrap();

    assert!(
        report.removed.iter().any(|c| c.location.contains("Zone.Identifier")),
        "debe informar del flujo alterno: {:?}",
        report.removed
    );
    assert!(mdclean_core::ads::list(&ruta).is_empty(), "y haberlo borrado");
    assert_eq!(fs::read(&ruta).unwrap(), vacio, "el contenido no se tocó");
}

#[test]
fn una_tanda_con_los_cuatro_formatos_termina_entera() {
    let dir = sandbox();
    let (settings, q) = ajustes(dir.path());

    // Mezclados a propósito: cada motor tiene su propio coste y su propia
    // forma de fallar, y la tanda los reparte entre todos los núcleos.
    let fuentes: Vec<(&str, Vec<u8>)> = vec![
        ("informe.docx", docx_sucio()),
        ("factura.pdf", pdf_sucio()),
        ("notas.odt", odt_sucio()),
        ("libro.xls", xls_sucio()),
    ];

    let jobs: Vec<Job> = (0..40)
        .map(|i| {
            let (nombre, datos) = &fuentes[i % fuentes.len()];
            let ruta = escribir(dir.path(), &format!("{i}-{nombre}"), datos);
            Job { id: i as u64, path: ruta }
        })
        .collect();

    let (tx, rx) = crossbeam_channel::unbounded();
    mdclean_core::run_batch(jobs, settings, q, tx);

    let mut finales = std::collections::HashMap::new();
    for cambio in rx.iter() {
        finales.insert(cambio.id, cambio.state);
    }

    assert_eq!(finales.len(), 40, "debe informar de los 40 archivos");
    for (id, estado) in &finales {
        match estado {
            FileState::Clean { report } => {
                assert!(
                    !report.removed.is_empty(),
                    "el archivo {id} salió limpio sin haber quitado nada"
                );
            }
            otro => panic!("el archivo {id} acabó en {otro:?} en vez de Clean"),
        }
    }
}

/// Mide una tanda grande. No comprueba nada: imprime.
///
/// Va marcada como ignorada porque una aserción sobre tiempos falla en
/// cualquier máquina ocupada, y una prueba que falla sin que nada esté roto
/// es peor que no tenerla. Lo que sirve es el número, comparado con el de
/// antes de un cambio.
///
/// ```text
/// cargo test -p mdclean-core --release --test tanda -- --ignored --nocapture
/// ```
#[test]
#[ignore = "medición: imprime tiempos, no comprueba nada"]
fn cuanto_tarda_una_tanda_de_600() {
    let dir = sandbox();
    let (settings, q) = ajustes(dir.path());

    let fuentes = [docx_sucio(), pdf_sucio(), odt_sucio(), xls_sucio()];
    let nombres = ["docx", "pdf", "odt", "xls"];

    let preparando = std::time::Instant::now();
    let mut bytes = 0u64;
    let jobs: Vec<Job> = (0..600)
        .map(|i| {
            let n = i % fuentes.len();
            let datos = &fuentes[n];
            bytes += datos.len() as u64;
            let ruta = escribir(dir.path(), &format!("archivo-{i}.{}", nombres[n]), datos);
            Job { id: i as u64, path: ruta }
        })
        .collect();
    println!("preparar 600 archivos: {:?}", preparando.elapsed());

    let (tx, rx) = crossbeam_channel::unbounded::<mdclean_core::report::StateChange>();
    let inicio = std::time::Instant::now();

    // El receptor en otro hilo: con el canal lleno, los trabajadores se
    // bloquearían escribiendo y mediríamos nuestra propia lentitud.
    let contador = std::thread::spawn(move || {
        let mut limpios = 0usize;
        let mut otros = 0usize;
        for cambio in rx.iter() {
            match cambio.state {
                FileState::Clean { .. } => limpios += 1,
                FileState::Error { .. } => otros += 1,
                _ => {}
            }
        }
        (limpios, otros)
    });

    mdclean_core::run_batch(jobs, settings, q, tx);
    let tardo = inicio.elapsed();
    let (limpios, errores) = contador.join().unwrap();

    let segundos = tardo.as_secs_f64();
    println!("600 archivos ({} KiB) en {tardo:?}", bytes / 1024);
    println!("  {:.0} archivos/s", 600.0 / segundos);
    println!("  {:.1} MiB/s", bytes as f64 / segundos / (1024.0 * 1024.0));
    println!("  {limpios} limpios, {errores} con error");
}
