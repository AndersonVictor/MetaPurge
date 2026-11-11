//! Reserva para los formatos que no tienen motor nativo.
//!
//! ExifTool conoce cientos de formatos que no vamos a implementar nunca: HEIC,
//! los RAW de cada marca de cámara, vídeo, audio, fuentes. Pero arrancarlo es
//! caro —es un programa en Perl, y cada arranque compila el intérprete y carga
//! los módulos— así que lanzarlo una vez por archivo haría que una tanda de
//! 200 fotos tardase minutos en vez de segundos.
//!
//! La solución es el modo `-stay_open` de ExifTool: el proceso se queda vivo
//! leyendo argumentos de su entrada estándar, uno por línea, y ejecuta cada
//! tanda cuando llega `-execute`. Aquí se mantiene un **grupo pequeño** de
//! procesos así, que se reparten entre los hilos de la tanda. El arranque se
//! paga una vez por proceso y no una vez por archivo.
//!
//! Dos decisiones que no se ven en el código y conviene saber:
//!
//! **Hace falta un archivo temporal.** ExifTool trabaja sobre rutas, no sobre
//! bytes, y además decide el formato por la extensión. El temporal va a la
//! carpeta temporal del sistema —no al lado del original, que es donde va el
//! de [`crate::atomic`], porque ahí lo que importa es que el intercambio sea
//! atómico— y se borra en cuanto se leen los bytes limpios, también si algo
//! falla por el camino.
//!
//! **Lo que afecta a cómo se ve la imagen se vuelve a copiar.** Un `-all=` a
//! secas se lleva también el perfil ICC y las etiquetas de espacio de color,
//! y entonces la foto cambia de aspecto. La misma orden las copia de vuelta
//! desde el propio archivo, que es la receta que recomienda ExifTool.

use super::{Cleaned, EngineError};
use crate::report::{CleanReport, RemovedField};
use crossbeam_channel::{Receiver, Sender};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Para que no aparezca una ventana de consola al lanzar el proceso.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Marca con la que ExifTool dice que terminó una tanda.
const LISTO: &str = "{ready}";

/// Grupos de la salida de ExifTool que no son metadatos del archivo.
///
/// `File` y `Composite` son cosas que ExifTool calcula al mirar (tamaño,
/// dimensiones, tipo MIME) y que no están guardadas dentro; `ICC_Profile` sí
/// está, pero se conserva a propósito.
const GRUPOS_IGNORADOS: [&str; 4] = ["File", "Composite", "ExifTool", "ICC_Profile"];

/// Argumentos de la orden de limpieza.
///
/// `-all=` borra todos los bloques de metadatos; `-tagsfromfile @` seguido de
/// las etiquetas de color las devuelve desde el propio archivo. `-m` hace que
/// no se pare por avisos menores de formatos con metadatos algo torcidos, que
/// son justo los que llegan aquí.
const ORDEN_LIMPIEZA: [&str; 7] = [
    "-all=",
    "-tagsfromfile",
    "@",
    "-ICC_Profile:all",
    "-ColorSpaceTags",
    "-overwrite_original",
    "-m",
];

/// Orden que lista lo que hay antes de borrarlo, en JSON.
///
/// `-G` añade el grupo a cada etiqueta, `-a` incluye las repetidas, `-u` las
/// desconocidas y `-s` usa el nombre corto de cada etiqueta.
const ORDEN_INVENTARIO: [&str; 5] = ["-json", "-G", "-a", "-u", "-s"];

// --------------------------------------------------------- dónde está el .exe

static EXPLICITO: OnceLock<PathBuf> = OnceLock::new();
static RESUELTO: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Fija la ruta del ejecutable de ExifTool.
///
/// La interfaz lo llama al arrancar con la copia que viene empaquetada con la
/// aplicación: el núcleo no conoce Tauri y no tiene forma de saber dónde quedó
/// la carpeta de recursos. Hay que llamarlo **antes** de la primera limpieza,
/// porque la búsqueda se resuelve una sola vez.
pub fn set_binary(ruta: PathBuf) {
    let _ = EXPLICITO.set(ruta);
}

/// Ruta del ExifTool que vamos a usar, o `None` si no hay ninguno.
pub fn binary() -> Option<&'static Path> {
    RESUELTO.get_or_init(buscar).as_deref()
}

/// `true` si hay un ExifTool utilizable. La interfaz lo usa para avisar antes
/// de empezar, en vez de dejar que fallen los archivos uno a uno.
pub fn available() -> bool {
    binary().is_some()
}

/// Busca un ExifTool y comprueba que responde.
///
/// Se prueba cada candidato con `-ver` en lugar de dar por bueno el primero
/// que exista: una copia a medio descargar o de otra arquitectura existe
/// igual, y descubrirlo al arrancar es mucho mejor que descubrirlo con el
/// archivo del usuario a medio limpiar.
fn buscar() -> Option<PathBuf> {
    let mut candidatos: Vec<PathBuf> = Vec::new();

    if let Some(ruta) = EXPLICITO.get() {
        candidatos.push(ruta.clone());
    }
    if let Ok(ruta) = std::env::var("MDCLEAN_EXIFTOOL") {
        candidatos.push(PathBuf::from(ruta));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidatos.push(dir.join("resources/exiftool/exiftool.exe"));
            candidatos.push(dir.join("exiftool.exe"));
        }
    }
    // Sin ruta: que lo resuelva el PATH.
    candidatos.push(PathBuf::from("exiftool"));

    candidatos.into_iter().find(|c| responde(c))
}

fn responde(ruta: &Path) -> bool {
    Command::new(ruta)
        .arg("-ver")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

// ------------------------------------------------------------------ limpieza

/// Limpia un archivo pasándoselo a ExifTool.
///
/// `ext` es la extensión del archivo original: ExifTool decide el formato por
/// ella, así que un HEIC con extensión `.bin` no se limpiaría.
pub fn clean(bytes: &[u8], ext: &str) -> Result<Cleaned, EngineError> {
    if binary().is_none() {
        return Err(EngineError::MissingExifTool);
    }

    let temp = Temporal::nuevo(bytes, ext)?;
    let ruta = temp.como_argumento();

    let mut proceso = adquirir()?;

    // 1. Inventario antes de borrar: es lo que le enseñaremos al usuario.
    let inventario = match proceso.ejecutar(&ORDEN_INVENTARIO, &ruta) {
        Ok(salida) => salida,
        Err(e) => {
            descartar(proceso);
            return Err(e);
        }
    };

    // 2. Borrado.
    let resultado = proceso.ejecutar(&ORDEN_LIMPIEZA, &ruta);
    let salida = match resultado {
        Ok(salida) => {
            devolver(proceso);
            salida
        }
        Err(e) => {
            descartar(proceso);
            return Err(e);
        }
    };

    if !lo_hizo(&salida) {
        return Err(EngineError::Malformed(format!(
            "ExifTool no pudo con este formato: {}",
            salida.trim().replace('\n', "; ")
        )));
    }

    let limpio = std::fs::read(temp.ruta())?;

    let mut report = CleanReport::new("exiftool");
    report.removed = describir(&inventario);
    report.bytes_before = bytes.len() as u64;
    report.bytes_after = limpio.len() as u64;

    Ok(Cleaned { bytes: limpio, report })
}

/// `true` si ExifTool dice que escribió el archivo o que no había nada.
///
/// «unchanged» no es un fallo: significa que el archivo ya estaba limpio.
fn lo_hizo(salida: &str) -> bool {
    if salida.contains("unchanged") {
        return true;
    }
    salida.contains("updated") && !salida.contains("0 image files updated")
}

/// Cierra los procesos del grupo. La interfaz lo llama al salir.
pub fn shutdown() {
    let Some(pool) = POOL.get() else { return };
    while let Ok(proceso) = pool.libres.1.try_recv() {
        descartar(proceso);
    }
}

// ------------------------------------------------------------------- informe

/// Convierte el JSON de ExifTool en líneas de informe.
fn describir(json: &str) -> Vec<RemovedField> {
    // La salida empieza con el resumen de la orden anterior en algunos casos:
    // nos quedamos desde el primer corchete.
    let Some(inicio) = json.find('[') else { return Vec::new() };
    let Ok(valor) = serde_json::from_str::<serde_json::Value>(&json[inicio..]) else {
        return Vec::new();
    };
    let Some(objeto) = valor.get(0).and_then(|v| v.as_object()) else { return Vec::new() };

    let mut campos = Vec::new();
    for (clave, valor) in objeto {
        if clave == "SourceFile" {
            continue;
        }
        // Con `-G` cada clave llega como `Grupo:Etiqueta`.
        let (grupo, etiqueta) = match clave.split_once(':') {
            Some((g, e)) => (g, e),
            None => ("", clave.as_str()),
        };
        if GRUPOS_IGNORADOS.contains(&grupo) {
            continue;
        }

        let texto = match valor {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Null => continue,
            otro => otro.to_string(),
        };
        if texto.trim().is_empty() {
            continue;
        }

        campos.push(RemovedField::with_value(
            separar_palabras(etiqueta),
            format!("{grupo} (ExifTool)"),
            texto,
        ));
    }
    campos
}

/// `GPSLatitude` → `GPS Latitude`.
///
/// Los nombres de etiqueta de ExifTool van pegados, y una lista de cuarenta
/// así es ilegible. Las siglas se respetan: solo se separa donde una
/// minúscula se encuentra con una mayúscula, o donde acaba una sigla y empieza
/// una palabra.
fn separar_palabras(etiqueta: &str) -> String {
    let letras: Vec<char> = etiqueta.chars().collect();
    let mut out = String::with_capacity(etiqueta.len() + 4);

    for (i, &c) in letras.iter().enumerate() {
        let anterior = i.checked_sub(1).map(|j| letras[j]);
        let siguiente = letras.get(i + 1).copied();

        let corta = match (anterior, siguiente) {
            (Some(a), _) if a.is_lowercase() && c.is_uppercase() => true,
            (Some(a), Some(s)) if a.is_uppercase() && c.is_uppercase() && s.is_lowercase() => true,
            (Some(a), _) if a.is_alphabetic() && c.is_ascii_digit() => true,
            _ => false,
        };
        if corta {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

// -------------------------------------------------------------- el temporal

static CONTADOR: AtomicU64 = AtomicU64::new(0);

/// Copia de trabajo que se borra sola.
///
/// El `Drop` es la parte importante: si la limpieza falla a mitad, o el hilo
/// entra en pánico, no queremos dejar en `%TEMP%` una copia **con metadatos**
/// del archivo del usuario.
struct Temporal(PathBuf);

impl Temporal {
    fn nuevo(bytes: &[u8], ext: &str) -> std::io::Result<Self> {
        let ext = extension_segura(ext);
        let dir = std::env::temp_dir();
        let pid = std::process::id();

        for _ in 0..64 {
            let n = CONTADOR.fetch_add(1, Ordering::Relaxed);
            let ruta = dir.join(format!("mdclean-{pid}-{n}{ext}"));
            // `create_new` falla si ya existe: así dos tandas en paralelo no
            // se pisan el temporal.
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&ruta) {
                Ok(mut f) => {
                    f.write_all(bytes)?;
                    f.sync_all()?;
                    return Ok(Self(ruta));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("no se pudo crear el temporal para ExifTool"))
    }

    fn ruta(&self) -> &Path {
        &self.0
    }

    fn como_argumento(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Temporal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Deja la extensión en algo que ExifTool entienda y que no pueda jugar con
/// la ruta: solo letras y números, y como mucho diez caracteres.
fn extension_segura(ext: &str) -> String {
    let limpia: String =
        ext.chars().filter(|c| c.is_ascii_alphanumeric()).take(10).collect::<String>();
    if limpia.is_empty() {
        String::new()
    } else {
        format!(".{}", limpia.to_ascii_lowercase())
    }
}

// --------------------------------------------------------- grupo de procesos

static POOL: OnceLock<Pool> = OnceLock::new();

struct Pool {
    /// Procesos arrancados y sin usar ahora mismo.
    libres: (Sender<Proceso>, Receiver<Proceso>),
    vivos: AtomicUsize,
    max: usize,
}

fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        // Cuatro procesos saturan cualquier disco razonable, y cada uno cuesta
        // unos 30 MB de memoria: más no compra velocidad.
        let nucleos =
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
        Pool {
            libres: crossbeam_channel::unbounded(),
            vivos: AtomicUsize::new(0),
            max: nucleos,
        }
    })
}

/// Coge un proceso libre, arranca uno nuevo, o espera a que se libere.
fn adquirir() -> Result<Proceso, EngineError> {
    let pool = pool();

    if let Ok(proceso) = pool.libres.1.try_recv() {
        return Ok(proceso);
    }

    // Reservar el hueco antes de arrancar, para no pasarse del máximo si dos
    // hilos llegan aquí a la vez.
    loop {
        let vivos = pool.vivos.load(Ordering::Acquire);
        if vivos >= pool.max {
            break;
        }
        if pool
            .vivos
            .compare_exchange(vivos, vivos + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return match Proceso::nuevo() {
                Ok(proceso) => Ok(proceso),
                Err(e) => {
                    pool.vivos.fetch_sub(1, Ordering::AcqRel);
                    Err(e)
                }
            };
        }
    }

    pool.libres.1.recv().map_err(|_| EngineError::MissingExifTool)
}

fn devolver(proceso: Proceso) {
    let pool = pool();
    if pool.libres.0.send(proceso).is_err() {
        pool.vivos.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Mata un proceso que ya no es de fiar y libera su hueco.
///
/// Un proceso que dejó de responder al protocolo no se devuelve al grupo: si
/// se quedó a medias de una tanda, la siguiente leería su salida como si
/// fuese la suya.
fn descartar(mut proceso: Proceso) {
    proceso.cerrar();
    pool().vivos.fetch_sub(1, Ordering::AcqRel);
}

/// Un ExifTool vivo esperando argumentos.
struct Proceso {
    hijo: Child,
    entrada: ChildStdin,
    salida: BufReader<ChildStdout>,
    /// Lo que el proceso ha escrito en su salida de errores.
    ///
    /// Lo recoge un hilo aparte a propósito: si nadie vacía esa tubería y se
    /// llena, ExifTool se queda bloqueado escribiendo y nosotros bloqueados
    /// leyendo su salida estándar.
    errores: Arc<Mutex<String>>,
}

impl Proceso {
    fn nuevo() -> Result<Self, EngineError> {
        let Some(exe) = binary() else { return Err(EngineError::MissingExifTool) };

        let mut hijo = Command::new(exe)
            .args(["-stay_open", "True", "-@", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;

        let entrada = hijo.stdin.take().ok_or_else(sin_tuberia)?;
        let salida = BufReader::new(hijo.stdout.take().ok_or_else(sin_tuberia)?);
        let err = hijo.stderr.take().ok_or_else(sin_tuberia)?;

        let errores = Arc::new(Mutex::new(String::new()));
        let buzon = Arc::clone(&errores);
        std::thread::spawn(move || {
            for linea in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut texto) = buzon.lock() {
                    texto.push_str(&linea);
                    texto.push('\n');
                }
            }
        });

        Ok(Self { hijo, entrada, salida, errores })
    }

    /// Manda una tanda de argumentos y devuelve lo que ExifTool escribió.
    fn ejecutar(&mut self, args: &[&str], archivo: &str) -> Result<String, EngineError> {
        self.errores.lock().map(|mut e| e.clear()).ok();

        for arg in args {
            writeln!(self.entrada, "{arg}")?;
        }
        writeln!(self.entrada, "{archivo}")?;
        writeln!(self.entrada, "-execute")?;
        self.entrada.flush()?;

        let mut salida = String::new();
        let mut linea = String::new();
        loop {
            linea.clear();
            let leidos = self.salida.read_line(&mut linea)?;
            if leidos == 0 {
                // El proceso se murió a mitad: lo que dijo por la salida de
                // errores es lo único que explica por qué.
                let por_que = self.errores.lock().map(|e| e.clone()).unwrap_or_default();
                return Err(EngineError::Malformed(format!(
                    "ExifTool se cerró sin terminar: {}",
                    por_que.trim()
                )));
            }
            if linea.trim_end() == LISTO {
                break;
            }
            salida.push_str(&linea);
        }

        let errores = self.errores.lock().map(|e| e.clone()).unwrap_or_default();
        if !errores.trim().is_empty() {
            salida.push_str(&errores);
        }
        Ok(salida)
    }

    /// Le pide salir por el protocolo y, si no hace caso, lo mata.
    fn cerrar(&mut self) {
        let _ = writeln!(self.entrada, "-stay_open\nFalse");
        let _ = self.entrada.flush();
        if self.hijo.wait().is_err() {
            let _ = self.hijo.kill();
        }
    }
}

fn sin_tuberia() -> EngineError {
    EngineError::Io(std::io::Error::other("ExifTool arrancó sin tuberías utilizables"))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// Salida real de `exiftool -json -G -a -u -s` sobre una foto, recortada.
    const INVENTARIO: &str = r#"[{
      "SourceFile": "C:/Temp/mdclean-1-0.jpg",
      "ExifTool:ExifToolVersion": 12.76,
      "File:FileName": "mdclean-1-0.jpg",
      "File:FileSize": "2.1 MB",
      "EXIF:Make": "Canon",
      "EXIF:Model": "Canon EOS 5D Mark IV",
      "EXIF:SerialNumber": "042031000123",
      "EXIF:DateTimeOriginal": "2024:06:15 14:30:00",
      "EXIF:GPSLatitude": "40 deg 24' 60.48\" N",
      "EXIF:Orientation": 1,
      "XMP:Creator": "Juan Perez Garcia",
      "IPTC:By-line": "Juan Perez Garcia",
      "ICC_Profile:ProfileDescription": "sRGB IEC61966-2.1",
      "Composite:Megapixels": 30.4,
      "XMP:Nada": ""
    }]"#;

    #[test]
    fn el_inventario_se_vuelve_informe_y_deja_fuera_lo_que_no_es_metadato() {
        let campos = describir(INVENTARIO);
        let etiquetas: Vec<&str> = campos.iter().map(|c| c.label.as_str()).collect();

        // Lo que de verdad identifica: cámara, número de serie, GPS, autor.
        assert!(etiquetas.contains(&"Model"), "{etiquetas:?}");
        assert!(etiquetas.contains(&"Serial Number"), "los nombres se separan: {etiquetas:?}");
        assert!(etiquetas.contains(&"GPS Latitude"), "las siglas no: {etiquetas:?}");

        // Lo que ExifTool calcula al mirar no es un metadato guardado.
        for fuera in ["File Name", "File Size", "Megapixels", "Exif Tool Version"] {
            assert!(!etiquetas.contains(&fuera), "«{fuera}» no debería salir: {etiquetas:?}");
        }
        // Y el perfil de color se conserva a propósito, así que tampoco.
        assert!(!etiquetas.contains(&"Profile Description"), "{etiquetas:?}");
        // Un valor vacío no merece una línea.
        assert!(!etiquetas.contains(&"Nada"), "{etiquetas:?}");

        let serie = campos.iter().find(|c| c.label == "Serial Number").unwrap();
        assert_eq!(serie.previous.as_deref(), Some("042031000123"));
        assert_eq!(serie.location, "EXIF (ExifTool)");

        // Los números llegan como números en el JSON y hay que enseñarlos igual.
        let orientacion = campos.iter().find(|c| c.label == "Orientation").unwrap();
        assert_eq!(orientacion.previous.as_deref(), Some("1"));
    }

    #[test]
    fn un_inventario_ilegible_no_revienta() {
        assert!(describir("").is_empty());
        assert!(describir("{ready}").is_empty());
        assert!(describir("[").is_empty());
        assert!(describir("[{no es json}]").is_empty());
        assert!(describir("[]").is_empty());
    }

    #[test]
    fn se_reconoce_cuando_exiftool_hizo_el_trabajo() {
        assert!(lo_hizo("    1 image files updated\n"));
        assert!(lo_hizo("    1 image files unchanged\n"), "ya estaba limpio: no es un fallo");
        assert!(!lo_hizo("    0 image files updated\n    1 files weren't updated\n"));
        assert!(!lo_hizo("Error: Unknown file type\n"));
        assert!(!lo_hizo(""));
    }

    #[test]
    fn la_extension_no_puede_jugar_con_la_ruta() {
        assert_eq!(extension_segura("HEIC"), ".heic");
        assert_eq!(extension_segura("jpg"), ".jpg");
        assert_eq!(extension_segura(""), "");
        // Lo que no sea letra o número se cae: la extensión acaba pegada a una
        // ruta que le pasamos a otro programa.
        assert_eq!(extension_segura("../../evil"), ".evil");
        assert_eq!(extension_segura("jpg -delete"), ".jpgdelete");
        assert_eq!(extension_segura("..."), "");
        assert_eq!(extension_segura("extensionlarguisimaquenoacaba").len(), 11);
    }

    #[test]
    fn sin_exiftool_el_error_lo_dice_claramente() {
        // En una máquina con ExifTool instalado esta comprobación no aplica:
        // lo que se prueba es que la ausencia se nota antes de tocar nada.
        if available() {
            return;
        }
        match clean(b"no importa", "heic") {
            Err(EngineError::MissingExifTool) => {}
            Err(otro) => panic!("esperaba MissingExifTool, llegó: {otro}"),
            Ok(_) => panic!("sin ExifTool no puede salir bien"),
        }
    }
}
