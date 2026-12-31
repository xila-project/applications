//! Link the entry point of one executable for a 32-bit microcontroller, to
//! measure its flash and static RAM. The binary is only measured, never run.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::{
    arch::asm,
    future::Future,
    hint::{black_box, spin_loop},
    mem::MaybeUninit,
    pin::pin,
    task::{Context, Poll, Waker},
};
#[cfg(not(feature = "wasm"))]
use xila::executable::ExecutableTrait;
use xila::{executable::Standard, memory};

#[cfg(feature = "activity")]
use activity::ActivityExecutable as Executable;
#[cfg(feature = "file_manager")]
use file_manager::FileManagerExecutable as Executable;
#[cfg(feature = "graphical_shell")]
use graphical_shell::ShellExecutable as Executable;
#[cfg(feature = "installer")]
use installer::PackageExecutable as Executable;
#[cfg(all(feature = "python", not(feature = "python_application")))]
use python::PythonExecutable as Executable;
#[cfg(feature = "python_application")]
use python_application::PythonApplicationExecutable as Executable;
#[cfg(feature = "settings")]
use settings::SettingsExecutable as Executable;
#[cfg(all(feature = "shell", not(feature = "transfer")))]
use shell::ShellExecutable as Executable;
#[cfg(feature = "transfer")]
use transfer::TransferExecutable as Executable;

/// The WebAssembly runner is a value with the settings of a board, so it has no
/// `ExecutableTrait`.
#[cfg(feature = "wasm")]
struct Executable;

#[cfg(feature = "wasm")]
impl Executable {
    fn main(
        standard: Standard<'static>,
        arguments: Vec<String>,
    ) -> impl Future<Output = Result<(), core::num::NonZeroUsize>> {
        wasm::WasmExecutable::new(wasm::WamrEngine::DEFAULT).execute(
            standard,
            arguments,
            Default::default(),
        )
    }
}

static HEAP: memory::RegionManager<1> = memory::RegionManager::new(
    [memory::RegionDescriptor::new(memory::CapabilityFlags::all())],
    None,
);
memory::instantiate_global_allocator!(&HEAP);

struct ProbeClock;

embassy_time_driver::time_driver_impl!(static CLOCK: ProbeClock = ProbeClock);

impl embassy_time_driver::Driver for ProbeClock {
    fn now(&self) -> u64 {
        black_box(0)
    }

    fn schedule_wake(&self, deadline: u64, waker: &Waker) {
        black_box((deadline, waker));
    }
}

struct InterruptMask;
critical_section::set_impl!(InterruptMask);

unsafe impl critical_section::Impl for InterruptMask {
    unsafe fn acquire() -> bool {
        let mask: u32;
        unsafe { asm!("mrs {}, PRIMASK", "cpsid i", out(reg) mask, options(nostack)) };
        mask == 0
    }

    unsafe fn release(was_enabled: bool) {
        if was_enabled {
            unsafe { asm!("cpsie i", options(nostack)) };
        }
    }
}

#[unsafe(no_mangle)]
fn __pender(context: *mut ()) {
    black_box(context);
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        spin_loop();
    }
}

/// A console that keeps each message opaque to the compiler.
struct Console;

impl xila::log::LoggerTrait for Console {
    fn enabled(&self, level: xila::log::Level) -> bool {
        level <= xila::log::LevelFilter::Information
    }

    fn write(&self, arguments: core::fmt::Arguments) {
        black_box(arguments);
    }
}

// The linker keeps this entry point. Its arguments stand for values that the
// firmware supplies at run time, so that optimization cannot specialize them.
#[unsafe(no_mangle)]
fn probe(
    standard: Standard<'static>,
    arguments: Vec<String>,
    // `shell` with `transfer` links both, as a board does: they share code.
    #[cfg(all(feature = "shell", feature = "transfer"))] shell: (Standard<'static>, Vec<String>),
    heap: &'static mut [MaybeUninit<u8>],
    #[cfg(feature = "graphics")] screen: &'static dyn xila::file_system::DirectCharacterDevice,
    #[cfg(feature = "graphics")] time: &'static xila::time::Manager<'static>,
) {
    assert!(HEAP.init_region_from_slice(0, heap));
    // Without a logger, the linker removes each log call and its message.
    let _ = xila::log::initialize(&Console);
    #[cfg(feature = "graphics")]
    {
        // Register the manager, so that code which resolves it at an FFI
        // callback boundary (the modal dialog) is linked into the binary.
        let manager = drive(xila::graphics::initialize_with_input_devices(
            time,
            screen,
            &[],
            128,
            false,
        ));
        xila::graphics::set_ffi_manager(alloc::boxed::Box::leak(alloc::boxed::Box::new(manager)));
    }
    #[cfg(all(feature = "shell", feature = "transfer"))]
    let _ = black_box(drive(shell::ShellExecutable::main(shell.0, shell.1)));
    let _ = black_box(drive(Executable::main(standard, arguments)));
}

fn drive<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}
