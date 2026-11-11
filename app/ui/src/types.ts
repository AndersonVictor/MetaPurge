// Espejo de los tipos de `mdclean-core`. Si cambian allí, la compilación de
// TypeScript no se va a quejar — así que cualquier cambio en los tipos de
// Rust hay que reflejarlo aquí a mano.

export interface QueuedFile {
  id: number;
  path: string;
  name: string;
  size: number;
  kind: string;
  native: boolean;
}

export interface RemovedField {
  label: string;
  location: string;
  previous: string | null;
}

export interface CleanReport {
  removed: RemovedField[];
  warnings: string[];
  engine: string;
  bytesBefore: number;
  bytesAfter: number;
  backup: string | null;
}

export type FileState =
  | { kind: "queued" }
  | { kind: "detecting" }
  | { kind: "locked"; holders: string[] }
  | { kind: "watching"; holders: string[]; attempts: number }
  | { kind: "backingUp" }
  | { kind: "cleaning"; progress: number }
  | { kind: "verifying" }
  | { kind: "clean"; report: CleanReport }
  | { kind: "error"; message: string }
  | { kind: "cancelled" }
  // Solo existe en la interfaz: lo pone el botón Restaurar. Rust nunca lo emite.
  | { kind: "restored" };

export interface StateChange {
  id: number;
  state: FileState;
}

export type DatePolicy = "normalizeToNow" | "preserve";

export interface UiSettings {
  dates: DatePolicy;
  retentionDays: number;
  maxSizeMb: number;
}

/** Una línea del manifiesto de cuarentena, tal como la serializa Rust. */
export interface BackupEntry {
  original: string;
  backup: string;
  sha256: string;
  size: number;
  /** Segundos Unix. */
  at: number;
}

/** Una fila de la cola: el archivo más su estado actual. */
export interface Row {
  file: QueuedFile;
  state: FileState;
}

/** Los estados en los que ya no va a pasar nada más. */
export function isTerminal(state: FileState): boolean {
  return (
    state.kind === "clean" ||
    state.kind === "error" ||
    state.kind === "cancelled" ||
    state.kind === "restored"
  );
}

/** Los estados en los que el núcleo está trabajando ahora mismo. */
export function isWorking(state: FileState): boolean {
  return (
    state.kind === "detecting" ||
    state.kind === "backingUp" ||
    state.kind === "cleaning" ||
    state.kind === "verifying"
  );
}

/**
 * Familia visual del tipo detectado. Decide el color de la insignia: todos
 * los formatos de Office comparten tono, las imágenes otro, el PDF el suyo.
 */
export type Familia = "word" | "excel" | "ppt" | "pdf" | "odf" | "ole" | "img" | "zip" | "otro";

export function familiaDe(kind: string): Familia {
  switch (kind) {
    case "Word":
      return "word";
    case "Excel":
      return "excel";
    case "PowerPoint":
      return "ppt";
    case "PDF":
      return "pdf";
    case "OpenDocument":
      return "odf";
    case "Office 97-2003":
      return "ole";
    case "JPEG":
    case "PNG":
    case "WebP":
    case "GIF":
    case "TIFF":
      return "img";
    case "ZIP":
      return "zip";
    default:
      return "otro";
  }
}

/** Tamaños en las unidades que usa Windows (base 1024, un decimal). */
export function tamano(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const u = ["KB", "MB", "GB", "TB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toLocaleString("es", { maximumFractionDigits: v < 10 ? 1 : 0 })} ${u[i]}`;
}
