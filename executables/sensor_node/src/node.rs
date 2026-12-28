//! The device nodes.

use std::{
    fs::{File, OpenOptions},
    io,
};

/// Opens a node to configure and use it.
pub fn open(path: &str) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}
