// Avisos emergentes abajo de la ventana. Se van solos.
//
// Sirven para lo que no merece un diálogo: «tanda terminada», «restaurado».
// Como mucho hay uno a la vez — el siguiente sustituye al anterior en vez de
// apilarse, porque una pila de avisos es ruido.

const DURACION = 5500;

let temporizador: ReturnType<typeof setTimeout> | undefined;

export function toast(texto: string, tono: "ok" | "ambar" | "error" = "ok"): void {
  const el = document.getElementById("toast");
  if (!el) return;

  el.textContent = texto;
  el.dataset.tono = tono;
  el.dataset.visible = "true";

  if (temporizador) clearTimeout(temporizador);
  temporizador = setTimeout(() => {
    el.dataset.visible = "false";
  }, DURACION);
}
