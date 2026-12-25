//! Finding JPEG files.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

/// Every file under `path` that starts like a JPEG file, whatever its name, in
/// the order of their names.
pub fn jpegs(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    walk(path, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            walk(&entry?.path(), files)?;
        }
    } else {
        let mut start = Vec::new();
        fs::File::open(path)?.take(2).read_to_end(&mut start)?;
        if start == [0xFF, 0xD8] {
            files.push(path.to_path_buf());
        }
    }
    Ok(())
}
