import { defineConfig } from "vite";

// El puerto está fijado porque `devUrl` de tauri.conf.json apunta aquí; si
// Vite eligiese otro al estar ocupado, la ventana cargaría en blanco.
export default defineConfig({
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { target: "chrome105", sourcemap: false },
});
