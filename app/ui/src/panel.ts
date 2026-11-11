// Panel de detalle: qué le pasó a un archivo y qué se le quitó.
//
// La tarjeta resume; esto enseña. Cada campo borrado sale con su valor
// anterior y agrupado por dónde vivía dentro del archivo, porque «Autor:
// Juan Pérez, en docProps/core.xml» es lo que convence a alguien de que la
// herramienta ha hecho algo de verdad. Los avisos del motor —que un .doc
// conserva su historial, que un PDF lleva adjuntos— también salen aquí y en
// ámbar: son la parte honesta del informe.

import { esSensible } from "./card";
import { familiaDe, tamano, type CleanReport, type RemovedField, type Row } from "./types";

export type AccionPanel =
  | "cerrar"
  | "restaurar"
  | "carpeta"
  | "quitar"
  | "reintentar"
  | "cancelar";

const MOTORES: Record<string, string> = {
  ooxml: "Office (docx, xlsx, pptx)",
  pdf: "PDF",
  odf: "OpenDocument",
  cfb: "Office 97-2003",
  jpeg: "JPEG",
  png: "PNG",
  webp: "WebP",
  gif: "GIF",
  exiftool: "ExifTool",
  zip: "ZIP (sin motor propio)",
};

export class Panel {
  private readonly tipo: HTMLElement;
  private readonly nombre: HTMLElement;
  private readonly ruta: HTMLElement;
  private readonly cuerpo: HTMLElement;
  private readonly pie: HTMLElement;
  private actual: Row | undefined;

  onAction?: (accion: AccionPanel, row: Row) => void;

  constructor(private readonly raiz: HTMLElement) {
    this.tipo = this.q(".panel-tipo");
    this.nombre = this.q(".panel-nombre");
    this.ruta = this.q(".panel-ruta");
    this.cuerpo = this.q(".panel-cuerpo");
    this.pie = this.q(".panel-pie");

    this.raiz.addEventListener("click", (ev) => {
      const boton = (ev.target as HTMLElement).closest<HTMLElement>("[data-panel]");
      if (!boton || !this.actual) return;
      this.onAction?.(boton.dataset.panel as AccionPanel, this.actual);
    });
  }

  private q(sel: string): HTMLElement {
    const el = this.raiz.querySelector<HTMLElement>(sel);
    if (!el) throw new Error(`falta ${sel} en el panel`);
    return el;
  }

  get abierto(): boolean {
    return !this.raiz.hidden;
  }

  hide(): void {
    this.actual = undefined;
    this.raiz.hidden = true;
    document.body.dataset.panel = "cerrado";
  }

  show(row: Row): void {
    this.actual = row;
    this.raiz.hidden = false;
    document.body.dataset.panel = "abierto";

    const { file, state } = row;
    this.raiz.dataset.estado = state.kind.toLowerCase();
    this.tipo.dataset.familia = familiaDe(file.kind);
    this.tipo.textContent = file.kind;
    this.nombre.textContent = file.name;
    this.ruta.textContent = file.path;
    this.ruta.title = `${file.path}\nMostrar en la carpeta`;

    this.cuerpo.replaceChildren(...this.contenido(row));
    this.pie.replaceChildren(...this.acciones(row));
    this.cuerpo.scrollTop = 0;
  }

  // ------------------------------------------------------------------ cuerpo

  private contenido(row: Row): Node[] {
    const { file, state } = row;
    switch (state.kind) {
      case "clean":
        return this.informe(state.report, file.size);

      case "error":
        return [
          caja(
            "error",
            "No se pudo limpiar",
            `${state.message}. El archivo está exactamente como estaba: nada se escribe hasta que todo ha salido bien.`,
          ),
        ];

      case "locked":
      case "watching": {
        const quien = state.holders.length ? state.holders.join(", ") : "otro programa";
        return [
          caja(
            "ambar",
            `Lo tiene abierto ${quien}`,
            "No se cierra ningún programa a la fuerza: podrías perder cambios sin guardar. " +
              "La limpieza arranca sola en cuanto lo cierres.",
          ),
          state.kind === "watching"
            ? parrafo(`Vigilando — ${state.attempts} ${state.attempts === 1 ? "intento" : "intentos"}.`)
            : parrafo(""),
        ];
      }

      case "cancelled":
        return [parrafo("Cancelado. El archivo no se ha tocado.")];

      case "restored":
        return [
          caja(
            "ok",
            "Original restaurado",
            "El archivo vuelve a ser el de antes de limpiarlo, con sus metadatos. " +
              "Puedes volver a limpiarlo cuando quieras.",
          ),
        ];

      case "queued":
        return [parrafo(`${file.kind} · ${tamano(file.size)} · esperando turno.`)];

      default:
        return [parrafo("Trabajando…"), progreso()];
    }
  }

  private informe(report: CleanReport, size: number): Node[] {
    const salida: Node[] = [];

    // Las cifras arriba, de un vistazo.
    const antes = report.bytesBefore || size;
    const despues = report.bytesAfter || antes;
    const delta = antes - despues;
    const pct = antes > 0 ? Math.round((delta / antes) * 100) : 0;

    salida.push(
      tiles([
        ["Campos borrados", String(report.removed.length), ""],
        ["Antes", tamano(antes), ""],
        ["Después", tamano(despues), delta > 0 ? `−${pct} %` : "igual"],
        ["Motor", MOTORES[report.engine] ?? report.engine, ""],
      ]),
    );

    for (const aviso of report.warnings) {
      salida.push(caja("ambar", "Aviso", aviso));
    }

    if (report.removed.length === 0) {
      salida.push(
        caja(
          "ok",
          "Ya estaba limpio",
          "No había nada que quitar, así que no se ha escrito nada: el archivo conserva " +
            "sus fechas y no hay copia en la cuarentena.",
        ),
      );
      return salida;
    }

    for (const [donde, campos] of agrupar(report.removed)) {
      const grupo = document.createElement("section");
      grupo.className = "grupo";

      const h = document.createElement("h3");
      h.textContent = donde;
      grupo.appendChild(h);

      const dl = document.createElement("dl");
      for (const campo of campos) {
        const dt = document.createElement("dt");
        dt.textContent = campo.label;
        if (esSensible(campo.label)) dt.dataset.sensible = "true";

        const dd = document.createElement("dd");
        if (campo.previous) {
          dd.textContent = campo.previous;
          dd.title = campo.previous;
        } else {
          dd.textContent = "eliminado";
          dd.dataset.vacio = "true";
        }
        dl.append(dt, dd);
      }
      grupo.appendChild(dl);
      salida.push(grupo);
    }

    return salida;
  }

  // ---------------------------------------------------------------- acciones

  private acciones(row: Row): Node[] {
    const { state } = row;
    const botones: HTMLElement[] = [];

    switch (state.kind) {
      case "clean":
        if (state.report.backup) {
          botones.push(boton("restaurar", "Restaurar original", "secundario"));
        }
        botones.push(boton("carpeta", "Mostrar en carpeta"));
        botones.push(boton("quitar", "Quitar de la lista", "sutil"));
        break;

      case "error":
      case "cancelled":
      case "restored":
        botones.push(boton("reintentar", state.kind === "restored" ? "Volver a limpiar" : "Reintentar", "primario"));
        botones.push(boton("carpeta", "Mostrar en carpeta"));
        botones.push(boton("quitar", "Quitar de la lista", "sutil"));
        break;

      case "locked":
      case "watching":
        botones.push(boton("reintentar", "Reintentar ahora", "primario"));
        botones.push(boton("cancelar", "Cancelar"));
        break;

      default:
        botones.push(boton("carpeta", "Mostrar en carpeta"));
    }
    return botones;
  }
}

// --------------------------------------------------------------- utilidades

/** Agrupa por `location` respetando el orden en que apareció cada sitio. */
function agrupar(campos: RemovedField[]): Map<string, RemovedField[]> {
  const grupos = new Map<string, RemovedField[]>();
  for (const campo of campos) {
    const lista = grupos.get(campo.location);
    if (lista) lista.push(campo);
    else grupos.set(campo.location, [campo]);
  }
  return grupos;
}

function tiles(datos: [string, string, string][]): HTMLElement {
  const fila = document.createElement("div");
  fila.className = "tiles";
  for (const [titulo, valor, nota] of datos) {
    const t = document.createElement("div");
    t.className = "tile";
    const v = document.createElement("b");
    v.textContent = valor;
    const s = document.createElement("span");
    s.textContent = titulo;
    t.append(v, s);
    if (nota) {
      const n = document.createElement("i");
      n.textContent = nota;
      t.appendChild(n);
    }
    fila.appendChild(t);
  }
  return fila;
}

function caja(tono: "ok" | "ambar" | "error", titulo: string, texto: string): HTMLElement {
  const c = document.createElement("div");
  c.className = "caja";
  c.dataset.tono = tono;
  const h = document.createElement("b");
  h.textContent = titulo;
  const p = document.createElement("p");
  p.textContent = texto;
  c.append(h, p);
  return c;
}

function parrafo(texto: string): HTMLElement {
  const p = document.createElement("p");
  p.className = "panel-parrafo";
  p.textContent = texto;
  return p;
}

function progreso(): HTMLElement {
  const barra = document.createElement("div");
  barra.className = "indeterminada";
  barra.appendChild(document.createElement("i"));
  return barra;
}

function boton(accion: AccionPanel, texto: string, clase = ""): HTMLElement {
  const b = document.createElement("button");
  b.dataset.panel = accion;
  b.textContent = texto;
  if (clase) b.className = clase;
  return b;
}
