#![allow(missing_docs, clippy::pedantic, clippy::expect_used)]
// End-to-end build pipeline + optional hardware tests.
//
// Build-pipeline tests run without hardware. Hardware tests skip
// gracefully when no device is connected.

mod common;

use common::{lf, lf_in_dir};

// ── Build pipeline (no hardware needed) ─────────────────────────────

mod build_pipeline {
    use super::*;

    #[test]
    fn init_creates_project() {
        let dir = tempfile::tempdir().expect("tempdir");
        let r = lf_in_dir(
            &["init", "test-fw", "--profile", "pico-pro-max"],
            dir.path(),
        );
        r.succeeds()
            .stdout_contains("Initializing firmware project")
            .stdout_contains("pico-pro-max");

        let toml_path = dir.path().join("test-fw").join("lf.toml");
        assert!(toml_path.exists(), "lf.toml should be created");
        let content = std::fs::read_to_string(&toml_path).expect("read lf.toml");
        assert!(
            content.contains("pico-pro-max"),
            "lf.toml should reference the device profile"
        );
    }

    #[test]
    fn init_invalid_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        lf_in_dir(&["init", "test-fw", "--profile", "fake-device"], dir.path())
            .exit_code(2)
            .stderr_contains("Unknown device");
    }

    #[test]
    fn init_default_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let r = lf_in_dir(&["init", "test-fw"], dir.path());
        r.succeeds().stdout_contains("pico-pro-max");

        let content = std::fs::read_to_string(dir.path().join("test-fw/lf.toml"))
            .expect("read lf.toml");
        assert!(
            content.contains("pico-pro-max"),
            "Default profile should be pico-pro-max"
        );
    }

    #[test]
    fn init_existing_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Create the target directory first so init sees it already exists
        std::fs::create_dir(dir.path().join("existing-proj")).expect("mkdir");
        lf_in_dir(
            &["init", "existing-proj", "--profile", "pico-pro-max"],
            dir.path(),
        )
        .exit_code(2)
        .stderr_contains("already exists");
    }

    #[test]
    fn build_pack_missing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkg = dir.path().join("package-file");
        // Valid format: name<TAB>path, but the referenced file doesn't exist
        std::fs::write(&pkg, "boot\tnonexistent-boot.img\n").expect("write pkg");
        lf_in_dir(
            &["firmware", "pack", pkg.to_str().expect("path")],
            dir.path(),
        )
        .fails();
    }

    #[test]
    fn build_pack_and_verify() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Create synthetic partition files
        let boot_img = dir.path().join("boot.img");
        let rootfs_img = dir.path().join("rootfs.img");
        std::fs::write(&boot_img, vec![0xA5u8; 4096]).expect("write boot.img");
        std::fs::write(&rootfs_img, vec![0x5Au8; 8192]).expect("write rootfs.img");

        // Create package-file (tab-separated: name\tpath)
        let pkg = dir.path().join("package-file");
        std::fs::write(&pkg, "boot\tboot.img\nrootfs\trootfs.img\n").expect("write pkg");

        let output = dir.path().join("update.img");
        let r = lf_in_dir(
            &[
                "firmware",
                "pack",
                "package-file",
                "--base-dir",
                ".",
                "-o",
                output.to_str().expect("path"),
                "--profile",
                "pico-pro-max",
            ],
            dir.path(),
        );
        r.succeeds().stdout_contains("Firmware written to");

        // Verify the output is a valid firmware image
        let info = lf(&["firmware", "info", output.to_str().expect("path")]);
        info.succeeds()
            .stdout_contains("RKAF")
            .stdout_contains("pico-pro-max");
    }

    #[test]
    fn build_pack_rkaf_only() {
        // Without a bootloader entry, output should be RKAF (not RKFW)
        let dir = tempfile::tempdir().expect("tempdir");
        let data_img = dir.path().join("data.img");
        std::fs::write(&data_img, vec![0x42u8; 2048]).expect("write data.img");

        let pkg = dir.path().join("package-file");
        std::fs::write(&pkg, "userdata\tdata.img\n").expect("write pkg");

        let output = dir.path().join("out.img");
        let r = lf_in_dir(
            &[
                "firmware",
                "pack",
                "package-file",
                "--base-dir",
                ".",
                "-o",
                output.to_str().expect("path"),
            ],
            dir.path(),
        );
        r.succeeds();

        let info = lf(&["firmware", "info", output.to_str().expect("path")]);
        info.succeeds().stdout_contains("RKAF").stdout_lacks("RKFW");
    }
}

// ── Hardware-optional tests ─────────────────────────────────────────

mod hardware {
    use super::*;

    fn device_connected() -> bool {
        let r = lf(&["device", "list", "--json"]);
        r.code == 0 && r.stdout.trim() != "[]"
    }

    #[test]
    fn device_list_with_hardware() {
        if !device_connected() {
            eprintln!("skipping: no device connected");
            return;
        }
        lf(&["device", "list"])
            .succeeds()
            .stdout_contains("Found device:");
    }

    #[test]
    fn device_json_with_hardware() {
        if !device_connected() {
            eprintln!("skipping: no device connected");
            return;
        }
        lf(&["device", "list", "--json"])
            .succeeds()
            .stdout_is_json()
            .stdout_contains("pid")
            .stdout_contains("chip")
            .stdout_contains("mode");
    }
}
