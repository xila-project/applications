// The limit of open descriptors. `mod.rs` includes this file after
// `conformance.rs`, whose guest it uses.

use crate::host::wasi::context::MAXIMUM_OPEN_DESCRIPTORS;

#[task::test]
async fn a_guest_has_a_limit_of_open_descriptors() {
    // xila-project/applications#772.
    let mut guest = Guest::new().await;
    let keep = guest.file_with("keep", b"data");
    while guest.backend.wasi().files.len() < MAXIMUM_OPEN_DESCRIPTORS {
        guest.open("keep", READ).unwrap();
    }
    assert_eq!(
        guest.open_with("new", CREATE, READ | WRITE),
        Err(errno(Error::Mfile))
    );
    assert!(!guest.exists("new").await);
    assert_eq!(guest.call("fd_close", &[i(keep)]), 0);
    assert!(guest.open("keep", READ).is_ok());
}
