use wasmi::Caller;

use crate::{
    define_wasi_module,
    host::{
        store::GlobalStore,
        translation::{GuestSlice, WasmUsize, borrow_memory, get_memory},
        wasi::{
            Error,
            error::{WasiResult, wrap_function},
            limits::RANDOM_CHUNK_BYTES,
        },
    },
};

#[cfg(any(
    all(
        any(target_arch = "x86_64", target_arch = "aarch64"),
        target_os = "linux"
    ),
    all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "riscv32",
            target_arch = "xtensa",
        ),
        target_os = "none"
    )
))]
use stackful::suspend_on_cancellable as wait_for_open;

#[cfg(not(any(
    all(
        any(target_arch = "x86_64", target_arch = "aarch64"),
        target_os = "linux"
    ),
    all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "riscv32",
            target_arch = "xtensa",
        ),
        target_os = "none"
    )
)))]
use xila::task::block_on as wait_for_open;

// Share the file open code between the coroutine and blocking paths.
#[inline(never)]
fn poll_open<F: Future>(
    operation: core::pin::Pin<&mut F>,
    context: &mut core::task::Context<'_>,
) -> core::task::Poll<F::Output> {
    operation.poll(context)
}

fn open_source(
    file_system: &'static xila::virtual_file_system::VirtualFileSystem,
    task: xila::task::TaskIdentifier,
) -> Result<xila::virtual_file_system::SynchronousFile<'static>, Error> {
    let file = wait_for_open(async move {
        let path = xila::file_system::Path::from_str("/devices/random/source");
        let mut operation = core::pin::pin!(file_system.open(
            &path,
            xila::file_system::AccessFlags::Read.into(),
            task,
        ));
        core::future::poll_fn(|context| poll_open(operation.as_mut(), context)).await
    })
    .map_err(|_| Error::Io)?;
    Ok(file.into_synchronous_file())
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn random_get(
        caller: Caller<GlobalStore>,
        buf_ptr: WasmUsize,
        buf_len: WasmUsize,
    ) -> Result<WasiResult, wasmi::Error> {
        wrap_function!({
            let mut caller = caller;
            let memory = get_memory(&caller).ok_or(Error::Fault)?;
            borrow_memory(&memory, &mut caller)
                .validate_slice(GuestSlice::<u8>::new(buf_ptr, buf_len)).ok_or(Error::Fault)?;
            let length = usize::try_from(buf_len).map_err(|_| Error::Fault)?;
            let mut random = open_source(caller.data().context.virtual_file_system, caller.data().wasi.task)?;
            let mut chunk = [0u8; RANDOM_CHUNK_BYTES];
            let mut offset = 0usize;
            while offset < length {
                let chunk_length = core::cmp::min(RANDOM_CHUNK_BYTES, length - offset);
                let read = random.read(&mut chunk[..chunk_length]).map_err(|_| Error::Io)?;
                if read != chunk_length {
                    random.close(caller.data().context.virtual_file_system).map_err(|_| Error::Io)?;
                    return Err(Error::Io.into());
                }
                let guest_offset = buf_ptr
                    .checked_add(WasmUsize::try_from(offset).map_err(|_| Error::Overflow)?)
                    .ok_or(Error::Overflow)?;
                borrow_memory(&memory, &mut caller)
                    .bytes_mut(GuestSlice::new(
                        guest_offset,
                        WasmUsize::try_from(chunk_length).map_err(|_| Error::Overflow)?,
                    ))
                    .ok_or(Error::Fault)?
                    .copy_from_slice(&chunk[..chunk_length]);
                offset += chunk_length;
            }
            random.close(caller.data().context.virtual_file_system).map_err(|_| Error::Io)?;

            Ok(())
        })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_types, reason = "host-only unit tests")]
mod tests {
    extern crate std;

    use super::*;
    use alloc::{boxed::Box, vec};
    use wasmi::{Engine, Linker, Module, Store};
    use xila::file_system::{
        DirectBaseOperations, DirectCharacterDevice, MountOperations, Path, Size,
    };
    use xila::task;

    /// Deterministic stand-in for the random source: byte `i` of the stream is
    /// `i % 256`, and every `read` call is counted.
    struct RandomDevice(&'static std::sync::Mutex<RandomState>);

    struct RandomState {
        offset: usize,
        calls: usize,
    }

    impl MountOperations for RandomDevice {}
    impl DirectCharacterDevice for RandomDevice {}

    impl DirectBaseOperations for RandomDevice {
        fn read(
            &self,
            _cx: &mut core::task::Context<'_>,
            buffer: &mut [u8],
            _: Size,
        ) -> core::task::Poll<xila::io_error::Result<usize>> {
            xila::file_system::ready(|| {
                let mut state = self.0.lock().unwrap();
                state.calls += 1;
                for (index, byte) in buffer.iter_mut().enumerate() {
                    *byte = (state.offset + index) as u8;
                }
                state.offset += buffer.len();
                Ok(buffer.len())
            })
        }

        fn write(
            &self,
            _cx: &mut core::task::Context<'_>,
            buffer: &[u8],
            _: Size,
        ) -> core::task::Poll<xila::io_error::Result<usize>> {
            xila::file_system::ready(|| Ok(buffer.len()))
        }
    }

    #[task::test]
    async fn random_get_fills_the_guest_buffer_in_fixed_chunks() {
        let task_manager = xila::task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let time_manager = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let fs =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let vfs = Box::leak(Box::new(
            xila::virtual_file_system::initialize(task_manager, users_manager, time_manager, fs)
                .unwrap(),
        ));
        let task = task_manager.get_current_task_identifier().await;
        xila::virtual_file_system::hierarchy::create_default_hierarchy(vfs, task)
            .await
            .unwrap();
        let state: &'static std::sync::Mutex<RandomState> =
            Box::leak(Box::new(std::sync::Mutex::new(RandomState {
                offset: 0,
                calls: 0,
            })));
        vfs.mount_character_device(
            task,
            Path::from_str("/devices/random/source"),
            RandomDevice(state),
        )
        .await
        .unwrap();
        let context = Box::leak(Box::new(xila::executable::ExecutableContext {
            task_manager,
            users_manager,
            virtual_file_system: vfs,
            graphics_manager: None,
            network_manager: None,
            formats: &[],
            time_manager,
        }));
        let wasi = crate::host::wasi::WasiContext {
            files: Default::default(),
            next_fd: 3,
            arguments: vec![],
            environment: vec![],
            task,
            prestats: Default::default(),
            exit_code: None,
        };
        let engine = Engine::default();
        let mut linker = Linker::new(&engine);
        crate::host::wasi::register::add_wasi_to_linker(&mut linker).unwrap();
        let word = if cfg!(feature = "memory_64") {
            "i64"
        } else {
            "i32"
        };
        let bytes = wat::parse_str(alloc::format!(
            r#"(module
                (import "wasi_snapshot_preview1" "random_get" (func $random (param {word} {word}) (result i32)))
                (memory (export "memory") 1)
                (func (export "random") (param {word} {word}) (result i32)
                    local.get 0 local.get 1 call $random)
            )"#
        ))
        .unwrap();
        let module = Module::new(&engine, &bytes[..]).unwrap();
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
        let memory = instance.get_memory(&store, "memory").unwrap();
        let random = instance
            .get_typed_func::<(WasmUsize, WasmUsize), i32>(&store, "random")
            .unwrap();

        const BUFFER: usize = 8000;
        let expected = |length: usize| -> alloc::vec::Vec<u8> {
            (0..length).map(|index| index as u8).collect()
        };
        let reset = |store: &mut Store<GlobalStore>| {
            state.lock().unwrap().offset = 0;
            state.lock().unwrap().calls = 0;
            memory.data_mut(store)[BUFFER..BUFFER + 1024].fill(0);
        };
        let calls = || state.lock().unwrap().calls;

        // A request larger than one chunk fills every byte, in RANDOM_CHUNK_BYTES
        // reads, with no buffer as large as the request.
        reset(&mut store);
        assert_eq!(
            random
                .call(&mut store, (BUFFER as WasmUsize, 1000))
                .unwrap(),
            0
        );
        assert_eq!(calls(), 1000usize.div_ceil(RANDOM_CHUNK_BYTES));
        assert_eq!(
            &memory.data(&store)[BUFFER..BUFFER + 1000],
            &expected(1000)[..]
        );

        // Exactly one chunk: a single read.
        reset(&mut store);
        assert_eq!(
            random
                .call(
                    &mut store,
                    (BUFFER as WasmUsize, RANDOM_CHUNK_BYTES as WasmUsize)
                )
                .unwrap(),
            0
        );
        assert_eq!(calls(), 1);
        assert_eq!(
            &memory.data(&store)[BUFFER..BUFFER + RANDOM_CHUNK_BYTES],
            &expected(RANDOM_CHUNK_BYTES)[..]
        );

        // One byte above a chunk: two reads.
        reset(&mut store);
        assert_eq!(
            random
                .call(
                    &mut store,
                    (BUFFER as WasmUsize, (RANDOM_CHUNK_BYTES + 1) as WasmUsize)
                )
                .unwrap(),
            0
        );
        assert_eq!(calls(), 2);
        assert_eq!(
            &memory.data(&store)[BUFFER..BUFFER + RANDOM_CHUNK_BYTES + 1],
            &expected(RANDOM_CHUNK_BYTES + 1)[..]
        );

        // Zero length succeeds without reading.
        reset(&mut store);
        assert_eq!(
            random.call(&mut store, (BUFFER as WasmUsize, 0)).unwrap(),
            0
        );
        assert_eq!(calls(), 0);
    }
}
