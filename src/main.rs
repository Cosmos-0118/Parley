#![cfg_attr(not(test), windows_subsystem = "windows")]

fn main() {
    if parley::run().is_err() {
        std::process::exit(1);
    }
}
