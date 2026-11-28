//! Writing a file so a crash, a power cut or a full disk never leaves half of it behind.
//!
//! The new file is written beside the old one under another name, flushed to the disk, then
//! renamed over it. A rename is all or nothing, so after any interruption you have either the old
//! file whole or the new file whole.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Where the previous copy goes when a save keeps one: `model.barro` becomes `model.barro~`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push("~");
    path.with_file_name(name)
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// Runs `fill` on a writer for a temporary file, then puts that file at `path`. With `backup`,
/// the file that was there is kept as `path~` (a hard link, so it costs no copy and there's no
/// moment with neither file in place).
pub fn write(path: &Path, backup: bool, fill: impl FnOnce(&mut BufWriter<File>) -> Result<()>) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).with_context(|| format!("couldn't make the folder {}", dir.display()))?;
    }
    let tmp = temp_path(path);
    let done = (|| -> Result<()> {
        let file = File::create(&tmp).with_context(|| format!("couldn't create {}", tmp.display()))?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        fill(&mut w)?;
        w.flush()?;
        w.get_ref().sync_all().context("the disk didn't confirm the write")?;
        if backup && path.exists() {
            let bak = backup_path(path);
            let _ = fs::remove_file(&bak);
            if fs::hard_link(path, &bak).is_err() {
                let _ = fs::copy(path, &bak);
            }
        }
        fs::rename(&tmp, path).with_context(|| format!("couldn't put the new file at {}", path.display()))?;
        Ok(())
    })();
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
        return done;
    }
    // Make the rename itself survive a power cut. Best effort: not every system lets you open a folder.
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_temporary() {
        let dir = crate::io::tests::temp_dir("atomic");
        let path = dir.join("a.barro");
        write(&path, false, |w| Ok(w.write_all(b"old")?)).unwrap();
        let failed = write(&path, false, |w| {
            w.write_all(b"new but cut short")?;
            anyhow::bail!("disk full")
        });
        assert!(failed.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "the temporary file was left behind");
        write(&path, true, |w| Ok(w.write_all(b"newer")?)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"newer");
        assert_eq!(fs::read(backup_path(&path)).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }
}
