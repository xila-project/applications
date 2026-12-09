#[cfg(target_arch = "wasm32")]
embedded_i18n::i18n!("locales");

#[cfg(target_arch = "wasm32")]
mod interface;
#[cfg(any(target_arch = "wasm32", test))]
mod storage;

#[cfg(target_arch = "wasm32")]
fn main() {
    if let Err(error) = interface::run() {
        eprintln!("Tile Merge graphics error: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("Tile Merge is a Xila WebAssembly application. Build for wasm32-wasip1.");
}
