use std::fs::File;
use std::path::Path;

use crate::Result;

/// Held while the file `path` is compared and replaced, so that two programs cannot both replace what
/// they read. The lock is on the folder, which leaves no lock file behind and also covers a file that
/// does not exist yet. `None` where folders cannot be locked.
#[cfg(unix)]
pub fn lock_folder(path: &Path) -> Result<Option<File>> {
    use std::fs::TryLockError;
    use std::time::{Duration, Instant};

    /// How long to wait for another program that is saving in the same folder.
    const TIMEOUT: Duration = Duration::from_secs(5);

    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let folder = File::open(folder)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match folder.try_lock() {
            Ok(()) => return Ok(Some(folder)),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Err(TryLockError::WouldBlock) => {
                return Err(crate::PonteError::Document(format!(
                    "{}: another program is busy saving here; try again",
                    path.display()
                )));
            }
            // Some network drives cannot lock. Saving there works as it did without a lock.
            Err(TryLockError::Error(_)) => return Ok(None),
        }
    }
}

/// Folders cannot be locked like this elsewhere.
#[cfg(not(unix))]
pub fn lock_folder(_path: &Path) -> Result<Option<File>> {
    Ok(None)
}
