// Docker-based Linux kernel compilation and FIT image generation

use crate::devices::DeviceProfile;
use crate::error::{Error, Result};
use crate::reporter::Reporter;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Default kernel defconfig for Luckfox devices.
const DEFAULT_DEFCONFIG: &str = "luckfox_rv1106_linux_defconfig";

const DOCKER_IMAGE: &str = "lf-kernel-builder";

/// Built-in config fragment that strips drivers unnecessary for RV1103/RV1106.
///
/// Conservative: only disables things that are categorically impossible on this
/// hardware (x86-specific, wrong platform thermal, etc.) to avoid breaking
/// Kconfig dependency chains. Users can add more aggressive trimming via their
/// own config_fragments in lf.toml.
const BUILTIN_TRIM_FRAGMENT: &str = "\
# lf: built-in trim fragment for RV1103/RV1106
# Conservative — only x86/platform-specific items that cannot exist on this SoC.

# -- x86-only thermal drivers (ARM SoC, not x86) --
# CONFIG_THERMAL_SAMSUNG is not set
# CONFIG_INTEL_TCC_COOLING is not set
# CONFIG_INTEL_POWERCLAMP is not set
# CONFIG_X86_PKG_TEMP_THERMAL is not set
# CONFIG_INTEL_SOC_DTS_THERMAL is not set

# -- x86/ACPI (ARM SoC uses devicetree, not ACPI) --
# CONFIG_ACPI is not set
# CONFIG_X86_PLATFORM_DEVICES is not set
# CONFIG_PMIC_OPREGION is not set

# -- x86-specific network drivers --
# CONFIG_INFINIBAND is not set
# CONFIG_NET_VENDOR_INTEL is not set

# -- Debug info (saves significant build time + image size) --
# CONFIG_DEBUG_INFO_DWARF5 is not set
# CONFIG_DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT is not set
";

/// Paths to the kernel build outputs.
pub struct KernelOutput {
    pub boot_img: PathBuf,
}

/// Build the Linux kernel inside Docker, then package into a FIT boot.img.
///
/// `kernel_src`       — path to the kernel source tree
/// `toolchain`        — path to arm-rockchip830 toolchain root
/// `profile`          — target device profile (provides DTS name)
/// `defconfig`        — kernel defconfig (None → use `DEFAULT_DEFCONFIG`)
/// `config_fragments` — extra Kconfig fragments to merge
/// `dtb_override`     — override DTB name (None → derive from profile.dts)
/// `output_dir`       — where to place boot.img
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn build_kernel(
    kernel_src: &Path,
    toolchain: &Path,
    profile: &DeviceProfile,
    defconfig: Option<&str>,
    config_fragments: &[PathBuf],
    dtb_override: Option<&str>,
    output_dir: &Path,
    reporter: &Reporter,
) -> Result<KernelOutput> {
    // Validate inputs
    if !kernel_src.join("Makefile").exists() {
        return Err(Error::Build(format!(
            "Kernel source missing Makefile: {}",
            kernel_src.display()
        )));
    }

    let cross_compile = super::uboot::find_cross_compile(toolchain)?;
    let defconfig = defconfig.unwrap_or(DEFAULT_DEFCONFIG);
    let dtb_name = dtb_name_from_profile(profile, dtb_override);

    // Ensure Docker image exists
    ensure_docker_image(reporter)?;

    // Ensure output directory exists
    std::fs::create_dir_all(output_dir)
        .map_err(|e| Error::Build(format!("Failed to create output dir: {e}")))?;

    // Write config fragments to a temp dir that we mount into Docker.
    // Fragment 0 is always the built-in trim fragment; user fragments follow.
    // Use output_dir as the base so the path is visible to Docker/Colima
    // (system tempdir e.g. /var/folders is not mounted into the VM).
    let fragment_dir = tempfile::TempDir::with_prefix_in("lf-fragments-", output_dir)
        .map_err(|e| Error::Build(format!("Failed to create fragment dir: {e}")))?;

    std::fs::write(
        fragment_dir.path().join("fragment-0.config"),
        BUILTIN_TRIM_FRAGMENT,
    )
    .map_err(|e| Error::Build(format!("Failed to write trim fragment: {e}")))?;

    for (i, frag) in config_fragments.iter().enumerate() {
        let dest = fragment_dir
            .path()
            .join(format!("fragment-{}.config", i + 1));
        std::fs::copy(frag, &dest).map_err(|e| {
            Error::Build(format!(
                "Failed to copy config fragment {}: {e}",
                frag.display()
            ))
        })?;
    }

    // +1 for the built-in trim fragment
    let total_fragments = config_fragments.len() + 1;
    let script = generate_build_script(defconfig, &cross_compile, &dtb_name, total_fragments);

    reporter.status("Compiling kernel in Docker...");

    let mut cmd = Command::new("docker");
    cmd.arg("run")
        .arg("--rm")
        .args(["--platform", "linux/amd64"])
        .args([
            "-v",
            &format!("{}:/mnt/kernel-src:ro", kernel_src.display()),
        ])
        .args(["-v", &format!("{}:/mnt/toolchain:ro", toolchain.display())])
        .args([
            "-v",
            &format!("{}:/mnt/fragments:ro", fragment_dir.path().display()),
        ])
        .args(["-v", &format!("{}:/output", output_dir.display())])
        // Persistent named volumes for incremental builds and ccache
        .args(["-v", "lf-kernel-build:/build"])
        .args(["-v", "lf-kernel-ccache:/ccache"])
        .arg(DOCKER_IMAGE)
        .args(["bash", "-c", &script]);

    if reporter.is_verbose() {
        let status = cmd
            .status()
            .map_err(|e| Error::Build(format!("Failed to run docker: {e}")))?;
        if !status.success() {
            return Err(Error::Build(format!(
                "Kernel build failed (exit code {:?})",
                status.code()
            )));
        }
    } else {
        let output = cmd
            .output()
            .map_err(|e| Error::Build(format!("Failed to run docker: {e}")))?;
        if !output.status.success() {
            // Combine stdout + stderr — make sends errors to both
            let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&output.stderr));
            let tail: String = combined
                .lines()
                .rev()
                .take(30)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            return Err(Error::Build(format!(
                "Kernel build failed (exit code {:?}):\n{tail}",
                output.status.code()
            )));
        }
    }

    // Docker outputs zImage + DTB → now build FIT image in Rust
    let zimage_path = output_dir.join("zImage");
    let dtb_path = output_dir.join(&dtb_name);

    if !zimage_path.exists() {
        return Err(Error::Build(
            "Kernel build did not produce zImage".to_string(),
        ));
    }
    if !dtb_path.exists() {
        return Err(Error::Build(format!(
            "Kernel build did not produce DTB: {dtb_name}"
        )));
    }

    reporter.status("Packaging FIT image...");

    let kernel_data = std::fs::read(&zimage_path)
        .map_err(|e| Error::Build(format!("Failed to read zImage: {e}")))?;
    let dtb_data =
        std::fs::read(&dtb_path).map_err(|e| Error::Build(format!("Failed to read DTB: {e}")))?;

    let fit_data = super::fit::build_fit_image(&kernel_data, &dtb_data)?;

    let boot_img = output_dir.join("boot.img");
    std::fs::write(&boot_img, &fit_data)
        .map_err(|e| Error::Build(format!("Failed to write boot.img: {e}")))?;

    Ok(KernelOutput { boot_img })
}

/// Derive DTB filename from device profile DTS name (or override).
/// e.g. "rv1106g-luckfox-pico-pro-max.dts" → "rv1106g-luckfox-pico-pro-max.dtb"
fn dtb_name_from_profile(profile: &DeviceProfile, dtb_override: Option<&str>) -> String {
    if let Some(name) = dtb_override {
        return name.to_string();
    }
    profile.dts.replace(".dts", ".dtb")
}

/// Ensure the Docker builder image exists, creating it if needed.
fn ensure_docker_image(reporter: &Reporter) -> Result<()> {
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

    let dockerfile = "\
FROM --platform=linux/amd64 ubuntu:22.04
RUN apt-get update && apt-get install -y --no-install-recommends \
    make gcc g++ libc6-dev bc python3 python-is-python3 bison flex \
    libssl-dev libelf-dev libncurses5-dev openssl xz-utils lz4 lzop \
    device-tree-compiler pkg-config \
    gawk cpio kmod ccache rsync file \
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

    if let Some(ref mut stdin) = child.stdin {
        let _ = stdin.write_all(dockerfile.as_bytes());
    }
    child.stdin.take();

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
///
/// Uses out-of-tree builds (`O=/build/out`) so the source mount stays read-only
/// and the build directory persists across runs via a named Docker volume.
/// ccache further speeds up rebuilds after config changes.
fn generate_build_script(
    defconfig: &str,
    cross_compile: &str,
    dtb_name: &str,
    fragment_count: usize,
) -> String {
    let mut script = String::with_capacity(1024);

    script.push_str("set -e\n");

    // ccache setup (persistent volume)
    script.push_str("export CCACHE_DIR=/ccache\n");
    script.push_str("export PATH=/usr/lib/ccache:$PATH\n");

    // Out-of-tree build: source is read-only, build artifacts in /build/out
    script.push_str("mkdir -p /build/out\n");

    // Common make flags
    let _ = writeln!(
        script,
        "KMAKE=\"make -C /mnt/kernel-src O=/build/out ARCH=arm CROSS_COMPILE={cross_compile}\""
    );

    // Configure: base defconfig
    let _ = writeln!(script, "eval $KMAKE {defconfig}");

    // Merge config fragments if any
    if fragment_count > 0 {
        let _ = write!(
            script,
            "/mnt/kernel-src/scripts/kconfig/merge_config.sh -O /build/out -m /build/out/.config"
        );
        for i in 0..fragment_count {
            let _ = write!(script, " /mnt/fragments/fragment-{i}.config");
        }
        script.push('\n');
        script.push_str("eval $KMAKE olddefconfig\n");
    }

    // Build kernel + target DTB only
    let _ = writeln!(script, "eval $KMAKE -j$(nproc) zImage {dtb_name}");

    // Copy outputs
    script.push_str("cp /build/out/arch/arm/boot/zImage /output/\n");
    let _ = writeln!(
        script,
        "cp /build/out/arch/arm/boot/dts/{dtb_name} /output/"
    );

    script
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::devices;

    #[test]
    fn dtb_name_from_dts() {
        let profile = devices::get_device("pico-pro-max").expect("device exists");
        let name = dtb_name_from_profile(profile, None);
        assert_eq!(name, "rv1106g-luckfox-pico-pro-max.dtb");
    }

    #[test]
    fn dtb_name_override() {
        let profile = devices::get_device("pico-pro-max").expect("device exists");
        let name = dtb_name_from_profile(profile, Some("custom.dtb"));
        assert_eq!(name, "custom.dtb");
    }

    #[test]
    fn build_script_structure() {
        let script = generate_build_script(
            "luckfox_rv1106_linux_defconfig",
            "/mnt/toolchain/bin/arm-rockchip830-linux-uclibcgnueabihf-",
            "rv1106g-luckfox-pico-pro-max.dtb",
            0,
        );
        // Out-of-tree build, no source copy
        assert!(!script.contains("cp -a"));
        assert!(script.contains("O=/build/out"));
        assert!(script.contains("CCACHE_DIR=/ccache"));
        assert!(script.contains("luckfox_rv1106_linux_defconfig"));
        assert!(script.contains("zImage rv1106g-luckfox-pico-pro-max.dtb"));
        assert!(script.contains("cp /build/out/arch/arm/boot/zImage /output/"));
        // No fragment merge when count is 0
        assert!(!script.contains("merge_config.sh"));
    }

    #[test]
    fn build_script_with_fragments() {
        let script =
            generate_build_script(DEFAULT_DEFCONFIG, "/mnt/toolchain/bin/arm-", "test.dtb", 2);
        assert!(script.contains("merge_config.sh -O /build/out -m /build/out/.config /mnt/fragments/fragment-0.config /mnt/fragments/fragment-1.config"));
        assert!(script.contains("olddefconfig"));
    }

    #[test]
    fn builtin_trim_always_applied() {
        // build_kernel always passes at least 1 fragment (the builtin trim).
        // With 0 user fragments, total_fragments = 1, so merge_config.sh runs.
        let script = generate_build_script(
            DEFAULT_DEFCONFIG,
            "/mnt/toolchain/bin/arm-",
            "test.dtb",
            1, // just the built-in trim fragment
        );
        assert!(script.contains("merge_config.sh"));
        assert!(script.contains("fragment-0.config"));
    }

    #[test]
    fn trim_fragment_disables_bloat() {
        assert!(BUILTIN_TRIM_FRAGMENT.contains("CONFIG_THERMAL_SAMSUNG is not set"));
        assert!(BUILTIN_TRIM_FRAGMENT.contains("CONFIG_ACPI is not set"));
        assert!(BUILTIN_TRIM_FRAGMENT.contains("CONFIG_NET_VENDOR_INTEL is not set"));
    }
}
