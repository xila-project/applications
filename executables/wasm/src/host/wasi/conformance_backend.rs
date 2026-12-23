//! The engines that run the WASI conformance tests (`conformance.rs`).
//!
//! Each backend instantiates `all_imports.wat` with the WASI state of the test,
//! calls an export with scalar arguments and completes the calls that wait.

extern crate std;

use alloc::string::String;
use xila::executable::ExecutableContext;

use super::WasiContext;
use crate::host::ExecutionControl;
use portable_atomic_util::Arc;

/// A scalar argument of an export.
#[derive(Clone, Copy)]
pub(super) enum Val {
    I32(i32),
    I64(i64),
}

pub(super) trait Backend: Sized {
    fn new(context: &'static ExecutableContext, wasi: WasiContext, wat: &str) -> Self;

    /// Calls the export `name` and completes every call that waits.
    ///
    /// With `blocking`, a path operation completes on the calling thread,
    /// and any other wait panics: a timer needs the executor. Without it, the
    /// WAMR backend resumes through the resume function of the engine.
    async fn run(&mut self, name: &str, arguments: &[Val], blocking: bool) -> Result<i32, String>;

    /// Calls the export `name`. Only path operations may wait.
    fn try_call(&mut self, name: &str, arguments: &[Val]) -> Result<i32, String> {
        xila::task::block_on(self.run(name, arguments, true))
    }

    fn memory(&mut self) -> &mut [u8];

    fn wasi(&mut self) -> &mut WasiContext;

    /// The number of WASI calls that suspended the guest.
    fn suspensions(&self) -> usize;

    /// Stops the guest. A call that waits then returns an error.
    fn control(&self) -> Arc<ExecutionControl>;
}

/// Completes `pending`. See [`Backend::run`] for `blocking`.
async fn complete(
    caller: &mut impl super::WasiCaller,
    pending: super::Pending,
    blocking: bool,
) -> crate::host::error::Result<i32> {
    match pending {
        super::Pending::Path(operation) if blocking => {
            let result = operation.0.await;
            Ok(super::path::complete(caller, result))
        }
        _ if blocking => panic!("a timer wait needs the executor: use call_waiting"),
        pending => super::complete(caller, pending).await,
    }
}

#[cfg(feature = "engine_wasmi")]
pub(super) mod wasmi {
    use super::*;
    use crate::host::{
        execution::{PendingCall, Suspend},
        store::GlobalStore,
        wasi::wasmi_adapter::WasmiStore,
    };
    use ::wasmi::{Engine, Instance, Linker, Module, ResumableCall, Store};
    use alloc::string::ToString;

    pub(in crate::host::wasi) struct Wasmi {
        store: Store<GlobalStore>,
        instance: Instance,
        suspensions: usize,
    }

    impl Backend for Wasmi {
        fn new(context: &'static ExecutableContext, wasi: WasiContext, wat: &str) -> Self {
            let engine = Engine::default();
            let mut linker = Linker::new(&engine);
            crate::host::wasi::register::add_wasi_to_linker(&mut linker).unwrap();
            let module = Module::new(&engine, wat::parse_str(wat).unwrap().as_slice()).unwrap();
            let mut store = Store::new(
                &engine,
                GlobalStore {
                    resource_limits: Default::default(),
                    control: Default::default(),
                    context,
                    #[cfg(feature = "graphics")]
                    graphics: crate::host::graphics::GraphicsState::new(None),
                    pending: None,
                    #[cfg(feature = "task_metrics")]
                    task_metrics: Default::default(),
                    wasi,
                },
            );
            let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
            Self {
                store,
                instance,
                suspensions: 0,
            }
        }

        async fn run(
            &mut self,
            name: &str,
            arguments: &[Val],
            blocking: bool,
        ) -> Result<i32, String> {
            let arguments: alloc::vec::Vec<::wasmi::Val> = arguments
                .iter()
                .map(|argument| match *argument {
                    Val::I32(value) => ::wasmi::Val::I32(value),
                    Val::I64(value) => ::wasmi::Val::I64(value),
                })
                .collect();
            let function = self.instance.get_func(&self.store, name).unwrap();
            let mut result = [::wasmi::Val::I32(0)];
            let results = if function.ty(&self.store).results().is_empty() {
                &mut result[..0]
            } else {
                &mut result[..]
            };
            let mut call = function
                .call_resumable(&mut self.store, &arguments, results)
                .map_err(|error| error.to_string())?;
            while let ResumableCall::HostTrap(trap) = call {
                if trap.host_error().downcast_ref::<Suspend>().is_none() {
                    return Err(trap.host_error().to_string());
                }
                let Some(PendingCall::Wasi {
                    call: pending,
                    memory,
                }) = self.store.data_mut().pending.take()
                else {
                    panic!("expected a pending WASI call");
                };
                self.suspensions += 1;
                let store = &mut self.store;
                let status = complete(&mut WasmiStore { store, memory }, pending, blocking)
                    .await
                    .map_err(|error| error.to_string())?;
                call = trap
                    .resume(&mut self.store, &[::wasmi::Val::I32(status)], results)
                    .map_err(|error| error.to_string())?;
            }
            Ok(result[0].i32().unwrap_or(0))
        }

        fn memory(&mut self) -> &mut [u8] {
            let memory = self.instance.get_memory(&self.store, "memory").unwrap();
            memory.data_mut(&mut self.store)
        }

        fn wasi(&mut self) -> &mut WasiContext {
            &mut self.store.data_mut().wasi
        }

        fn suspensions(&self) -> usize {
            self.suspensions
        }

        fn control(&self) -> Arc<ExecutionControl> {
            self.store.data().control.clone()
        }
    }
}

#[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
pub(super) mod wamr {
    use super::*;
    use crate::host::{
        wamr::State,
        wasi::wamr_adapter::{self, IMPORTS, SuspendedCaller},
    };
    use alloc::{boxed::Box, ffi::CString, format};
    use core::num::NonZeroU32;
    use wamr_rust_sdk::interpreter::{Call, Instance, Runtime};

    /// Where the dispatcher functions read the arguments and write the result.
    const ARGUMENTS: usize = 60_000;
    const RESULT: usize = 60_192;

    pub(in crate::host::wasi) struct Wamr {
        pub(in crate::host::wasi) instance: Instance<'static, 'static, State>,
        suspensions: usize,
    }

    /// Adds a `dispatch_<name>` command for each export with scalar
    /// parameters. WAMR calls commands (`() -> ()`) only. A command loads the
    /// arguments from [`ARGUMENTS`], calls the function and stores its result
    /// at [`RESULT`].
    fn with_dispatchers(wat: &str) -> String {
        let wat = wat.replace(
            r#"(func (export "scenario")"#,
            r#"(func $scenario (export "scenario")"#,
        );
        let mut commands = String::new();
        for line in wat.lines() {
            let Some(rest) = line
                .trim()
                .strip_prefix(r#"(func (export ""#)
                .or_else(|| line.trim().strip_prefix(r#"(func $scenario (export ""#))
            else {
                continue;
            };
            let name = &rest[..rest.find('"').unwrap()];
            let parameters = rest
                .find("(param ")
                .map(|start| {
                    let list = &rest[start + 7..];
                    list[..list.find(')').unwrap()]
                        .split_whitespace()
                        .collect::<alloc::vec::Vec<_>>()
                })
                .unwrap_or_default();
            let loads: String = parameters
                .iter()
                .enumerate()
                .map(|(index, kind)| {
                    format!(" ({kind}.load (i32.const {}))", ARGUMENTS + index * 8)
                })
                .collect();
            let call = format!("(call ${name}{loads})");
            let body = if rest.contains("(result i32)") {
                format!("(i32.store (i32.const {RESULT}) {call})")
            } else {
                call
            };
            commands.push_str(&format!("  (func (export \"dispatch_{name}\") {body})\n"));
        }
        let end = wat.rfind(')').unwrap();
        format!("{}{commands})", &wat[..end])
    }

    impl Backend for Wamr {
        fn new(context: &'static ExecutableContext, wasi: WasiContext, wat: &str) -> Self {
            let runtime = Box::leak(Box::new(Runtime::new(IMPORTS).unwrap()));
            let module = Box::leak(Box::new(
                runtime
                    .load(wat::parse_str(with_dispatchers(wat)).unwrap())
                    .unwrap(),
            ));
            let task = wasi.task;
            let state = State::new(context, task, Default::default(), wasi);
            let mut instance = module
                .instantiate(state, NonZeroU32::new(16 * 1024).unwrap(), 1)
                .unwrap();
            instance.data_mut().in_start_function = false;
            Self {
                instance,
                suspensions: 0,
            }
        }

        async fn run(
            &mut self,
            name: &str,
            arguments: &[Val],
            blocking: bool,
        ) -> Result<i32, String> {
            let memory = self.memory();
            for (index, argument) in arguments.iter().enumerate() {
                let slot = &mut memory[ARGUMENTS + index * 8..][..8];
                match *argument {
                    Val::I32(value) => slot[..4].copy_from_slice(&value.to_le_bytes()),
                    Val::I64(value) => slot.copy_from_slice(&value.to_le_bytes()),
                }
            }
            memory[RESULT..RESULT + 4].copy_from_slice(&0i32.to_le_bytes());
            let budget = NonZeroU32::new(1_000_000).unwrap();
            let command = CString::new(format!("dispatch_{name}")).unwrap();
            let mut call = self.instance.call(&command, budget);
            loop {
                match call.map_err(|error| format!("{error:?}"))? {
                    Call::Complete => break,
                    Call::Suspended => {
                        let instance = &mut self.instance;
                        // The budget also suspends a long call.
                        let Some(pending) = instance.data_mut().pending.take() else {
                            call = instance.resume(budget);
                            continue;
                        };
                        self.suspensions += 1;
                        call = if blocking {
                            let status = complete(&mut SuspendedCaller { instance }, pending, true)
                                .await
                                .unwrap();
                            instance.resume_with_result(status, budget)
                        } else {
                            wamr_adapter::resume(instance, pending, budget)
                                .await
                                .map_err(|error| format!("{error:?}"))?
                        };
                    }
                }
            }
            let memory = self.memory();
            Ok(i32::from_le_bytes(
                memory[RESULT..RESULT + 4].try_into().unwrap(),
            ))
        }

        fn memory(&mut self) -> &mut [u8] {
            self.instance.data_and_memory().unwrap().1
        }

        fn wasi(&mut self) -> &mut WasiContext {
            &mut self.instance.data_mut().wasi
        }

        fn suspensions(&self) -> usize {
            self.suspensions
        }

        fn control(&self) -> Arc<ExecutionControl> {
            self.instance.data().control.clone()
        }
    }
}
