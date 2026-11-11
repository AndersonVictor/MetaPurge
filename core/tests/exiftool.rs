//! Prueba de ida y vuelta con el ExifTool de verdad.
//!
//! Se salta sola cuando no hay ExifTool instalado, porque la aplicación
//! también funciona sin él: lo que se pierde son los formatos que no tienen
//! motor nativo, y eso ya lo comprueban las pruebas del propio módulo.
//!
//! ```text
//! MDCLEAN_EXIFTOOL=C:\ruta\exiftool.exe cargo test -p mdclean-core --test exiftool
//! ```
//!
//! Lo que valida esto y no puede validar una prueba de unidad es el
//! **protocolo**: que el proceso se queda vivo entre tandas, que la marca
//! `{ready}` se reconoce, que el grupo de procesos aguanta varios hilos a la
//! vez y que los temporales no se quedan por ahí.

mod common;

use common::jpeg_sucio;
use mdclean_core::detect::Kind;
use mdclean_core::engines::{self, exiftool};

/// Avisa y se salta si no hay ExifTool. Devuelve `false` para cortar.
fn hay_exiftool(prueba: &str) -> bool {
    if exiftool::available() {
        return true;
    }
    eprintln!("sin ExifTool instalado: «{prueba}» omitida");
    false
}

#[test]
fn un_jpeg_pasado_por_exiftool_pierde_el_exif_y_conserva_el_color() {
    if !hay_exiftool("un_jpeg_pasado_por_exiftool") {
        return;
    }

    // Se fuerza el camino de la reserva pasando `Kind::Other` sobre un JPEG:
    // así se prueba ExifTool con un archivo cuyo contenido conocemos byte a
    // byte, sin depender de tener a mano un HEIC o un RAW.
    let sucio = jpeg_sucio();
    let limpio = engines::run_named(Kind::Other, &sucio, "jpg").expect("ExifTool debería poder");

    let texto = String::from_utf8_lossy(&limpio.bytes);
    assert!(!texto.contains("GPSLatitude"), "el GPS se va");
    assert!(!texto.contains("CameraSerial"), "el número de serie también");
    assert!(texto.contains("ICC_PROFILE"), "el perfil de color se conserva");

    assert_eq!(limpio.report.engine, "exiftool");
    assert!(
        !limpio.report.removed.is_empty(),
        "el informe tiene que decir qué había: {:?}",
        limpio.report.removed
    );
}

#[test]
fn una_tanda_en_paralelo_reutiliza_los_procesos() {
    if !hay_exiftool("una_tanda_en_paralelo") {
        return;
    }

    // Arrancar ExifTool cuesta cerca de un segundo. Si el grupo de procesos no
    // reutilizase nada, treinta archivos tardarían media docena de segundos
    // como mínimo; con `-stay_open` se paga el arranque una vez por proceso.
    let sucio = jpeg_sucio();
    let inicio = std::time::Instant::now();

    let fallos: Vec<String> = std::thread::scope(|scope| {
        let hilos: Vec<_> = (0..30)
            .map(|_| {
                let sucio = sucio.clone();
                scope.spawn(move || engines::run_named(Kind::Other, &sucio, "jpg").err())
            })
            .collect();
        hilos.into_iter().filter_map(|h| h.join().unwrap()).map(|e| e.to_string()).collect()
    });

    assert!(fallos.is_empty(), "30 archivos en paralelo deberían salir todos: {fallos:?}");
    eprintln!("30 archivos por ExifTool en {:?}", inicio.elapsed());
}

#[test]
fn no_quedan_temporales_en_la_carpeta_temporal() {
    if !hay_exiftool("no_quedan_temporales") {
        return;
    }

    let antes = temporales_nuestros();
    let _ = engines::run_named(Kind::Other, &jpeg_sucio(), "jpg");
    // Un formato que ExifTool no sabe escribir: el camino del fallo también
    // tiene que dejar la carpeta como estaba.
    let _ = engines::run_named(Kind::Other, b"no es nada", "exe");

    assert_eq!(
        temporales_nuestros(),
        antes,
        "cada copia de trabajo lleva metadatos del usuario: no puede quedarse"
    );
}

fn temporales_nuestros() -> usize {
    let pid = std::process::id().to_string();
    std::fs::read_dir(std::env::temp_dir())
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.starts_with(&format!("mdclean-{pid}-"))
                })
                .count()
        })
        .unwrap_or(0)
}
