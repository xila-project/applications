//! The test allocator. It records the peak heap, which
//! `mise run size:heap` reports for a native package installation.

use core::ptr::NonNull;
use portable_atomic::{AtomicUsize, Ordering};
use testing_support::{MemoryManager, memory_crate as memory};

struct PeakManager {
    system: MemoryManager,
    peak: AtomicUsize,
    before_activation: AtomicUsize,
}

static MANAGER: PeakManager = PeakManager {
    system: MemoryManager::new(),
    peak: AtomicUsize::new(0),
    before_activation: AtomicUsize::new(0),
};

memory::instantiate_global_allocator!(&MANAGER);

impl memory::ManagerTrait for PeakManager {
    unsafe fn allocate(
        &self,
        capabilities: memory::CapabilityFlags,
        layout: memory::Layout,
    ) -> Option<NonNull<u8>> {
        let pointer = unsafe { self.system.allocate(capabilities, layout) };
        self.peak.fetch_max(self.get_used(), Ordering::Relaxed);
        pointer
    }

    unsafe fn deallocate(&self, pointer: NonNull<u8>, layout: memory::Layout) {
        unsafe { self.system.deallocate(pointer, layout) }
    }

    fn get_used(&self) -> usize {
        self.system.get_used()
    }

    fn get_free(&self) -> usize {
        self.system.get_free()
    }
}

/// Peak heap above the heap in use at [`start`], in bytes.
pub struct Peaks {
    pub installation: usize,
    pub activation: usize,
}

/// Start a measurement and return the heap in use. No other test must run.
pub fn start() -> usize {
    let used = memory::ManagerTrait::get_used(&MANAGER);
    MANAGER.peak.store(used, Ordering::Relaxed);
    used
}

/// The installer calls this when it starts to activate a package.
pub fn start_activation() {
    MANAGER
        .before_activation
        .store(MANAGER.peak.load(Ordering::Relaxed), Ordering::Relaxed);
    start();
}

pub fn peaks(start: usize) -> Peaks {
    let activation = MANAGER.peak.load(Ordering::Relaxed);
    let installation = activation.max(MANAGER.before_activation.load(Ordering::Relaxed));
    Peaks {
        installation: installation - start,
        // The heap in use can be below its value at `start`.
        activation: activation.saturating_sub(start),
    }
}
