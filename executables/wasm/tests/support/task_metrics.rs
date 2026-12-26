//! The calls and the expected outputs of the task metrics import. The tests of
//! both engines use them, so the engines behave the same.

use xila_task_metrics::{
    STATUS_BUSY, STATUS_INVALID_MEMORY, STATUS_SUCCESS, STATUS_UNAVAILABLE,
    STATUS_UNSUPPORTED_VERSION,
};

/// Six calls of `$metrics` with raw offsets in 32-bit or 64-bit guest memory.
/// Call N stores its status at offset 4 * N.
pub fn calls(word: &str) -> String {
    format!(
        r#"{word}.const 0
        i32.const 1
        {word}.const 32 {word}.const 64 {word}.const 4
        {word}.const 256 {word}.const 4
        call $metrics
        i32.store
        {word}.const 4
        i32.const 1
        {word}.const 384 {word}.const 640 {word}.const 1
        {word}.const 672 {word}.const 1
        call $metrics
        i32.store
        {word}.const 8
        i32.const 1
        {word}.const 416 {word}.const 65520 {word}.const 1
        {word}.const 0 {word}.const 0
        call $metrics
        i32.store
        {word}.const 12
        i32.const 1
        {word}.const 512 {word}.const 496 {word}.const 1
        {word}.const 576 {word}.const 1
        call $metrics
        i32.store
        {word}.const 16
        i32.const 1
        {word}.const 448 {word}.const 704 {word}.const 1
        {word}.const 65520 {word}.const 1
        call $metrics
        i32.store
        {word}.const 20
        i32.const 2
        {word}.const 448 {word}.const 704 {word}.const 1
        {word}.const 576 {word}.const 1
        call $metrics
        i32.store"#
    )
}

/// Checks the start of the guest memory after [`calls`]. The memory held 0xaa
/// bytes before the calls. Run first without the per-task grant: the second run
/// expects the executor identifier of the first.
pub fn check(bytes: &[u8], grant: bool, executor_identifier: &mut Option<u64>) {
    let word = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    let half = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let statuses = [0, 4, 8, 12, 16, 20].map(|offset| half(offset) as i32);
    if !cfg!(feature = "task_metrics") {
        assert_eq!(statuses, [STATUS_UNAVAILABLE; 6]);
        assert!(bytes[24..].iter().all(|&byte| byte == 0xaa));
        return;
    }
    assert_eq!(
        statuses,
        [
            STATUS_SUCCESS,
            STATUS_BUSY,
            STATUS_INVALID_MEMORY,
            STATUS_INVALID_MEMORY,
            STATUS_INVALID_MEMORY,
            STATUS_UNSUPPORTED_VERSION
        ]
    );
    assert!(bytes[384..].iter().all(|&byte| byte == 0xaa));
    let (timestamp, executors, tasks) = (word(32), half(40), half(44));
    assert!(timestamp > 0 && executors >= 1);
    assert_eq!(word(48), xila_task_metrics::RECORD_VERSION);
    let identifier = word(64);
    assert_ne!(identifier, xila_task_metrics::NO_EXECUTOR);
    assert!(word(88) > 0 && word(88) <= timestamp);
    if grant {
        assert_eq!(Some(identifier), *executor_identifier);
        assert!(tasks >= 1);
        assert_eq!(word(256 + 24), identifier);
    } else {
        *executor_identifier = Some(identifier);
        assert_eq!(tasks, 0);
        assert_eq!(bytes[256..384], [0xaa; 128]);
    }
}
