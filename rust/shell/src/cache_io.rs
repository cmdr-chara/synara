//! Private atomic JSON cache writes used by startup presentation caches.

use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) fn userdata_cache_path(name: &str) -> PathBuf {
    crate::backend::configured_home_dir()
        .join("userdata")
        .join(name)
}

pub(crate) fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub(crate) fn write_json_private_atomic(path: &Path, value: &Value, max_bytes: usize) -> bool {
    let serialized = serde_json::to_vec(value).unwrap_or_default();
    if serialized.is_empty() || serialized.len() > max_bytes {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("cache"),
        uuid::Uuid::new_v4()
    ));
    let written = (|| {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).ok()?;
        file.write_all(&serialized).ok()?;
        file.sync_all().ok()?;
        Some(())
    })();
    if written.is_some() {
        std::fs::rename(&tmp, path).is_ok()
    } else {
        let _ = std::fs::remove_file(&tmp);
        false
    }
}
