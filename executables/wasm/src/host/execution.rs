//! Wasmi-specific cooperative execution. No guest borrow crosses an await.
use super::{
    error::{Error, Result},
    operations::Stop,
    store::GlobalStore,
    wasi::wasmi_adapter::WasmiStore,
};
use alloc::string::ToString;
use core::{fmt, num::NonZeroU32};
use wasmi::{Store, TypedFunc, TypedResumableCall, Val};

pub enum PendingCall {
    /// A WASI call. The memory handle, not a reference to its bytes, lets the
    /// completion borrow the memory again.
    Wasi {
        call: super::wasi::Pending,
        memory: Option<wasmi::Memory>,
    },
    #[cfg(feature = "graphics")]
    Graphics {
        call: super::graphics::GraphicsCall,
        memory: wasmi::Memory,
    },
    #[cfg(feature = "graphics")]
    WindowWaitEvent { call: super::graphics::GraphicsCall },
    #[cfg(feature = "task_metrics")]
    TaskMetrics {
        request: super::metrics_call::Request,
        memory: wasmi::Memory,
    },
}

#[derive(Debug)]
pub(crate) struct Suspend;
impl fmt::Display for Suspend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cooperative VM suspension")
    }
}
impl wasmi::errors::HostError for Suspend {}

fn stop(store: &Store<GlobalStore>) -> Stop<'_> {
    let state = store.data();
    Stop {
        control: &state.control,
        manager: state.context.task_manager,
        task: state.wasi.task,
    }
}

pub async fn run(
    store: &mut Store<GlobalStore>,
    start: TypedFunc<(), ()>,
    instruction_limit: NonZeroU32,
) -> Result<()> {
    match run_with_arguments(store, start, (), instruction_limit).await {
        Err(Error::Runtime(0)) => Ok(()),
        result => result,
    }
}

/// Run a typed guest function and complete its suspended imports.
pub async fn run_with_arguments<
    Parameters: wasmi::WasmParams + Clone,
    Results: wasmi::WasmResults,
>(
    store: &mut Store<GlobalStore>,
    start: TypedFunc<Parameters, Results>,
    parameters: Parameters,
    instruction_limit: NonZeroU32,
) -> Result<Results> {
    let mut call = start_call(store, start, parameters, instruction_limit)?;
    loop {
        match classify_call(store, call)? {
            super::CallStatus::Complete(result) => return Ok(result),
            super::CallStatus::Suspended(continuation) => {
                call = resume_call(store, continuation, instruction_limit).await?;
            }
        }
    }
}

pub(super) fn start_call<Parameters: wasmi::WasmParams + Clone, Results: wasmi::WasmResults>(
    store: &mut Store<GlobalStore>,
    start: TypedFunc<Parameters, Results>,
    parameters: Parameters,
    instruction_limit: NonZeroU32,
) -> Result<TypedResumableCall<Results>> {
    stop(store).check()?;
    // Wasmi 2.0.6 pauses a call whose callee is translated out of fuel, but
    // not a call whose entry function is. That case returns a plain error
    // before the guest runs, and the error does not give the fuel that the
    // translation needs. Start again with a doubled slice until it fits.
    // Nothing of the guest has run at that point, so a second start is safe.
    // This holds only while no host function calls back into the guest: a
    // nested call could return the same error after guest code ran.
    let mut fuel = u64::from(instruction_limit.get());
    loop {
        store.set_fuel(fuel)?;
        match start.call_resumable(&mut *store, parameters.clone()) {
            Err(error)
                if matches!(
                    error.kind(),
                    wasmi::errors::ErrorKind::ResumableOutOfFuel(_)
                ) && fuel < u64::MAX / 2 =>
            {
                fuel *= 2;
            }
            result => {
                return result.map_err(|error| {
                    store.data_mut().pending = None;
                    error.into()
                });
            }
        }
    }
}

pub(super) fn classify_call<Results>(
    store: &Store<GlobalStore>,
    call: TypedResumableCall<Results>,
) -> Result<super::CallStatus<TypedResumableCall<Results>, Results>> {
    stop(store).check()?;
    Ok(match call {
        TypedResumableCall::Finished(result) => super::CallStatus::Complete(result),
        call => super::CallStatus::Suspended(call),
    })
}

pub(super) async fn resume_call<Results: wasmi::WasmResults>(
    store: &mut Store<GlobalStore>,
    call: TypedResumableCall<Results>,
    instruction_limit: NonZeroU32,
) -> Result<TypedResumableCall<Results>> {
    let pending = store.data_mut().pending.take();
    Ok(match call {
        TypedResumableCall::Finished(_) => unreachable!("a completed call cannot resume"),
        TypedResumableCall::OutOfFuel(call) => {
            xila::task::yield_now().await;
            stop(store).check()?;
            // A single bulk operation may require more than one normal quantum.
            let fuel = u64::from(instruction_limit.get()).max(call.required_fuel());
            store.set_fuel(fuel)?;
            call.resume(&mut *store)?
        }
        TypedResumableCall::HostTrap(call) => {
            if call.host_error().downcast_ref::<Suspend>().is_some() {
                let pending = pending.ok_or_else(|| wasmi::Error::new("missing pending call"))?;
                let errno = match pending {
                    PendingCall::Wasi { call, memory } => {
                        super::wasi::complete(&mut WasmiStore { store, memory }, call).await?
                    }
                    #[cfg(feature = "task_metrics")]
                    PendingCall::TaskMetrics { request, memory } => {
                        // A sample costs more than the fuel of the call:
                        // let other tasks run however often the guest asks.
                        xila::task::yield_now().await;
                        stop(store).check()?;
                        let context = store.data().context;
                        let (bytes, data) = memory.data_and_store_mut(&mut *store);
                        request.complete(
                            &mut data.task_metrics,
                            context.task_manager,
                            &mut super::translation::GuestMemory::new(bytes),
                        )
                    }
                    #[cfg(feature = "graphics")]
                    PendingCall::Graphics { call, memory } => {
                        if let Some(manager) = store.data().graphics.manager() {
                            let mut guard =
                                super::operations::wait_for_operation(stop(store), manager.lock())
                                    .await?;
                            super::graphics::complete_call(&mut guard, &mut *store, memory, call)
                        } else {
                            super::graphics::GraphicsError::Unavailable as i32
                        }
                    }
                    #[cfg(feature = "graphics")]
                    PendingCall::WindowWaitEvent { call } => {
                        if let Some(manager) = store.data().graphics.manager() {
                            #[allow(
                                clippy::unnecessary_cast,
                                reason = "The guest word can have either width"
                            )]
                            let deadline =
                                super::operations::window_deadline(call.arguments[1] as u32);
                            super::operations::wait_for_window_event(
                                stop(store),
                                manager,
                                &store.data().graphics,
                                &super::graphics::native_call(call),
                                deadline,
                            )
                            .await?
                        } else {
                            super::graphics::GraphicsError::Unavailable as i32
                        }
                    }
                };
                stop(store).check()?;
                call.resume(&mut *store, &[Val::I32(errno)])?
            } else if let Some(code) = store.data().wasi.exit_code {
                return Err(Error::Runtime(code));
            } else {
                return Err(Error::Wasm(wasmi::Error::new(
                    call.host_error().to_string(),
                )));
            }
        }
    })
}
