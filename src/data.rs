//! Personal data store: the private counterpart to `crate::config`.
//!
//! Everything under `$XDG_DATA_HOME/prog-rs` is user content (finances and any
//! future records). Rules of the house:
//! - it is never committed and never read by config/export machinery;
//! - it only leaves the machine via an explicit `export` the user triggers;
//! - sections will gain real file formats here as they mature — the directory
//!   itself is the format-agnostic unit that export/import operates on.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::Local;

use crate::paths;

/// The live (private) data directory.
pub fn dir() -> PathBuf {
    paths::data_dir()
}

/// Copy the whole data directory into `dest` (created if missing).
///
/// v1 exports as a plain directory tree; a single-file archive can replace
/// this later without changing call sites. `dest` must be new or empty so an
/// export never merges into files from an earlier one.
pub fn export(dest: &Path) -> Result<()> {
    if dest.starts_with(dir()) {
        bail!("export destination must not be inside the data directory");
    }
    prepare_empty_destination(dest)?;
    let src = dir();
    if !src.exists() {
        // Nothing collected yet; still hand over an empty, valid store.
        fs::create_dir_all(dest)
            .with_context(|| format!("creating {}", dest.display()))?;
        return Ok(());
    }
    copy_tree(&src, dest)
}

/// Refuse to write into existing files; clear an empty placeholder target
/// (some save dialogs create the file before the app writes it).
fn prepare_empty_destination(dest: &Path) -> Result<()> {
    let Ok(metadata) = fs::metadata(dest) else { return Ok(()) };
    if metadata.is_file() && metadata.len() == 0 {
        fs::remove_file(dest)
            .with_context(|| format!("clearing placeholder {}", dest.display()))?;
        return Ok(());
    }
    if metadata.is_dir() && fs::read_dir(dest)?.next().is_none() {
        return Ok(());
    }
    bail!(
        "export destination {} already exists; pick a new name",
        dest.display()
    )
}

/// Replace the live data directory with a copy of `src` (e.g. a previous
/// export). Imports are exact: the current store is moved aside to a
/// timestamped `prog-rs-backup-*` sibling first, so it stays recoverable.
///
/// Returns that backup directory, or `None` when there was nothing to back up.
pub fn import(src: &Path) -> Result<Option<PathBuf>> {
    import_into(src, &dir())
}

fn import_into(src: &Path, target: &Path) -> Result<Option<PathBuf>> {
    if !src.is_dir() {
        bail!("import source {} is not a directory", src.display());
    }
    if target.starts_with(src) {
        bail!("import source must not contain the data directory");
    }
    let backup = if target.exists() {
        let backup = backup_path(target);
        fs::rename(target, &backup)
            .with_context(|| format!("moving {} -> {}", target.display(), backup.display()))?;
        Some(backup)
    } else {
        None
    };
    if let Err(error) = copy_tree(src, target) {
        // Leave the app with its previous data rather than none of it.
        if let Some(backup) = &backup {
            let _ = fs::remove_dir_all(target);
            let _ = fs::rename(backup, target);
        }
        return Err(error);
    }
    Ok(backup)
}

/// A free sibling path next to `target`, stamped so repeated imports never
/// overwrite an earlier backup.
fn backup_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "prog-rs".to_owned());
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let mut candidate = parent.join(format!("{name}-backup-{stamp}"));
    let mut suffix = 2;
    while candidate.exists() {
        candidate = parent.join(format!("{name}-backup-{stamp}-{suffix}"));
        suffix += 1;
    }
    candidate
}

/// Recursive copy of a directory tree.
fn copy_tree(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    for entry in
        fs::read_dir(src).with_context(|| format!("reading {}", src.display()))?
    {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .with_context(|| format!("copying {} -> {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("progrs-data-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn copy_tree_handles_nesting() {
        let src = temp("src");
        fs::create_dir_all(src.join("finances/2026")).unwrap();
        fs::write(src.join("finances/2026/jan.csv"), "a,b").unwrap();
        fs::write(src.join("note.txt"), "hi").unwrap();

        let dest = temp("dest");
        copy_tree(&src, &dest).unwrap();

        assert_eq!(fs::read_to_string(dest.join("note.txt")).unwrap(), "hi");
        assert_eq!(
            fs::read_to_string(dest.join("finances/2026/jan.csv")).unwrap(),
            "a,b"
        );
        fs::remove_dir_all(&src).unwrap();
        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn export_refuses_dest_inside_data_dir() {
        let inside = dir().join("escape");
        assert!(export(&inside).is_err());
    }

    #[test]
    fn export_refuses_existing_destination() {
        let dest = temp("existing");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("old.txt"), "stale").unwrap();
        assert!(prepare_empty_destination(&dest).is_err());

        // An empty placeholder (some save dialogs create it) is fine.
        fs::remove_file(dest.join("old.txt")).unwrap();
        prepare_empty_destination(&dest).unwrap();

        let placeholder = temp("placeholder");
        fs::write(&placeholder, "").unwrap();
        prepare_empty_destination(&placeholder).unwrap();
        assert!(!placeholder.exists());

        fs::remove_dir_all(&dest).unwrap();
    }

    #[test]
    fn import_replaces_store_and_keeps_backup() {
        let target = temp("live");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("old.txt"), "old").unwrap();

        let src = temp("incoming");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("new.txt"), "new").unwrap();

        let backup = import_into(&src, &target).unwrap().expect("old store backed up");
        assert_eq!(fs::read_to_string(target.join("new.txt")).unwrap(), "new");
        assert!(!target.join("old.txt").exists(), "import must be exact");
        assert_eq!(fs::read_to_string(backup.join("old.txt")).unwrap(), "old");

        // A second import gets its own backup instead of clobbering the first.
        let second = import_into(&src, &target).unwrap().expect("old store backed up");
        assert_ne!(backup, second);
        assert!(backup.exists());

        fs::remove_dir_all(&target).unwrap();
        fs::remove_dir_all(&backup).unwrap();
        fs::remove_dir_all(&second).unwrap();
        fs::remove_dir_all(&src).unwrap();
    }

    #[test]
    fn import_refuses_source_containing_target() {
        let parent = temp("parent");
        let target = parent.join("prog-rs");
        fs::create_dir_all(&target).unwrap();
        assert!(import_into(&parent, &target).is_err());
        assert!(target.exists(), "refused import must not touch the store");
        fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn import_into_missing_target_has_no_backup() {
        let src = temp("fresh");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        let target = temp("absent-live");

        assert!(import_into(&src, &target).unwrap().is_none());
        assert_eq!(fs::read_to_string(target.join("a.txt")).unwrap(), "a");

        fs::remove_dir_all(&src).unwrap();
        fs::remove_dir_all(&target).unwrap();
    }
}
