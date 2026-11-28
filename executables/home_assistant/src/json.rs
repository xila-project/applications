pub use wasm_response::json::{Kind, SliceSource, Source, push_string};

pub type Reader<S> = wasm_response::json::Reader<S, crate::error::Error>;
