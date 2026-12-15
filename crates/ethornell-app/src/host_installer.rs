use std::path::Path;

fn ensure_parent(path: &Path) -> bool {
    path.parent()
        .map(|parent| std::fs::create_dir_all(parent).is_ok())
        .unwrap_or(true)
}

pub(crate) fn create_shortcut(destination: &Path, target: &str) -> bool {
    if !ensure_parent(destination) {
        return false;
    }
    let body = format!("#!/bin/sh\nexec {}\n", target);
    if std::fs::write(destination, body).is_err() {
        return false;
    }
    set_executable(destination)
}

fn set_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(metadata) = std::fs::metadata(path) else {
            return false;
        };
        let mut permissions = metadata.permissions();
        permissions.set_mode(permissions.mode() | 0o755);
        std::fs::set_permissions(path, permissions).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

pub(crate) fn read_installed_folder(_vendor: &str, _product: &str) -> Option<String> {
    None
}

pub(crate) fn delete_installed_registry_key(_vendor: &str, _product: &str) -> bool {
    false
}

pub(crate) fn register_file_association(
    _extension: &str,
    _class_name: &str,
    _description: &str,
    _icon: &str,
    _open_command: &str,
) -> bool {
    false
}
