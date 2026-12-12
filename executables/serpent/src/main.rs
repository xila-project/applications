embedded_i18n::i18n!("locales");

#[cfg(target_arch = "wasm32")]
mod audio;
#[cfg(target_arch = "wasm32")]
mod interface;
#[cfg(any(target_arch = "wasm32", test))]
mod storage;

#[cfg(target_arch = "wasm32")]
fn main() {
    let measure = std::env::args()
        .skip(1)
        .any(|argument| argument == "--measure");
    if let Err(error) = interface::run(measure) {
        eprintln!("Serpent graphics error: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("Serpent is a Xila Wasm application. Build for wasm32-wasip1.");
}
