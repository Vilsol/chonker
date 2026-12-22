//! `--total` on ZFS: the dataset's own `referenced` count. It includes compression and metadata, so it
//! matches `zfs list` rather than `du`.

use std::process::Command;

pub fn total(dataset: &str) -> crate::Result<u64> {
    let out = Command::new("zfs")
        .args(["list", "-Hp", "-o", "referenced", dataset])
        .output()
        .map_err(|e| crate::Error::Unsupported(format!("zfs list failed to launch: {e}")))?;
    if !out.status.success() {
        return Err(crate::Error::Unsupported(format!(
            "zfs list failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let field = line
        .split_whitespace()
        .next()
        .ok_or_else(|| crate::Error::Unsupported("unexpected zfs output".into()))?;
    field
        .parse::<u64>()
        .map_err(|_| crate::Error::Unsupported(format!("unparsable zfs referenced: {field:?}")))
}
