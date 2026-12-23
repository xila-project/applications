embedded_i18n::i18n!("locales");

#[cfg(any(target_arch = "wasm32", test))]
mod engine;

#[cfg(any(target_arch = "wasm32", test))]
mod keypad;

#[cfg(target_arch = "wasm32")]
mod interface;

#[cfg(target_arch = "wasm32")]
fn main() {
    if let Err(error) = interface::run() {
        eprintln!("Calculator graphics error: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("{}", embedded_i18n::t!("errors.requires_wasm_runtime"));
}
