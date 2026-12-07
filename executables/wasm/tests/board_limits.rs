#![cfg(feature = "host")]
testing_support::instantiate_global_allocator!();

use xila::task;
use xila::{
    executable::{self, Standard},
    virtual_file_system::File,
};

const SOURCE_LIMIT: usize = 400;
const MEMORY_LIMIT: usize = 2 * 65_536;
const GROWTH_ALLOWANCE: usize = 65_536;
const TABLE_ELEMENT_LIMIT: usize = 2;
/// Status of a launch that the runner refused.
const REFUSED: isize = -1;
const LIMITED: &str = "/applications/executables/limited";
const DEFAULT: &str = "/applications/executables/default";

fn append_custom_section(binary: &mut Vec<u8>, payload_length: usize) {
    let section_length = 4 + payload_length; // name length byte, "pad", payload
    binary.push(0);
    let (length, count) = leb128fmt::encode_u32(section_length.try_into().unwrap()).unwrap();
    binary.extend_from_slice(&length[..count]);
    binary.extend_from_slice(&[3, b'p', b'a', b'd']);
    binary.resize(binary.len() + payload_length, 0);
}

async fn execute(standard: &Standard<'static>, runner: &str, path: &str) -> isize {
    executable::execute(
        standard.context,
        runner,
        vec!["--developer-mode".into(), path.into()],
        standard.duplicate().await.unwrap(),
        None,
    )
    .await
    .unwrap()
    .join()
    .await
}

/// Grow once within the limit, then once past it. Exit with the number of the
/// first unexpected result.
fn growing_guest(declaration: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (memory (export "memory") {declaration})
          (func (export "_start")
            i32.const 1 memory.grow i32.const 1 i32.ne
            if i32.const 10 call $exit end
            i32.const 1 memory.grow i32.const -1 i32.ne
            if i32.const 11 call $exit end))"#
    ))
    .unwrap()
}

#[task::test]
async fn board_limits_refuse_oversized_launches() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    executable::mount_executables!(
        context,
        context.virtual_file_system,
        task,
        &[
            (
                LIMITED,
                wasm::WasmExecutable::with_limits::<
                    SOURCE_LIMIT,
                    MEMORY_LIMIT,
                    GROWTH_ALLOWANCE,
                    TABLE_ELEMENT_LIMIT,
                >()
            ),
            (DEFAULT, wasm::WasmExecutable)
        ]
    )
    .await
    .unwrap();

    let write = async |path: &str, binary: &[u8]| {
        File::write_to_path(context.virtual_file_system, task, path, binary)
            .await
            .unwrap();
    };

    // The declared maximum of four pages is lowered to the two-page limit.
    write(
        "/applications/executables/limited-maximum.wasm",
        &growing_guest("1 4"),
    )
    .await;
    assert_eq!(
        execute(
            &standard,
            LIMITED,
            "/applications/executables/limited-maximum.wasm"
        )
        .await,
        0
    );

    // Without a maximum, one page and the one-page allowance fit the limit.
    write(
        "/applications/executables/limited-allowance.wasm",
        &growing_guest("1"),
    )
    .await;
    assert_eq!(
        execute(
            &standard,
            LIMITED,
            "/applications/executables/limited-allowance.wasm"
        )
        .await,
        0
    );

    // Three initial pages exceed the memory limit.
    write(
        "/applications/executables/limited-initial.wasm",
        &growing_guest("3"),
    )
    .await;
    assert_eq!(
        execute(
            &standard,
            LIMITED,
            "/applications/executables/limited-initial.wasm"
        )
        .await,
        REFUSED
    );

    let table_growth = wat::parse_str(
        r#"(module
          (table 1 funcref)
          (func (export "_start")
            ref.null func i32.const 1 table.grow i32.const 1 i32.ne
            if unreachable end
            ref.null func i32.const 1 table.grow i32.const -1 i32.ne
            if unreachable end))"#,
    )
    .unwrap();
    let growth_path = "/applications/executables/table-growth.wasm";
    write(growth_path, &table_growth).await;
    assert_eq!(execute(&standard, LIMITED, growth_path).await, 0);

    let oversized_table =
        wat::parse_str(r#"(module (table 3 funcref) (func (export "_start")))"#).unwrap();
    let initial_path = "/applications/executables/table-initial.wasm";
    write(initial_path, &oversized_table).await;
    assert_eq!(execute(&standard, LIMITED, initial_path).await, REFUSED);
    assert_eq!(execute(&standard, DEFAULT, initial_path).await, 0);

    let default_table_growth = wat::parse_str(
        r#"(module
          (table 65536 funcref)
          (func (export "_start")
            ref.null func i32.const 1 table.grow i32.const -1 i32.ne
            if unreachable end
            table.size i32.const 65536 i32.ne
            if unreachable end))"#,
    )
    .unwrap();
    let default_growth_path = "/applications/executables/default-table-growth.wasm";
    write(default_growth_path, &default_table_growth).await;
    assert_eq!(execute(&standard, DEFAULT, default_growth_path).await, 0);

    let oversized_default_table =
        wat::parse_str(r#"(module (table 65537 funcref) (func (export "_start")))"#).unwrap();
    let default_initial_path = "/applications/executables/default-table-initial.wasm";
    write(default_initial_path, &oversized_default_table).await;
    assert_eq!(
        execute(&standard, DEFAULT, default_initial_path).await,
        REFUSED
    );

    // A module file above the source limit is refused before it is read.
    // The same file runs on a runner with the default limits.
    let mut large = growing_guest("1");
    append_custom_section(&mut large, SOURCE_LIMIT);
    assert!(large.len() > SOURCE_LIMIT);
    write("/applications/executables/limited-large.wasm", &large).await;
    assert_eq!(
        execute(
            &standard,
            LIMITED,
            "/applications/executables/limited-large.wasm"
        )
        .await,
        REFUSED
    );
    assert_eq!(
        execute(
            &standard,
            DEFAULT,
            "/applications/executables/limited-large.wasm"
        )
        .await,
        0
    );
}
