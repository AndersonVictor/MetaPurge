// Descarga el ExifTool para Windows y lo deja listo para empaquetar.
//
//   node scripts/exiftool.mjs                 # verifica contra el candado
//   node scripts/exiftool.mjs --confiar       # acepta la descarga y lo escribe
//   node scripts/exiftool.mjs --version 13.10 # otra versión
//
// Por qué un script y no una dependencia: ExifTool es un programa en Perl que
// se distribuye como un .exe con su propio árbol de módulos. No hay paquete
// de npm oficial, y los que hay en el registro son reempaquetados de terceros
// — exactamente lo que no quieres en la cadena de suministro de una
// herramienta de privacidad. Se baja del sitio del autor y se comprueba el
// hash contra `scripts/exiftool.lock.json`, que va en el repositorio.
//
// El descomprimido es a mano por el mismo motivo: `zlib` viene con Node y un
// lector de ZIP son ochenta líneas. Añadir una dependencia para esto sería
// cambiar ochenta líneas auditables por un árbol que no lo es.

import { createHash } from "node:crypto";
import { inflateRawSync } from "node:zlib";
import { execFileSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync, readFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const RAIZ = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const CANDADO = join(RAIZ, "scripts/exiftool.lock.json");
const DESTINO = join(RAIZ, "app/resources/exiftool");

const args = process.argv.slice(2);
const confiar = args.includes("--confiar");
const versionPedida = valorDe("--version");

function valorDe(bandera) {
  const i = args.indexOf(bandera);
  return i >= 0 ? args[i + 1] : null;
}

// ------------------------------------------------------------------- candado

const candado = existsSync(CANDADO)
  ? JSON.parse(readFileSync(CANDADO, "utf8"))
  : { version: "13.10", sha256: null };

const version = versionPedida ?? candado.version;
const url = `https://exiftool.org/exiftool-${version}_64.zip`;

// --------------------------------------------------------------- la descarga

console.log(`bajando ${url}`);
const respuesta = await fetch(url);
if (!respuesta.ok) {
  fallar(`el servidor respondió ${respuesta.status} ${respuesta.statusText}`);
}
const zip = Buffer.from(await respuesta.arrayBuffer());
const hash = createHash("sha256").update(zip).digest("hex");

console.log(`  ${(zip.length / 1e6).toFixed(1)} MB`);
console.log(`  sha256 ${hash}`);

// La comprobación del hash es el único punto donde este script decide si
// confía en unos bytes que vienen de la red. Si no cuadra, se para aquí.
if (candado.sha256 && version === candado.version) {
  if (hash !== candado.sha256) {
    fallar(
      `el hash no coincide con el del candado.\n` +
        `  esperado: ${candado.sha256}\n` +
        `  recibido: ${hash}\n` +
        `No se extrae nada. O la descarga se corrompió, o el archivo publicado cambió.`,
    );
  }
  console.log("  coincide con el candado");
} else if (confiar) {
  writeFileSync(CANDADO, `${JSON.stringify({ version, sha256: hash }, null, 2)}\n`);
  console.log(`  candado escrito en ${CANDADO}`);
  console.log("  compruébalo contra el checksum publicado en exiftool.org y confírmalo");
} else {
  fallar(
    `no hay hash en el candado para la versión ${version}.\n` +
      `Compara el sha256 de arriba con el que publica exiftool.org y, si cuadra:\n` +
      `  node scripts/exiftool.mjs --version ${version} --confiar`,
  );
}

// ------------------------------------------------------------- el extraído

rmSync(DESTINO, { recursive: true, force: true });
mkdirSync(DESTINO, { recursive: true });

let escritos = 0;
for (const entrada of leerZip(zip)) {
  // El ZIP trae todo dentro de `exiftool-<version>_64/`: se aplana, porque la
  // ruta con la versión dentro obligaría a cambiar la configuración de Tauri
  // en cada actualización.
  let relativa = entrada.nombre.replace(/^[^/]+\//, "");
  if (!relativa || relativa.endsWith("/")) continue;

  // `exiftool(-k).exe` es el nombre que usa la distribución para que, al
  // abrirlo con doble clic, espere una tecla antes de cerrarse. Lanzado por
  // nosotros eso dejaría el proceso colgado para siempre.
  relativa = relativa.replace("exiftool(-k).exe", "exiftool.exe");

  const ruta = join(DESTINO, relativa);
  mkdirSync(dirname(ruta), { recursive: true });
  writeFileSync(ruta, entrada.datos);
  escritos++;
}

console.log(`${escritos} archivos en ${DESTINO}`);

// ---------------------------------------------------------- la comprobación

const exe = join(DESTINO, "exiftool.exe");
if (!existsSync(exe)) {
  fallar("el ZIP no traía exiftool.exe donde se esperaba");
}

// Que exista no basta: tiene que arrancar. Un árbol de módulos incompleto
// existe igual, y el momento de enterarse es ahora y no con los archivos del
// usuario a medio limpiar.
const ver = execFileSync(exe, ["-ver"], { encoding: "utf8" }).trim();
console.log(`ExifTool ${ver} listo`);
if (ver !== version) {
  console.log(`  ojo: el candado dice ${version} y el ejecutable dice ${ver}`);
}

function fallar(mensaje) {
  console.error(`\n${mensaje}\n`);
  process.exit(1);
}

// ------------------------------------------------------------- lector de ZIP

/**
 * Recorre un ZIP y devuelve `{ nombre, datos }` por entrada.
 *
 * Se lee el directorio central del final y no las cabeceras locales del
 * principio: es la única forma correcta de recorrer un ZIP, porque las
 * cabeceras locales pueden declarar el tamaño como desconocido y dejarlo
 * para un descriptor que va *después* de los datos comprimidos.
 */
function* leerZip(buf) {
  const FIN_CENTRAL = 0x06054b50;
  const ENTRADA_CENTRAL = 0x02014b50;
  const SIN_COMPRIMIR = 0;
  const DEFLATE = 8;

  // El comentario final puede medir hasta 64 KiB, así que la firma se busca
  // hacia atrás en lugar de asumir que está justo al final.
  let fin = -1;
  for (let i = buf.length - 22; i >= 0 && i > buf.length - 22 - 65536; i--) {
    if (buf.readUInt32LE(i) === FIN_CENTRAL) {
      fin = i;
      break;
    }
  }
  if (fin < 0) throw new Error("no parece un ZIP: falta el fin del directorio central");

  const cuantas = buf.readUInt16LE(fin + 10);
  let p = buf.readUInt32LE(fin + 16);

  for (let n = 0; n < cuantas; n++) {
    if (buf.readUInt32LE(p) !== ENTRADA_CENTRAL) {
      throw new Error(`entrada ${n} del directorio central con firma inesperada`);
    }
    const metodo = buf.readUInt16LE(p + 10);
    const comprimido = buf.readUInt32LE(p + 20);
    const original = buf.readUInt32LE(p + 24);
    const largoNombre = buf.readUInt16LE(p + 28);
    const largoExtra = buf.readUInt16LE(p + 30);
    const largoComentario = buf.readUInt16LE(p + 32);
    const local = buf.readUInt32LE(p + 42);
    const nombre = buf.toString("utf8", p + 46, p + 46 + largoNombre);

    if (comprimido === 0xffffffff || original === 0xffffffff) {
      throw new Error(`«${nombre}» usa ZIP64, que este lector no entiende`);
    }

    // En la cabecera local el campo extra puede ser de otro tamaño que en el
    // directorio central, así que el inicio de los datos se calcula ahí.
    const extraLocal = buf.readUInt16LE(local + 28);
    const inicio = local + 30 + buf.readUInt16LE(local + 26) + extraLocal;
    const crudo = buf.subarray(inicio, inicio + comprimido);

    let datos;
    if (metodo === SIN_COMPRIMIR) {
      datos = crudo;
    } else if (metodo === DEFLATE) {
      datos = inflateRawSync(crudo);
    } else {
      throw new Error(`«${nombre}» usa el método de compresión ${metodo}`);
    }

    if (datos.length !== original) {
      throw new Error(`«${nombre}» descomprime a ${datos.length} y debería dar ${original}`);
    }

    yield { nombre, datos };
    p += 46 + largoNombre + largoExtra + largoComentario;
  }
}
