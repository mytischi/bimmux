//! Replacing a file in one step, so that a failed or interrupted write never damages the previous version.

use bimmux_ir::errors::{CliError, EXIT_INTERNAL};
use std::collections::hash_map::RandomState;
use std::ffi::OsString;
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};

fn write_failed(path: &Path, what: &str, e: &io::Error) -> CliError {
    CliError::new(EXIT_INTERNAL, "WRITE_FAILED", format!("Failed {what} '{}': {e}", path.display()))
        .with_hint("Check output path permissions and disk space, and close the file in other programs.")
}

/// Removes the temporary file unless it has become the destination.
struct TempFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// New file next to `target`, named `.<file name>.<pid>.<random>.tmp`.
fn create_sibling_temp(target: &Path) -> io::Result<(TempFile, File)> {
    let file_name = target
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    loop {
        let random = RandomState::new().build_hasher().finish();
        let mut name = OsString::from(".");
        name.push(file_name);
        name.push(format!(".{}.{random:016x}.tmp", std::process::id()));
        let path = target.with_file_name(name);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((TempFile { path, keep: false }, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

/// Fills a temporary file next to `path` with `write`, then puts it in place of `path`. On any error the previous
/// file stays as it was and the temporary file is removed.
pub fn replace_file(path: &Path, write: impl FnOnce(&mut File) -> Result<(), CliError>) -> Result<(), CliError> {
    // A link keeps pointing to its file: the file behind it is replaced.
    let is_link = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let target = if is_link {
        fs::canonicalize(path).map_err(|e| write_failed(path, "resolving", &e))?
    } else {
        path.to_path_buf()
    };
    let previous = fs::metadata(&target).ok().map(|m| m.permissions());
    if previous.as_ref().is_some_and(|p| p.readonly()) {
        let e = io::Error::new(io::ErrorKind::PermissionDenied, "the file is read-only");
        return Err(write_failed(path, "replacing", &e));
    }

    let (mut temp, mut file) =
        create_sibling_temp(&target).map_err(|e| write_failed(path, "creating a temporary file for", &e))?;
    // The file handle must be closed before the temporary file is renamed or removed.
    let written = write(&mut file).and_then(|()| file.sync_all().map_err(|e| write_failed(path, "writing", &e)));
    drop(file);
    written?;

    #[cfg(unix)]
    if let Some(permissions) = previous {
        fs::set_permissions(&temp.path, permissions).map_err(|e| write_failed(path, "writing", &e))?;
    }
    // Replaces an existing file in one step on Windows too (`MOVEFILE_REPLACE_EXISTING`).
    fs::rename(&temp.path, &target).map_err(|e| write_failed(path, "replacing", &e))?;
    temp.keep = true;

    // Make the rename itself survive a power loss. Windows cannot open a folder this way.
    #[cfg(unix)]
    if let Some(dir) = target.parent() {
        let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bimcraft::{read_bimc_json, write_bimc_file};
    use serde_json::json;
    use std::io::Write;

    /// Empty folder of one test, removed at the end.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("bimmux_atomic_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn names(&self) -> Vec<String> {
            let entries = fs::read_dir(&self.0).unwrap();
            let mut names: Vec<String> =
                entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replaces_an_existing_bimc_and_leaves_no_temp_file() {
        let dir = TestDir::new("replace");
        let path = dir.0.join("house.bimc");
        for plain_json in [false, true] {
            for n in [1, 2] {
                let project = json!({ "uid": n, "elements": {} });
                write_bimc_file(&path, &project, plain_json).unwrap();
                assert_eq!(read_bimc_json(&path).unwrap(), project);
                assert_eq!(dir.names(), ["house.bimc"]);
            }
        }
    }

    #[test]
    fn failed_write_keeps_the_previous_file() {
        let dir = TestDir::new("fail");
        let path = dir.0.join("house.bimc");
        let project = json!({ "uid": 1, "elements": {} });
        write_bimc_file(&path, &project, false).unwrap();
        let before = fs::read(&path).unwrap();

        let err = replace_file(&path, |file| {
            file.write_all(b"half of the pro").unwrap();
            // The previous version is intact while the new one is being written.
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(dir.names().len(), 2);
            Err(write_failed(&path, "writing", &io::Error::other("disk full")))
        });
        assert!(err.is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(dir.names(), ["house.bimc"]);
    }

    #[test]
    fn failed_replacement_removes_the_temp_file() {
        let dir = TestDir::new("rename");
        // A folder with files in it cannot be replaced by a file.
        let path = dir.0.join("house.bimc");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside.txt"), "kept").unwrap();

        assert!(write_bimc_file(&path, &json!({ "uid": 1 }), false).is_err());
        assert_eq!(fs::read_to_string(path.join("inside.txt")).unwrap(), "kept");
        assert_eq!(dir.names(), ["house.bimc"]);
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn read_only_file_is_not_replaced() {
        let dir = TestDir::new("readonly");
        let path = dir.0.join("house.bimc");
        fs::write(&path, "kept").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();

        assert!(write_bimc_file(&path, &json!({ "uid": 1 }), false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "kept");
        assert_eq!(dir.names(), ["house.bimc"]);
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn link_and_file_mode_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TestDir::new("link");
        let (file, link) = (dir.0.join("house.bimc"), dir.0.join("link.bimc"));
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();

        write_bimc_file(&link, &json!({ "uid": 1 }), false).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(read_bimc_json(&file).unwrap()["uid"], 1);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o640);
    }
}
