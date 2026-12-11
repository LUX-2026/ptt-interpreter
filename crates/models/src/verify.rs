//! sha256 计算与校验。

use crate::error::ModelError;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

/// 以 64KB 分块计算文件 sha256（小写 hex）。
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// 校验文件；`expected=None` 视为开发期跳过（由调用方决定是否允许）。
/// 不一致时删除该文件，保证下次从干净状态开始。
pub fn verify_file(path: &Path, model_id: &str, expected: Option<&str>) -> Result<(), ModelError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let actual = match sha256_file(path) {
        Ok(a) => a,
        Err(e) => {
            let _ = std::fs::remove_file(path);
            return Err(ModelError::Io(e));
        }
    };
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        let _ = std::fs::remove_file(path);
        Err(ModelError::HashMismatch {
            model_id: model_id.to_string(),
            expected: expected.to_string(),
            actual,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn known_vector() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), ABC);
        assert!(verify_file(&p, "m", Some(ABC)).is_ok());
        assert!(verify_file(&p, "m", Some(&ABC.to_uppercase())).is_ok());
        assert!(verify_file(&p, "m", None).is_ok());
        assert!(p.exists());
    }

    #[test]
    fn mismatch_deletes_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, b"abd").unwrap();
        let e = verify_file(&p, "m", Some(ABC)).unwrap_err();
        assert_eq!(e.code(), "E_MODEL_HASH");
        assert!(!p.exists());
    }

    #[test]
    fn missing_file_is_io_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(verify_file(&d.path().join("nope"), "m", Some(ABC)).is_err());
    }
}
