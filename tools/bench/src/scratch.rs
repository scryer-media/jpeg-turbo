//! A folder for the files that encoders read and write.

use std::{
    collections::hash_map::RandomState,
    env,
    fs::{self, DirBuilder},
    hash::{BuildHasher, Hasher},
    io::ErrorKind,
    path::{Path, PathBuf},
    process,
};

/// How many names are tried.
const TRIES: usize = 16;

/// A folder that was not there before and that only this user can open. It is
/// removed with all that is in it when this is dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Result<Self, String> {
        // Each state has keys of its own, which the system's random numbers
        // begin.
        let name = || {
            let random = RandomState::new().build_hasher().finish();
            format!("jpeg-turbo-bench-{}-{random:016x}", process::id())
        };
        Self::create(&env::temp_dir(), (0..TRIES).map(|_| name()))
    }

    /// Takes the first of `names` that nothing in `parent` has, be it a folder, a
    /// file or a link.
    fn create(parent: &Path, names: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut builder = DirBuilder::new();
        // One that is there already is an error then.
        builder.recursive(false);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        for name in names {
            let path = parent.join(name);
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(format!("{}: {error}", path.display())),
            }
        }
        Err(format!("no new folder in {}", parent.display()))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_there_already_is_not_used() -> Result<(), String> {
        let parent = Scratch::new()?;
        let text = |error: std::io::Error| error.to_string();
        let taken = parent.path().join("taken");
        fs::create_dir(&taken).map_err(text)?;
        fs::write(taken.join("small.ppm"), "kept").map_err(text)?;
        let create = |names: &[&str]| {
            Scratch::create(parent.path(), names.iter().map(|&name| name.to_owned()))
        };
        assert!(create(&["taken"]).is_err());
        #[cfg(unix)]
        {
            // A link to nothing counts too.
            let nowhere = parent.path().join("nowhere");
            std::os::unix::fs::symlink(&nowhere, parent.path().join("link")).map_err(text)?;
            assert!(create(&["link"]).is_err());
            assert!(!nowhere.exists());
        }

        let fresh = create(&["taken", "fresh"])?;
        let path = parent.path().join("fresh");
        assert_eq!(fresh.path(), path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).map_err(text)?.permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        fs::write(path.join("out.jpg"), "gone").map_err(text)?;
        drop(fresh);
        assert!(!path.exists());
        assert_eq!(fs::read(taken.join("small.ppm")).map_err(text)?, b"kept");
        Ok(())
    }

    #[test]
    fn two_have_different_names() -> Result<(), String> {
        let (one, other) = (Scratch::new()?, Scratch::new()?);
        assert_ne!(one.path(), other.path());
        Ok(())
    }
}
