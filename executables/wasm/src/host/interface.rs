use alloc::{string::String, vec::Vec};
use core::num::NonZeroU32;

use portable_atomic_util::Arc;
use xila::{executable::Standard, task::TaskIdentifier};

use super::{ExecutionControl, LaunchOptions, Result, Translation};

/// Initial settings for one launch. Runner arguments can override these values.
#[derive(Clone, Copy)]
pub struct EngineSettings {
    pub stack_size: usize,
    pub instruction_limit: NonZeroU32,
    pub translation: Translation,
}

pub struct GuestLaunch<'a> {
    pub standard: Standard<'static>,
    pub task: TaskIdentifier,
    pub control: Arc<ExecutionControl>,
    pub options: LaunchOptions,
    pub settings: EngineSettings,
    pub path: &'a str,
    pub arguments: Vec<String>,
}

pub enum CallStatus<Continuation, Output = ()> {
    Complete(Output),
    Suspended(Continuation),
}

/// One execution backend. The module may borrow its runtime, and the instance
/// may borrow its module. Each launch owns all three for its entire lifetime.
#[allow(async_fn_in_trait)]
pub trait Engine: Copy + Send + Sync + 'static {
    type Runtime;
    type Source;
    type Module<'runtime>;
    type Instance<'module, 'runtime: 'module>;
    type Continuation;

    /// Space for a load-time rewrite in the original source allocation.
    const SOURCE_HEADROOM: usize;
    const DEBUG_ERRORS: bool;

    fn settings(&self) -> EngineSettings;

    /// Only engines that can borrow immutable bytes supply a lookup.
    #[cfg(feature = "code_store")]
    fn code_store(&self) -> Option<super::CodeStoreLookup> {
        None
    }

    #[cfg(feature = "code_store")]
    fn prepare_stored(
        &self,
        _: super::StoredModule,
        _: LaunchOptions,
        _: EngineSettings,
    ) -> Result<(Self::Runtime, Self::Source)> {
        Err(super::Error::NotAWasmFile)
    }

    /// Prepare the source and create a runtime for the launch.
    fn prepare(
        &self,
        source: Vec<u8>,
        options: LaunchOptions,
        settings: EngineSettings,
    ) -> Result<(Self::Runtime, Self::Source)>;

    async fn load<'runtime>(
        &self,
        runtime: &'runtime Self::Runtime,
        source: Self::Source,
        options: LaunchOptions,
    ) -> Result<Self::Module<'runtime>>;

    async fn instantiate<'module, 'runtime: 'module>(
        &self,
        module: &'module mut Self::Module<'runtime>,
        launch: GuestLaunch<'_>,
    ) -> Result<Self::Instance<'module, 'runtime>>;

    /// Start the guest and return when it completes or gives control to the host.
    async fn call<'module, 'runtime: 'module>(
        &self,
        instance: &mut Self::Instance<'module, 'runtime>,
    ) -> Result<CallStatus<Self::Continuation>>;

    /// Wait for the host if necessary, then continue the suspended call.
    async fn resume<'module, 'runtime: 'module>(
        &self,
        instance: &mut Self::Instance<'module, 'runtime>,
        continuation: Self::Continuation,
    ) -> Result<CallStatus<Self::Continuation>>;
}

/// Checked copy access for host imports. Offsets refer to the current linear
/// memory, and offset zero is its first byte.
/// An invalid range returns `None` and transfers no bytes.
pub trait GuestMemoryAccess {
    fn byte_len(&self) -> usize;
    fn read_bytes(&self, offset: u64, output: &mut [u8]) -> Option<()>;
    fn write_bytes(&mut self, offset: u64, input: &[u8]) -> Option<()>;
}

impl GuestMemoryAccess for [u8] {
    fn byte_len(&self) -> usize {
        self.len()
    }

    fn read_bytes(&self, offset: u64, output: &mut [u8]) -> Option<()> {
        let range =
            super::vector_snapshot::checked_range(self.len(), offset, output.len() as u64).ok()?;
        output.copy_from_slice(&self[range]);
        Some(())
    }

    fn write_bytes(&mut self, offset: u64, input: &[u8]) -> Option<()> {
        let range =
            super::vector_snapshot::checked_range(self.len(), offset, input.len() as u64).ok()?;
        self[range].copy_from_slice(input);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::GuestMemoryAccess;

    #[test]
    fn guest_memory_transfers_at_zero() {
        let mut memory = [1, 2, 3];
        let mut output = [0];
        assert_eq!(memory.read_bytes(0, &mut output), Some(()));
        assert_eq!(output, [1]);
        assert_eq!(memory.write_bytes(0, &[9]), Some(()));
        assert_eq!(memory, [9, 2, 3]);
        assert_eq!(memory.write_bytes(0, &[1]), Some(()));

        assert_eq!(memory.read_bytes(0, &mut []), Some(()));
        assert_eq!(memory.write_bytes(0, &[]), Some(()));
        assert_eq!(memory.read_bytes(1, &mut output), Some(()));
        assert_eq!(output, [2]);
        assert_eq!(memory.write_bytes(2, &[9]), Some(()));
        assert_eq!(memory, [1, 2, 9]);
    }

    #[test]
    fn guest_memory_rejects_ranges_past_the_end() {
        let mut memory = [1, 2, 3];
        let mut output = [0; 2];
        assert_eq!(memory.read_bytes(2, &mut output), None);
        assert_eq!(memory.read_bytes(u64::MAX, &mut output), None);
        assert_eq!(memory.write_bytes(u64::MAX, &[9]), None);
        assert_eq!(memory.read_bytes(4, &mut []), None);
        assert_eq!(memory.read_bytes(0, &mut [0; 4]), None);
        assert_eq!(memory.write_bytes(0, &[9; 4]), None);
        assert_eq!(memory, [1, 2, 3]);
    }
}
