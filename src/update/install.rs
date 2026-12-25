use std::io::{Read, Write};
use std::path::Path;

use flate2::read::GzDecoder;

use super::UpdateError;

const BIN_NAME: &str = "hozd";

/// Reads the `hozd` binary out of a `.tar.gz` archive.
pub fn extract_binary(archive: &[u8]) -> Result<Vec<u8>, UpdateError> {
    let bad = |e: std::io::Error| UpdateError::Archive(e.to_string());
    let mut tar = tar::Archive::new(GzDecoder::new(archive));
    for entry in tar.entries().map_err(bad)? {
        let mut entry = entry.map_err(bad)?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let is_bin = entry
            .path()
            .map_err(bad)?
            .file_name()
            .is_some_and(|n| n == BIN_NAME);
        if is_bin {
            let mut out = Vec::new();
            entry.read_to_end(&mut out).map_err(bad)?;
            return Ok(out);
        }
    }
    Err(UpdateError::Archive(format!("no `{BIN_NAME}` in archive")))
}

/// Atomically replaces the file at `target` with `binary` (mode 0755).
pub fn replace(target: &Path, binary: &[u8]) -> Result<(), UpdateError> {
    let fail = |e: std::io::Error| UpdateError::Replace {
        path: target.display().to_string(),
        reason: e.to_string(),
    };
    let dir = target.parent().ok_or_else(|| UpdateError::Replace {
        path: target.display().to_string(),
        reason: "no parent directory".to_owned(),
    })?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".hozd-update-")
        .tempfile_in(dir)
        .map_err(fail)?;
    tmp.write_all(binary).map_err(fail)?;
    tmp.as_file().sync_all().map_err(fail)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755))
            .map_err(fail)?;
    }
    tmp.persist(target).map_err(|e| fail(e.error))?;
    Ok(())
}

/// Replaces the running executable with `binary`.
pub fn install(binary: &[u8]) -> Result<(), UpdateError> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| UpdateError::Replace {
            path: "current executable".to_owned(),
            reason: e.to_string(),
        })?;
    replace(&exe, binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut b = tar::Builder::new(gz);
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_binary() {
        let a = archive(&[("d/README.md", b"doc"), ("d/hozd", b"BIN")]);
        assert_eq!(extract_binary(&a).unwrap(), b"BIN");
    }

    #[test]
    fn archive_without_binary() {
        let a = archive(&[("d/README.md", b"doc")]);
        assert!(matches!(extract_binary(&a), Err(UpdateError::Archive(_))));
    }

    #[test]
    fn replace_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("hozd");
        std::fs::write(&target, b"old").unwrap();
        replace(&target, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
