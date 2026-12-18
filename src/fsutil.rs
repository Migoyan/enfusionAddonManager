//! Folder operations missing from the standard library: recursive copy,
//! move across drives and total size.

use std::fs;
use std::io;
use std::path::Path;

/// Copies the folder `source` and all its content into `destination`, which
/// is created if needed. Returns the number of bytes copied.
///
/// Symbolic links are skipped; addons do not contain any.
///
/// # Errors
///
/// Returns the first I/O error encountered. Files copied before the error are
/// left in `destination`.
pub fn copy_dir(source: &Path, destination: &Path) -> io::Result<u64> {
    fs::create_dir_all(destination)?;
    let mut copied_bytes = 0;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copied_bytes += copy_dir(&from, &to)?;
        } else if file_type.is_file() {
            copied_bytes += fs::copy(&from, &to)?;
        }
    }
    Ok(copied_bytes)
}

/// Moves the folder `source` to `destination`.
///
/// On a single drive this is an instant rename. Windows cannot rename across
/// drives: in that case the folder is copied, then the original is deleted.
///
/// # Errors
///
/// Returns an error if the folder can be neither renamed nor copied. A failed
/// copy is cleaned up and leaves `source` untouched.
pub fn move_dir(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
            if let Err(copy_err) = copy_dir(source, destination) {
                // Best-effort cleanup: the copy error is the one worth reporting.
                let _ = fs::remove_dir_all(destination);
                return Err(copy_err);
            }
            fs::remove_dir_all(source)
        }
        Err(err) => Err(err),
    }
}

/// Returns the total size in bytes of the files inside `path`, subfolders
/// included.
///
/// # Errors
///
/// Returns an error if a folder or a file cannot be read.
pub fn dir_size(path: &Path) -> io::Result<u64> {
    let mut total_bytes = 0;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            total_bytes += dir_size(&entry.path())?;
        } else if file_type.is_file() {
            total_bytes += entry.metadata()?.len();
        }
    }
    Ok(total_bytes)
}

/// Formats a size in bytes for display, for example `1,4 Go`.
///
/// Uses French units and a decimal comma, like the rest of the interface.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["o", "Ko", "Mo", "Go", "To"];
    let mut size = bytes as f64;
    let mut unit_index = 0;
    while size >= 1024.0 && unit_index < UNITS.len() - 1 {
        size /= 1024.0;
        unit_index += 1;
    }
    if unit_index == 0 {
        format!("{bytes} o")
    } else {
        format!("{size:.1} {}", UNITS[unit_index]).replace('.', ",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates two files under `root`, one of them in a subfolder (8 bytes).
    fn create_sample_tree(root: &Path) {
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), "12345").unwrap();
        fs::write(root.join("sub").join("b.txt"), "678").unwrap();
    }

    #[test]
    fn copy_dir_copies_everything() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source = temp_dir.path().join("source");
        let destination = temp_dir.path().join("destination");
        create_sample_tree(&source);

        assert_eq!(copy_dir(&source, &destination).unwrap(), 8);
        assert_eq!(
            fs::read_to_string(destination.join("sub").join("b.txt")).unwrap(),
            "678"
        );
        assert_eq!(dir_size(&destination).unwrap(), 8);
    }

    /// Moves a folder from the system temporary folder to the `target` folder
    /// of the project. On the development machine they are on different
    /// drives (C: and H:), which exercises the copy-then-delete branch; on a
    /// single-drive machine this tests the plain rename.
    #[test]
    fn move_dir_works_across_drives() {
        let source_root = tempfile::tempdir().unwrap();
        let destination_root =
            tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/target")).unwrap();
        let source = source_root.path().join("addon");
        let destination = destination_root.path().join("addon");
        create_sample_tree(&source);

        move_dir(&source, &destination).unwrap();

        assert!(!source.exists());
        assert_eq!(
            fs::read_to_string(destination.join("a.txt")).unwrap(),
            "12345"
        );
    }

    #[test]
    fn human_size_formats() {
        assert_eq!(human_size(512), "512 o");
        assert_eq!(human_size(1536), "1,5 Ko");
        assert_eq!(human_size(6_345_000_000), "5,9 Go");
    }
}
