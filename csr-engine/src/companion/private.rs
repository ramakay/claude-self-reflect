use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn default_root() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".claude-self-reflect/csr-companion")
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => (),
            part => out.push(part),
        }
    }
    Ok(out)
}

fn refuse_link(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::from_raw_os_error(libc::ELOOP));
    }
    Ok(())
}

fn chmod(path: &Path, mode: u32, directory: bool) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || (directory && !metadata.is_dir()) {
        return Err(io::Error::from_raw_os_error(libc::ELOOP));
    }
    set_mode_nofollow(path, mode)
}

pub(crate) fn set_mode_nofollow(path: &Path, mode: u32) -> io::Result<()> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let result = unsafe {
        libc::fchmodat(
            libc::AT_FDCWD,
            path.as_ptr(),
            mode as libc::mode_t,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn prepare_private_file(path: &Path, root: &Path) -> io::Result<()> {
    let path = absolute(path)?;
    ensure_dir(path.parent().unwrap(), root)?;
    secure_database_file(&path)
}

/// Secure a file in an already prepared private directory without closing a
/// database file descriptor. On POSIX, closing any descriptor for a file can
/// release advisory locks held by every SQLite connection in this process.
pub(crate) fn secure_database_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(io::Error::from_raw_os_error(libc::ELOOP));
            }
            if metadata.permissions().mode() & 0o7777 == 0o600 {
                return Ok(());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    set_mode_nofollow(path, 0o600)
}

pub fn ensure_dir(path: &Path, root: &Path) -> io::Result<()> {
    let path = absolute(path)?;
    let root = absolute(root)?;
    let inside = path.starts_with(&root);
    let first = if inside {
        root.as_path()
    } else {
        path.as_path()
    };
    if let Some(parent) = first.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(0o700).create(first) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    fs::set_permissions(first, Permissions::from_mode(0o700))?;
    if inside {
        let mut folder = root.clone();
        for part in path.strip_prefix(&root).unwrap().components() {
            folder.push(part);
            refuse_link(&folder)?;
            match fs::DirBuilder::new().mode(0o700).create(&folder) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
            chmod(&folder, 0o700, true)?;
        }
        let marker = root.join(".private");
        if !marker.exists() {
            tighten(&root)?;
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(libc::O_NOFOLLOW)
                .mode(0o600)
                .open(marker)?
                .set_permissions(Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

pub fn tighten(root: &Path) -> io::Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    fs::set_permissions(root, Permissions::from_mode(0o700))?;
    fn walk(root: &Path) -> io::Result<()> {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let _ = chmod(
                &entry.path(),
                if kind.is_dir() { 0o700 } else { 0o600 },
                kind.is_dir(),
            );
            if kind.is_dir() {
                let _ = walk(&entry.path());
            }
        }
        Ok(())
    }
    walk(root)
}

pub fn open_private(path: &Path, append: bool, root: &Path) -> io::Result<File> {
    let path = absolute(path)?;
    ensure_dir(path.parent().unwrap(), root)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .append(append)
        .truncate(!append)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(0o600))?;
    Ok(file)
}

pub fn append(path: &Path, text: &str, root: &Path) -> io::Result<()> {
    open_private(path, true, root)?.write_all(text.as_bytes())
}

pub fn write_atomic(path: &Path, text: &str, root: &Path) -> io::Result<()> {
    let path = absolute(path)?;
    ensure_dir(path.parent().unwrap(), root)?;
    refuse_link(&path)?;
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(name);
    let _ = fs::remove_file(&temp);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&temp)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(text.as_bytes())?;
        drop(file);
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn credential_key(key: &str) -> bool {
    static KEY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^[A-Za-z0-9_.-]*?(?:password|passwd|secret|token|api[_-]?key|",
            r"access[_-]?key|private[_-]?key|client[_-]?secret|auth|authorization)$"
        ))
        .unwrap()
    });
    KEY.is_match(key)
}

pub fn redact_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => *text = crate::redact::redact_private(text).into_owned(),
        serde_json::Value::Array(values) => values.iter_mut().for_each(redact_value),
        serde_json::Value::Object(values) => {
            for (key, value) in values {
                // Any value under a credential name goes, not just a string: a token can sit
                // in an object, a list or a number too.
                if credential_key(key) && !value.is_null() {
                    *value = serde_json::Value::String("[redacted]".into());
                } else {
                    redact_value(value);
                }
            }
        }
        _ => (),
    }
}

pub fn dumps(value: &serde_json::Value) -> String {
    let mut value = value.clone();
    redact_value(&mut value);
    value.to_string()
}

pub fn dumps_record(value: &serde_json::Value) -> String {
    fn redact(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(s) => *s = crate::redact::redact_private(s).into_owned(),
            serde_json::Value::Array(a) => a.iter_mut().for_each(redact),
            serde_json::Value::Object(o) => o.values_mut().for_each(redact),
            _ => (),
        }
    }
    let mut value = value.clone();
    redact(&mut value);
    value.to_string()
}

#[cfg(test)]
mod credential_tests {
    #[test]
    fn json_credential_keys_redact_short_and_nested_secrets() {
        let mut value = serde_json::json!({"token":"abc.def","password":"hunter2",
            "nested":[{"API-KEY":"short","Authorization":"plain","label":"ordinary"}]});
        super::redact_value(&mut value);
        assert_eq!(value["token"], "[redacted]");
        assert_eq!(value["password"], "[redacted]");
        assert_eq!(value["nested"][0]["API-KEY"], "[redacted]");
        assert_eq!(value["nested"][0]["Authorization"], "[redacted]");
        assert_eq!(value["nested"][0]["label"], "ordinary");
        assert_eq!(crate::redact::redact_private("hunter2"), "hunter2");
    }
}
