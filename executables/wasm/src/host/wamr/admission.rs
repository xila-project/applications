use alloc::string::ToString;
use wasmparser::{ExternalKind, Parser, Payload};

use crate::host::{
    LaunchOptions,
    error::{Error, Result},
    limits::Limit,
};

/// Apply the host's limits before WAMR instantiates or executes the module.
pub(super) fn maximum_pages(source: &[u8], options: LaunchOptions) -> Result<u32> {
    let mut maximum_pages = 0;
    for payload in Parser::new(0).parse_all(source) {
        match payload.map_err(invalid_module)? {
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
                    let required = u128::from(memory.initial) * page;
                    // Allocation requests in this WAMR profile have a 32-bit size.
                    let limit = options.memory_limit.min(u32::MAX as usize);
                    if required > limit as u128 {
                        return Err(Limit::MemorySize {
                            required,
                            maximum: limit,
                        }
                        .into());
                    }
                    let maximum = memory.maximum.map(u128::from).unwrap_or_else(|| {
                        (required + options.memory_growth_allowance as u128) / page
                    });
                    maximum_pages = maximum.min(limit as u128 / page) as u32;
                    if maximum_pages == 0 && memory.maximum != Some(0) {
                        return Err(Error::UnsupportedModule("no whole linear memory page fits"));
                    }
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
    Ok(maximum_pages)
}

fn invalid_module(error: wasmparser::BinaryReaderError) -> Error {
    Error::InvalidModule(error.to_string())
}
