use crate::{define_wasi_module, host::wasi::Pending};

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn sched_yield(caller) -> i32 {
        let _ = caller;
        Err(caller.suspend(Pending::Yield))
    }
}
