// Firmware project management (lf.toml configuration)

use crate::error::{Error, Result};

use facet::Facet;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Project configuration (root of lf.toml)
#[derive(Debug, Clone, Facet)]
pub struct ProjectConfig {
    pub project: ProjectInfo,
    pub sources: Sources,
    pub kernel: Option<KernelConfig>,
    pub uboot: Option<UBootConfig>,
    pub rootfs: HashMap<String, RootfsConfig>,
    pub targets: Vec<Target>,
    pub build: BuildConfig,
    pub env: HashMap<String, String>,
}

#[derive(Debug, Clone, Facet)]
pub struct ProjectInfo {
    pub name: String,
    pub device: Option<String>, // Default device for single-device projects
}

#[derive(Debug, Clone, Facet)]
pub struct Sources {
    pub rkbin: PathBuf,
    pub toolchain: Option<PathBuf>,
}

#[derive(Debug, Clone, Facet)]
pub struct KernelConfig {
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub commit: Option<String>,
    pub path: Option<PathBuf>,     // Local path (overrides repo)
    pub prebuilt: Option<PathBuf>, // Skip build, use prebuilt
    pub defconfig: Option<String>,
    pub config_fragments: Vec<PathBuf>,
    pub patches: Vec<PathBuf>,
    pub dtb: Option<String>,
}

#[derive(Debug, Clone, Facet)]
pub struct UBootConfig {
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub commit: Option<String>,
    pub path: Option<PathBuf>,
    pub prebuilt: Option<PathBuf>,
    pub defconfig: Option<String>,
    pub config_fragments: Vec<PathBuf>,
    pub patches: Vec<PathBuf>,
}

#[derive(Debug, Clone, Facet)]
pub struct RootfsConfig {
    #[facet(rename = "type")]
    pub rootfs_type: String, // "alpine", "ubuntu"
    pub version: Option<String>, // "3.21", "22.04"
    pub arch: Option<String>,    // "armv7", "armhf"
    pub packages: Vec<String>,
    pub init: Option<String>, // "openrc", "systemd"
    pub overlay: Option<PathBuf>,
    pub scripts: Vec<PathBuf>,
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, Facet)]
pub struct Target {
    pub device: String,
    pub name: Option<String>,
    pub rootfs: Option<String>, // References rootfs.<name>
    pub description: Option<String>,
    pub kernel: Option<TargetKernelOverride>,
}

#[derive(Debug, Clone, Facet)]
pub struct TargetKernelOverride {
    pub config_fragments: Vec<PathBuf>,
    pub dtb: Option<String>,
}

#[derive(Debug, Clone, Facet)]
pub struct BuildConfig {
    pub model: Option<String>,
    pub manufacturer: Option<String>,
    pub output: Option<PathBuf>,
    pub docker: Option<bool>,
    pub builder: Option<String>,
    pub build_dir: Option<PathBuf>,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            model: Some("Luckfox".to_string()),
            manufacturer: Some("Luckfox".to_string()),
            output: Some(PathBuf::from("output/update.img")),
            docker: Some(true),
            builder: Some("lf-builder".to_string()),
            build_dir: Some(PathBuf::from("build")),
        }
    }
}

/// Expand leading `~` or `~/` in a path to the user's home directory.
fn expand_tilde(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if (s == "~" || s.starts_with("~/"))
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(&s[2..]);
    }
    p.to_path_buf()
}

/// Load project configuration from lf.toml
pub fn load_config(path: &Path) -> Result<ProjectConfig> {
    let content = fs::read_to_string(path)
        .map_err(|e| Error::Config(format!("Failed to read {}: {e}", path.display())))?;

    let mut config: ProjectConfig = facet_toml::from_str(&content)
        .map_err(|e| Error::Config(format!("Failed to parse {}: {e}", path.display())))?;

    // Expand ~ in paths
    config.sources.rkbin = expand_tilde(&config.sources.rkbin);
    if let Some(ref p) = config.sources.toolchain {
        config.sources.toolchain = Some(expand_tilde(p));
    }

    Ok(config)
}

/// Find lf.toml in current directory or parents
pub fn find_project_root() -> Option<PathBuf> {
    let mut current = std::env::current_dir().ok()?;
    loop {
        let config_path = current.join("lf.toml");
        if config_path.exists() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

/// Generate default lf.toml content for a device
pub fn generate_default_config(project_name: &str, device: &str) -> String {
    format!(
        r#"[project]
name = "{project_name}"
device = "{device}"

[sources]
# Path to rkbin repository (binary blobs)
rkbin = "~/rkbin"

# Kernel configuration
[kernel]
repo = "https://github.com/LuckfoxTECH/luckfox-pico"
branch = "main"
# Or use local path: path = "../kernel"
# Or use prebuilt: prebuilt = "prebuilt/boot.img"

# U-Boot configuration
[uboot]
repo = "https://github.com/LuckfoxTECH/luckfox-pico"
branch = "main"
# Or use prebuilt: prebuilt = "prebuilt/uboot.img"

# Rootfs variants
[rootfs.alpine-minimal]
type = "alpine"
version = "3.21"
arch = "armv7"
packages = [
    "openrc",
    "agetty",
    "dropbear",
    "mtd-utils-ubi"
]
init = "openrc"
overlay = "rootfs-overlay/"
scripts = ["scripts/setup-alpine.sh"]

[rootfs.ubuntu-full]
type = "ubuntu"
version = "22.04"
arch = "armhf"
packages = [
    "systemd",
    "openssh-server",
    "vim",
    "htop"
]
init = "systemd"
overlay = "rootfs-overlay/"
scripts = ["scripts/setup-ubuntu.sh"]

# Build targets
[[targets]]
device = "{device}"
rootfs = "alpine-minimal"
description = "Alpine-based minimal firmware"

# Build configuration
[build]
model = "CustomFirmware"
manufacturer = "MyCompany"
output = "output/update.img"
docker = true
builder = "lf-builder"

# Custom U-Boot environment variables (optional)
[env]
# custom_var = "value"
"#
    )
}

/// Initialize project directory structure
pub fn init_project_structure(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root.join("sources/kernel"))?;
    fs::create_dir_all(root.join("sources/uboot"))?;
    fs::create_dir_all(root.join("sources/rootfs"))?;
    fs::create_dir_all(root.join("rootfs-overlay/etc"))?;
    fs::create_dir_all(root.join("rootfs-overlay/usr/bin"))?;
    fs::create_dir_all(root.join("scripts"))?;
    fs::create_dir_all(root.join("configs/kernel"))?;
    fs::create_dir_all(root.join("configs/uboot"))?;
    fs::create_dir_all(root.join("patches/kernel"))?;
    fs::create_dir_all(root.join("patches/uboot"))?;
    fs::create_dir_all(root.join("build"))?;
    fs::create_dir_all(root.join("output"))?;

    // Create .gitignore
    let gitignore = root.join(".gitignore");
    fs::write(gitignore, "build/\noutput/\n.lf-cache/\n*.img\n*.bin\n")?;

    // Create sample scripts
    let alpine_setup = root.join("scripts/setup-alpine.sh");
    fs::write(
        &alpine_setup,
        "#!/bin/sh\n# Alpine rootfs setup script\nset -e\n\necho \"Setting up Alpine rootfs...\"\n",
    )?;

    let ubuntu_setup = root.join("scripts/setup-ubuntu.sh");
    fs::write(
        &ubuntu_setup,
        "#!/bin/bash\n# Ubuntu rootfs setup script\nset -e\n\necho \"Setting up Ubuntu rootfs...\"\n",
    )?;

    // Make scripts executable
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        fs::set_permissions(&alpine_setup, perms.clone())?;
        fs::set_permissions(&ubuntu_setup, perms)?;
    }

    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_minimal_config() {
        let toml = r#"
[project]
name = "test"
device = "pico-pro-max"

[sources]
rkbin = "~/rkbin"

[build]
"#;
        let config: ProjectConfig = facet_toml::from_str(toml).expect("unwrap");
        assert_eq!(config.project.name, "test");
        assert_eq!(config.project.device.expect("unwrap"), "pico-pro-max");
    }

    #[test]
    fn parse_full_config() {
        let toml = generate_default_config("my-fw", "pico-pro-max");
        let config: ProjectConfig = facet_toml::from_str(&toml).expect("unwrap");
        assert_eq!(config.project.name, "my-fw");
        assert_eq!(config.rootfs.len(), 2);
        assert!(config.rootfs.contains_key("alpine-minimal"));
        assert!(config.rootfs.contains_key("ubuntu-full"));
        assert_eq!(config.targets.len(), 1);
    }
}
