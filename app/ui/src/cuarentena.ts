// Pantalla de cuarentena: los respaldos del manifiesto, con botón Restaurar.
//
// El manifiesto es la fuente de verdad y sobrevive al cierre de la app, así
// que desde aquí se puede deshacer una limpieza de la semana pasada. Las
// entradas salen de la más reciente a la más antigua y agrupadas por día,
// que es la unidad en la que caduca la retención.

import { invoke } from "@tauri-apps/api/core";
import { tamano, type BackupEntry } from "./types";

export class Cuarentena {
  private readonly lista: HTMLElement;
  private readonly vacio: HTMLElement;
  private readonly resumen: HTMLElement;

  /** Se llama tras restaurar, para que la cola lo refleje si procede. */
  onRestaurado?: (entry: BackupEntry) => void;

  constructor(private readonly dialogo: HTMLDialogElement) {
    this.lista = this.q(".cuarentena-lista");
    this.vacio = this.q(".cuarentena-vacio");
    this.resumen = this.q(".cuarentena-resumen");

    this.lista.addEventListener("click", (ev) => {
      const boton = (ev.target as HTMLElement).closest<HTMLButtonElement>("[data-respaldo]");
      if (!boton) return;
      void this.restaurar(boton);
    });
  }

  private q(sel: string): HTMLElement {
    const el = this.dialogo.querySelector<HTMLElement>(sel);
    if (!el) throw new Error(`falta ${sel} en la cuarentena`);
    return el;
  }

  async abrir(): Promise<void> {
    this.dialogo.showModal();
    await this.recargar();
  }

  async recargar(): Promise<void> {
    let entradas: BackupEntry[] = [];
    try {
      entradas = await invoke<BackupEntry[]>("backups");
    } catch (err) {
      this.lista.replaceChildren(aviso(`No se pudo leer el manifiesto: ${err}`));
      return;
    }

    // El manifiesto es de solo añadir: el mismo archivo limpiado dos veces
    // tiene dos líneas. Se enseña la última por respaldo, de reciente a antigua.
    const porRespaldo = new Map<string, BackupEntry>();
    for (const e of entradas) porRespaldo.set(e.backup, e);
    const unicas = [...porRespaldo.values()].sort((a, b) => b.at - a.at);

    this.vacio.hidden = unicas.length > 0;
    const total = unicas.reduce((n, e) => n + e.size, 0);
    this.resumen.textContent = unicas.length
      ? `${unicas.length} ${unicas.length === 1 ? "respaldo" : "respaldos"} · ${tamano(total)}`
      : "";

    const nodos: Node[] = [];
    let diaAnterior = "";
    for (const e of unicas) {
      const dia = fechaDia(e.at);
      if (dia !== diaAnterior) {
        const h = document.createElement("h3");
        h.textContent = dia;
        nodos.push(h);
        diaAnterior = dia;
      }
      nodos.push(fila(e));
    }
    this.lista.replaceChildren(...nodos);
  }

  private async restaurar(boton: HTMLButtonElement): Promise<void> {
    const backup = boton.dataset.respaldo ?? "";
    const filaEl = boton.closest<HTMLElement>(".respaldo");
    boton.disabled = true;
    boton.textContent = "Restaurando…";

    try {
      await invoke("restore", { backup });
      if (filaEl) {
        filaEl.dataset.hecho = "true";
        boton.textContent = "Restaurado";
      }
      const original = filaEl?.dataset.original ?? "";
      this.onRestaurado?.({ backup, original, sha256: "", size: 0, at: 0 });
    } catch (err) {
      boton.disabled = false;
      boton.textContent = "Restaurar";
      if (filaEl) filaEl.replaceChildren(filaEl.firstElementChild!, aviso(String(err)));
    }
  }
}

function fila(e: BackupEntry): HTMLElement {
  const el = document.createElement("div");
  el.className = "respaldo";
  el.dataset.original = e.original;

  const info = document.createElement("div");
  info.className = "respaldo-info";

  const nombre = document.createElement("b");
  nombre.textContent = nombreDe(e.original);
  const ruta = document.createElement("span");
  ruta.textContent = `${carpetaDe(e.original)} · ${tamano(e.size)} · ${hora(e.at)}`;
  ruta.title = e.original;
  info.append(nombre, ruta);

  const boton = document.createElement("button");
  boton.className = "mini";
  boton.dataset.respaldo = e.backup;
  boton.textContent = "Restaurar";
  boton.title = "Sobrescribe el archivo actual con el original. Se comprueba el hash antes.";

  el.append(info, boton);
  return el;
}

function aviso(texto: string): HTMLElement {
  const p = document.createElement("p");
  p.className = "cuarentena-aviso";
  p.textContent = texto;
  return p;
}

function nombreDe(ruta: string): string {
  return ruta.split(/[\\/]/).pop() ?? ruta;
}

function carpetaDe(ruta: string): string {
  const partes = ruta.split(/[\\/]/);
  partes.pop();
  // Solo las dos últimas carpetas: la ruta entera no cabe y no hace falta.
  return partes.slice(-2).join("\\") || ruta;
}

function fechaDia(segundos: number): string {
  const d = new Date(segundos * 1000);
  const hoy = new Date();
  const ayer = new Date(hoy);
  ayer.setDate(hoy.getDate() - 1);
  if (mismoDia(d, hoy)) return "Hoy";
  if (mismoDia(d, ayer)) return "Ayer";
  return d.toLocaleDateString("es", { weekday: "long", day: "numeric", month: "long" });
}

function mismoDia(a: Date, b: Date): boolean {
  return a.toDateString() === b.toDateString();
}

function hora(segundos: number): string {
  return new Date(segundos * 1000).toLocaleTimeString("es", {
    hour: "2-digit",
    minute: "2-digit",
  });
}
