//! The entry of the loadable program. `tools/build_native.sh` builds it.
#![cfg_attr(feature = "guest", no_std, no_main)]

#[cfg(feature = "guest")]
mod guest {
    xila_sys::entry!(web_server::run);

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
        xila_sys::runtime::panic_abort()
    }
}

#[cfg(not(feature = "guest"))]
fn main() {
    println!("This program runs on Xila. Build it with tools/build_native.sh.");
}
