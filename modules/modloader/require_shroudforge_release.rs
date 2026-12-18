//! The dependency through which a mod requires a ShroudForge release, such as
//! `{ "id": "shroudforge", "version": ">=1.8.1" }`. It is checked against the
//! release of the running runtime (the repository's `VERSION`, compiled in).
//! `shroudforge-api` keeps checking the Lua API version.
//!
//! Kiln layer (KR-PA47): upstream checked the release named by
//! `shroudforge/version.json`. A runtime that a host bundles has no such file,
//! so every requirement read "unknown"; and a standalone installation's file
//! left beside it named that installation's release (1.7.9), not the running
//! runtime's (1.8.2). `installed_version` (the release page, the multiplayer
//! compatibility report) keeps reading the file, as the Updater does.

use std::path::Path;

/// The dependency id that names the ShroudForge release.
pub const SHROUDFORGE_RELEASE_DEPENDENCY: &str = "shroudforge";

/// The repository's `VERSION`: upstream's release builds stamp it, and Kiln's
/// `kiln/UPSTREAM-VERSION` (the `version.json` of Kiln's bundle) names the same
/// release (`kiln/build.sh` refuses to build when they differ).
const RUNNING_RELEASE: &str = include_str!("../../VERSION");

/// The release of the running ShroudForge runtime, as text.
fn running_release() -> &'static str {
    RUNNING_RELEASE.trim()
}

/// The release of the running ShroudForge runtime, when it reads as a semantic
/// version. `root` is not read: a `version.json` there may belong to another
/// installation.
pub fn installed_release(_root: &Path) -> Option<semver::Version> {
    semver::Version::parse(running_release()).ok()
}

/// The status a dependency on the ShroudForge release shows, with the running
/// release: `installed`, `version-mismatch` or `invalid-version`.
pub fn release_dependency_status(_root: &Path, requirement: &str) -> (&'static str, String) {
    status_against(running_release(), requirement)
}

fn status_against(release: &str, requirement: &str) -> (&'static str, String) {
    let status = match (
        semver::VersionReq::parse(requirement).ok(),
        semver::Version::parse(release).ok(),
    ) {
        (Some(requirement), Some(release)) if requirement.matches(&release) => "installed",
        (Some(_), Some(_)) => "version-mismatch",
        _ => "invalid-version",
    };
    let release = if release.is_empty() { "unknown" } else { release };
    (status, release.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root_with_release(test: &str, release: Option<&str>) -> std::path::PathBuf {
        let root = std::env::temp_dir()
            .join(format!("shroudforge-release-{}", std::process::id()))
            .join(test);
        let file = shroudforge_loader_config::paths::version_file(&root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        if let Some(release) = release {
            std::fs::write(&file, format!(r#"{{"version":"{release}"}}"#)).unwrap();
        }
        root
    }

    fn running() -> semver::Version {
        semver::Version::parse(running_release()).unwrap()
    }

    #[test]
    fn the_running_release_is_kilns_upstream_release() {
        assert_eq!(
            running_release(),
            include_str!("../../kiln/UPSTREAM-VERSION").trim(),
            "VERSION and kiln/UPSTREAM-VERSION name different releases"
        );
        // MAJOR.MINOR.PATCH, as kiln/build.sh requires: a pre-release would meet no plain requirement such as >=1.8.2.
        assert!(running().pre.is_empty() && running().build.is_empty(), "{}", running_release());
    }

    #[test]
    fn a_release_requirement_is_checked_against_the_running_release() {
        let root = root_with_release("requirement", None);
        let release = running();
        let next = semver::Version::new(release.major, release.minor, release.patch + 1);
        assert_eq!(installed_release(&root), Some(release.clone()));
        for requirement in [format!(">={release}"), format!("<={release}"), format!("={release}")] {
            assert_eq!(
                release_dependency_status(&root, &requirement),
                ("installed", release.to_string()),
                "{requirement}"
            );
        }
        assert_eq!(
            release_dependency_status(&root, &format!(">={next}")),
            ("version-mismatch", release.to_string())
        );
        assert_eq!(
            release_dependency_status(&root, "not a version"),
            ("invalid-version", release.to_string())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// KR-PA47: Kiln's bundled 1.8.2 runtime has no `<game>/shroudforge/version.json`; a requirement read
    /// "unknown" and every mod that names a release was refused.
    #[test]
    fn a_missing_version_file_reports_the_running_release() {
        let root = root_with_release("missing", None);
        assert!(!shroudforge_loader_config::paths::version_file(&root).exists());
        assert_eq!(installed_release(&root), Some(running()));
        let (status, reported) = release_dependency_status(&root, ">=999.0.0");
        assert_eq!((status, reported.as_str()), ("version-mismatch", running_release()));
        assert_ne!(reported, "unknown");
        std::fs::remove_dir_all(root).unwrap();

        // The reports' numbers: a 1.8.2 runtime meets >=1.8.2 and <=1.8.2, and names itself, not "unknown", when a
        // mod requires >=1.8.5.
        assert_eq!(status_against("1.8.2", ">=1.8.2"), ("installed", "1.8.2".into()));
        assert_eq!(status_against("1.8.2", "<=1.8.2"), ("installed", "1.8.2".into()));
        assert_eq!(status_against("1.8.2", ">=1.8.5"), ("version-mismatch", "1.8.2".into()));
        // Only a runtime built without a release says so.
        assert_eq!(status_against("", ">=1.8.2"), ("invalid-version", "unknown".into()));
    }

    /// KR-PA47: a standalone installation's `version.json` (1.7.9) left in the game folder does not stand for the
    /// running runtime.
    #[test]
    fn a_stale_version_file_does_not_override_the_running_release() {
        let root = root_with_release("stale", Some("1.7.9"));
        let release = running();
        assert_ne!(release, semver::Version::new(1, 7, 9));
        assert_eq!(installed_release(&root), Some(release.clone()));
        assert_eq!(
            release_dependency_status(&root, &format!(">={release}")),
            ("installed", release.to_string())
        );
        assert_eq!(
            release_dependency_status(&root, "<=1.7.9"),
            ("version-mismatch", release.to_string())
        );
        // `installed_version` (the release page, the multiplayer compatibility report) keeps reading the file.
        assert_eq!(crate::installed_version(&root), "1.7.9");
        std::fs::remove_dir_all(root).unwrap();
    }
}
