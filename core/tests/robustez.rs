//! Lo que pasa cuando al motor le llega basura.
//!
//! Un limpiador de metadatos recibe archivos que el usuario arrastró sin
//! mirar: descargas a medias, archivos con la extensión equivocada, cosas
//! generadas por programas que no siguen la norma. Ninguna de esas entradas
//! puede provocar un pánico, porque un pánico en un hilo de `rayon` se lleva
//! por delante la tanda entera y con ella los archivos que sí iban bien.
//!
//! Y hay un invariante más fuerte que «no entrar en pánico», que es el que de
//! verdad protege los archivos del usuario: **si un motor devuelve unos bytes
//! distintos de los que recibió, esos bytes tienen que pasar la
//! comprobación**. Ese par es exactamente lo que decide si el intercambio
//! atómico llega a ocurrir.

mod common;

use common::formatos::{odt_sucio, pdf_sucio, xls_sucio};
use common::{docx_sucio, jpeg_sucio, png_sucio};
use mdclean_core::detect::Kind;
use mdclean_core::engines;

/// Todos los tipos, con un archivo válido de cada uno cuando lo tenemos.
fn casos() -> Vec<(Kind, Vec<u8>)> {
    vec![
        (Kind::Docx, docx_sucio()),
        (Kind::Xlsx, docx_sucio()),
        (Kind::Pptx, docx_sucio()),
        (Kind::Odf, odt_sucio()),
        (Kind::Pdf, pdf_sucio()),
        (Kind::Cfb, xls_sucio()),
        (Kind::Jpeg, jpeg_sucio()),
        (Kind::Png, png_sucio()),
        (Kind::WebP, b"RIFF\x10\0\0\0WEBPVP8 \x04\0\0\0datos".to_vec()),
        (Kind::Gif, b"GIF89a\x01\0\x01\0\x80\0\0;".to_vec()),
        (Kind::Zip, b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0".to_vec()),
    ]
}

/// Generador reproducible. Un fallo que solo salta con una semilla al azar no
/// se puede volver a provocar, y entonces no se puede arreglar.
struct Ruido(u64);

impl Ruido {
    fn byte(&mut self) -> u8 {
        // xorshift64: dos líneas, sin dependencias, y suficientemente
        // desordenado para lo que hace falta aquí.
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 24) as u8
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.byte()).collect()
    }
}

/// Si el motor cambió los bytes y dijo que salió bien, tienen que ser válidos.
///
/// La condición «cambió los bytes» es la misma que usa
/// [`mdclean_core::clean_file`] para decidir si comprueba y si escribe: un
/// motor que devuelve la entrada tal cual no ha producido nada que verificar,
/// y pasarle un archivo roto del usuario por el comprobador solo diría que ya
/// venía roto.
fn comprobar(kind: Kind, entrada: &[u8], de_donde: &str) {
    match engines::run(kind, entrada) {
        Ok(limpio) if limpio.bytes != entrada => {
            if let Err(e) = engines::verify(kind, &limpio.bytes) {
                panic!(
                    "{kind:?} dijo que había limpiado {de_donde}, pero el \
                     resultado no pasa la comprobación: {e}"
                );
            }
        }
        // Devolver la entrada intacta, o fallar, están los dos bien: el
        // archivo del usuario se queda como estaba.
        _ => {}
    }
}

#[test]
fn ningun_motor_revienta_con_su_archivo_truncado() {
    for (kind, valido) in casos() {
        // Cortes en sitios incómodos: dentro de una cabecera, dentro de una
        // longitud, justo antes del final.
        let largo = valido.len();
        let cortes = [0, 1, 2, 3, 4, 7, 8, 16, 31, 64, 200, largo / 3, largo / 2, largo - 1];

        for corte in cortes {
            if corte >= largo {
                continue;
            }
            comprobar(kind, &valido[..corte], &format!("un archivo cortado en {corte}"));
        }
    }
}

#[test]
fn ningun_motor_revienta_con_bytes_al_azar() {
    let mut ruido = Ruido(0x5EED_1234_ABCD_0001);

    for (kind, valido) in casos() {
        for n in [0, 1, 32, 1024] {
            comprobar(kind, &ruido.bytes(n), &format!("{n} bytes al azar"));
        }

        // Y lo más retorcido: un archivo válido con un trozo del medio
        // reventado. La cabecera cuela, el motor entra, y lo de dentro no
        // tiene sentido.
        let mut corrupto = valido.clone();
        if corrupto.len() > 40 {
            let desde = corrupto.len() / 3;
            let hasta = (desde + 16).min(corrupto.len());
            let basura = ruido.bytes(hasta - desde);
            corrupto[desde..hasta].copy_from_slice(&basura);
            comprobar(kind, &corrupto, "un archivo con el medio reventado");
        }
    }
}

#[test]
fn ningun_motor_revienta_con_el_archivo_de_otro_formato() {
    // Pasa de verdad: un `.docx` renombrado a `.pdf`, o un JPEG que en
    // realidad es un HEIC. La detección por contenido lo evita en la
    // aplicación, pero el motor no puede dar por hecho que le llega lo suyo.
    let todos = casos();
    for (kind, _) in &todos {
        for (otro, bytes) in &todos {
            if kind == otro {
                continue;
            }
            comprobar(*kind, bytes, &format!("un archivo de tipo {otro:?}"));
        }
    }
}

#[test]
fn un_zip_con_muchisimas_entradas_no_se_atraganta() {
    // Una presentación de 500 diapositivas pasa de las 3000 partes. Si la
    // búsqueda de cada parte recorriese el índice entero, el coste sería
    // cuadrático y un archivo así tardaría minutos.
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    let mut zw = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default();

    zw.start_file("[Content_Types].xml", opts).unwrap();
    zw.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#)
        .unwrap();
    zw.start_file("docProps/core.xml", opts).unwrap();
    zw.write_all(br#"<cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:creator>Juan</dc:creator></cp:coreProperties>"#)
        .unwrap();

    for i in 0..3000 {
        zw.start_file(format!("ppt/slides/slide{i}.xml"), opts).unwrap();
        zw.write_all(b"<p:sld/>").unwrap();
    }
    let paquete = zw.finish().unwrap().into_inner();

    let inicio = std::time::Instant::now();
    let limpio = engines::run(Kind::Pptx, &paquete).expect("3000 partes son muchas, no imposibles");
    let tardo = inicio.elapsed();

    assert!(engines::verify(Kind::Pptx, &limpio.bytes).is_ok());
    assert!(
        !String::from_utf8_lossy(&limpio.bytes).contains("Juan"),
        "el autor se va igual en un paquete grande"
    );
    // Holgado a propósito: lo que se quiere cazar es el salto de orden de
    // magnitud de una búsqueda lineal por parte, no una décima de más.
    assert!(tardo.as_secs() < 10, "3000 partes tardaron {tardo:?}: eso huele a cuadrático");
}
