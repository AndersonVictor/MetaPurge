// Cola virtualizada.
//
// Con 500 archivos, montar 500 tarjetas en el DOM y tocarlas en cada evento
// de avance congela la ventana: el navegador recalcula diseño y pintura de
// todas ellas. Aquí solo existen en el DOM las que caben en pantalla (unas
// 10-12) más un margen, y los nodos se reciclan al desplazarse.
//
// Dos medidas más, igual de necesarias:
//
// - Los repintados se agrupan en `requestAnimationFrame`: llegue un cambio o
//   lleguen doscientos en el mismo fotograma, se pinta una vez.
// - Las tarjetas se posicionan con `translateY`, que se compone en la GPU en
//   lugar de provocar un recálculo de diseño.

import { crear, update } from "./card";
import { isTerminal, type QueuedFile, type Row, type StateChange } from "./types";

/** Tarjetas extra por arriba y por abajo, para que no aparezcan a medias. */
const MARGEN = 4;

export interface Counts {
  total: number;
  limpios: number;
  bloqueados: number;
  errores: number;
  terminados: number;
  /** Bytes que pesaban los archivos limpios menos lo que pesan ahora. */
  ahorrados: number;
  /** Campos borrados en total. */
  campos: number;
}

export class Queue {
  private rows: Row[] = [];
  /** id del archivo → posición en `rows`, para aplicar cambios en O(1). */
  private porId = new Map<number, number>();
  private pool: HTMLElement[] = [];
  private altoFila: number;
  private pintadoPedido = false;
  private seleccionado: number | null = null;

  constructor(
    private scroller: HTMLElement,
    private espaciador: HTMLElement,
    private ventana: HTMLElement,
  ) {
    // Se lee del CSS para que el alto de fila viva en un único sitio.
    const leido = parseFloat(
      getComputedStyle(document.documentElement).getPropertyValue("--alto-fila"),
    );
    this.altoFila = Number.isFinite(leido) && leido > 0 ? leido : 72;

    this.scroller.addEventListener("scroll", () => this.pedirPintado(), { passive: true });
    new ResizeObserver(() => this.pedirPintado()).observe(this.scroller);
  }

  get length(): number {
    return this.rows.length;
  }

  /** Añade archivos al final de la cola. */
  add(files: QueuedFile[]): void {
    for (const file of files) {
      if (this.porId.has(file.id)) continue;
      this.porId.set(file.id, this.rows.length);
      this.rows.push({ file, state: { kind: "queued" } });
    }
    this.pedirPintado();
  }

  /** Aplica un lote de cambios de estado. */
  apply(changes: StateChange[]): void {
    let tocaSeleccion = false;
    for (const change of changes) {
      const i = this.porId.get(change.id);
      if (i === undefined) continue;
      const row = this.rows[i];
      if (row) row.state = change.state;
      if (change.id === this.seleccionado) tocaSeleccion = true;
    }
    this.pedirPintado();
    // El panel enseña el archivo seleccionado: si ha cambiado, que se entere.
    if (tocaSeleccion) this.onSelect?.(this.selected());
  }

  /** Estado actual de un archivo, para los botones de la tarjeta. */
  row(id: number): Row | undefined {
    const i = this.porId.get(id);
    return i === undefined ? undefined : this.rows[i];
  }

  /** Primera fila que cumple el predicado. */
  find(pred: (row: Row) => boolean): Row | undefined {
    return this.rows.find(pred);
  }

  setState(id: number, state: Row["state"]): void {
    const row = this.row(id);
    if (row) {
      row.state = state;
      this.pedirPintado();
      if (id === this.seleccionado) this.onSelect?.(row);
    }
  }

  // ---------------------------------------------------------------- selección

  selected(): Row | undefined {
    return this.seleccionado === null ? undefined : this.row(this.seleccionado);
  }

  select(id: number | null): void {
    if (id !== null && !this.porId.has(id)) id = null;
    if (id === this.seleccionado) return;
    this.seleccionado = id;
    this.pedirPintado();
    this.onSelect?.(this.selected());
    if (id !== null) this.asegurarVisible(id);
  }

  /** Mueve la selección `delta` posiciones (−1 arriba, +1 abajo). */
  mover(delta: number): void {
    if (this.rows.length === 0) return;
    const actual = this.seleccionado === null ? -1 : (this.porId.get(this.seleccionado) ?? -1);
    const destino =
      actual < 0
        ? delta > 0
          ? 0
          : this.rows.length - 1
        : Math.min(this.rows.length - 1, Math.max(0, actual + delta));
    const row = this.rows[destino];
    if (row) this.select(row.file.id);
  }

  private asegurarVisible(id: number): void {
    const i = this.porId.get(id);
    if (i === undefined) return;
    const arriba = i * this.altoFila;
    const abajo = arriba + this.altoFila;
    const vistaArriba = this.scroller.scrollTop;
    const vistaAbajo = vistaArriba + this.scroller.clientHeight;
    if (arriba < vistaArriba) this.scroller.scrollTop = arriba - 8;
    else if (abajo > vistaAbajo) this.scroller.scrollTop = abajo - this.scroller.clientHeight + 8;
  }

  // ------------------------------------------------------------------- quitar

  /** Quita una fila de la lista. No toca el archivo: solo la vista. */
  remove(id: number): void {
    const i = this.porId.get(id);
    if (i === undefined) return;
    // Si se va la seleccionada, pasa a la siguiente (o a la anterior).
    const vecina = this.rows[i + 1] ?? this.rows[i - 1];
    this.rows.splice(i, 1);
    this.reindexar();
    if (this.seleccionado === id) {
      this.seleccionado = null;
      this.select(vecina?.file.id ?? null);
    }
    this.pedirPintado();
  }

  /** Quita las filas que ya terminaron, dejando las que siguen en marcha. */
  clearTerminated(): void {
    this.rows = this.rows.filter((r) => !isTerminal(r.state));
    this.reindexar();
    if (this.seleccionado !== null && !this.porId.has(this.seleccionado)) {
      this.seleccionado = null;
      this.onSelect?.(undefined);
    }
    this.pedirPintado();
  }

  clear(): void {
    this.rows = [];
    this.porId.clear();
    this.seleccionado = null;
    this.onSelect?.(undefined);
    this.pedirPintado();
  }

  private reindexar(): void {
    this.porId.clear();
    this.rows.forEach((r, i) => this.porId.set(r.file.id, i));
  }

  // ------------------------------------------------------------------ recuento

  counts(): Counts {
    const c: Counts = {
      total: this.rows.length,
      limpios: 0,
      bloqueados: 0,
      errores: 0,
      terminados: 0,
      ahorrados: 0,
      campos: 0,
    };

    for (const { state } of this.rows) {
      if (state.kind === "clean") {
        c.limpios++;
        c.campos += state.report.removed.length;
        c.ahorrados += Math.max(0, state.report.bytesBefore - state.report.bytesAfter);
      } else if (state.kind === "locked" || state.kind === "watching") {
        c.bloqueados++;
      } else if (state.kind === "error") {
        c.errores++;
      }
      if (isTerminal(state)) c.terminados++;
    }
    return c;
  }

  // ------------------------------------------------------------------- pintado

  /** Agrupa varios cambios en un único repintado por fotograma. */
  private pedirPintado(): void {
    if (this.pintadoPedido) return;
    this.pintadoPedido = true;
    requestAnimationFrame(() => {
      this.pintadoPedido = false;
      this.pintar();
    });
  }

  private pintar(): void {
    const total = this.rows.length;
    this.espaciador.style.height = `${total * this.altoFila}px`;

    if (total === 0) {
      this.ventana.replaceChildren();
      this.pool = [];
      this.onRender?.(this.counts());
      return;
    }

    const alto = this.scroller.clientHeight;
    const desde = Math.max(0, Math.floor(this.scroller.scrollTop / this.altoFila) - MARGEN);
    const hasta = Math.min(
      total - 1,
      Math.ceil((this.scroller.scrollTop + alto) / this.altoFila) + MARGEN,
    );
    const visibles = hasta - desde + 1;

    // Ajustar el tamaño del grupo de nodos reciclados.
    while (this.pool.length < visibles) {
      const nodo = crear();
      this.pool.push(nodo);
      this.ventana.appendChild(nodo);
    }
    while (this.pool.length > visibles) {
      this.pool.pop()?.remove();
    }

    for (let k = 0; k < visibles; k++) {
      const i = desde + k;
      const row = this.rows[i];
      const nodo = this.pool[k];
      if (!row || !nodo) continue;
      nodo.style.transform = `translateY(${i * this.altoFila}px)`;
      update(nodo, row, row.file.id === this.seleccionado);
    }

    this.onRender?.(this.counts());
  }

  /** Lo llama cada repintado, para que la barra superior se actualice sola. */
  onRender?: (counts: Counts) => void;

  /** Lo llama cuando cambia la selección o el estado de la seleccionada. */
  onSelect?: (row: Row | undefined) => void;
}
