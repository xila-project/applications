/// Log the name of a WASI call. All functions share this one copy: a log call in
/// each function costs flash memory (xila-project/applications#397).
#[inline(never)]
pub(crate) fn trace(name: &'static str) {
    xila::log::trace!("WASI: {name}");
}

/// Defines engine-neutral WASI functions and their registration on each engine.
///
/// Each function takes a [`WasiCaller`](crate::host::wasi::WasiCaller) named by
/// the first parameter and returns an [`Outcome`](crate::host::wasi::Outcome).
/// `-> i32` declares an import with an errno result, `-> ()` one without a
/// result. The macro generates the Wasmi registration (`add_to_linker`) and
/// the WAMR import table (`WAMR_MODULE`).
#[macro_export]
macro_rules! define_wasi_module {
    (
        module: $module:expr;
        $(
            fn $name:ident ( $caller:ident $(, $argument:ident : $type:ty)* $(,)? ) -> $result:tt $body:block
        )*
    ) => {
        $(
            #[allow(clippy::too_many_arguments, reason = "WASI ABI signatures define the parameter count")]
            pub(crate) fn $name<C: $crate::host::wasi::WasiCaller>(
                $caller: &mut C
                $(, $argument: $type)*
            ) -> $crate::host::wasi::Outcome {
                $crate::host::registrable::trace(stringify!($name));
                $body
            }
        )*

        #[cfg(feature = "engine_wasmi")]
        pub fn add_to_linker(
            linker: &mut wasmi::Linker<$crate::host::store::GlobalStore>,
        ) -> $crate::host::error::Result<()> {
            $(
                linker.func_wrap(
                    $module,
                    stringify!($name),
                    |caller: wasmi::Caller<'_, $crate::host::store::GlobalStore> $(, $argument: $type)*| {
                        $crate::define_wasi_module!(
                            @wasmi $result,
                            $crate::host::wasi::wasmi_adapter::call(caller, |caller| $name(caller $(, $argument)*))
                        )
                    },
                )?;
            )*
            Ok(())
        }

        /// The imports of this module for the WAMR interpreter.
        #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
        pub(crate) const WAMR_MODULE: $crate::host::wasi::wamr_adapter::Module = {
            #[allow(unused_imports, reason = "a module whose functions take no parameter reads no argument")]
            use $crate::host::wasi::wamr_adapter::Argument;
            use $crate::host::wasi::wamr_adapter::{HostFunction, cstr, signature, signature_text};
            $crate::host::wasi::wamr_adapter::Module {
                name: cstr(concat!($module, "\0")),
                functions: &[$({
                    const PARAMETERS: &[$crate::host::wasi::wamr_adapter::Parameter] =
                        &[$(<$type as Argument>::PARAMETER),*];
                    // The native signature, built at compile time so that each
                    // guest keeps no copy of it.
                    const SIGNATURE: [u8; PARAMETERS.len() + 4] =
                        signature(PARAMETERS, $crate::define_wasi_module!(@returns $result));

                    fn import(
                        caller: $crate::host::wasi::wamr_adapter::Caller<'_>,
                        #[allow(unused_variables, reason = "a function without parameters reads no argument")]
                        arguments: $crate::host::wasi::wamr_adapter::Arguments<'_>,
                    ) -> i32 {
                        #[allow(unused_mut, unused_variables, reason = "a function without parameters reads no argument")]
                        let mut index = 0;
                        $(let $argument = <$type as Argument>::read(&arguments, &mut index);)*
                        $crate::host::wasi::wamr_adapter::call(caller, |caller| $name(caller $(, $argument)*))
                    }

                    HostFunction::new(
                        cstr(concat!(stringify!($name), "\0")),
                        signature_text(&SIGNATURE),
                        import,
                    )
                }),*],
            }
        };
    };
    (@returns i32) => {
        true
    };
    (@returns ()) => {
        false
    };
    (@wasmi i32, $call:expr) => {
        $call
    };
    (@wasmi (), $call:expr) => {
        $call.map(|_| ())
    };
}

#[cfg(all(test, feature = "engine_wasmi"))]
#[allow(clippy::disallowed_types, reason = "host-only unit tests")]
mod tests {
    use alloc::string::ToString;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use xila::log::{Level, LoggerTrait, Record};

    static TRACE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static VISIBLE_CALLS: AtomicUsize = AtomicUsize::new(0);

    struct Logger;

    impl LoggerTrait for Logger {
        fn enabled(&self, _: Level) -> bool {
            true
        }

        fn write(&self, _: core::fmt::Arguments) {}

        fn log(&self, record: &Record) {
            if record.target != "wasm::host::registrable"
                || record.arguments.to_string() != "WASI: poll_oneoff"
            {
                return;
            }
            match record.level {
                Level::Trace => {
                    TRACE_CALLS.fetch_add(1, Ordering::Relaxed);
                }
                Level::Error | Level::Warning | Level::Information => {
                    VISIBLE_CALLS.fetch_add(1, Ordering::Relaxed);
                }
                Level::Debug => {}
            }
        }
    }

    define_wasi_module! {
        module: "wasi_snapshot_preview1";
        fn poll_oneoff(caller) -> i32 {
            let _ = caller;
            Ok(0)
        }
    }

    // The tests register on Wasmi only. Use the WAMR table so that a build
    // with both engines does not warn.
    #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
    const _: &crate::host::wasi::wamr_adapter::Module = &WAMR_MODULE;

    /// A caller that the test function never uses.
    struct Unused;

    impl crate::host::wasi::WasiCaller for Unused {
        fn context(&self) -> &'static xila::executable::ExecutableContext {
            unreachable!()
        }

        fn wasi(&mut self) -> &mut crate::host::wasi::WasiContext {
            unreachable!()
        }

        fn split(
            &mut self,
        ) -> Result<(&mut crate::host::wasi::WasiContext, &mut [u8]), crate::host::wasi::Error>
        {
            unreachable!()
        }

        fn stop(&self) -> crate::host::operations::Stop<'_> {
            unreachable!()
        }

        fn suspend(&mut self, _: crate::host::wasi::Pending) -> crate::host::wasi::Interrupt {
            unreachable!()
        }
    }

    #[test]
    fn repeated_wasi_call_diagnostics_are_trace_only() {
        static LOGGER: Logger = Logger;
        xila::log::initialize(&LOGGER).unwrap();
        let engine = wasmi::Engine::default();
        let mut linker = wasmi::Linker::new(&engine);
        add_to_linker(&mut linker).unwrap();

        for _ in 0..3 {
            assert!(matches!(poll_oneoff(&mut Unused), Ok(0)));
        }

        assert_eq!(TRACE_CALLS.load(Ordering::Relaxed), 3);
        assert_eq!(VISIBLE_CALLS.load(Ordering::Relaxed), 0);
    }
}
