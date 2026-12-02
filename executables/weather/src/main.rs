embedded_i18n::i18n!("locales");

#[cfg(target_arch = "wasm32")]
mod interface;

#[cfg(target_arch = "wasm32")]
fn main() {
    let mut interface = interface::Interface::new().unwrap();
    unsafe {
        interface.run().unwrap();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("This executable is intended to be run in a WASM environment.");
}
