// Sin consola en release: es una app de ventana, no una herramienta de
// terminal. En debug la dejamos para ver los `eprintln!`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    mdclean_app::run()
}
