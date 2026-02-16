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
    pub device: Option<String>,    // Default device for single-device projects
    pub hostname: Option<String>,  // Device hostname (default: project name)
    pub ip: Option<String>,        // USB network IP address (default: 172.16.42.1)
}

#[derive(Debug, Clone, Facet)]
pub struct Sources {
    pub rkbin: PathBuf,
    pub toolchain: Option<PathBuf>,
    pub uboot: Option<PathBuf>,
    pub kernel: Option<PathBuf>,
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
    if let Some(ref p) = config.sources.uboot {
        config.sources.uboot = Some(expand_tilde(p));
    }
    if let Some(ref p) = config.sources.kernel {
        config.sources.kernel = Some(expand_tilde(p));
    }

    // Expand ~ in kernel config paths
    if let Some(ref mut kc) = config.kernel {
        if let Some(ref p) = kc.path {
            kc.path = Some(expand_tilde(p));
        }
        if let Some(ref p) = kc.prebuilt {
            kc.prebuilt = Some(expand_tilde(p));
        }
        kc.config_fragments = kc
            .config_fragments
            .iter()
            .map(|p| expand_tilde(p))
            .collect();
        kc.patches = kc.patches.iter().map(|p| expand_tilde(p)).collect();
    }

    // Expand ~ in uboot config paths
    if let Some(ref mut ub) = config.uboot {
        if let Some(ref p) = ub.path {
            ub.path = Some(expand_tilde(p));
        }
        if let Some(ref p) = ub.prebuilt {
            ub.prebuilt = Some(expand_tilde(p));
        }
        ub.config_fragments = ub
            .config_fragments
            .iter()
            .map(|p| expand_tilde(p))
            .collect();
        ub.patches = ub.patches.iter().map(|p| expand_tilde(p)).collect();
    }

    // Expand ~ in rootfs config paths
    for rc in config.rootfs.values_mut() {
        if let Some(ref p) = rc.overlay {
            rc.overlay = Some(expand_tilde(p));
        }
        rc.scripts = rc.scripts.iter().map(|p| expand_tilde(p)).collect();
    }

    // Expand ~ in build config paths
    if let Some(ref p) = config.build.output {
        config.build.output = Some(expand_tilde(p));
    }
    if let Some(ref p) = config.build.build_dir {
        config.build.build_dir = Some(expand_tilde(p));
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
# hostname = "{project_name}"
# ip = "172.16.42.1"

[sources]
rkbin = "~/.cache/lf/rkbin"
toolchain = "~/.cache/lf/luckfox-sdk/tools/linux/toolchain/arm-rockchip830-linux-uclibcgnueabihf"
uboot = "~/.cache/lf/luckfox-sdk/sysdrv/source/uboot/u-boot"
kernel = "~/.cache/lf/luckfox-sdk/sysdrv/source/kernel"

[kernel]
# prebuilt = "prebuilt/boot.img"
path = "~/.cache/lf/luckfox-sdk/sysdrv/source/kernel"
defconfig = "luckfox_rv1106_linux_defconfig"

[uboot]
# Built from sources.uboot by default (with rockusb always enabled).
# prebuilt = "prebuilt/uboot.img"

[rootfs.alpine]
type = "alpine"
version = "3.21"
arch = "armv7"
packages = ["openrc", "agetty", "dropbear"]
init = "openrc"
overlay = "overlay/"

[[targets]]
device = "{device}"
rootfs = "alpine"

[build]
"#
    )
}

/// A section from the template config file.
pub struct TemplateSection {
    /// Section header line, e.g. "[kernel]"
    pub header: String,
    /// Body text (lines after header, up to next section)
    pub body: String,
}

/// A planned set of changes to bring lf.toml up to date with the current template.
pub struct ConfigUpgrade {
    /// Whole sections missing from the file.
    pub missing_sections: Vec<TemplateSection>,
    /// Individual keys missing within [sources].
    pub missing_source_keys: Vec<String>,
}

impl ConfigUpgrade {
    pub fn is_empty(&self) -> bool {
        self.missing_sections.is_empty() && self.missing_source_keys.is_empty()
    }
}

/// Split text into sections: each starts with a line matching `[...]` or `[[...]]`.
/// Returns (header, body) pairs. Content before the first header is discarded.
fn extract_sections(text: &str) -> Vec<TemplateSection> {
    let mut sections = Vec::new();
    let mut current_header: Option<String> = None;
    let mut current_body = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if (trimmed.starts_with('[') && trimmed.ends_with(']'))
            || (trimmed.starts_with("[[") && trimmed.ends_with("]]"))
        {
            // Flush previous section
            if let Some(header) = current_header.take() {
                sections.push(TemplateSection {
                    header,
                    body: std::mem::take(&mut current_body),
                });
            }
            current_header = Some(trimmed.to_string());
        } else if current_header.is_some() {
            current_body.push_str(line);
            current_body.push('\n');
        }
    }
    // Flush last section
    if let Some(header) = current_header {
        sections.push(TemplateSection {
            header,
            body: current_body,
        });
    }
    sections
}

/// Normalize a section header for comparison (lowercase, no whitespace).
fn normalize_header(h: &str) -> String {
    h.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// Extract the set of section headers present in a config file's raw text.
fn existing_headers(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| {
            (line.starts_with('[') && line.ends_with(']'))
                || (line.starts_with("[[") && line.ends_with("]]"))
        })
        .map(normalize_header)
        .collect()
}

/// Extract lines belonging to the [sources] section from raw text.
fn extract_sources_block(text: &str) -> Vec<String> {
    let mut in_sources = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "[sources]" {
            in_sources = true;
            continue;
        }
        if in_sources
            && ((trimmed.starts_with('[') && trimmed.ends_with(']'))
                || (trimmed.starts_with("[[") && trimmed.ends_with("]]")))
        {
            break;
        }
        if in_sources {
            lines.push(line.to_string());
        }
    }
    lines
}

/// Check whether a key name appears in a set of lines (as `key =` or `# key =`).
fn source_block_has_key(lines: &[String], key: &str) -> bool {
    let pattern_bare = format!("{key} ");
    let pattern_eq = format!("{key}=");
    lines.iter().any(|line| {
        let t = line.trim().trim_start_matches('#').trim_start();
        t.starts_with(&pattern_bare) || t.starts_with(&pattern_eq)
    })
}

/// Compare existing lf.toml against the current template and return planned changes.
pub fn plan_config_upgrade(config_path: &Path) -> Result<ConfigUpgrade> {
    let existing_text = fs::read_to_string(config_path)
        .map_err(|e| Error::Config(format!("Failed to read {}: {e}", config_path.display())))?;

    // Minimally parse to get project name and device
    let mini: ProjectConfig = facet_toml::from_str(&existing_text)
        .map_err(|e| Error::Config(format!("Failed to parse {}: {e}", config_path.display())))?;
    let name = &mini.project.name;
    let device = mini.project.device.as_deref().unwrap_or("pico-pro-max");

    let template_text = generate_default_config(name, device);
    let template_sections = extract_sections(&template_text);
    let existing_hdrs = existing_headers(&existing_text);

    // Find missing sections
    let missing_sections: Vec<TemplateSection> = template_sections
        .into_iter()
        .filter(|ts| {
            let norm = normalize_header(&ts.header);
            // Skip [project] — it always exists
            norm != "[project]" && !existing_hdrs.contains(&norm)
        })
        .collect();

    // Check for missing keys within [sources]
    let existing_src = extract_sources_block(&existing_text);
    let template_src = extract_sources_block(&template_text);
    let mut missing_source_keys = Vec::new();
    for tline in &template_src {
        let trimmed = tline.trim().trim_start_matches('#').trim_start();
        if let Some(key) = trimmed.split(['=', ' ']).next()
            && !key.is_empty()
            && !source_block_has_key(&existing_src, key)
        {
            missing_source_keys.push(tline.clone());
        }
    }

    Ok(ConfigUpgrade {
        missing_sections,
        missing_source_keys,
    })
}

/// Produce the upgraded file content without writing to disk.
pub fn render_config_upgrade(original: &str, upgrade: &ConfigUpgrade) -> String {
    let mut text = original.to_string();

    // Insert missing source keys into [sources] block
    if !upgrade.missing_source_keys.is_empty() {
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        let mut insert_at = None;
        let mut in_sources = false;
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed == "[sources]" {
                in_sources = true;
                continue;
            }
            if in_sources
                && ((trimmed.starts_with('[') && trimmed.ends_with(']'))
                    || (trimmed.starts_with("[[") && trimmed.ends_with("]]")))
            {
                // Insert before this header; back up past blank lines
                let mut pos = i;
                while pos > 0 && lines[pos - 1].trim().is_empty() {
                    pos -= 1;
                }
                insert_at = Some(pos);
                break;
            }
        }
        let pos = insert_at.unwrap_or(lines.len());
        for (j, key_line) in upgrade.missing_source_keys.iter().enumerate() {
            lines.insert(pos + j, key_line.clone());
        }
        text = lines.join("\n");
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }

    // Append missing sections
    for section in &upgrade.missing_sections {
        if !text.ends_with("\n\n") {
            if text.ends_with('\n') {
                text.push('\n');
            } else {
                text.push_str("\n\n");
            }
        }
        text.push_str(&section.header);
        text.push('\n');
        text.push_str(&section.body);
    }

    text
}

/// Apply planned changes: append missing sections, insert missing source keys.
#[cfg(test)]
fn apply_config_upgrade(config_path: &Path, upgrade: &ConfigUpgrade) -> Result<()> {
    let original = fs::read_to_string(config_path)
        .map_err(|e| Error::Config(format!("Failed to read {}: {e}", config_path.display())))?;

    let text = render_config_upgrade(&original, upgrade);

    fs::write(config_path, &text)
        .map_err(|e| Error::Config(format!("Failed to write {}: {e}", config_path.display())))?;
    Ok(())
}

/// Initialize project directory structure
pub fn init_project_structure(root: &Path) -> std::io::Result<()> {
    fs::create_dir_all(root.join("overlay"))?;

    // Create .gitignore
    fs::write(
        root.join(".gitignore"),
        "build/\n.lf-cache/\n*.img\n*.bin\n",
    )?;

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
        assert_eq!(config.rootfs.len(), 1);
        assert!(config.rootfs.contains_key("alpine"));
        assert_eq!(config.targets.len(), 1);
        assert_eq!(config.targets[0].device, "pico-pro-max");
        assert_eq!(config.targets[0].rootfs.as_deref(), Some("alpine"));
    }

    #[test]
    fn upgrade_detects_missing_section() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("lf.toml");
        // Config without [kernel]
        fs::write(
            &path,
            r#"[project]
name = "test"
device = "pico-pro-max"

[sources]
rkbin = "~/rkbin"
toolchain = "~/toolchain"
uboot = "~/uboot"

[uboot]

[rootfs.alpine]
type = "alpine"
version = "3.21"
arch = "armv7"
packages = ["openrc", "agetty", "dropbear"]
init = "openrc"
overlay = "overlay/"

[[targets]]
device = "pico-pro-max"
rootfs = "alpine"

[build]
"#,
        )
        .expect("write");

        let upgrade = plan_config_upgrade(&path).expect("plan");
        let headers: Vec<&str> = upgrade
            .missing_sections
            .iter()
            .map(|s| s.header.as_str())
            .collect();
        assert!(
            headers.contains(&"[kernel]"),
            "should detect missing [kernel], got: {headers:?}"
        );
        assert!(
            !headers.contains(&"[uboot]"),
            "should not report [uboot] as missing"
        );
    }

    #[test]
    fn upgrade_detects_missing_source_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("lf.toml");
        // [sources] without uboot key
        fs::write(
            &path,
            r#"[project]
name = "test"
device = "pico-pro-max"

[sources]
rkbin = "~/rkbin"
toolchain = "~/toolchain"

[kernel]

[uboot]

[rootfs.alpine]
type = "alpine"
version = "3.21"
arch = "armv7"
packages = ["openrc", "agetty", "dropbear"]
init = "openrc"
overlay = "overlay/"

[[targets]]
device = "pico-pro-max"
rootfs = "alpine"

[build]
"#,
        )
        .expect("write");

        let upgrade = plan_config_upgrade(&path).expect("plan");
        assert!(
            upgrade
                .missing_source_keys
                .iter()
                .any(|k| k.contains("uboot")),
            "should detect missing uboot source key, got: {:?}",
            upgrade.missing_source_keys
        );
    }

    #[test]
    fn upgrade_up_to_date() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("lf.toml");
        let full = generate_default_config("test", "pico-pro-max");
        fs::write(&path, &full).expect("write");

        let upgrade = plan_config_upgrade(&path).expect("plan");
        assert!(
            upgrade.is_empty(),
            "full template should be up to date, got {} sections and {} keys",
            upgrade.missing_sections.len(),
            upgrade.missing_source_keys.len()
        );
    }

    #[test]
    fn upgrade_apply_appends() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("lf.toml");
        fs::write(
            &path,
            r#"[project]
name = "test"
device = "pico-pro-max"

[sources]
rkbin = "~/rkbin"
toolchain = "~/toolchain"
uboot = "~/uboot"

[uboot]

[rootfs.alpine]
type = "alpine"
version = "3.21"
arch = "armv7"
packages = ["openrc", "agetty", "dropbear"]
init = "openrc"
overlay = "overlay/"

[[targets]]
device = "pico-pro-max"
rootfs = "alpine"

[build]
"#,
        )
        .expect("write");

        let upgrade = plan_config_upgrade(&path).expect("plan");
        assert!(!upgrade.is_empty(), "should have changes");

        apply_config_upgrade(&path, &upgrade).expect("apply");

        let result = fs::read_to_string(&path).expect("read");
        assert!(
            result.contains("[kernel]"),
            "should contain [kernel] after apply"
        );

        // Verify the result still parses
        let _config: ProjectConfig = facet_toml::from_str(&result).expect("parse after upgrade");

        // Running again should show nothing to do
        let upgrade2 = plan_config_upgrade(&path).expect("plan2");
        assert!(
            upgrade2.is_empty(),
            "should be up to date after apply, got {} sections and {} keys",
            upgrade2.missing_sections.len(),
            upgrade2.missing_source_keys.len()
        );
    }
}
