use crate::model::{Code, Fault, Result};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

pub struct AtomicFile {
    file: Option<File>,
    temporary: PathBuf,
    destination: PathBuf,
}

impl AtomicFile {
    pub fn create(destination: impl AsRef<Path>) -> Result<Self> {
        let destination = destination.as_ref();
        let name = destination
            .file_name()
            .ok_or_else(|| Fault::new(Code::Publication, "destination must name a regular file"))?;
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if parent.is_dir() {
            return Self::allocate(parent, name, destination);
        }
        Err(Fault::new(
            Code::Publication,
            format!("destination directory does not exist: {}", parent.display()),
        ))
    }

    fn allocate(parent: &Path, name: &std::ffi::OsStr, destination: &Path) -> Result<Self> {
        for _ in 0..128 {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let mut temporary = OsString::from(".shardstencil-");
            temporary.push(format!("{}-{serial}-", std::process::id()));
            temporary.push(name);
            temporary.push(".tmp");
            let path = parent.join(temporary);
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        file: Some(file),
                        temporary: path,
                        destination: destination.to_path_buf(),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(Fault::new(Code::Publication, error.to_string())),
            }
        }
        Err(Fault::new(Code::Publication, "temporary names exhausted"))
    }

    pub fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("private publication file")
    }

    pub fn publish(mut self) -> Result<()> {
        let file = self.file.take().expect("private publication file");
        file.sync_all()?;
        drop(file);
        fs::hard_link(&self.temporary, &self.destination).map_err(|error| {
            let context = if error.kind() == io::ErrorKind::AlreadyExists {
                "destination already exists"
            } else {
                "could not publish output"
            };
            Fault::new(
                Code::Publication,
                format!("{context} ({}): {error}", self.destination.display()),
            )
        })
    }
}

impl Drop for AtomicFile {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.temporary);
    }
}
