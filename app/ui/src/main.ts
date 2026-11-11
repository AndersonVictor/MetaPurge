// Cableado de la ventana: arrastre, eventos del núcleo, panel y ajustes.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as abrirDialogo } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";

import { Cuarentena } from "./cuarentena";
import { Panel } from "./panel";
import { Queue, type Counts } from "./queue";
import { toast } from "./toast";
import { tamano, type QueuedFile, type StateChange, type UiSettings } from "./types";

const $ = <T extends HTMLElement>(sel: string): T => {
  const el = document.querySelector<T>(sel);
  if (!el) throw new Error(`falta el elemento ${sel}`);
  return el;
};

const lista = $("#lista");
const cola = new Queue(lista, $("#espaciador"), $("#ventana"));
const panel = new Panel($("#panel"));
const cuarentena = new Cuarentena($<HTMLDialogElement>("#cuarentena"));
const vacio = $("#vacio");
const velo = $("#velo");
const avisoExiftool = $("#aviso-exiftool");
const btnQuitarTerminados = $("#btn-quitar-terminados");

/** Si hay ExifTool. Se consulta una vez: no cambia mientras la app vive. */
const hayExiftool = await invoke<boolean>("exiftool_ready");

// ------------------------------------------------------------- barra superior

/** Momento en que empezó la tanda actual, para calcular el rendimiento. */
let inicio = 0;
/** Bytes ya procesados en esta tanda. */
let bytesHechos = 0;

cola.onRender = pintarBarra;

function pintarBarra(c: Counts): void {
  vacio.hidden = c.total > 0;
  btnQuitarTerminados.hidden = c.terminados === 0;

  contador("#n-limpios", c.limpios);
  contador("#n-bloqueados", c.bloqueados);
  contador("#n-errores", c.errores);

  const pct = c.total ? (c.terminados / c.total) * 100 : 0;
  const barra = $("#progreso-barra");
  barra.style.width = `${pct}%`;
  barra.dataset.completa = String(c.total > 0 && c.terminados === c.total);

  $("#tasa").textContent = tasa(c);
  $("#pie-resumen").textContent = resumenPie(c);
}

function contador(sel: string, n: number): void {
  const el = $(sel);
  el.textContent = String(n);
  // El contenedor lleva el atenuado cuando está a cero.
  el.parentElement?.setAttribute("data-cero", String(n === 0));
}

/** «12,4 arch/s · 38 MB/s», o «—» si todavía no hay con qué medir. */
function tasa(c: Counts): string {
  if (!inicio || c.terminados === 0) return "—";

  const segundos = (performance.now() - inicio) / 1000;
  if (segundos < 0.25) return "—";

  const archivos = c.terminados / segundos;
  const bytes = bytesHechos / segundos;
  const n = archivos.toLocaleString("es", { maximumFractionDigits: 1 });
  return `${n} arch/s · ${tamano(bytes)}/s`;
}

/** «40 archivos · 312 campos borrados · 1,8 MB menos» */
function resumenPie(c: Counts): string {
  if (c.total === 0) return "";
  const partes = [`${c.total} ${c.total === 1 ? "archivo" : "archivos"}`];
  if (c.campos > 0) partes.push(`${c.campos} ${c.campos === 1 ? "campo borrado" : "campos borrados"}`);
  if (c.ahorrados > 0) partes.push(`${tamano(c.ahorrados)} menos`);
  return partes.join(" · ");
}

// ------------------------------------------------------------------- arrastre

/** Suelta archivos en la cola y arranca su limpieza. */
async function encolar(paths: string[]): Promise<void> {
  if (paths.length === 0) return;

  const files = await invoke<QueuedFile[]>("enqueue", { paths });
  if (files.length === 0) return;

  // El aviso aparece al encolar y no al fallar: así el usuario se entera
  // antes de que la tanda empiece, no cuando ya ha terminado.
  if (!hayExiftool && files.some((f) => !f.native)) {
    avisoExiftool.hidden = false;
  }

  cola.add(files);
  if (!inicio) inicio = performance.now();
  await invoke("start", { files });
}

getCurrentWebview().onDragDropEvent((event) => {
  const tipo = event.payload.type;

  if (tipo === "over") {
    velo.dataset.activo = "true";
  } else if (tipo === "drop") {
    velo.dataset.activo = "false";
    void encolar(event.payload.paths);
  } else {
    velo.dataset.activo = "false";
  }
});

async function elegirArchivos(): Promise<void> {
  const elegidos = await abrirDialogo({ multiple: true, directory: false });
  if (!elegidos) return;
  await encolar(Array.isArray(elegidos) ? elegidos : [elegidos]);
}

$("#btn-elegir").addEventListener("click", () => void elegirArchivos());
$("#btn-anadir").addEventListener("click", () => void elegirArchivos());

// Ctrl+O abre el selector desde cualquier sitio de la ventana.
document.addEventListener("keydown", (ev) => {
  if (ev.ctrlKey && !ev.altKey && ev.key.toLowerCase() === "o") {
    ev.preventDefault();
    void elegirArchivos();
  }
});

// --------------------------------------------------------- eventos del núcleo

await listen<StateChange[]>("progress", ({ payload }) => {
  for (const cambio of payload) {
    if (cambio.state.kind === "clean") {
      bytesHechos += cambio.state.report.bytesBefore;
    }
  }
  cola.apply(payload);
});

await listen("batch-done", () => {
  const c = cola.counts();
  const partes = [`${c.limpios} ${c.limpios === 1 ? "limpio" : "limpios"}`];
  if (c.bloqueados) partes.push(`${c.bloqueados} esperando`);
  if (c.errores) partes.push(`${c.errores} con error`);
  if (c.ahorrados) partes.push(`${tamano(c.ahorrados)} menos`);
  toast(`Tanda terminada · ${partes.join(" · ")}`, c.errores ? "ambar" : "ok");

  // La siguiente tanda vuelve a medir desde cero.
  inicio = 0;
  bytesHechos = 0;
});

// ------------------------------------------------- tarjetas, panel y teclado

cola.onSelect = (row) => {
  if (row) panel.show(row);
  else panel.hide();
};

lista.addEventListener("click", (ev) => {
  const objetivo = ev.target as HTMLElement;
  const tarjeta = objetivo.closest<HTMLElement>(".tarjeta");
  if (!tarjeta) {
    // Clic en el hueco de la lista: se cierra el detalle.
    if (objetivo === lista || objetivo.id === "espaciador") cola.select(null);
    return;
  }
  const id = Number(tarjeta.dataset.id);

  const boton = objetivo.closest<HTMLElement>("[data-accion]");
  if (boton) {
    ejecutar(boton.dataset.accion ?? "", id);
    return;
  }
  cola.select(id);
});

panel.onAction = (accion, row) => ejecutar(accion, row.file.id);

/** Las acciones son las mismas vengan de la tarjeta o del panel. */
function ejecutar(accion: string, id: number): void {
  const row = cola.row(id);
  if (!row) return;

  switch (accion) {
    case "cerrar":
      cola.select(null);
      break;

    case "restaurar":
      if (row.state.kind === "clean" && row.state.report.backup) {
        void restaurar(id, row.state.report.backup);
      }
      break;

    case "carpeta":
      void revealItemInDir(row.file.path).catch((err) => toast(String(err), "error"));
      break;

    case "quitar":
      cola.remove(id);
      break;

    case "reintentar":
      cola.setState(id, { kind: "queued" });
      if (!inicio) inicio = performance.now();
      void invoke("start", { files: [row.file] });
      break;

    case "cancelar":
      cola.setState(id, { kind: "cancelled" });
      break;
  }
}

async function restaurar(id: number, backup: string): Promise<void> {
  try {
    await invoke("restore", { backup });
    cola.setState(id, { kind: "restored" });
    toast("Original restaurado desde la cuarentena");
  } catch (err) {
    cola.setState(id, { kind: "error", message: `no se pudo restaurar: ${err}` });
  }
}

lista.addEventListener("keydown", (ev) => {
  switch (ev.key) {
    case "ArrowDown":
      cola.mover(1);
      break;
    case "ArrowUp":
      cola.mover(-1);
      break;
    case "Escape":
      cola.select(null);
      break;
    case "Delete":
    case "Backspace": {
      const row = cola.selected();
      if (row) cola.remove(row.file.id);
      break;
    }
    default:
      return;
  }
  ev.preventDefault();
});

$("#btn-quitar-terminados").addEventListener("click", () => cola.clearTerminated());

// ----------------------------------------------------------------- cuarentena

$("#btn-cuarentena").addEventListener("click", () => void cuarentena.abrir());

cuarentena.onRestaurado = (entry) => {
  // Si el archivo restaurado está en la cola, su tarjeta lo refleja.
  const row = cola.find((r) => r.file.path === entry.original);
  if (row) cola.setState(row.file.id, { kind: "restored" });
  toast("Original restaurado desde la cuarentena");
};

async function abrirCarpetaCuarentena(): Promise<void> {
  const ruta = await invoke<string>("quarantine_path");
  await revealItemInDir(ruta).catch((err) => toast(String(err), "error"));
}

$("#btn-carpeta-cuarentena").addEventListener("click", () => void abrirCarpetaCuarentena());
$("#btn-carpeta-cuarentena-2").addEventListener("click", () => void abrirCarpetaCuarentena());

// -------------------------------------------------------------------- ajustes

const dialogo = $<HTMLDialogElement>("#ajustes");
const campoFechas = $<HTMLSelectElement>("#aj-fechas");
const campoRetencion = $<HTMLInputElement>("#aj-retencion");
const campoTamano = $<HTMLInputElement>("#aj-tamano");

const CLAVE_AJUSTES = "ajustes";

/** Los ajustes viven en el núcleo, pero el núcleo arranca de cero cada vez:
 *  la interfaz los guarda y se los vuelve a mandar al abrir la ventana. */
async function cargarAjustes(): Promise<void> {
  try {
    const guardados = localStorage.getItem(CLAVE_AJUSTES);
    if (guardados) await invoke("set_settings", { next: JSON.parse(guardados) as UiSettings });
  } catch {
    // Un valor corrupto en localStorage no debe impedir arrancar.
  }
}
await cargarAjustes();

$("#btn-ajustes").addEventListener("click", async () => {
  const s = await invoke<UiSettings>("get_settings");
  campoFechas.value = s.dates;
  campoRetencion.value = String(s.retentionDays);
  campoTamano.value = String(s.maxSizeMb);
  dialogo.showModal();
});

dialogo.addEventListener("close", () => {
  const next: UiSettings = {
    dates: campoFechas.value as UiSettings["dates"],
    retentionDays: Number(campoRetencion.value) || 7,
    maxSizeMb: Number(campoTamano.value) || 2048,
  };
  void invoke("set_settings", { next });
  try {
    localStorage.setItem(CLAVE_AJUSTES, JSON.stringify(next));
  } catch {
    // Sin almacenamiento local se pierde la persistencia, no la función.
  }
});

// Primer pintado, para que la pantalla vacía aparezca bien de entrada.
pintarBarra(cola.counts());

// Lo que llegó por línea de comandos («Abrir con», «Enviar a») se encola
// como si lo hubieran arrastrado.
const iniciales = await invoke<string[]>("initial_paths");
if (iniciales.length) void encolar(iniciales);
