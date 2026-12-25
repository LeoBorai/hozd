//! `hozd update`: replaces the running binary with the latest GitHub release.
//!
//! Lazy (only runs when typed), verified (SHA-256 from GitHub) and confirmed
//! (the user must answer `y`). See RECIPE.md.

use std::io::{BufRead, IsTerminal, Write};

pub mod github;
pub mod install;
pub mod version;

use github::Release;

const RELEASES_URL: &str = "https://github.com/LeoBorai/hozd/releases";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("unsupported platform {os}/{arch}; download a release from {RELEASES_URL}")]
    Unsupported { os: String, arch: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("unexpected response from GitHub: {0}")]
    Response(String),
    #[error("download exceeds {0} bytes")]
    TooLarge(usize),
    #[error("release has no asset named {0}")]
    NoAsset(String),
    #[error("asset {0} has no valid sha256 digest; refusing to update")]
    NoDigest(String),
    #[error("`{0}` is not a valid version")]
    InvalidVersion(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Mismatch { expected: String, actual: String },
    #[error("update needs an interactive terminal to confirm")]
    NotInteractive,
    #[error("cannot read archive: {0}")]
    Archive(String),
    #[error("cannot replace {path}: {reason}")]
    Replace { path: String, reason: String },
    #[error("cannot read answer: {0}")]
    Io(#[from] std::io::Error),
}

/// Writes the confirmation prompt and reads the answer. Default is no.
pub fn confirm(
    current: &str,
    release: &Release,
    out: &mut impl Write,
    input: &mut impl BufRead,
) -> Result<bool, UpdateError> {
    writeln!(out, "Update hozd {current} -> {}", release.tag)?;
    writeln!(out, "  asset:  {}", release.asset_name)?;
    writeln!(out, "  sha256: {}", release.sha256)?;
    writeln!(out, "  url:    {}", release.url)?;
    write!(out, "Download and install? [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Runs the update flow.
pub async fn run() -> Result<(), UpdateError> {
    let current = env!("CARGO_PKG_VERSION");
    let triple = version::target_triple()?;
    let release = github::latest(triple).await?;

    if !version::is_newer(&release.tag, current)? {
        eprintln!("hozd {current} is up to date");
        return Ok(());
    }

    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return Err(UpdateError::NotInteractive);
    }
    if !confirm(
        current,
        &release,
        &mut std::io::stderr(),
        &mut stdin.lock(),
    )? {
        eprintln!("Update cancelled");
        return Ok(());
    }

    let archive = github::download(&release).await?;
    let binary = install::extract_binary(&archive)?;
    install::install(&binary)?;
    eprintln!("hozd updated to {}", release.tag);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Release {
        Release {
            tag: "v0.3.0".into(),
            asset_name: "hozd-v0.3.0-x.tar.gz".into(),
            url: "https://example.com/a.tar.gz".into(),
            sha256: "ab".repeat(32),
        }
    }

    fn ask(answer: &str) -> (bool, String) {
        let mut out = Vec::new();
        let ok = confirm("0.2.0", &release(), &mut out, &mut answer.as_bytes()).unwrap();
        (ok, String::from_utf8(out).unwrap())
    }

    #[test]
    fn prompt_shows_digest_and_url() {
        let (_, text) = ask("n\n");
        assert!(text.contains(&"ab".repeat(32)));
        assert!(text.contains("https://example.com/a.tar.gz"));
    }

    #[test]
    fn defaults_to_no() {
        assert!(!ask("\n").0);
        assert!(!ask("").0);
        assert!(!ask("maybe\n").0);
        assert!(ask("y\n").0);
        assert!(ask("YES\n").0);
    }
}
