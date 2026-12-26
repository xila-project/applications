//! Back a guest's linear memory with one allocation for the lifetime of its store.

use alloc::{
    alloc::alloc_zeroed,
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::{alloc::Layout, ptr::NonNull, slice};
use wasmi::{Engine, Linker, Memory, MemoryType, Module, Store, errors::MemoryError};
use wasmparser::{Chunk, Parser, Payload};

use super::{
    error::{Error, Result},
    limits::Limit,
};

const IMPORT_MODULE: &str = "xila";
const IMPORT_FIELD: &str = "linear_memory";
const MEMORY_IMPORT_PREFIX_LENGTH: usize = IMPORT_MODULE.len() + IMPORT_FIELD.len() + 3;

// The import entry plus up to a section ID and two unsigned 32-bit LEB128 values.
// The memory type itself moves from the old section into the new import.
pub(super) const SOURCE_HEADROOM: usize = MEMORY_IMPORT_PREFIX_LENGTH + 11;

// Keep module compilation out of the launch future's poll function.
/// Wasmi 2.0.2 can use static storage only for a memory created by the host.
/// Move the guest's memory declaration to an import without changing its
/// type, index, exports, or data segments. Edit the source buffer in place.
/// The block never exceeds `memory_limit` bytes (see [`MemoryPlan::new`]).
#[inline(never)]
pub(super) fn compile(
    engine: &Engine,
    mut source: Vec<u8>,
    growth_allowance: usize,
    memory_limit: usize,
) -> Result<(Module, Option<MemoryPlan>, Option<String>)> {
    let initializer = export_initializer(engine, &mut source)?;
    let mut parser = Parser::new(0);
    let mut offset = 0;
    let mut import = None;
    let mut insert_at = 0;
    loop {
        let Chunk::Parsed { consumed, payload } = parser
            .parse(&source[offset..], true)
            .map_err(parser_error)?
        else {
            unreachable!("the full source is available");
        };
        let end = offset + consumed;
        match payload {
            Payload::ImportSection(section) => {
                import = Some((offset..section.original_position(), end, section.count()));
            }
            Payload::Version { .. } | Payload::TypeSection(_) => insert_at = end,
            Payload::MemorySection(section) if section.count() != 0 => {
                // Validate the original binary too. For example, moving the memory
                // could otherwise hide a duplicate or out-of-order section.
                if initializer.is_none() {
                    Module::validate(engine, &source)?;
                }
                let type_start = section.original_position();
                let memory = section.into_iter().next().unwrap().map_err(parser_error)?;
                let plan = MemoryPlan::new(memory, growth_allowance, memory_limit)?;
                let mut entry = Vec::with_capacity(MEMORY_IMPORT_PREFIX_LENGTH + end - type_start);
                for name in [IMPORT_MODULE, IMPORT_FIELD] {
                    entry.push(name.len() as u8);
                    entry.extend_from_slice(name.as_bytes());
                }
                entry.push(2); // memory import
                entry.extend_from_slice(&source[type_start..end]);

                source
                    .try_reserve_exact(SOURCE_HEADROOM)
                    .map_err(|_| memory_error(MemoryError::OutOfSystemMemory))?;
                drop(source.drain(offset..end));
                let (header_range, entries_end, count) =
                    import.unwrap_or((insert_at..insert_at, insert_at, 0));
                let entries_length = entries_end - header_range.end;
                let mut header = Vec::new();
                header.push(2); // import section
                let (encoded_count, count_length) = leb128fmt::encode_u32(count + 1).unwrap();
                let length = u32::try_from(count_length + entries_length + entry.len())
                    .map_err(|_| wasmi::Error::new("WebAssembly import section is too large"))?;
                let (encoded_length, length_length) = leb128fmt::encode_u32(length).unwrap();
                header.extend_from_slice(&encoded_length[..length_length]);
                header.extend_from_slice(&encoded_count[..count_length]);

                drop(source.splice(entries_end..entries_end, entry));
                drop(source.splice(header_range, header));
                return Ok((Module::new(engine, &source)?, Some(plan), initializer));
            }
            Payload::CodeSectionStart { .. } | Payload::End(_) => {
                return Ok((Module::new(engine, &source)?, None, initializer));
            }
            _ => {}
        }
        offset = end;
    }
}

/// Expose the start section as a normal function so its imports can suspend.
/// Validate first, because a start function has stricter type rules than an export.
fn export_initializer(engine: &Engine, source: &mut Vec<u8>) -> Result<Option<String>> {
    const PREFIX: &str = "\0xila.initializer.";
    let mut parser = Parser::new(0);
    let mut exports = None;
    let mut offset = 0;
    let (function, start_range) = loop {
        let Chunk::Parsed { consumed, payload } = parser
            .parse(&source[offset..], true)
            .map_err(parser_error)?
        else {
            unreachable!("the full source is available");
        };
        let end = offset + consumed;
        match payload {
            Payload::ExportSection(section) => {
                exports = Some((offset..section.original_position(), end, section));
            }
            Payload::StartSection { func, .. } => break (func, offset..end),
            Payload::CodeSectionStart { .. } | Payload::End(_) => return Ok(None),
            _ => {}
        }
        offset = end;
    };

    Module::validate(engine, source)?;
    let (header_range, entries_end, count) = if let Some((header, end, exports)) = &exports {
        (header.clone(), *end, exports.count())
    } else {
        (start_range.start..start_range.start, start_range.start, 0)
    };
    let mut occupied = Vec::new();
    if let Some((_, _, exports)) = exports {
        for export in exports {
            let export = export.map_err(parser_error)?;
            if let Some(suffix) = export.name.strip_prefix(PREFIX)
                && let Ok(number) = suffix.parse::<u32>()
            {
                occupied
                    .try_reserve(1)
                    .map_err(|_| memory_error(MemoryError::OutOfSystemMemory))?;
                occupied.push(number);
            }
        }
    }
    let number = first_free_number(&mut occupied);
    let name = format!("{PREFIX}{number}");
    let mut entry = Vec::new();
    entry.push(name.len() as u8);
    entry.extend_from_slice(name.as_bytes());
    entry.push(0); // function export
    let (index, index_length) = leb128fmt::encode_u32(function).unwrap();
    entry.extend_from_slice(&index[..index_length]);

    let (encoded_count, count_length) = leb128fmt::encode_u32(count + 1).unwrap();
    let length = u32::try_from(count_length + entries_end - header_range.end + entry.len())
        .map_err(|_| wasmi::Error::new("WebAssembly export section is too large"))?;
    let (encoded_length, length_length) = leb128fmt::encode_u32(length).unwrap();
    let mut header = Vec::new();
    header.push(7); // export section
    header.extend_from_slice(&encoded_length[..length_length]);
    header.extend_from_slice(&encoded_count[..count_length]);

    source
        .try_reserve_exact(entry.len() + header.len())
        .map_err(|_| memory_error(MemoryError::OutOfSystemMemory))?;
    drop(source.drain(start_range));
    drop(source.splice(entries_end..entries_end, entry));
    drop(source.splice(header_range, header));
    Ok(Some(name))
}

/// Return the smallest number that `numbers` does not contain. A module
/// chooses these numbers, so the search is linear (#766). A sort costs more
/// flash memory.
fn first_free_number(numbers: &mut [u32]) -> usize {
    // Move each number below the length to the index of the same value.
    // Each swap puts one more number at its index.
    for index in 0..numbers.len() {
        loop {
            let number = numbers[index];
            let target = number as usize;
            if target >= numbers.len() || numbers[target] == number {
                break;
            }
            numbers.swap(index, target);
        }
    }
    numbers
        .iter()
        .enumerate()
        .position(|(index, &number)| number as usize != index)
        .unwrap_or(numbers.len())
}

fn parser_error(error: wasmparser::BinaryReaderError) -> Error {
    wasmi::Error::new(error.to_string()).into()
}

fn memory_error(error: MemoryError) -> Error {
    wasmi::Error::from(error).into()
}

pub(super) struct MemoryPlan {
    memory_type: MemoryType,
    capacity: usize,
}

impl MemoryPlan {
    /// Size the block from the declaration and the board limit. The initial
    /// memory must fit in `memory_limit` bytes. The block is the declared
    /// maximum, or the initial memory plus `growth_allowance` without one,
    /// lowered to `memory_limit` bytes. The type's maximum follows the block,
    /// so `memory.grow` returns `-1` at the limit like at any maximum.
    fn new(
        memory: wasmparser::MemoryType,
        growth_allowance: usize,
        memory_limit: usize,
    ) -> Result<Self> {
        let page_size_log2 = memory.page_size_log2.unwrap_or(16) as u8;
        let page_size = 1u128 << page_size_log2;
        let address_space = 1u128 << if memory.memory64 { 64 } else { 32 };
        let maximum = super::operations::memory_pages(
            memory,
            page_size,
            memory_limit,
            growth_allowance,
            (address_space / page_size).min(address_space - 1),
        )?;
        let capacity = (maximum * page_size) as usize;
        let mut builder = MemoryType::builder();
        builder
            .min(memory.initial)
            .max(Some(maximum as u64))
            .memory64(memory.memory64)
            .page_size_log2(page_size_log2);
        let memory_type = builder.build().map_err(memory_error)?;
        Ok(Self {
            memory_type,
            capacity,
        })
    }
}

/// Declare the buffer before the store so it outlives every Wasmi memory handle.
pub(super) struct MemoryBuffer {
    bytes: NonNull<[u8]>,
    memory_type: MemoryType,
}

impl MemoryBuffer {
    pub(super) fn allocate(plan: MemoryPlan) -> Result<Self> {
        let out_of_memory = || Limit::OutOfMemory {
            bytes: plan.capacity,
        };
        let layout = Layout::array::<u8>(plan.capacity).map_err(|_| out_of_memory())?;
        let pointer = if layout.size() == 0 {
            NonNull::dangling()
        } else {
            // SAFETY: The layout has a nonzero size. The global allocator
            // prefers PSRAM for large blocks on Espressif boards that have it.
            NonNull::new(unsafe { alloc_zeroed(layout) }).ok_or_else(out_of_memory)?
        };
        Ok(Self {
            bytes: NonNull::slice_from_raw_parts(pointer, layout.size()),
            memory_type: plan.memory_type,
        })
    }

    /// # Safety
    ///
    /// Call once per buffer. Drop the store and linker before dropping the buffer.
    pub(super) unsafe fn link<T>(
        &mut self,
        store: &mut Store<T>,
        linker: &mut Linker<T>,
    ) -> Result<()> {
        // SAFETY: The allocation is initialized and exclusive. Wasmi keeps
        // its raw pointer in the store and does not free the allocation.
        let bytes = unsafe {
            slice::from_raw_parts_mut(self.bytes.cast::<u8>().as_ptr(), self.bytes.len())
        };
        let memory = Memory::new_static(store, self.memory_type, bytes)?;
        linker.define(IMPORT_MODULE, IMPORT_FIELD, memory)?;
        Ok(())
    }
}

impl Drop for MemoryBuffer {
    fn drop(&mut self) {
        // SAFETY: Allocation used the global allocator and the layout of the
        // slice. The caller has dropped the store, so no access can overlap.
        drop(unsafe { Box::from_raw(self.bytes.as_ptr()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{Translation, engine_configuration};
    use alloc::format;

    fn check_growth(
        declaration: &str,
        allowance: usize,
        initial: i32,
        growth: i32,
        capacity: usize,
        with_import: bool,
        memory_limit: usize,
    ) {
        let import = if with_import {
            r#"(import "host" "called" (func $called)) (start $called)"#
        } else {
            ""
        };
        let source = wat::parse_str(format!(
            r#"(module {import}
                (memory (export "memory") {declaration})
                (data (i32.const 0) "x")
                (func (export "grow") (param i32) (result i32)
                    local.get 0 memory.grow))"#
        ))
        .unwrap();
        for translation in [Translation::Eager, Translation::Lazy] {
            let engine = Engine::new(&engine_configuration(translation));
            let (module, plan, initializer) =
                compile(&engine, source.clone(), allowance, memory_limit).unwrap();
            let mut buffer = MemoryBuffer::allocate(plan.unwrap()).unwrap();
            assert_eq!(buffer.bytes.len(), capacity);
            let mut store = Store::new(&engine, false);
            let mut linker = Linker::new(&engine);
            if with_import {
                linker
                    .func_wrap("host", "called", |mut caller: wasmi::Caller<'_, bool>| {
                        *caller.data_mut() = true;
                    })
                    .unwrap();
            }
            // SAFETY: Link once. The store and linker drop before the buffer.
            unsafe { buffer.link(&mut store, &mut linker) }.unwrap();
            store.set_fuel(10_000).unwrap();
            let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
            if let Some(initializer) = initializer {
                instance
                    .get_typed_func::<(), ()>(&store, &initializer)
                    .unwrap()
                    .call(&mut store, ())
                    .unwrap();
            }
            assert_eq!(*store.data(), with_import);
            let memory = instance.get_memory(&store, "memory").unwrap();
            let grow = instance.get_typed_func::<i32, i32>(&store, "grow").unwrap();
            let pointer = memory.data(&store).as_ptr();
            assert_eq!(memory.size(&store), initial as u64);
            assert_eq!(grow.call(&mut store, growth).unwrap(), initial);
            assert_eq!(grow.call(&mut store, 1).unwrap(), -1);
            assert_eq!(memory.size(&store), (initial + growth) as u64);
            let data = memory.data(&store);
            assert_eq!(data.as_ptr(), pointer);
            assert_eq!(data[0], b'x');
            assert!(data[1..].iter().all(|&byte| byte == 0));
        }
    }

    #[test]
    fn initializer_takes_the_first_free_number() {
        let engine = Engine::new(&engine_configuration(Translation::Eager));
        // Every number below 5000 except 4321, from the highest. `01` is
        // another name for the number of `1`. Two numbers are far above the
        // count of exports.
        let exports: String = (0..5000)
            .rev()
            .filter(|&number| number != 4321)
            .map(|number| format!(r#"(export "\00xila.initializer.{number}" (func $start))"#))
            .collect();
        let mut source = wat::parse_str(format!(
            r#"(module (func $start) (start $start) {exports}
                (export "\00xila.initializer.01" (func $start))
                (export "\00xila.initializer.9000" (func $start))
                (export "\00xila.initializer.4294967295" (func $start)))"#
        ))
        .unwrap();
        let name = export_initializer(&engine, &mut source).unwrap().unwrap();
        assert_eq!(name, "\0xila.initializer.4321");
        Module::new(&engine, &source).unwrap();
    }

    #[test]
    fn declared_maximum_sets_the_exact_capacity() {
        check_growth("12 16 (pagesize 1)", 64 * 1024, 12, 4, 16, true, usize::MAX);
    }

    #[test]
    fn no_maximum_uses_the_allowance_in_bytes() {
        check_growth("12 (pagesize 1)", 20, 12, 20, 32, false, usize::MAX);
        check_growth("1", 65_537, 1, 1, 131_072, true, usize::MAX);
    }

    #[test]
    fn memory_limit_lowers_the_block_below_a_declared_maximum() {
        check_growth("12 16 (pagesize 1)", 64 * 1024, 12, 2, 14, true, 14);
        // A limit that is not a whole number of pages keeps whole pages only.
        check_growth("1 4", 0, 1, 1, 131_072, false, 196_607);
    }

    #[test]
    fn memory_limit_lowers_the_allowance() {
        check_growth("12 (pagesize 1)", 20, 12, 8, 20, false, 20);
    }

    #[test]
    fn initial_memory_above_the_limit_is_refused_before_compilation() {
        let engine = Engine::new(&engine_configuration(Translation::Eager));
        for declaration in ["1", "1 4", "65536 (pagesize 1)"] {
            let source = wat::parse_str(format!(
                r#"(module (memory (export "memory") {declaration}))"#
            ))
            .unwrap();
            let error = compile(&engine, source, 0, 65_535).err().unwrap();
            assert!(
                matches!(
                    error,
                    Error::Limit(Limit::MemorySize {
                        required: 65_536,
                        maximum: 65_535
                    })
                ),
                "{declaration}"
            );
        }
    }

    #[test]
    fn memory_is_optional_and_invalid_section_order_is_rejected() {
        let engine = Engine::new(&engine_configuration(Translation::Eager));
        let no_memory = wat::parse_str(r#"(module (func (export "_start")))"#).unwrap();
        assert!(
            compile(&engine, no_memory, 0, usize::MAX)
                .unwrap()
                .1
                .is_none()
        );

        let mut invalid = wat::parse_str(r#"(module (func (export "_start")))"#).unwrap();
        // An out-of-order memory section after the code section.
        invalid.extend_from_slice(&[5, 3, 1, 0, 0]);
        assert!(compile(&engine, invalid, 0, usize::MAX).is_err());

        let mut invalid = wat::parse_str(r#"(module (memory (export "memory") 0))"#).unwrap();
        // Duplicate, empty memory section after the export section.
        invalid.extend_from_slice(&[5, 1, 0]);
        assert!(compile(&engine, invalid, 0, usize::MAX).is_err());
    }
}
