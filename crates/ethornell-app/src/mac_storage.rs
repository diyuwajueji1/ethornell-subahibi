use super::*;
use std::fs;
use std::io;

pub(crate) struct Storage {
    pub source: PathBuf,
    pub user: PathBuf,
    pub game_id: String,
}

impl Storage {
    pub fn for_game(manager: &ResourceManager, root: &Path) -> Result<Self> {
        let (detected_id, detected_from) = configured_game_id(manager);
        let id = if detected_from == "fallback" {
            root.file_name().and_then(|name| name.to_str()).unwrap_or(&detected_id)
        } else { &detected_id };
        let safe: String = id.chars().map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }
        }).collect();
        let base = std::env::var_os("ETHORNELL_MAC_SUPPORT_DIR").map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home)
                .join("Library/Application Support/Ethornell")))
            .ok_or_else(|| EthornellError::Other("macOS application support path is unavailable".into()))?;
        Ok(Self {
            source: root.to_path_buf(),
            user: base.join(format!("game-{safe}")),
            game_id: detected_id,
        })
    }

    pub fn portable(&self) -> io::Result<bool> {
        let settings = app_settings::AppSettings::load(&self.source, &self.game_id);
        if let Some(portable) = settings.portable {
            return Ok(portable);
        }
        // Older unrecognized editions defaulted to an isolated root. Keep
        // that root only for existing installs. Never write a mode marker.
        Ok(!self.user.join(".ethornell-imported").try_exists()?
            || self.user.join(".ethornell-portable").try_exists()?)
    }

    pub fn open(&self) -> Result<(file_policy::FilePolicy, file_policy::WriterLock)> {
        fs::create_dir_all(&self.user)?;
        let policy = file_policy::FilePolicy::new(&self.source, &self.user)?;
        let writer = policy.lock_writer()?;
        let migrated = self.user.join(".ethornell-imported");
        if !migrated.try_exists()? {
            import(self, &policy, Path::new("BGI.gdb"))?;
            import(self, &policy, Path::new("UserData"))?;
            import(self, &policy, Path::new("savedata"))?;
            fs::OpenOptions::new().write(true).create_new(true).open(&migrated)?;
        }
        tracing::info!(path = %self.user.display(), "macOS isolated game data");
        Ok((policy, writer))
    }
}

fn import(storage: &Storage, policy: &file_policy::FilePolicy, relative: &Path) -> io::Result<()> {
    let from = storage.source.join(relative);
    let meta = match fs::symlink_metadata(&from) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if meta.is_dir() {
        for child in fs::read_dir(&from)? {
            import(storage, policy, &relative.join(child?.file_name()))?;
        }
    } else if meta.is_file() && !storage.user.join(relative).try_exists()? {
        if meta.len() > 64 * 1024 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "legacy save exceeds import limit"));
        }
        let name = relative.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "save path is not UTF-8"))?;
        policy.atomic_write(&format!("bgi-user/{name}"), &fs::read(&from)?)?;
    }
    Ok(())
}

/// Match save files, not general-purpose script streams such as BGI.edb.
pub(super) fn is_save(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|ext| {
        ["sud", "cad", "gdb"].iter().any(|kind| ext.eq_ignore_ascii_case(kind))
    })
}

pub(super) fn write_save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    replace_save(path, |file| file.write_all(bytes))
}

fn replace_save(path: &Path, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    // Don't silently replace an alias, a directory or a read-only save.
    let permissions = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.permissions().readonly() => {
            fs::OpenOptions::new().write(true).open(path)?;
            Some(meta.permissions())
        }
        Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let (tmp, mut file) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".ethornell-{}-{n}.tmp", std::process::id()));
        match fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        write(&mut file)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_defaults_and_failed_replacement_preserve_existing_files() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("ethornell-save-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mut storage = Storage {
            source: root.clone(),
            user: root.join("isolated"),
            game_id: "Subarashikihibi15th".into(),
        };
        if std::env::var_os("ETHORNELL_PORTABLE").is_none() {
            assert!(storage.portable().unwrap());
            assert!(!storage.user.exists());
            fs::write(root.join("config.toml"), "[storage]\nportable=false").unwrap();
            assert!(!storage.portable().unwrap());
            assert!(!storage.user.exists());
            fs::remove_file(root.join("config.toml")).unwrap();
            storage.game_id = "legacy".into();
            assert!(storage.portable().unwrap());
            fs::create_dir(&storage.user).unwrap();
            fs::write(storage.user.join(".ethornell-imported"), []).unwrap();
            assert!(!storage.portable().unwrap());
            fs::write(storage.user.join(".ethornell-portable"), []).unwrap();
            assert!(storage.portable().unwrap());
        }
        for name in ["slot.SUD", "BGI.gdb", "BGI0001.cad"] {
            let path = root.join(name);
            assert!(is_save(&path));
            write_save(&path, b"original").unwrap();
            assert!(replace_save(&path, |file| {
                file.write_all(b"partial")?;
                assert_eq!(fs::read(&path)?, b"original");
                Err(io::Error::other("injected save failure"))
            }).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"original");
            write_save(&path, b"new").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"new");
        }
        assert!(!is_save(Path::new("BGI.edb")));
        assert!(!root.read_dir().unwrap().any(|e| e.unwrap().path().extension().is_some_and(|s| s=="tmp")));
        fs::remove_dir_all(root).unwrap();
    }
}
