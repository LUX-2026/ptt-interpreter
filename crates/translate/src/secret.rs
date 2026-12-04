//! 密钥包装与存储抽象（T-0012）。Key 由用户在设置页填写，存本地配置文件（0600）；
//! 绝不进日志/诊断包/导出/Debug/错误信息。

use std::collections::HashMap;
use std::sync::Mutex;

/// 密钥包装：Debug 打印 `***`；不实现 Display/Serialize/Clone。
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    /// 仅在构造鉴权请求头时调用。
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    /// 存储后端不可用/被拒绝（不含密钥内容）。
    Backend(String),
}

/// 按 provider id（如 `llm_deepseek`）存取密钥。
pub trait SecretStore: Send + Sync {
    fn get(&self, provider_id: &str) -> Result<Option<Secret>, SecretError>;
    fn set(&self, provider_id: &str, secret: Secret) -> Result<(), SecretError>;
    fn delete(&self, provider_id: &str) -> Result<(), SecretError>;
}

/// 内存实现，仅供测试。
#[derive(Default)]
pub struct MemorySecretStore {
    map: Mutex<HashMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, String>>, SecretError> {
        self.map
            .lock()
            .map_err(|_| SecretError::Backend("poisoned".into()))
    }
}

impl SecretStore for MemorySecretStore {
    fn get(&self, id: &str) -> Result<Option<Secret>, SecretError> {
        Ok(self.lock()?.get(id).map(|s| Secret::new(s.clone())))
    }
    fn set(&self, id: &str, secret: Secret) -> Result<(), SecretError> {
        self.lock()?
            .insert(id.to_string(), secret.expose().to_string());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), SecretError> {
        self.lock()?.remove(id);
        Ok(())
    }
}

/// 本地文件实现：JSON `{id: key}`，原子写（临时文件 + rename），Unix 权限 0600。
/// 路径由调用方注入；错误信息与 Debug 不含密钥内容。
pub struct FileSecretStore {
    path: std::path::PathBuf,
    lock: Mutex<()>,
}

impl std::fmt::Debug for FileSecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSecretStore")
            .field("path", &self.path)
            .finish()
    }
}

impl FileSecretStore {
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    fn read_map(&self) -> Result<std::collections::BTreeMap<String, String>, SecretError> {
        match std::fs::read_to_string(&self.path) {
            Ok(t) if t.trim().is_empty() => Ok(Default::default()),
            Ok(t) => serde_json::from_str(&t).map_err(|_| SecretError::Backend("parse".into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
            Err(_) => Err(SecretError::Backend("read".into())),
        }
    }

    fn write_map(
        &self,
        map: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), SecretError> {
        let text =
            serde_json::to_string_pretty(map).map_err(|_| SecretError::Backend("write".into()))?;
        // 统一原子写入口：随机临时名（并发不撞）、临时文件创建即 0600、fsync 文件与目录后 rename。
        ptt_platform::fs_perm::write_atomic_private(&self.path, text.as_bytes())
            .map_err(|_| SecretError::Backend("write".into()))
    }

    fn guard(&self) -> Result<std::sync::MutexGuard<'_, ()>, SecretError> {
        self.lock
            .lock()
            .map_err(|_| SecretError::Backend("poisoned".into()))
    }
}

impl SecretStore for FileSecretStore {
    fn get(&self, id: &str) -> Result<Option<Secret>, SecretError> {
        let _g = self.guard()?;
        Ok(self.read_map()?.remove(id).map(Secret::new))
    }
    fn set(&self, id: &str, secret: Secret) -> Result<(), SecretError> {
        let _g = self.guard()?;
        let mut m = self.read_map()?;
        m.insert(id.to_string(), secret.expose().to_string());
        self.write_map(&m)
    }
    fn delete(&self, id: &str) -> Result<(), SecretError> {
        let _g = self.guard()?;
        let mut m = self.read_map()?;
        if m.remove(id).is_some() {
            self.write_map(&m)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_secret() {
        let s = Secret::new("sk-test-123456");
        assert!(!format!("{s:?}").contains("sk-test"));
        assert_eq!(format!("{s:?}"), "Secret(***)");
    }

    #[test]
    fn memory_store_roundtrip() {
        let st = MemorySecretStore::new();
        assert!(st.get("llm_deepseek").unwrap().is_none());
        st.set("llm_deepseek", Secret::new("k")).unwrap();
        assert_eq!(st.get("llm_deepseek").unwrap().unwrap().expose(), "k");
        st.delete("llm_deepseek").unwrap();
        assert!(st.get("llm_deepseek").unwrap().is_none());
        st.delete("llm_deepseek").unwrap();
    }

    fn tmp_path(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "ptt-secret-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&d).unwrap();
        d.join("secrets.json")
    }

    fn cleanup(p: &std::path::Path) {
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_file(p);
        if let Some(d) = p.parent() {
            // 允许丢弃：临时文件/目录清理，失败不影响断言
            let _ = std::fs::remove_dir(d);
        }
    }

    #[test]
    fn file_store_roundtrip_and_persist() {
        let p = tmp_path("rt");
        let st = FileSecretStore::new(&p);
        assert!(st.get("a").unwrap().is_none());
        st.set("a", Secret::new("k1")).unwrap();
        st.set("b", Secret::new("k2")).unwrap();
        let st2 = FileSecretStore::new(&p);
        assert_eq!(st2.get("a").unwrap().unwrap().expose(), "k1");
        st2.delete("a").unwrap();
        st2.delete("a").unwrap();
        assert!(st.get("a").unwrap().is_none());
        assert_eq!(st.get("b").unwrap().unwrap().expose(), "k2");
        // 目录里只剩密钥文件本身，无临时文件残留
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
        cleanup(&p);
    }

    #[test]
    fn file_store_concurrent_sets_do_not_collide() {
        // 两个独立 store 实例（各自的进程内锁互不相通）并发写同一文件：不得因临时文件撞名而失败，
        // 结果必须是合法 JSON、权限 0600、无残留。
        let p = tmp_path("conc");
        std::thread::scope(|sc| {
            for t in 0..4 {
                let p = p.clone();
                sc.spawn(move || {
                    let st = FileSecretStore::new(&p);
                    for i in 0..10 {
                        st.set(&format!("k{t}-{i}"), Secret::new("v")).unwrap();
                    }
                });
            }
        });
        let st = FileSecretStore::new(&p);
        assert!(st.read_map().is_ok());
        assert!(ptt_platform::fs_perm::is_owner_only(&p).unwrap());
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
        cleanup(&p);
    }

    #[test]
    fn file_store_is_owner_only() {
        let p = tmp_path("perm");
        let st = FileSecretStore::new(&p);
        st.set("a", Secret::new("k")).unwrap();
        st.set("a", Secret::new("k2")).unwrap();
        assert!(ptt_platform::fs_perm::is_owner_only(&p).unwrap());
        cleanup(&p);
    }

    #[test]
    fn errors_and_debug_do_not_leak_key() {
        let p = tmp_path("leak");
        std::fs::write(&p, "sk-leaktest-999 not json").unwrap();
        let st = FileSecretStore::new(&p);
        let e = st.get("a").unwrap_err();
        assert!(!format!("{e:?}").contains("sk-leaktest"));
        std::fs::remove_file(&p).unwrap();
        st.set("a", Secret::new("sk-leaktest-999")).unwrap();
        assert!(!format!("{st:?}").contains("sk-leaktest"));
        let got = st.get("a").unwrap();
        assert!(!format!("{got:?}").contains("sk-leaktest"));
        cleanup(&p);
    }
}
