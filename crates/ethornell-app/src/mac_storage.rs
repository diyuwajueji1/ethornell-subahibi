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

    fn portable_marker(&self) -> PathBuf { self.user.join(".ethornell-portable") }

    pub fn portable(&self) -> io::Result<bool> {
        let settings = app_settings::AppSettings::load(&self.source, &self.game_id);
        if let Some(portable) = settings.portable {
            return Ok(portable);
        }
        self.portable_marker().try_exists()
    }

    pub fn set_portable(&self, portable: bool) -> io::Result<()> {
        fs::create_dir_all(&self.user)?;
        if portable {
            fs::OpenOptions::new().create(true).write(true).truncate(true)
                .open(self.portable_marker())?;
        } else if let Err(error) = fs::remove_file(self.portable_marker())
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        Ok(())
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
