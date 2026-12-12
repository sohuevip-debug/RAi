//! Local, append-only persistence for mechanical design sessions.
//!
//! Session snapshots are stored outside the CAD document so engineering intent,
//! approvals, and evidence do not pollute the native Feature Tree.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use super::design::DesignSession;

#[derive(Debug)]
pub struct DesignSessionStore {
    root: PathBuf,
}

impl DesignSessionStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn validate_id(id: &str) -> Result<(), String> {
        if id.is_empty()
            || id.len() > 96
            || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err("设计会话 ID 仅允许 1–96 位 ASCII 字母、数字、连字符和下划线。".into());
        }
        Ok(())
    }

    fn session_dir(&self, id: &str) -> Result<PathBuf, String> {
        Self::validate_id(id)?;
        Ok(self.root.join(id))
    }

    /// Persist a new immutable JSON snapshot. Existing snapshots are never overwritten.
    /// The returned path is relative to the store root.
    pub fn save_snapshot(&self, session: &DesignSession) -> Result<PathBuf, String> {
        let directory = self.session_dir(&session.id)?;
        fs::create_dir_all(&directory)
            .map_err(|error| format!("无法创建设计会话目录：{error}"))?;
        let json = serde_json::to_vec_pretty(session)
            .map_err(|error| format!("设计会话序列化失败：{error}"))?;

        // create_new provides collision safety without relying on wall-clock time.
        for sequence in 1_u64..=u64::MAX {
            let filename = format!("{sequence:020}.json");
            let path = directory.join(&filename);
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("无法创建设计会话快照：{error}")),
            };
            if let Err(error) = file.write_all(&json).and_then(|_| file.sync_all()) {
                let _ = fs::remove_file(&path);
                return Err(format!("写入设计会话快照失败：{error}"));
            }
            return Ok(PathBuf::from(session.id.as_str()).join(filename));
        }
        Err("设计会话快照序号已耗尽。".into())
    }

    /// Load the most recently appended snapshot for a session.
    pub fn load_latest(&self, id: &str) -> Result<DesignSession, String> {
        let directory = self.session_dir(id)?;
        let entries = fs::read_dir(&directory)
            .map_err(|error| format!("无法读取设计会话目录：{error}"))?;
        let mut snapshots = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| format!("读取快照目录项失败：{error}"))?;
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "json")
                && path.file_stem().and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.len() == 20 && stem.bytes().all(|b| b.is_ascii_digit()))
            {
                snapshots.push(path);
            }
        }
        snapshots.sort();
        let path = snapshots.pop().ok_or_else(|| "该设计会话没有可读取的快照。".to_string())?;
        let bytes = fs::read(&path).map_err(|error| format!("读取设计会话快照失败：{error}"))?;
        let session: DesignSession = serde_json::from_slice(&bytes)
            .map_err(|error| format!("设计会话快照损坏或版本不兼容：{error}"))?;
        if session.id != id {
            return Err("快照中的会话 ID 与请求 ID 不一致。".into());
        }
        Ok(session)
    }

    /// Enumerate session IDs with at least one validly named snapshot.
    pub fn list_session_ids(&self) -> Result<Vec<String>, String> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("无法列出设计会话：{error}")),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| format!("读取会话目录项失败：{error}"))?;
            if !entry.file_type().map_err(|error| error.to_string())?.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if Self::validate_id(&id).is_err() { continue; }
            let has_snapshot = fs::read_dir(entry.path())
                .map_err(|error| format!("无法读取会话快照目录：{error}"))?
                .filter_map(Result::ok)
                .any(|file| file.path().extension().is_some_and(|extension| extension == "json"));
            if has_snapshot { ids.push(id); }
        }
        ids.sort();
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::design::{DesignSession, EngineeringRequirements};

    fn unique_temp_root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "rai-design-session-store-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ))
    }

    #[test]
    fn snapshots_are_append_only_and_latest_can_be_loaded() {
        let root = unique_temp_root();
        let _ = fs::remove_dir_all(&root);
        let store = DesignSessionStore::new(&root);
        let mut session = DesignSession::new(
            "design_1",
            "安装支架",
            EngineeringRequirements { purpose: "支撑设备".into(), ..Default::default() },
        );
        let first = store.save_snapshot(&session).unwrap();
        session.title = "安装支架 Rev B".into();
        let second = store.save_snapshot(&session).unwrap();
        assert_ne!(first, second);
        assert_eq!(store.load_latest("design_1").unwrap().title, "安装支架 Rev B");
        assert_eq!(store.list_session_ids().unwrap(), vec!["design_1"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_path_traversal_ids() {
        let store = DesignSessionStore::new("unused");
        let session = DesignSession::new("../escape", "bad", EngineeringRequirements::default());
        assert!(store.save_snapshot(&session).is_err());
        assert!(store.load_latest("../escape").is_err());
    }
}
