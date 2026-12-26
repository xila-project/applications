//! Control commands of the network interfaces, while other tasks share the
//! network stack.

#![no_std]

#[cfg(feature = "static-address")]
pub mod static_address;

// A command of the workspace passes `--features xila/<feature>` to all the
// selected packages. This also enables the optional dependency `xila` here,
// without `static-address`. The crate then has no use for it, and the lint for
// unused dependencies stops the build.
#[cfg(all(feature = "xila", not(feature = "static-address")))]
use xila as _;

use io_error::{Kind, Result};

/// The reads that [`read_when_free`] tries before it reports the busy stack.
pub const ATTEMPTS: u32 = 1000;

/// Run `read` again while it returns [`Kind::WouldBlock`].
///
/// A synchronous control probes the network stack one time. `read` sends a
/// complete set of such probes, so this function needs one await point only,
/// and `read` starts again from its first command after a busy stack. Thus
/// `read` must be safe to start again, also if it changes the interface.
pub async fn read_when_free(read: &mut dyn FnMut() -> Result<()>) -> Result<()> {
    for _ in 1..ATTEMPTS {
        match read() {
            Err(Kind::WouldBlock) => task::yield_now().await,
            result => return result,
        }
    }
    read()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_that_stays_busy_ends_the_read() {
        let mut attempts = 0;

        let result = embassy_futures::block_on(read_when_free(&mut || {
            attempts += 1;
            Err(Kind::WouldBlock)
        }));

        assert_eq!(result, Err(Kind::WouldBlock));
        assert_eq!(attempts, ATTEMPTS);
    }
}
