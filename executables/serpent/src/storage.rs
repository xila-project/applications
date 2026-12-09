use serpent::score;
use std::{
    fs,
    io::{self, Read, Write},
};

/// Return the path of the best score file in the application data directory.
#[cfg(target_arch = "wasm32")]
pub fn path() -> Option<String> {
    std::env::var("XILA_APPLICATION_DATA")
        .ok()
        .map(|directory| format!("{directory}/best_score.bin"))
}

/// Read the best score. A missing, unreadable or invalid file gives 0. The
/// read is bounded to one byte more than the file size.
pub fn load(path: &str) -> u32 {
    let mut bytes = Vec::with_capacity(score::FILE_SIZE + 1);
    let read = fs::File::open(path).and_then(|file| {
        file.take(score::FILE_SIZE as u64 + 1)
            .read_to_end(&mut bytes)
    });
    match read {
        Ok(_) => score::decode(&bytes),
        Err(_) => 0,
    }
}

pub fn save(path: &str, best: u32) -> io::Result<()> {
    // WASI has no rename and no sync adapter, so the file is written directly.
    // The file has eight bytes, and a torn write decodes as an invalid file.
    let mut file = fs::File::create(path)?;
    file.write_all(&score::encode(best))?;
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_invalid_files_give_zero_and_a_saved_score_is_read_back() {
        let directory = std::env::temp_dir().join(format!("xila-serpent-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("best_score.bin");
        let path = path.to_str().unwrap();
        assert_eq!(load(path), 0);
        save(path, 42).unwrap();
        assert_eq!(load(path), 42);
        fs::write(path, b"junk").unwrap();
        assert_eq!(load(path), 0);
        fs::write(path, [0u8; 4096]).unwrap();
        assert_eq!(load(path), 0);
        assert!(save(directory.join("missing/file").to_str().unwrap(), 1).is_err());
        fs::remove_dir_all(directory).unwrap();
    }
}
