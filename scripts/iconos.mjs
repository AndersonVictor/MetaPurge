// Genera los iconos de la app sin depender de ninguna librería de imagen:
// un codificador PNG mínimo (IHDR/IDAT/IEND) con el zlib de Node, y un .ico
// que empaqueta esos mismos PNG — formato que Windows acepta desde Vista.

import { deflateSync } from "node:zlib";
import { writeFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";

const TABLA_CRC = (() => {
  const t = new Int32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c;
  }
  return t;
})();

function crc32(buf) {
  let c = -1;
  for (const b of buf) c = TABLA_CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
}

function trozo(tipo, datos) {
  const largo = Buffer.alloc(4);
  largo.writeUInt32BE(datos.length);
  const cuerpo = Buffer.concat([Buffer.from(tipo, "ascii"), datos]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(cuerpo));
  return Buffer.concat([largo, cuerpo, crc]);
}

/** RGBA sin premultiplicar → PNG color tipo 6. */
function png(ancho, alto, rgba) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(ancho, 0);
  ihdr.writeUInt32BE(alto, 4);
  ihdr[8] = 8; // bits por canal
  ihdr[9] = 6; // RGBA
  // Cada scanline lleva delante su byte de filtro; usamos 0 (sin filtro).
  const bruto = Buffer.alloc(alto * (1 + ancho * 4));
  for (let y = 0; y < alto; y++) {
    const destino = y * (1 + ancho * 4);
    bruto[destino] = 0;
    rgba.copy(bruto, destino + 1, y * ancho * 4, (y + 1) * ancho * 4);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    trozo("IHDR", ihdr),
    trozo("IDAT", deflateSync(bruto, { level: 9 })),
    trozo("IEND", Buffer.alloc(0)),
  ]);
}

/** Dibuja el icono: cuadrado oscuro redondeado con un barrido verde. */
function dibujar(n) {
  const px = Buffer.alloc(n * n * 4);
  const radio = n * 0.22;
  const borde = n * 0.08;

  const poner = (x, y, [r, g, b], a) => {
    const i = (y * n + x) * 4;
    const dentro = px[i + 3] / 255;
    const fuera = a + dentro * (1 - a);
    if (fuera <= 0) return;
    for (let c = 0; c < 3; c++) {
      px[i + c] = ([r, g, b][c] * a + px[i + c] * dentro * (1 - a)) / fuera;
    }
    px[i + 3] = fuera * 255;
  };

  // Distancia al rectángulo redondeado, para antialias por cobertura.
  const distRR = (x, y) => {
    const dx = Math.max(borde + radio - x, x - (n - borde - radio), 0);
    const dy = Math.max(borde + radio - y, y - (n - borde - radio), 0);
    return Math.hypot(dx, dy) - radio;
  };

  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) {
      const d = distRR(x + 0.5, y + 0.5);
      const cobertura = Math.min(1, Math.max(0, 0.5 - d));
      if (cobertura <= 0) continue;

      // Degradado vertical del fondo.
      const t = y / n;
      const fondo = [0x16 + t * 6, 0x1b + t * 7, 0x22 + t * 9];
      poner(x, y, fondo, cobertura);

      // Barrido diagonal verde: la misma idea que la animación de la UI.
      const diag = (x + (n - y)) / (2 * n);
      const franja = Math.abs(diag - 0.52);
      if (franja < 0.075) {
        const fuerza = (1 - franja / 0.075) ** 1.6;
        poner(x, y, [0x3f, 0xb9, 0x50], cobertura * fuerza * 0.92);
      }
    }
  }
  return px;
}

const salida = process.argv[2] ?? "app/icons";
mkdirSync(salida, { recursive: true });

const tamanos = [32, 128, 256];
const pngs = new Map();
for (const n of tamanos) {
  const buf = png(n, n, dibujar(n));
  pngs.set(n, buf);
}

writeFileSync(join(salida, "32x32.png"), pngs.get(32));
writeFileSync(join(salida, "128x128.png"), pngs.get(128));
writeFileSync(join(salida, "128x128@2x.png"), pngs.get(256));
writeFileSync(join(salida, "icon.png"), pngs.get(256));

// .ico con las tres resoluciones. En la cabecera, 256 se codifica como 0.
const entradas = [];
let desplazamiento = 6 + tamanos.length * 16;
for (const n of tamanos) {
  const datos = pngs.get(n);
  const e = Buffer.alloc(16);
  e[0] = n >= 256 ? 0 : n;
  e[1] = n >= 256 ? 0 : n;
  e[4] = 1; // planos
  e.writeUInt16LE(32, 6); // bits por píxel
  e.writeUInt32LE(datos.length, 8);
  e.writeUInt32LE(desplazamiento, 12);
  desplazamiento += datos.length;
  entradas.push(e);
}
const cabecera = Buffer.alloc(6);
cabecera.writeUInt16LE(1, 2); // tipo 1 = icono
cabecera.writeUInt16LE(tamanos.length, 4);
writeFileSync(
  join(salida, "icon.ico"),
  Buffer.concat([cabecera, ...entradas, ...tamanos.map((n) => pngs.get(n))]),
);

console.log(`iconos generados en ${salida}: ${tamanos.join(", ")} px + icon.ico`);
