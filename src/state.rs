use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Default,
    User,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    pub level: u8,
    /// Unix seconds.
    pub set_at: u64,
    pub source: Source,
}

/// Ids become file names, so only a conservative charset is accepted.
pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn path_for(dir: &Path, id: &str) -> io::Result<PathBuf> {
    if !valid_session_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid session id",
        ));
    }
    Ok(dir.join(format!("{id}.json")))
}

pub fn read(dir: &Path, id: &str) -> Option<SessionState> {
    let path = path_for(dir, id).ok()?;
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Writes a temp file then renames it, so concurrent hooks never see a partial file.
pub fn write(dir: &Path, id: &str, s: &SessionState) -> io::Result<()> {
    let path = path_for(dir, id)?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{id}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(s).map_err(io::Error::other)?)?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn touch(dir: &Path, id: &str) -> io::Result<()> {
    let file = std::fs::File::options()
        .write(true)
        .open(path_for(dir, id)?)?;
    file.set_modified(SystemTime::now())
}

/// Deletes `*.json` files whose mtime is older than `max_age`; a missing `dir` is `Ok(0)`.
pub fn gc(dir: &Path, max_age: Duration) -> io::Result<usize> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let age = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok());
        if age.is_some_and(|a| a > max_age) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn sample() -> SessionState {
        SessionState {
            level: 2,
            set_at: 1_700_000_000,
            source: Source::User,
        }
    }

    #[test]
    fn roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("sessions");
        write(&dir, "abc-123", &sample()).unwrap();
        assert_eq!(read(&dir, "abc-123"), Some(sample()));
        std::fs::write(dir.join("bad.json"), "{not json").unwrap();
        assert_eq!(read(&dir, "bad"), None);
    }

    #[test]
    fn rejects_hostile_ids() {
        for id in ["../../x", "a/b", "", &"a".repeat(129)] {
            assert!(!valid_session_id(id), "{id:?}");
        }
        assert!(valid_session_id(&"a".repeat(128)));
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("sessions");
        assert!(write(&dir, "../x", &sample()).is_err());
        assert!(!t.path().join("x.json").exists());
        assert_eq!(read(&dir, "../x"), None);
    }

    #[test]
    fn gc_removes_only_old() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        write(dir, "old", &sample()).unwrap();
        write(dir, "fresh", &sample()).unwrap();
        let old = std::fs::File::options()
            .write(true)
            .open(dir.join("old.json"))
            .unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(31 * 86400))
            .unwrap();
        assert_eq!(gc(dir, Duration::from_secs(30 * 86400)).unwrap(), 1);
        assert!(!dir.join("old.json").exists());
        assert!(dir.join("fresh.json").exists());
        assert_eq!(gc(&dir.join("missing"), Duration::from_secs(1)).unwrap(), 0);
    }
}
