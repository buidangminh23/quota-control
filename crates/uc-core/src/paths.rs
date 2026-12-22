//! Where Quota Control keeps its files on each platform.
//!
//! | Purpose | Windows | Linux | macOS |
//! |---|---|---|---|
//! | settings, layout | `%APPDATA%\UsageControl` | `$XDG_CONFIG_HOME/usage-control` | `~/Library/Application Support/usage-control` |
//! | caches (snapshots, log scans, pricing) | `%LOCALAPPDATA%\UsageControl\Cache` | `$XDG_CACHE_HOME/usage-control` | `~/Library/Caches/usage-control` |
//! | log file | `%LOCALAPPDATA%\UsageControl\Logs` | `$XDG_STATE_HOME/usage-control` | `~/Library/Logs/usage-control` |
//! | user config (proxy) | `~/.usage-control/config.json` | `~/.usage-control/config.json` | `~/.usage-control/config.json` |
//! | `usagectl` on PATH | `%LOCALAPPDATA%\UsageControl\bin` | `~/.local/bin` | `~/.local/bin` |
//!
//! `USAGE_CONTROL_HOME` redirects everything under one directory (tests, portable installs).

use std::path::PathBuf;

pub const APP_DIR_WINDOWS: &str = "UsageControl";
pub const APP_DIR_UNIX: &str = "usage-control";
pub const HOME_OVERRIDE_ENV: &str = "USAGE_CONTROL_HOME";

fn override_root() -> Option<PathBuf> {
    std::env::var_os(HOME_OVERRIDE_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The user's home directory. Providers resolve their credential files relative to it.
pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("config");
    }
    if cfg!(windows) {
        dirs::config_dir()
            .unwrap_or_else(home_dir)
            .join(APP_DIR_WINDOWS)
    } else {
        dirs::config_dir()
            .unwrap_or_else(|| home_dir().join(".config"))
            .join(APP_DIR_UNIX)
    }
}

pub fn cache_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("cache");
    }
    if cfg!(windows) {
        dirs::data_local_dir()
            .unwrap_or_else(home_dir)
            .join(APP_DIR_WINDOWS)
            .join("Cache")
    } else {
        dirs::cache_dir()
            .unwrap_or_else(|| home_dir().join(".cache"))
            .join(APP_DIR_UNIX)
    }
}

pub fn log_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("logs");
    }
    if cfg!(windows) {
        dirs::data_local_dir()
            .unwrap_or_else(home_dir)
            .join(APP_DIR_WINDOWS)
            .join("Logs")
    } else if cfg!(target_os = "macos") {
        home_dir().join("Library").join("Logs").join(APP_DIR_UNIX)
    } else {
        dirs::state_dir()
            .unwrap_or_else(|| home_dir().join(".local").join("state"))
            .join(APP_DIR_UNIX)
    }
}

pub const LOG_FILE_PREFIX: &str = "UsageControl";
pub const LOG_FILE_SUFFIX: &str = "log";
pub const LOG_FILES_KEPT: usize = 7;

pub fn log_file() -> PathBuf {
    log_dir().join(log_file_name(chrono::Utc::now().date_naive()))
}

fn log_file_name(day: chrono::NaiveDate) -> String {
    format!(
        "{LOG_FILE_PREFIX}.{}.{LOG_FILE_SUFFIX}",
        day.format("%Y-%m-%d")
    )
}

/// Where Settings puts the `usagectl` command so terminals find it.
pub fn bin_dir() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("bin");
    }
    if cfg!(windows) {
        dirs::data_local_dir()
            .unwrap_or_else(home_dir)
            .join(APP_DIR_WINDOWS)
            .join("bin")
    } else {
        home_dir().join(".local").join("bin")
    }
}

/// `~/.usage-control/config.json`: the hand-edited user config (proxy), like upstream's
/// `~/.openusage/config.json`.
pub fn user_config_file() -> PathBuf {
    if let Some(root) = override_root() {
        return root.join("user").join("config.json");
    }
    home_dir().join(".usage-control").join("config.json")
}

/// Expand a leading `~` or `~/` to the home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return home_dir();
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(path)
}

/// Read an environment variable, treating empty values as unset.
pub fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(|value| expand_tilde(&value.to_string_lossy()))
}

fn create_private_dirs(path: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Write `bytes` to `path` atomically: temp file in the same directory, flushed, then renamed.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("path has no parent directory"))?;
    create_private_dirs(parent)?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let (temp, mut file) = loop {
        let sequence = NEXT_WRITE.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(
            ".{file_name}.{}.{sequence}.tmp",
            std::process::id()
        ));
        match options.open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Whether a component of a private document's path is a link that could redirect it. Above the
/// document, links that belong to the operating system pass: only root can create a symlink owned
/// by root, as macOS's `/var` and the `/home` of some Linux distributions are.
pub fn is_unsafe_link(metadata: &std::fs::Metadata, is_document: bool) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.file_type().is_symlink() && (is_document || metadata.uid() != 0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = is_document;
        metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
    }
}

pub fn lock_documents(root: &std::path::Path) -> std::io::Result<std::fs::File> {
    create_private_dirs(root)?;
    let path = root.join("documents.lock");
    for ancestor in path.ancestors() {
        if std::fs::symlink_metadata(ancestor)
            .is_ok_and(|metadata| is_unsafe_link(&metadata, ancestor == path))
        {
            return Err(std::io::Error::other("Unsafe document lock path"));
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    file.lock()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_to_home() {
        assert_eq!(expand_tilde("~/.claude"), home_dir().join(".claude"));
        assert_eq!(expand_tilde("/etc/hosts"), PathBuf::from("/etc/hosts"));
    }

    #[test]
    #[cfg(unix)]
    fn document_files_and_new_parent_directories_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let documents = dir.path().join("documents");
        let locks = dir.path().join("locks");
        let file = documents.join("nested").join("data");
        write_atomic(&file, b"data").unwrap();
        let _lock = lock_documents(&locks).unwrap();
        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&locks.join("documents.lock")), 0o600);
        for folder in [&documents, file.parent().unwrap(), &locks] {
            assert_eq!(mode(folder), 0o700);
        }
    }

    #[test]
    #[cfg(unix)]
    fn document_lock_refuses_symlinks_a_user_made() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let owner = std::os::unix::fs::MetadataExt::uid(&real.metadata().unwrap());
        assert_ne!(owner, 0, "run the tests as an ordinary user");
        assert!(lock_documents(&linked).is_err());
        assert!(lock_documents(&linked.join("nested")).is_err());

        let target = dir.path().join("target");
        std::os::unix::fs::symlink(&target, real.join("documents.lock")).unwrap();
        assert!(lock_documents(&real).is_err());
        assert!(!target.exists());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn document_lock_accepts_the_systems_own_symlinks() {
        let dir = tempfile::tempdir_in("/var/tmp").unwrap();
        assert!(std::fs::symlink_metadata("/var").unwrap().is_symlink());
        lock_documents(&dir.path().join("config")).unwrap();
    }

    #[test]
    fn atomic_write_replaces_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("state.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn concurrent_atomic_writes_keep_complete_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let barrier = std::sync::Barrier::new(16);
        std::thread::scope(|scope| {
            for value in 0..16_u8 {
                let path = &path;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    write_atomic(path, &vec![value; 65_536]).unwrap();
                });
            }
        });
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 65_536);
        assert!(bytes.iter().all(|value| *value == bytes[0]));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn log_file_name_matches_the_daily_appender() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 3).unwrap();
        assert_eq!(log_file_name(day), "UsageControl.2026-11-03.log");
    }

    #[test]
    fn failed_atomic_rename_removes_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing-directory");
        std::fs::create_dir(&path).unwrap();
        assert!(write_atomic(&path, b"data").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
