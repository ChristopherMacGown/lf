// Docker-based U-Boot compilation with rockusb always enabled

use crate::devices::DeviceProfile;
use crate::error::{Error, Result};
use crate::reporter::Reporter;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Rockusb config fragment — always applied last so rockusb is guaranteed.
const ROCKUSB_FRAGMENT: &str = "\
CONFIG_CMD_ROCKUSB=y
CONFIG_USB_FUNCTION_ROCKUSB=y
CONFIG_USB_GADGET=y
CONFIG_USB_GADGET_DOWNLOAD=y
CONFIG_USB_DWC3_GADGET=y
CONFIG_USB_DWC3=y
CONFIG_DM_USB=y
CONFIG_USB_GADGET_DUALSPEED=y
CONFIG_USB_GADGET_VENDOR_NUM=0x2207
CONFIG_USB_GADGET_PRODUCT_NUM=0x110c
CONFIG_USB=y
CONFIG_FASTBOOT_BUF_ADDR=0x800800
CONFIG_FASTBOOT_BUF_SIZE=0x04000000
";

const DOCKER_IMAGE: &str = "lf-uboot-builder";

/// Build U-Boot inside Docker.
///
/// `uboot_src` — path to the U-Boot source tree (contains make.sh, configs/, etc.)
/// `rkbin`     — path to the rkbin repository (binary blobs + tools)
/// `toolchain` — path to arm-rockchip830 toolchain root
/// `profile`   — target device profile (provides defconfig + medium fragment)
/// `output_dir`— where to place uboot.img and idblock.img
pub fn build_uboot(
    uboot_src: &Path,
    rkbin: &Path,
    toolchain: &Path,
    profile: &DeviceProfile,
    output_dir: &Path,
    reporter: &Reporter,
) -> Result<UBootOutput> {
    // Validate inputs
    if !uboot_src.join("make.sh").exists() {
        return Err(Error::Build(format!(
            "U-Boot source missing make.sh: {}",
            uboot_src.display()
        )));
    }
    if !uboot_src
        .join("configs")
        .join(profile.uboot_defconfig)
        .exists()
    {
        return Err(Error::Build(format!(
            "Defconfig not found: {}/configs/{}",
            uboot_src.display(),
            profile.uboot_defconfig
        )));
    }
    if !rkbin.join("tools").exists() {
        return Err(Error::Build(format!(
            "rkbin missing tools/ directory: {}",
            rkbin.display()
        )));
    }

    let cross_compile = find_cross_compile(toolchain)?;

    // Ensure Docker image exists
    ensure_docker_image(reporter)?;

    // Ensure output directory exists
    std::fs::create_dir_all(output_dir)
        .map_err(|e| Error::Build(format!("Failed to create output dir: {e}")))?;

    // Generate build script
    let script = generate_build_script(profile, &cross_compile);

    reporter.status("Compiling U-Boot in Docker...");

    let mut cmd = Command::new("docker");
    cmd.arg("run")
        .arg("--rm")
        .args(["--platform", "linux/amd64"])
        // Mount U-Boot source read-only
        .args(["-v", &format!("{}:/mnt/uboot-src:ro", uboot_src.display())])
        // Mount rkbin read-only
        .args(["-v", &format!("{}:/mnt/rkbin:ro", rkbin.display())])
        // Mount toolchain read-only
        .args(["-v", &format!("{}:/mnt/toolchain:ro", toolchain.display())])
        // Mount output directory writable
        .args(["-v", &format!("{}:/output", output_dir.display())])
        .arg(DOCKER_IMAGE)
        .args(["bash", "-c", &script]);

    if reporter.is_verbose() {
        // Stream stdout/stderr directly to terminal
        let status = cmd
            .status()
            .map_err(|e| Error::Build(format!("Failed to run docker: {e}")))?;
        if !status.success() {
            return Err(Error::Build(format!(
                "U-Boot build failed (exit code {:?})",
                status.code()
            )));
        }
    } else {
        // Capture output — only show on failure
        let output = cmd
            .output()
            .map_err(|e| Error::Build(format!("Failed to run docker: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: String = stderr
                .lines()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            return Err(Error::Build(format!(
                "U-Boot build failed (exit code {:?}):\n{tail}",
                output.status.code()
            )));
        }
    }

    // Verify outputs exist
    let uboot_img = output_dir.join("uboot.img");

    if !uboot_img.exists() {
        return Err(Error::Build(
            "U-Boot build did not produce uboot.img".to_string(),
        ));
    }

    // make.sh --spl produces an idblock.img using the compiled SPL
    let idblock_img = output_dir.join("idblock.img");
    let idblock_img = if idblock_img.exists() {
        Some(idblock_img)
    } else {
        None
    };

    Ok(UBootOutput {
        uboot_img,
        idblock_img,
    })
}

/// Paths to the U-Boot build outputs.
pub struct UBootOutput {
    pub uboot_img: PathBuf,
    /// Idblock built with the compiled SPL (via `make.sh --spl`).
    pub idblock_img: Option<PathBuf>,
}

/// Find the cross-compile prefix inside the toolchain directory.
///
/// Looks for `bin/<triple>-gcc` and returns the `<triple>-` prefix
/// suitable for passing as `CROSS_COMPILE`.
pub fn find_cross_compile(toolchain: &Path) -> Result<String> {
    let bin_dir = toolchain.join("bin");
    if !bin_dir.exists() {
        return Err(Error::Build(format!(
            "Toolchain has no bin/ directory: {}",
            toolchain.display()
        )));
    }

    // Look for *-gcc in bin/
    let entries = std::fs::read_dir(&bin_dir)
        .map_err(|e| Error::Build(format!("Failed to read toolchain bin/: {e}")))?;

    for entry in entries {
        let entry = entry.map_err(|e| Error::Build(format!("Failed to read dir entry: {e}")))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with("-gcc") && !name.ends_with("-gcc.br_real") {
            let prefix = &name[..name.len() - 3]; // strip "gcc", keep trailing "-"
            return Ok(format!("/mnt/toolchain/bin/{prefix}"));
        }
    }

    Err(Error::Build(format!(
        "No *-gcc found in toolchain bin/: {}",
        bin_dir.display()
    )))
}

/// Discover the toolchain path by convention.
///
/// Priority:
/// 1. Explicit `toolchain` from lf.toml `sources.toolchain`
/// 2. Convention: look for `tools/linux/toolchain/arm-rockchip830-*/`
///    relative to the SDK root (derived from rkbin sibling)
/// 3. `LF_TOOLCHAIN` environment variable
pub fn discover_toolchain(explicit: Option<&Path>, rkbin: &Path) -> Result<PathBuf> {
    // 1. Explicit path from config
    if let Some(p) = explicit {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        return Err(Error::Build(format!(
            "Configured toolchain path does not exist: {}",
            p.display()
        )));
    }

    // 2. Convention: rkbin is at <sdk>/sources/rkbin,
    //    toolchain is at <sdk>/sources/sdk/tools/linux/toolchain/arm-rockchip830-*/
    //    or <sdk>/tools/linux/toolchain/arm-rockchip830-*/
    if let Some(rkbin_parent) = rkbin.parent() {
        let search_roots = [
            // <sdk>/sources/rkbin → sibling sdk/tools/linux/toolchain/
            rkbin_parent.join("sdk/tools/linux/toolchain"),
            // <sdk>/sources/rkbin → parent <sdk>/tools/linux/toolchain/
            rkbin_parent
                .parent()
                .map(|p| p.join("tools/linux/toolchain"))
                .unwrap_or_default(),
        ];

        for search_root in &search_roots {
            if let Some(tc) = find_toolchain_in(search_root) {
                return Ok(tc);
            }
        }
    }

    // 3. Default cache location (~/.cache/lf/luckfox-sdk/tools/linux/toolchain/)
    if let Ok(home) = std::env::var("HOME") {
        let cache_tc = PathBuf::from(home).join(".cache/lf/luckfox-sdk/tools/linux/toolchain");
        if let Some(tc) = find_toolchain_in(&cache_tc) {
            return Ok(tc);
        }
    }

    // 4. Environment variable
    if let Ok(val) = std::env::var("LF_TOOLCHAIN") {
        let p = PathBuf::from(&val);
        if p.exists() {
            return Ok(p);
        }
        return Err(Error::Build(format!(
            "LF_TOOLCHAIN path does not exist: {val}"
        )));
    }

    Err(Error::Build(
        "Could not find ARM toolchain. Set sources.toolchain in lf.toml \
         or LF_TOOLCHAIN environment variable."
            .to_string(),
    ))
}

/// Look for an `arm-rockchip830-*` directory inside `search_root`.
fn find_toolchain_in(search_root: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(search_root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("arm-rockchip830") && entry.path().join("bin").exists() {
            return Some(entry.path());
        }
    }
    None
}

/// Ensure the Docker builder image exists, creating it if needed.
fn ensure_docker_image(reporter: &Reporter) -> Result<()> {
    // Check if image already exists
    let check = Command::new("docker")
        .args(["image", "inspect", DOCKER_IMAGE])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| Error::Build(format!("Failed to run docker: {e}")))?;

    if check.success() {
        return Ok(());
    }

    reporter.status(&format!("Building Docker image {DOCKER_IMAGE}..."));

    // Build the image — includes all host tools needed by U-Boot's
    // make.sh, fit_nodes.sh, compress.sh, and Makefile.lib.
    let dockerfile = "\
FROM --platform=linux/amd64 ubuntu:22.04
RUN apt-get update && apt-get install -y --no-install-recommends \
    make gcc libc6-dev bc python3 bison flex \
    libssl-dev openssl \
    device-tree-compiler \
    lzma lz4 bzip2 xz-utils \
    && rm -rf /var/lib/apt/lists/*
";

    let mut child = Command::new("docker")
        .args([
            "build",
            "--platform",
            "linux/amd64",
            "-t",
            DOCKER_IMAGE,
            "-",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::Build(format!("Failed to spawn docker build: {e}")))?;

    // Write Dockerfile to stdin, then drop to close the pipe
    if let Some(ref mut stdin) = child.stdin {
        let _ = stdin.write_all(dockerfile.as_bytes());
    }
    child.stdin.take(); // close stdin so docker reads EOF

    let result = child
        .wait_with_output()
        .map_err(|e| Error::Build(format!("Failed to wait for docker build: {e}")))?;

    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        return Err(Error::Build(format!(
            "Failed to build Docker image {DOCKER_IMAGE}: {stderr}"
        )));
    }

    Ok(())
}

/// Generate the bash build script that runs inside Docker.
fn generate_build_script(profile: &DeviceProfile, cross_compile: &str) -> String {
    let mut script = String::with_capacity(1024);

    // Copy source to writable directory (source mount is read-only)
    script.push_str("set -e\n");
    script.push_str("mkdir -p /build\n");
    script.push_str("cp -a /mnt/uboot-src /build/u-boot\n");
    // Copy rkbin as sibling (make.sh expects ../rkbin/).
    // Must be a real copy, not a symlink — scripts/spl.sh creates a tmp/
    // directory inside rkbin during post-processing.
    script.push_str("cp -a /mnt/rkbin /build/rkbin\n");

    // Write rockusb config fragment into configs/ so Kconfig merge finds it
    script.push_str("cat > /build/u-boot/configs/lf-rockusb.config << 'ROCKUSB_EOF'\n");
    script.push_str(ROCKUSB_FRAGMENT);
    script.push_str("ROCKUSB_EOF\n");

    // Configure: base defconfig + medium fragment + rockusb (always last).
    // Pipe yes "" to accept defaults for any new Kconfig symbols.
    let _ = write!(
        script,
        "cd /build/u-boot\n\
         yes \"\" | make {defconfig} {medium} lf-rockusb.config\n",
        defconfig = profile.uboot_defconfig,
        medium = profile.uboot_medium_fragment,
    );

    // Compile + post-process via make.sh.
    // Pass CROSS_COMPILE as a CLI arg — make.sh has its own select_toolchain()
    // that ignores the env var and falls back to hardcoded ../prebuilts/gcc/
    // paths which don't exist in Docker.
    //
    // With no board arg and an existing .config, make.sh compiles and then
    // runs pack_images (FIT path for RV1106 → produces uboot.img).
    let _ = writeln!(
        script,
        "export CROSS_COMPILE={cross_compile}\n\
         ./make.sh CROSS_COMPILE={cross_compile}"
    );

    // Copy uboot.img to output (always produced by pack_images)
    script.push_str("cp uboot.img /output/\n");

    // Build the idblock using the compiled SPL (not the rkbin "tiny boot" blob).
    // make.sh --spl triggers pack_spl_loader_image(), which runs scripts/spl.sh
    // with the just-compiled spl/u-boot-spl.bin to produce an idblock.img in the
    // RKNS new IDB format that the SoC ROM expects.
    let _ = writeln!(script, "./make.sh --spl CROSS_COMPILE={cross_compile}");
    script.push_str("if [ -f *idblock*.img ]; then cp *idblock*.img /output/idblock.img; fi\n");

    script
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::devices;

    #[test]
    fn rockusb_fragment_contains_required_configs() {
        assert!(ROCKUSB_FRAGMENT.contains("CONFIG_CMD_ROCKUSB=y"));
        assert!(ROCKUSB_FRAGMENT.contains("CONFIG_USB_GADGET=y"));
        assert!(ROCKUSB_FRAGMENT.contains("CONFIG_USB_DWC3=y"));
    }

    #[test]
    fn generate_script_contains_defconfig() {
        let profile = devices::get_device("pico-pro-max").expect("device exists");
        let script = generate_build_script(
            profile,
            "/mnt/toolchain/bin/arm-rockchip830-linux-uclibcgnueabihf-",
        );
        assert!(script.contains("make rv1106_defconfig rk-sfc.config lf-rockusb.config"));
        assert!(script.contains(
            "./make.sh CROSS_COMPILE=/mnt/toolchain/bin/arm-rockchip830-linux-uclibcgnueabihf-"
        ));
        assert!(script.contains("cp uboot.img /output/"));
    }

    #[test]
    fn generate_script_emmc_device() {
        let profile = devices::get_device("pico").expect("device exists");
        let script = generate_build_script(
            profile,
            "/mnt/toolchain/bin/arm-rockchip830-linux-uclibcgnueabihf-",
        );
        assert!(script.contains("rk-emmc.config"));
    }

    #[test]
    fn find_cross_compile_missing_bin() {
        let tmp = tempfile::TempDir::new().expect("create temp dir");
        let result = find_cross_compile(tmp.path());
        let err = result.expect_err("should fail without bin/");
        assert!(err.to_string().contains("no bin/"));
    }

    #[test]
    fn discover_toolchain_no_convention_match() {
        // With no explicit path and no SDK convention match, discovery should fail
        // (assuming LF_TOOLCHAIN is not set in the test environment).
        let tmp = tempfile::TempDir::new().expect("create temp dir");
        // Use a fake rkbin path that has no sibling toolchain
        let fake_rkbin = tmp.path().join("rkbin");
        std::fs::create_dir_all(&fake_rkbin).expect("mkdir");
        let result = discover_toolchain(None, &fake_rkbin);
        // Either fails or finds LF_TOOLCHAIN from env — both are valid outcomes
        // The key invariant: it doesn't panic.
        let _ = result;
    }

    #[test]
    fn discover_toolchain_explicit_path() {
        let tmp = tempfile::TempDir::new().expect("create temp dir");
        let tc_dir = tmp.path().join("my-toolchain");
        std::fs::create_dir_all(&tc_dir).expect("mkdir");
        let result = discover_toolchain(Some(&tc_dir), tmp.path());
        assert_eq!(result.expect("should succeed"), tc_dir);
    }
}
