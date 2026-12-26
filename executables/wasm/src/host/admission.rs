//! The modules that a runner accepts. Every engine uses this check, so a module
//! that starts on a computer also starts on a board.

use alloc::string::ToString;
use wasmparser::{
    BinaryReader, Export, ExternalKind, FromReader, Import, MemoryType, SectionLimited, TableType,
};

use crate::host::{
    LaunchOptions,
    error::{Error, Result},
    operations::memory_pages,
};

/// The magic number and the version of a core module.
const HEADER: &[u8] = b"\0asm\x01\0\0\0";

// Section identifiers of the WebAssembly binary format.
const IMPORT_SECTION: u8 = 2;
const TABLE_SECTION: u8 = 4;
const MEMORY_SECTION: u8 = 5;
const EXPORT_SECTION: u8 = 7;
const START_SECTION: u8 = 8;

const SECTION_TOO_LONG: &str = "a section is longer than the module";

/// Apply the host's limits before an engine instantiates or executes the module.
/// Returns the maximum number of memory pages and the size in bytes of the
/// linear memory block for them. `memory64` says whether the engine runs
/// 64-bit linear memory.
///
/// This check reads only the sections that it needs. The engine validates the
/// complete module when it loads it, also the order of the sections, that each
/// occurs one time, the names of the custom sections and the size of each
/// function body. `wasmparser::Parser` and `wasmparser::Table` are not
/// used: they link the decoder of all sections and of all operators, which
/// nothing else needs in a build with WAMR (xila-project/applications#397).
pub(super) fn check(source: &[u8], options: LaunchOptions, memory64: bool) -> Result<(u32, usize)> {
    let mut maximum_pages = 0;
    let mut bytes = 0;
    let mut reader = BinaryReader::new(source, 0);
    if reader.read_bytes(HEADER.len()).map_err(invalid_module)? != HEADER {
        return Err(Error::InvalidModule(
            "not a WebAssembly module of version 1".to_string(),
        ));
    }
    while !reader.eof() {
        let identifier = reader.read_u8().map_err(invalid_module)?;
        let contents = section_contents(&mut reader)?;
        match identifier {
            IMPORT_SECTION => {
                for import in entries::<Import>(contents)? {
                    let import = import.map_err(invalid_module)?;
                    check_import(import.module, import.name, cfg!(feature = "graphics"))?;
                }
            }
            MEMORY_SECTION => {
                let section = entries::<MemoryType>(contents)?;
                if section.count() > 1 {
                    return Err(Error::UnsupportedModule("multiple linear memories"));
                }
                for memory in section {
                    let memory = memory.map_err(invalid_module)?;
                    if (memory.memory64 && !memory64) || memory.shared {
                        return Err(Error::UnsupportedModule("shared or 64-bit linear memory"));
                    }
                    let shift = memory.page_size_log2.unwrap_or(16);
                    if !matches!(shift, 0 | 16) {
                        return Err(Error::UnsupportedModule("linear memory page size"));
                    }
                    let page = 1u128 << shift;
                    // Allocation requests of the WAMR profile have a 32-bit size.
                    maximum_pages = memory_pages(
                        memory,
                        page,
                        options.memory_limit.min(u32::MAX as usize),
                        options.memory_growth_allowance,
                        u128::from(u32::MAX),
                    )? as u32;
                    if maximum_pages == 0 && memory.maximum != Some(0) {
                        return Err(Error::UnsupportedModule("no whole linear memory page fits"));
                    }
                    // The memory limit bounds the block, so it has a 32-bit size.
                    bytes = (u128::from(maximum_pages) * page) as usize;
                }
            }
            // A table with an initializer expression starts with a byte that is
            // not a reference type, so this refuses it. Both engines refuse it too.
            TABLE_SECTION => {
                for table in entries::<TableType>(contents)? {
                    let table = table.map_err(invalid_module)?;
                    if table
                        .maximum
                        .is_none_or(|maximum| maximum > options.table_element_limit as u64)
                    {
                        return Err(Error::UnsupportedModule(
                            "table without a maximum within the board limit",
                        ));
                    }
                }
            }
            EXPORT_SECTION => {
                for export in entries::<Export>(contents)? {
                    let export = export.map_err(invalid_module)?;
                    if export.kind == ExternalKind::Func
                        && matches!(export.name, "__post_instantiate" | "__wasm_call_ctors")
                    {
                        return Err(Error::UnsupportedModule("automatic initializer export"));
                    }
                }
            }
            START_SECTION => {
                return Err(Error::UnsupportedModule("automatic start function"));
            }
            _ => {}
        }
    }
    Ok((maximum_pages, bytes))
}

/// The contents of the section whose length comes next.
///
/// `BinaryReader::read_reader` of `wasmparser` 0.228 adds the length to its
/// position without an overflow check. With a 32-bit `usize`, a length near
/// 2^32 passes its comparison and then causes a panic.
fn section_contents<'a>(reader: &mut BinaryReader<'a>) -> Result<BinaryReader<'a>> {
    let length = reader.read_var_u32().map_err(invalid_module)? as usize;
    if length > reader.bytes_remaining() {
        return Err(Error::InvalidModule(SECTION_TOO_LONG.to_string()));
    }
    let start = reader.original_position();
    let contents = reader.read_bytes(length).map_err(invalid_module)?;
    Ok(BinaryReader::new(contents, start))
}

/// The entries of a section that holds a vector.
fn entries<'a, T: FromReader<'a>>(contents: BinaryReader<'a>) -> Result<SectionLimited<'a, T>> {
    SectionLimited::new(contents).map_err(invalid_module)
}

/// WAMR does not name an import that it cannot link. Say why for the graphics
/// import, which a graphical program needs and a board without a screen does
/// not have.
pub(super) fn check_import(module: &str, name: &str, graphics: bool) -> Result<()> {
    if !graphics && module == "xila_v1" && name == "graphics_call" {
        return Err(Error::UnsupportedModule(
            "it needs graphics, and this board has no graphics support",
        ));
    }
    Ok(())
}

fn invalid_module(error: wasmparser::BinaryReaderError) -> Error {
    Error::InvalidModule(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const OPTIONS: LaunchOptions = LaunchOptions::with_limits(64 * 1024, 128 * 1024, 16 * 1024, 4);

    const TYPE: &[u8] = &[1, 4, 1, 0x60, 0, 0];
    const FUNCTION: &[u8] = &[3, 2, 1, 0];
    const CODE: &[u8] = &[10, 4, 1, 2, 0, 0x0b];
    /// The function body is one byte shorter than its size.
    const CODE_WITH_A_WRONG_SIZE: &[u8] = &[10, 4, 1, 3, 0, 0x0b];
    /// The name is longer than the section.
    const CUSTOM_WITH_A_LONG_NAME: &[u8] = &[0, 2, 2, b'a'];
    /// The name is not UTF-8.
    const CUSTOM_WITH_A_WRONG_NAME: &[u8] = &[0, 2, 1, 0xff];
    const TABLE: &[u8] = &[4, 5, 1, 0x70, 1, 1, 1];
    /// `(table 1 1 funcref (ref.null func))`
    const TABLE_WITH_INITIALIZER: &[u8] = &[4, 10, 1, 0x40, 0, 0x70, 1, 1, 1, 0xd0, 0x70, 0x0b];
    const MEMORY: &[u8] = &[5, 4, 1, 1, 1, 1];
    const TWO_MEMORIES: &[u8] = &[5, 7, 2, 1, 1, 1, 1, 1, 1];

    fn module(sections: &[&[u8]]) -> Vec<u8> {
        [HEADER, &sections.concat()].concat()
    }

    fn check_module(source: &[u8]) -> Result<(u32, usize)> {
        check(source, OPTIONS, false)
    }

    /// Says for each engine of this build if it loads the module without the check.
    fn engines_that_load(source: &[u8]) -> Vec<bool> {
        let mut results = Vec::new();
        #[cfg(feature = "engine_wasmi")]
        {
            use crate::host::{Translation, engine_configuration};
            let engine = wasmi::Engine::new(&engine_configuration(Translation::DEFAULT));
            results.push(wasmi::Module::new(&engine, source).is_ok());
        }
        #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
        {
            let runtime = wamr_rust_sdk::interpreter::Runtime::<()>::new(&[]).unwrap();
            results.push(runtime.load(source.to_vec()).is_ok());
        }
        results
    }

    #[test]
    fn the_same_modules_are_refused_for_every_engine() {
        for (text, reason) in [
            ("(module (func $start) (start $start))", "start function"),
            (
                r#"(module (func (export "__wasm_call_ctors")))"#,
                "initializer export",
            ),
            ("(module (table 1 funcref))", "table without a maximum"),
            ("(module (table 1 5 funcref))", "table without a maximum"),
            (
                "(module (table 1 1 funcref) (table 1 funcref))",
                "table without a maximum",
            ),
            ("(module (memory 1 1) (memory 1 1))", "multiple linear"),
            ("(module (memory 1 1 shared))", "shared or 64-bit"),
            // No whole page fits the growth allowance (applications#767).
            ("(module (memory 0))", "no whole linear memory page"),
        ] {
            let refusal = check_module(&wat::parse_str(text).unwrap());
            assert!(
                matches!(&refusal, Err(Error::UnsupportedModule(message)) if message.contains(reason)),
                "{text}: {refusal:?}"
            );
        }
        let source = wat::parse_str("(module (memory i64 1 1))").unwrap();
        assert!(check(&source, OPTIONS, false).is_err());
        assert!(check(&source, OPTIONS, true).is_ok());
    }

    /// The check does not read the order of the sections, the size of a function
    /// body or the name of a custom section. Each engine refuses these modules.
    #[test]
    fn each_engine_refuses_what_the_check_does_not_read() {
        let source = module(&[TYPE, FUNCTION, TABLE, MEMORY, CODE]);
        assert_eq!(check_module(&source).unwrap(), (1, 65_536));
        assert!(engines_that_load(&source).iter().all(|loads| *loads));

        for sections in [
            &[MEMORY, MEMORY][..],
            &[TABLE, TABLE],
            &[TYPE, TYPE],
            &[MEMORY, TABLE],
            &[MEMORY, TYPE],
            &[TYPE, FUNCTION, CODE_WITH_A_WRONG_SIZE],
            &[CUSTOM_WITH_A_LONG_NAME],
            &[CUSTOM_WITH_A_WRONG_NAME],
        ] {
            let source = module(sections);
            assert!(check_module(&source).is_ok(), "{sections:?}");
            let engines = engines_that_load(&source);
            assert!(
                engines.iter().all(|loads| !loads),
                "{sections:?}: {engines:?}"
            );
        }
    }

    /// The engines also refuse these modules, so the check hides no difference.
    #[test]
    fn the_check_and_each_engine_refuse_the_same_declarations() {
        let source = module(&[TWO_MEMORIES]);
        assert!(matches!(
            check_module(&source),
            Err(Error::UnsupportedModule("multiple linear memories"))
        ));
        assert!(engines_that_load(&source).iter().all(|loads| !loads));

        let source = module(&[TABLE_WITH_INITIALIZER]);
        assert!(matches!(
            check_module(&source),
            Err(Error::InvalidModule(_))
        ));
        assert!(engines_that_load(&source).iter().all(|loads| !loads));
    }

    /// The text of the error shows on a 64-bit computer that the comparison of
    /// the check refused the length. On a 32-bit target, the comparison of
    /// `wasmparser` accepts the largest lengths and then causes a panic.
    #[test]
    fn a_section_longer_than_the_module_is_refused_before_it_is_read() {
        for sections in [&[][..], &[MEMORY]] {
            // Each length needs five bytes. The largest lengths come first: on a
            // 32-bit target, their sum with the position is in the module again.
            for length in (u32::MAX - 32..=u32::MAX).rev().chain([1 << 31, 1 << 28]) {
                let mut source = module(sections);
                source.push(MEMORY_SECTION);
                for shift in [0, 7, 14, 21] {
                    source.push((length >> shift) as u8 | 0x80);
                }
                source.push((length >> 28) as u8);
                let refusal = check_module(&source);
                assert!(
                    matches!(&refusal, Err(Error::InvalidModule(message)) if message == SECTION_TOO_LONG),
                    "{length:#x}: {refusal:?}"
                );
            }
        }
    }

    /// The bytes come from a guest, so no input may cause a panic.
    #[test]
    fn a_damaged_module_does_not_cause_a_panic() {
        let source = wat::parse_str(
            r#"(module
                (import "xila_v1" "task_metrics" (func (param i32 i32) (result i32)))
                (table 1 4 funcref)
                (memory 1 1)
                (func (export "_start"))
                (data (i32.const 0) "text"))"#,
        )
        .unwrap();
        assert_eq!(check_module(&source).unwrap(), (1, 65_536));
        for length in 0..source.len() {
            let result = check_module(&source[..length]);
            assert!(length >= HEADER.len() || matches!(result, Err(Error::InvalidModule(_))));
        }
        for index in 0..source.len() {
            for bit in 0..8 {
                let mut damaged = source.clone();
                damaged[index] ^= 1 << bit;
                let result = check_module(&damaged);
                assert!(index >= HEADER.len() || matches!(result, Err(Error::InvalidModule(_))));
            }
        }
    }
}
