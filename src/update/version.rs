use semver::Version;

use super::UpdateError;

/// Maps an OS/CPU pair to the release triple used in asset names.
pub fn triple_for(os: &str, arch: &str) -> Result<&'static str, UpdateError> {
    match (os, arch) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        _ => Err(UpdateError::Unsupported {
            os: os.to_owned(),
            arch: arch.to_owned(),
        }),
    }
}

/// Release triple for the running OS and CPU.
pub fn target_triple() -> Result<&'static str, UpdateError> {
    triple_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Parses a version, accepting an optional leading `v`.
pub fn parse(raw: &str) -> Result<Version, UpdateError> {
    let trimmed = raw.trim();
    Version::parse(trimmed.strip_prefix('v').unwrap_or(trimmed))
        .map_err(|_| UpdateError::InvalidVersion(raw.to_owned()))
}

/// True when `tag` is a strictly newer version than `current`.
pub fn is_newer(tag: &str, current: &str) -> Result<bool, UpdateError> {
    Ok(parse(tag)? > parse(current)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_versions() {
        assert!(is_newer("v0.3.0", "0.2.0").unwrap());
        assert!(!is_newer("0.2.0", "0.2.0").unwrap());
        assert!(!is_newer("v0.1.9", "0.2.0").unwrap());
    }

    #[test]
    fn release_beats_prerelease() {
        assert!(is_newer("1.0.0", "1.0.0-rc.1").unwrap());
        assert!(!is_newer("1.0.0-rc.1", "1.0.0").unwrap());
        assert!(is_newer("0.2.0-projects.13", "0.2.0-projects.12").unwrap());
    }

    #[test]
    fn rejects_invalid_tags() {
        assert!(matches!(
            is_newer("nightly", "0.2.0"),
            Err(UpdateError::InvalidVersion(_))
        ));
    }

    #[test]
    fn maps_supported_platforms() {
        assert_eq!(
            triple_for("linux", "x86_64").unwrap(),
            "x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            triple_for("macos", "aarch64").unwrap(),
            "aarch64-apple-darwin"
        );
        assert!(triple_for("windows", "x86_64").is_err());
        assert!(triple_for("linux", "riscv64").is_err());
    }
}
