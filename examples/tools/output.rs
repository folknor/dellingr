//! Destinations and the write-if-changed policy shared by the
//! `regenerate_*` maintenance examples.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Serialize cooperating writers from the first baseline read through
/// publication. Lock the parent as in scripts/write_if_changed.py because
/// replacing the file changes its inode. Closing the handle drops the lock.
pub(crate) struct Destination {
    path: PathBuf,
    _directory: File,
}

impl Destination {
    pub(crate) fn new(path: PathBuf) -> Self {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let directory = File::open(parent)
            .unwrap_or_else(|error| panic!("cannot open {}: {error}", parent.display()));
        directory
            .lock()
            .unwrap_or_else(|error| panic!("cannot lock {}: {error}", parent.display()));
        Self {
            path,
            _directory: directory,
        }
    }
}

impl AsRef<Path> for Destination {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for Destination {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn destination(tool: &str) -> Destination {
    #[expect(
        clippy::disallowed_methods,
        reason = "Host tool arguments select an output file, outside the deterministic VM."
    )]
    let mut args = std::env::args_os().skip(1);
    let output = args
        .next()
        .unwrap_or_else(|| panic!("usage: {tool} OUTPUT"));
    assert!(args.next().is_none(), "expected exactly one output path");
    Destination::new(PathBuf::from(output))
}

/// Write `bytes` to `output` only when its current contents differ, so an
/// unchanged regeneration leaves the file's timestamp alone, and report which.
pub(crate) fn write_changed(output: &Destination, bytes: &[u8]) {
    match publish(output, bytes) {
        Ok(true) => println!("wrote {}", output.display()),
        Ok(false) => println!("unchanged {}", output.display()),
        Err(error) => panic!("cannot regenerate {}: {error}", output.display()),
    }
}

fn publish(output: &Path, bytes: &[u8]) -> io::Result<bool> {
    let permissions = match output.symlink_metadata() {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(io::Error::other("expected a regular file"));
            }
            if fs::read(output)? == bytes {
                return Ok(false);
            }
            Some(metadata.permissions())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    let (sibling, mut file) = create_sibling(output)?;
    let written = write_sibling(&mut file, bytes, permissions);
    drop(file);
    let result = written.and_then(|()| fs::rename(&sibling, output));
    if result.is_err()
        && let Err(error) = fs::remove_file(&sibling)
    {
        eprintln!("cannot remove {}: {error}", sibling.display());
    }
    result.map(|()| true)
}

fn write_sibling(
    file: &mut File,
    bytes: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    file.write_all(bytes)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.sync_all()
}

fn create_sibling(output: &Path) -> io::Result<(PathBuf, File)> {
    let name = output.file_name().expect("a file destination has a name");
    let mut index = 0_u64;
    loop {
        let mut temporary = std::ffi::OsString::from(".");
        temporary.push(name);
        temporary.push(format!(".{index}"));
        let sibling = output.with_file_name(temporary);
        match File::create_new(&sibling) {
            Ok(file) => return Ok((sibling, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => index += 1,
            Err(error) => return Err(error),
        }
    }
}
