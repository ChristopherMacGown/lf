// Source dependency fetching and validation
//
// Reads configured paths from [sources] in lf.toml and fetches
// missing dependencies (rkbin, toolchain, uboot) via git clone.

use crate::error::{Error, Result};
use crate::project::{ProjectConfig, Sources};
use crate::reporter::Reporter;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A source dependency that is configured but missing on disk.
pub struct MissingSource {
    pub name: &'static str,
    pub path: PathBuf,
    pub fetch_hint: String,
}

const RKBIN_REPO: &str = "https://github.com/rockchip-linux/rkbin.git";
const LUCKFOX_REPO: &str = "https://github.com/LuckfoxTECH/luckfox-pico.git";

/// Check which configured sources are missing.
pub fn check_sources(sources: &Sources) -> Vec<MissingSource> {
    let mut missing = Vec::new();

    if !sources.rkbin.exists() {
        missing.push(MissingSource {
            name: "rkbin",
            path: sources.rkbin.clone(),
            fetch_hint: format!("git clone {RKBIN_REPO} {}", sources.rkbin.display()),
        });
    }

    if let Some(ref tc) = sources.toolchain
        && !tc.exists()
    {
        missing.push(MissingSource {
            name: "toolchain",
            path: tc.clone(),
            fetch_hint: format!("Sparse-checkout from {LUCKFOX_REPO} (see `lf sources fetch`)"),
        });
    }

    if let Some(ref ub) = sources.uboot
        && !ub.exists()
    {
        missing.push(MissingSource {
            name: "uboot",
            path: ub.clone(),
            fetch_hint: format!("Sparse-checkout from {LUCKFOX_REPO} (see `lf sources fetch`)"),
        });
    }

    if let Some(ref k) = sources.kernel
        && !k.exists()
    {
        missing.push(MissingSource {
            name: "kernel",
            path: k.clone(),
            fetch_hint: format!("Sparse-checkout from {LUCKFOX_REPO} (see `lf sources fetch`)"),
        });
    }

    missing
}

/// Clone rkbin into the configured path.
pub fn fetch_rkbin(dest: &Path, reporter: &Reporter) -> Result<()> {
    if dest.exists() {
        reporter.status(&format!("rkbin already exists at {}", dest.display()));
        return Ok(());
    }

    reporter.status(&format!("Cloning rkbin into {}...", dest.display()));

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Config(format!("Failed to create {}: {e}", parent.display())))?;
    }

    let status = Command::new("git")
        .args(["clone", RKBIN_REPO])
        .arg(dest)
        .status()
        .map_err(|e| Error::Config(format!("Failed to run git: {e}")))?;

    if !status.success() {
        return Err(Error::Config(format!(
            "git clone failed (exit code {:?})",
            status.code()
        )));
    }

    reporter.complete(&format!("rkbin cloned to {}", dest.display()));
    Ok(())
}

/// Ensure the Luckfox SDK repo is cloned and the given sparse-checkout paths
/// are checked out.
///
/// Both toolchain and U-Boot source live in the luckfox-pico repo, so we
/// clone it once and add sparse-checkout paths incrementally.
fn ensure_luckfox_sdk(clone_dir: &Path, sparse_paths: &[&str], reporter: &Reporter) -> Result<()> {
    if clone_dir.join(".git").exists() {
        reporter.verbose(&format!(
            "Luckfox SDK repo exists at {}",
            clone_dir.display()
        ));
    } else {
        reporter.status(&format!(
            "Sparse-cloning Luckfox SDK into {}...",
            clone_dir.display()
        ));

        if let Some(parent) = clone_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                Error::Config(format!("Failed to create {}: {e}", parent.display()))
            })?;
        }

        let status = Command::new("git")
            .args([
                "clone",
                "--depth",
                "1",
                "--filter=blob:none",
                "--sparse",
                LUCKFOX_REPO,
            ])
            .arg(clone_dir)
            .status()
            .map_err(|e| Error::Config(format!("Failed to run git: {e}")))?;

        if !status.success() {
            return Err(Error::Config(format!(
                "git clone failed (exit code {:?})",
                status.code()
            )));
        }
    }

    // Add each sparse-checkout path (idempotent — `add` won't remove existing paths)
    for path in sparse_paths {
        reporter.verbose(&format!("  Sparse-checkout: {path}"));
        let status = Command::new("git")
            .args(["sparse-checkout", "add", path])
            .current_dir(clone_dir)
            .status()
            .map_err(|e| Error::Config(format!("Failed to run git sparse-checkout: {e}")))?;

        if !status.success() {
            return Err(Error::Config(format!(
                "git sparse-checkout add {path} failed"
            )));
        }
    }

    Ok(())
}

/// Fetch SDK-sourced dependencies (toolchain, uboot) from the Luckfox SDK repo.
///
/// Determines which paths need to be sparse-checked out based on what's
/// missing, clones the repo once, and adds all needed paths.
fn fetch_sdk_sources(sources: &Sources, reporter: &Reporter) -> Result<()> {
    // Collect which SDK paths are needed
    let mut sparse_paths = Vec::new();
    let mut dest_checks: Vec<(&str, &Path)> = Vec::new();

    if let Some(ref tc) = sources.toolchain
        && !tc.exists()
    {
        sparse_paths.push("tools/linux/toolchain");
        dest_checks.push(("toolchain", tc));
    }

    if let Some(ref ub) = sources.uboot
        && !ub.exists()
    {
        sparse_paths.push("sysdrv/source/uboot/u-boot");
        dest_checks.push(("uboot", ub));
    }

    if let Some(ref k) = sources.kernel
        && !k.exists()
    {
        sparse_paths.push("sysdrv/source/kernel");
        dest_checks.push(("kernel", k));
    }

    if sparse_paths.is_empty() {
        return Ok(());
    }

    // Find the clone root from the first configured SDK path
    let Some(first_sdk_path) = sources
        .toolchain
        .as_deref()
        .or(sources.uboot.as_deref())
        .or(sources.kernel.as_deref())
    else {
        return Ok(()); // No SDK paths configured — nothing to fetch
    };

    let clone_dir = find_clone_root(first_sdk_path).ok_or_else(|| {
        Error::Config(format!(
            "Cannot determine SDK clone directory from path: {}\n\
             Expected path to contain a directory like 'luckfox-sdk'.",
            first_sdk_path.display()
        ))
    })?;

    ensure_luckfox_sdk(&clone_dir, &sparse_paths, reporter)?;

    // Verify expected paths now exist
    for (name, dest) in dest_checks {
        if dest.exists() {
            reporter.complete(&format!("{name} available at {}", dest.display()));
        } else {
            return Err(Error::Config(format!(
                "Sparse-checkout completed but {name} not found at {}\n\
                 Check that the path matches the repo layout.",
                dest.display()
            )));
        }
    }

    Ok(())
}

/// Fetch all missing sources based on the project config.
pub fn fetch_all(config: &ProjectConfig, reporter: &Reporter) -> Result<()> {
    let missing = check_sources(&config.sources);

    if missing.is_empty() {
        reporter.status("All sources are present.");
        return Ok(());
    }

    // rkbin is a standalone repo
    if missing.iter().any(|m| m.name == "rkbin") {
        fetch_rkbin(&config.sources.rkbin, reporter)?;
    }

    // toolchain + uboot come from the same SDK repo
    fetch_sdk_sources(&config.sources, reporter)?;

    Ok(())
}

/// Print source paths and their status (found/missing).
pub fn list_sources(sources: &Sources, reporter: &Reporter) {
    let rkbin_status = if sources.rkbin.exists() {
        "found"
    } else {
        "MISSING"
    };
    reporter.status(&format!(
        "  rkbin:     {} [{}]",
        sources.rkbin.display(),
        rkbin_status
    ));

    if let Some(ref tc) = sources.toolchain {
        let tc_status = if tc.exists() { "found" } else { "MISSING" };
        reporter.status(&format!("  toolchain: {} [{tc_status}]", tc.display()));
    } else {
        reporter.status("  toolchain: (not configured)");
    }

    if let Some(ref ub) = sources.uboot {
        let ub_status = if ub.exists() { "found" } else { "MISSING" };
        reporter.status(&format!("  uboot:     {} [{ub_status}]", ub.display()));
    } else {
        reporter.status("  uboot:     (not configured)");
    }

    if let Some(ref k) = sources.kernel {
        let k_status = if k.exists() { "found" } else { "MISSING" };
        reporter.status(&format!("  kernel:    {} [{k_status}]", k.display()));
    } else {
        reporter.status("  kernel:    (not configured)");
    }
}

/// Walk up from `dest` to find the git clone root directory.
///
/// For a path like `~/.cache/lf/luckfox-sdk/tools/linux/toolchain/arm-rockchip830-...`,
/// we want `~/.cache/lf/luckfox-sdk` as the clone root.
///
/// Strategy: the first ancestor whose name contains "luckfox" or ends with "-sdk",
/// or failing that, the parent of a "tools" or "sysdrv" directory component.
fn find_clone_root(dest: &Path) -> Option<PathBuf> {
    let mut current = dest;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            let name = name.to_string_lossy();
            if name.contains("luckfox") || name.ends_with("-sdk") {
                return Some(current.to_path_buf());
            }
        }
        // Detect by path structure: parent of top-level repo directories
        if current
            .file_name()
            .is_some_and(|n| n == "tools" || n == "sysdrv")
        {
            return current.parent().map(Path::to_path_buf);
        }
        current = parent;
    }
    None
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn find_clone_root_luckfox_sdk() {
        let path = PathBuf::from(
            "/home/user/.cache/lf/luckfox-sdk/tools/linux/toolchain/arm-rockchip830-linux-uclibcgnueabihf",
        );
        let root = find_clone_root(&path);
        assert_eq!(
            root.expect("should find root"),
            PathBuf::from("/home/user/.cache/lf/luckfox-sdk")
        );
    }

    #[test]
    fn find_clone_root_from_uboot_path() {
        let path = PathBuf::from("/home/user/.cache/lf/luckfox-sdk/sysdrv/source/uboot/u-boot");
        let root = find_clone_root(&path);
        assert_eq!(
            root.expect("should find root"),
            PathBuf::from("/home/user/.cache/lf/luckfox-sdk")
        );
    }

    #[test]
    fn find_clone_root_custom_name() {
        let path = PathBuf::from("/opt/my-sdk/tools/linux/toolchain/arm-rockchip830");
        let root = find_clone_root(&path);
        assert_eq!(
            root.expect("should find root"),
            PathBuf::from("/opt/my-sdk")
        );
    }

    #[test]
    fn check_sources_all_missing() {
        let sources = Sources {
            rkbin: PathBuf::from("/nonexistent/rkbin"),
            toolchain: Some(PathBuf::from("/nonexistent/toolchain")),
            uboot: Some(PathBuf::from("/nonexistent/uboot")),
            kernel: None,
        };
        let missing = check_sources(&sources);
        assert_eq!(missing.len(), 3);
        assert_eq!(missing[0].name, "rkbin");
        assert_eq!(missing[1].name, "toolchain");
        assert_eq!(missing[2].name, "uboot");
    }

    #[test]
    fn check_sources_no_optional() {
        let sources = Sources {
            rkbin: PathBuf::from("/nonexistent/rkbin"),
            toolchain: None,
            uboot: None,
            kernel: None,
        };
        let missing = check_sources(&sources);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].name, "rkbin");
    }
}
