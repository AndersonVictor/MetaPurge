// Construcción y actualización de una tarjeta.
//
// Las tarjetas se reciclan: la lista virtualizada reutiliza los mismos nodos
// al desplazarse, así que `update` tiene que poder convertir cualquier estado
// en cualquier otro sin dejar restos del anterior.
//
// La tarjeta enseña lo que importa de un vistazo —qué estaba filtrando el
// archivo— y deja el resto para el panel. «18 campos borrados» no le dice
// nada a nadie; «Autor · GPS · Empresa» sí.

import { familiaDe, tamano, type CleanReport, type FileState, type Row } from "./types";

const PLANTILLA = document.createElement("template");
PLANTILLA.innerHTML = `
  <article class="tarjeta" tabindex="-1">
    <span class="tipo"></span>
    <span class="nombre"></span>
    <span class="detalle"></span>
    <span class="acciones"></span>
  </article>
`;

export function crear(): HTMLElement {
  return PLANTILLA.content.firstElementChild!.cloneNode(true) as HTMLElement;
}

const CHECK = `<svg class="check" viewBox="0 0 24 24" aria-hidden="true"><path d="M4.5 12.8 9.4 17.6 19.5 6.9"/></svg>`;
const AVISO = `<span class="punto-aviso" title="El informe trae avisos: ábrelo para verlos">!</span>`;

/** Cuántos campos se enseñan en la propia tarjeta. El resto, en el panel. */
const MAX_CHIPS = 3;

/**
 * Qué campos merecen salir en la tarjeta antes que los demás.
 *
 * El orden es el de gravedad: un nombre o unas coordenadas pesan más que una
 * fecha, y una fecha más que el número de versión de Office.
 */
const PRIORIDAD = [
  "Autor",
  "GPS",
  "usuario",
  "Última modificación por",
  "Empresa",
  "Responsable",
  "Número de serie",
  "Serial",
  "Plantilla",
  "Impresora",
  "Ruta",
  "Origen de descarga",
  "Impreso por",
  "Comentarios",
  "Título",
  "Fecha de creación",
];

export function update(nodo: HTMLElement, row: Row, seleccionada: boolean): void {
  const { file, state } = row;

  nodo.dataset.estado = state.kind.toLowerCase();
  nodo.dataset.id = String(file.id);
  nodo.dataset.familia = familiaDe(file.kind);
  nodo.dataset.seleccionada = String(seleccionada);
  nodo.setAttribute("aria-selected", String(seleccionada));

  texto(nodo, ".tipo", etiquetaTipo(file.kind));
  texto(nodo, ".nombre", file.name);
  nodo.title = file.path;

  const detalle = nodo.querySelector(".detalle") as HTMLElement;
  const acciones = nodo.querySelector(".acciones") as HTMLElement;

  detalle.replaceChildren(...describir(state, file.size, file.kind));
  acciones.innerHTML = accionesDe(state);
}

function texto(nodo: HTMLElement, sel: string, valor: string): void {
  const el = nodo.querySelector(sel);
  if (el) el.textContent = valor;
}

/** El cuadradito del tipo solo tiene sitio para 3-4 letras. */
function etiquetaTipo(kind: string): string {
  const corto: Record<string, string> = {
    Word: "DOC",
    Excel: "XLS",
    PowerPoint: "PPT",
    OpenDocument: "ODF",
    "Office 97-2003": "OLE",
    Otro: "···",
  };
  return corto[kind] ?? kind.slice(0, 4);
}

function nodoTexto(s: string): Text {
  return document.createTextNode(s);
}

function chip(label: string, sensible: boolean): HTMLElement {
  const el = document.createElement("span");
  el.className = "chip";
  if (sensible) el.dataset.sensible = "true";
  el.textContent = label;
  return el;
}

function describir(state: FileState, size: number, kind: string): Node[] {
  switch (state.kind) {
    case "queued":
      return [nodoTexto(`${kind} · ${tamano(size)} · en cola`)];
    case "detecting":
      return [nodoTexto(`${tamano(size)} · identificando el formato…`)];
    case "backingUp":
      return [nodoTexto(`${tamano(size)} · guardando copia de respaldo…`)];
    case "cleaning":
      return [nodoTexto(`${tamano(size)} · limpiando…`)];
    case "verifying":
      return [nodoTexto(`${tamano(size)} · comprobando que sigue válido…`)];

    case "locked":
    case "watching": {
      const quien = state.holders.length ? state.holders.join(", ") : "otro programa";
      const cola = state.kind === "watching" ? " — se limpiará sola en cuanto lo cierres" : "";
      return [nodoTexto(`${quien} lo tiene abierto${cola}`)];
    }

    case "clean":
      return resumen(state.report);

    case "error":
      return [nodoTexto(state.message)];

    case "cancelled":
      return [nodoTexto("cancelado")];

    case "restored":
      return [nodoTexto("original restaurado desde la cuarentena")];
  }
}

/** «18 campos · [Autor] [GPS] [Empresa] +15 más» */
function resumen(report: CleanReport): Node[] {
  const n = report.removed.length;
  if (n === 0) {
    return [nodoTexto("ya estaba limpio · nada que quitar")];
  }

  const salida: Node[] = [];
  const cuenta = document.createElement("b");
  cuenta.textContent = n === 1 ? "1 campo" : `${n} campos`;
  salida.push(cuenta);

  const destacados = ordenarPorGravedad(report.removed.map((c) => c.label));
  for (const label of destacados.slice(0, MAX_CHIPS)) {
    salida.push(chip(label, esSensible(label)));
  }
  if (destacados.length > MAX_CHIPS) {
    salida.push(nodoTexto(`+${destacados.length - MAX_CHIPS} más`));
  }
  return salida;
}

/** Etiquetas únicas, las graves primero y el resto en su orden de llegada. */
function ordenarPorGravedad(labels: string[]): string[] {
  const unicas = [...new Set(labels)];
  const rango = (l: string) => {
    const i = PRIORIDAD.findIndex((p) => l.includes(p));
    return i < 0 ? PRIORIDAD.length : i;
  };
  // `sort` es estable: entre dos del mismo rango se respeta el orden original.
  return unicas.sort((a, b) => rango(a) - rango(b));
}

/** Lo que identifica a una persona o a una máquina va en un tono más cálido. */
export function esSensible(label: string): boolean {
  return PRIORIDAD.slice(0, 12).some((p) => label.includes(p));
}

function accionesDe(state: FileState): string {
  switch (state.kind) {
    case "clean": {
      const delta = state.report.bytesBefore - state.report.bytesAfter;
      const ahorro =
        delta > 0 ? `<span class="ahorro" title="Bytes menos">−${tamano(delta)}</span>` : "";
      const aviso = state.report.warnings.length ? AVISO : "";
      return ahorro + aviso + CHECK;
    }

    case "locked":
    case "watching":
      return (
        `<span class="insignia">esperando</span>` +
        `<button class="mini" data-accion="reintentar">Reintentar</button>` +
        `<button class="mini" data-accion="cancelar">Cancelar</button>`
      );

    case "error":
      return (
        `<span class="insignia">error</span>` +
        `<button class="mini" data-accion="reintentar">Reintentar</button>`
      );

    case "queued":
      return `<span class="insignia">en cola</span>`;

    case "cancelled":
      return `<span class="insignia">cancelado</span>`;

    case "restored":
      return `<span class="insignia">restaurado</span>`;

    default:
      return `<span class="insignia">trabajando</span>`;
  }
}
