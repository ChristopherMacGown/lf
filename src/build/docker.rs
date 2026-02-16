// Docker-based rootfs building with layer caching

use crate::error::{Error, Result};
use crate::project::RootfsConfig;
use crate::reporter::Reporter;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Ensure a Docker builder image exists, creating it from the given Dockerfile if needed.
///
/// Checks `docker image inspect <name>`; on miss, pipes `dockerfile` to `docker build --stdin`.
pub fn ensure_image(name: &str, dockerfile: &str, reporter: &Reporter) -> Result<()> {
    let check = Command::new("docker")
        .args(["image", "inspect", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| Error::Build(format!("Failed to run docker: {e}")))?;

    if check.success() {
        return Ok(());
    }

    reporter.status(&format!("Building Docker image {name}..."));

    let mut child = Command::new("docker")
        .args(["build", "--platform", "linux/amd64", "-t", name, "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::Build(format!("Failed to spawn docker build: {e}")))?;

    if let Some(ref mut stdin) = child.stdin {
        stdin.write_all(dockerfile.as_bytes()).map_err(|e| {
            Error::Build(format!("Failed to write Dockerfile to docker stdin: {e}"))
        })?;
    }
    child.stdin.take();

    let result = child
        .wait_with_output()
        .map_err(|e| Error::Build(format!("Failed to wait for docker build: {e}")))?;

    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        return Err(Error::Build(format!(
            "Failed to build Docker image {name}: {stderr}"
        )));
    }

    Ok(())
}

/// Generate Dockerfile for Alpine-based rootfs
fn generate_alpine_dockerfile(
    config: &RootfsConfig,
    overlay_path: Option<&Path>,
    scripts: &[PathBuf],
) -> String {
    let version = config.version.as_deref().unwrap_or("3.21");

    let mut dockerfile = format!("FROM alpine:{version}\n");

    // Add packages
    if !config.packages.is_empty() {
        dockerfile.push_str("\n# Install base packages\nRUN apk add --no-cache \\\n");
        for (i, pkg) in config.packages.iter().enumerate() {
            if i == config.packages.len() - 1 {
                let _ = writeln!(dockerfile, "    {pkg}");
            } else {
                let _ = writeln!(dockerfile, "    {pkg} \\");
            }
        }
    }

    // Add packages to remove
    if !config.remove.is_empty() {
        dockerfile.push_str("\n# Remove unwanted packages\nRUN apk del \\\n");
        for (i, pkg) in config.remove.iter().enumerate() {
            if i == config.remove.len() - 1 {
                let _ = writeln!(dockerfile, "    {pkg}");
            } else {
                let _ = writeln!(dockerfile, "    {pkg} \\");
            }
        }
    }

    // Copy overlay files if present
    if overlay_path.is_some() {
        dockerfile.push_str("\n# Copy overlay files\nCOPY overlay/ /\n");
    }

    // Set root password (install shadow temporarily for passwd command)
    dockerfile.push_str(
        "\n# Set root password\n\
         RUN apk add --no-cache shadow \\\n\
         \x20   && echo -e 'luckfox\\nluckfox' | passwd root \\\n\
         \x20   && apk del -r shadow\n",
    );

    // Copy and run setup scripts
    for (i, script) in scripts.iter().enumerate() {
        let Some(script_name) = script.file_name() else {
            continue; // Skip scripts without filenames
        };
        let script_name = script_name.to_string_lossy();
        let _ = write!(
            dockerfile,
            "\n# Run setup script {script_name}\nCOPY scripts/{script_name} /tmp/setup{i}.sh\n\
             RUN chmod +x /tmp/setup{i}.sh && /tmp/setup{i}.sh && rm /tmp/setup{i}.sh\n"
        );
    }

    // Set up init system
    if let Some(init) = &config.init
        && init == "openrc"
    {
        dockerfile.push_str(
            "\n# Configure OpenRC (best-effort: available services vary by Alpine version)\n\
                 RUN for svc in \\\n\
                       devfs:sysinit procfs:sysinit sysfs:sysinit dmesg:sysinit mdev:sysinit \\\n\
                       bootmisc:boot hostname:boot sysctl:boot syslog:boot \\\n\
                       mount-ro:shutdown killprocs:shutdown savecache:shutdown; do \\\n\
                       rc-update add \"${svc%%:*}\" \"${svc##*:}\" 2>/dev/null || true; \\\n\
                     done\n",
        );
    }

    // Final cleanup
    dockerfile.push_str(
        "\n# Clean up\n\
         RUN rm -rf /var/cache/apk/* /tmp/* /var/tmp/*\n\n\
         # Create rootfs tarball\n\
         # Exclude contents of virtual FS mount points but keep the empty directories\n\
         # (kernel needs /dev, /proc, /sys, /run to mount devtmpfs, procfs, etc.)\n\
         RUN cd / && tar czf /rootfs.tar.gz \\\n\
             --exclude=rootfs.tar.gz \\\n\
             --exclude=proc/* \\\n\
             --exclude=sys/* \\\n\
             --exclude=dev/* \\\n\
             --exclude=run/* \\\n\
             .\n",
    );

    dockerfile
}

/// Generate Dockerfile for Ubuntu-based rootfs
fn generate_ubuntu_dockerfile(
    config: &RootfsConfig,
    overlay_path: Option<&Path>,
    scripts: &[PathBuf],
) -> String {
    let version = config.version.as_deref().unwrap_or("22.04");

    let mut dockerfile = format!(
        "FROM ubuntu:{version}\n\n\
         # Set non-interactive frontend\n\
         ENV DEBIAN_FRONTEND=noninteractive\n"
    );

    // Add packages
    if !config.packages.is_empty() {
        dockerfile.push_str(
            "\n# Update and install base packages\n\
             RUN apt-get update && apt-get install -y \\\n",
        );
        for (i, pkg) in config.packages.iter().enumerate() {
            if i == config.packages.len() - 1 {
                let _ = writeln!(dockerfile, "    {pkg} && \\");
            } else {
                let _ = writeln!(dockerfile, "    {pkg} \\");
            }
        }
        dockerfile.push_str("    apt-get clean && \\\n    rm -rf /var/lib/apt/lists/*\n");
    }

    // Remove unwanted packages
    if !config.remove.is_empty() {
        dockerfile.push_str("\n# Remove unwanted packages\nRUN apt-get purge -y \\\n");
        for (i, pkg) in config.remove.iter().enumerate() {
            if i == config.remove.len() - 1 {
                let _ = writeln!(dockerfile, "    {pkg} && \\");
            } else {
                let _ = writeln!(dockerfile, "    {pkg} \\");
            }
        }
        dockerfile.push_str("    apt-get autoremove -y && \\\n    apt-get clean\n");
    }

    // Copy overlay files if present
    if overlay_path.is_some() {
        dockerfile.push_str("\n# Copy overlay files\nCOPY overlay/ /\n");
    }

    // Copy and run setup scripts
    for (i, script) in scripts.iter().enumerate() {
        let Some(script_name) = script.file_name() else {
            continue; // Skip scripts without filenames
        };
        let script_name = script_name.to_string_lossy();
        let _ = write!(
            dockerfile,
            "\n# Run setup script {script_name}\nCOPY scripts/{script_name} /tmp/setup{i}.sh\n\
             RUN chmod +x /tmp/setup{i}.sh && /tmp/setup{i}.sh && rm /tmp/setup{i}.sh\n"
        );
    }

    // Set up init system
    if let Some(init) = &config.init
        && init == "systemd"
    {
        dockerfile.push_str(
            "\n# Configure systemd\n\
                 RUN systemctl preset-all && \\\n\
                     systemctl enable systemd-networkd || true\n",
        );
    }

    // Final cleanup
    dockerfile.push_str(
        "\n# Clean up\n\
         RUN rm -rf /var/cache/apt/* /var/lib/apt/lists/* /tmp/* /var/tmp/*\n\n\
         # Create rootfs tarball\n\
         # Exclude contents of virtual FS mount points but keep the empty directories\n\
         # (kernel needs /dev, /proc, /sys, /run to mount devtmpfs, procfs, etc.)\n\
         RUN cd / && tar czf /rootfs.tar.gz \\\n\
             --exclude=rootfs.tar.gz \\\n\
             --exclude=proc/* \\\n\
             --exclude=sys/* \\\n\
             --exclude=dev/* \\\n\
             --exclude=run/* \\\n\
             .\n",
    );

    dockerfile
}

/// Generate Dockerfile for any rootfs type
pub fn generate_dockerfile(
    config: &RootfsConfig,
    overlay_path: Option<&Path>,
    scripts: &[PathBuf],
) -> Result<String> {
    match config.rootfs_type.as_str() {
        "alpine" => Ok(generate_alpine_dockerfile(config, overlay_path, scripts)),
        "ubuntu" => Ok(generate_ubuntu_dockerfile(config, overlay_path, scripts)),
        _ => Err(Error::Build(format!(
            "Unsupported rootfs type: {}",
            config.rootfs_type
        ))),
    }
}

/// Build rootfs using Docker buildx with layer caching
#[allow(clippy::too_many_lines)]
pub fn build_rootfs_docker(
    config: &RootfsConfig,
    project_root: &Path,
    output_tarball: &Path,
    cache_dir: &Path,
    reporter: &Reporter,
) -> Result<()> {
    // Resolve overlay path
    let overlay_path = config.overlay.as_ref().map(|p| project_root.join(p));
    let overlay_exists = overlay_path.as_ref().is_some_and(|p| p.exists());

    // Resolve script paths
    let scripts: Vec<PathBuf> = config
        .scripts
        .iter()
        .map(|s| project_root.join(s))
        .collect();

    // Generate Dockerfile
    let dockerfile_content = generate_dockerfile(
        config,
        if overlay_exists {
            overlay_path.as_deref()
        } else {
            None
        },
        &scripts,
    )?;

    // Create temporary build context (cleaned up automatically via RAII)
    let temp_dir = TempDir::new()
        .map_err(|e| Error::Build(format!("Failed to create temp build context: {e}")))?;

    // Write Dockerfile
    let dockerfile_path = temp_dir.path().join("Dockerfile");
    fs::write(&dockerfile_path, dockerfile_content)
        .map_err(|e| Error::Build(format!("Failed to write Dockerfile: {e}")))?;

    // Copy overlay if present
    if let Some(ref overlay) = overlay_path
        && overlay.exists()
    {
        let dest_overlay = temp_dir.path().join("overlay");
        copy_dir_all(overlay, &dest_overlay)?;
    }

    // Copy scripts
    if !scripts.is_empty() {
        let scripts_dir = temp_dir.path().join("scripts");
        fs::create_dir_all(&scripts_dir)
            .map_err(|e| Error::Build(format!("Failed to create scripts directory: {e}")))?;

        for script_path in &scripts {
            if script_path.exists()
                && let Some(script_name) = script_path.file_name()
            {
                fs::copy(script_path, scripts_dir.join(script_name)).map_err(|e| {
                    Error::Build(format!(
                        "Failed to copy script {}: {e}",
                        script_path.display()
                    ))
                })?;
            }
        }
    }

    // Create cache directory
    fs::create_dir_all(cache_dir)
        .map_err(|e| Error::Build(format!("Failed to create cache directory: {e}")))?;

    // Build image with buildx and cache
    let image_tag = format!("lf-rootfs-{}:{}", config.rootfs_type, std::process::id());

    // Map architecture to Docker platform
    let platform = match config.arch.as_deref().unwrap_or("armv7") {
        "armv7" | "arm" | "armhf" => "linux/arm/v7",
        "arm64" | "aarch64" => "linux/arm64",
        arch => arch, // Pass through for other architectures
    };

    reporter.status("Building rootfs Docker image...");
    reporter.verbose(&format!("  Platform: {platform}"));

    let mut cmd = Command::new("docker");
    cmd.arg("buildx")
        .arg("build")
        .arg("--platform")
        .arg(platform)
        .arg("--load") // Load image into Docker daemon for single-platform builds
        .arg("--cache-from")
        .arg(format!("type=local,src={}", cache_dir.display()))
        .arg("--cache-to")
        .arg(format!("type=local,dest={}", cache_dir.display()))
        .arg("-t")
        .arg(&image_tag)
        .arg(temp_dir.path());

    super::run_with_progress(&mut cmd, "Rootfs", reporter)?;

    // Extract rootfs tarball from container
    reporter.verbose("Extracting rootfs tarball...");

    // Create temporary container
    let create_output = Command::new("docker")
        .arg("create")
        .arg(&image_tag)
        .output()
        .map_err(|e| Error::Build(format!("Failed to create container: {e}")))?;

    if !create_output.status.success() {
        let stderr = String::from_utf8_lossy(&create_output.stderr);
        return Err(Error::Build(format!(
            "Failed to create container: {stderr}"
        )));
    }

    let container_id = String::from_utf8_lossy(&create_output.stdout)
        .trim()
        .to_string();

    // Copy tarball from container
    let copy_output = Command::new("docker")
        .arg("cp")
        .arg(format!("{container_id}:/rootfs.tar.gz"))
        .arg(output_tarball)
        .output()
        .map_err(|e| Error::Build(format!("Failed to copy tarball from container: {e}")))?;

    // Clean up container
    let _ = Command::new("docker").arg("rm").arg(&container_id).output();

    if !copy_output.status.success() {
        let stderr = String::from_utf8_lossy(&copy_output.stderr);
        return Err(Error::Build(format!("Failed to extract rootfs: {stderr}")));
    }

    // Temp directory cleaned up automatically when TempDir is dropped

    Ok(())
}

/// Recursively copy directory
fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)
        .map_err(|e| Error::Build(format!("Failed to create directory {}: {e}", dst.display())))?;

    for entry in fs::read_dir(src)
        .map_err(|e| Error::Build(format!("Failed to read directory {}: {e}", src.display())))?
    {
        let entry =
            entry.map_err(|e| Error::Build(format!("Failed to read directory entry: {e}")))?;
        let entry_path = entry.path();
        let target_path = dst.join(entry.file_name());

        // Handle symlinks by copying the link itself, not following it
        if entry_path.is_symlink() {
            let link_target = fs::read_link(&entry_path).map_err(|e| {
                Error::Build(format!(
                    "Failed to read symlink {}: {e}",
                    entry_path.display()
                ))
            })?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link_target, &target_path).map_err(|e| {
                Error::Build(format!(
                    "Failed to create symlink {}: {e}",
                    target_path.display()
                ))
            })?;
            #[cfg(not(unix))]
            {
                // On non-Unix, copy the target file instead of creating a symlink.
                // read_link returns a relative path, so resolve against the symlink's parent.
                let resolved = if link_target.is_relative() {
                    entry_path.parent().unwrap_or(src).join(&link_target)
                } else {
                    link_target
                };
                if resolved.is_file() {
                    fs::copy(&resolved, &target_path)
                        .map_err(|e| Error::Build(format!("Failed to copy symlink target: {e}")))?;
                }
            }
            continue;
        }

        let ty = entry
            .file_type()
            .map_err(|e| Error::Build(format!("Failed to get file type: {e}")))?;

        if ty.is_dir() {
            copy_dir_all(&entry_path, &target_path)?;
        } else {
            fs::copy(&entry_path, &target_path)
                .map_err(|e| Error::Build(format!("Failed to copy file: {e}")))?;
        }
    }

    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn alpine_dockerfile_generation() {
        let config = RootfsConfig {
            rootfs_type: "alpine".to_string(),
            version: Some("3.21".to_string()),
            arch: Some("armv7".to_string()),
            packages: vec!["openrc".to_string(), "busybox".to_string()],
            init: Some("openrc".to_string()),
            overlay: None,
            scripts: vec![],
            remove: vec![],
        };

        let dockerfile = generate_alpine_dockerfile(&config, None, &[]);
        assert!(dockerfile.contains("FROM alpine:3.21"));
        assert!(dockerfile.contains("apk add --no-cache"));
        assert!(dockerfile.contains("openrc"));
        assert!(dockerfile.contains("rc-update add"));
    }

    #[test]
    fn ubuntu_dockerfile_generation() {
        let config = RootfsConfig {
            rootfs_type: "ubuntu".to_string(),
            version: Some("22.04".to_string()),
            arch: Some("armhf".to_string()),
            packages: vec!["systemd".to_string(), "vim".to_string()],
            init: Some("systemd".to_string()),
            overlay: None,
            scripts: vec![],
            remove: vec![],
        };

        let dockerfile = generate_ubuntu_dockerfile(&config, None, &[]);
        assert!(dockerfile.contains("FROM ubuntu:22.04"));
        assert!(dockerfile.contains("apt-get update"));
        assert!(dockerfile.contains("systemd"));
        assert!(dockerfile.contains("systemctl preset-all"));
    }
}
