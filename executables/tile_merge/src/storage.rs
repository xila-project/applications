use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const HEADER: [u8; 4] = *b"XTM1";

pub fn read(path: &Path) -> u64 {
    read_record(File::open(path)).unwrap_or_default()
}

fn read_record(file: io::Result<File>) -> io::Result<u64> {
    let mut file = file?;
    let mut header = [0; HEADER.len()];
    let mut score = [0; size_of::<u64>()];
    file.read_exact(&mut header)?;
    file.read_exact(&mut score)?;
    if header != HEADER || file.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(u64::from_le_bytes(score))
}

pub fn write(path: &Path, score: u64) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(&HEADER)?;
    file.write_all(&score.to_le_bytes())?;
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process};

    #[test]
    fn only_a_complete_score_record_loads() {
        let directory = env::temp_dir().join(format!("xila-tile-merge-{}", process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("best.score");

        assert_eq!(read(&path), 0);
        write(&path, 4_294_967_296).unwrap();
        assert_eq!(read(&path), 4_294_967_296);

        let valid = fs::read(&path).unwrap();
        fs::write(&path, &valid[..11]).unwrap();
        assert_eq!(read(&path), 0);
        fs::write(&path, [valid.as_slice(), &[0]].concat()).unwrap();
        assert_eq!(read(&path), 0);
        fs::write(&path, b"FAIL00000000").unwrap();
        assert_eq!(read(&path), 0);
        assert!(write(&directory, 10).is_err());
        fs::remove_dir_all(directory).unwrap();
    }
}
