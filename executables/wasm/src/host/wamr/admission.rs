use alloc::string::ToString;
use wasmparser::{ExternalKind, Parser, Payload};

use crate::host::{
    LaunchOptions,
    error::{Error, Result},
    operations::memory_pages,
};

/// Apply the host's limits before WAMR instantiates or executes the module.
/// Returns the maximum number of memory pages and the size in bytes of the
/// linear memory block that WAMR reserves for them.
pub(super) fn memory_block(source: &[u8], options: LaunchOptions) -> Result<(u32, usize)> {
    let mut maximum_pages = 0;
    let mut bytes = 0;
    for payload in Parser::new(0).parse_all(source) {
        match payload.map_err(invalid_module)? {
            Payload::ImportSection(section) => {
                for import in section {
                    let import = import.map_err(invalid_module)?;
                    check_import(import.module, import.name, cfg!(feature = "graphics"))?;
                }
            }
            Payload::MemorySection(section) => {
                if section.count() > 1 {
                    return Err(Error::UnsupportedModule("multiple linear memories"));
                }
                for memory in section {
                    let memory = memory.map_err(invalid_module)?;
                    if memory.memory64 || memory.shared {
                        return Err(Error::UnsupportedModule("shared or 64-bit linear memory"));
                    }
                    let shift = memory.page_size_log2.unwrap_or(16);
                    if !matches!(shift, 0 | 16) {
                        return Err(Error::UnsupportedModule("linear memory page size"));
                    }
                    let page = 1u128 << shift;
                    // Allocation requests in this WAMR profile have a 32-bit size.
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
            Payload::TableSection(section) => {
                for table in section {
                    let table = table.map_err(invalid_module)?.ty;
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
            Payload::ExportSection(section) => {
                for export in section {
                    let export = export.map_err(invalid_module)?;
                    if export.kind == ExternalKind::Func
                        && matches!(export.name, "__post_instantiate" | "__wasm_call_ctors")
                    {
                        return Err(Error::UnsupportedModule("automatic initializer export"));
                    }
                }
            }
            Payload::StartSection { .. } => {
                return Err(Error::UnsupportedModule("automatic start function"));
            }
            _ => {}
        }
    }
    Ok((maximum_pages, bytes))
}

/// WAMR does not name an import that it cannot link. Say why for the graphics
/// import, which a graphical program needs and a board without a screen does
/// not have.
pub(super) fn check_import(module: &str, name: &str, graphics: bool) -> Result<()> {
    if !graphics && module == "host" && name == "xila_graphics_call_retry" {
        return Err(Error::UnsupportedModule(
            "it needs graphics, and this board has no graphics support",
        ));
    }
    Ok(())
}

fn invalid_module(error: wasmparser::BinaryReaderError) -> Error {
    Error::InvalidModule(error.to_string())
}
