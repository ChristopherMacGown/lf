# Project: lf - Luckfox Flash Tool

**Firmware builder and flasher for Luckfox Pico devices (RV1103/RV1106 SoC)**

## Version Control: Jujutsu (jj), NOT git

**CRITICAL**: This repository uses **Jujutsu (jj)**, not git. Always use jj commands:

```bash
# Common commands
jj st                    # Show status
jj commit -m "message"   # Create commit
jj log                   # Show history
jj restore <path>        # Restore file
jj abandon @             # Abandon current change
```

**Never use git commands** (git add, git commit, git push, etc.)

## Synless Requirement

**This codebase MUST remain synless** - no dependencies on `syn` or `proc-macro2`.

Why:
- Faster compile times
- Smaller dependency tree
- Avoid proc-macro complexity

Before adding ANY dependency, check it doesn't pull in syn:
```bash
cargo tree -i syn
```

If a dependency brings in syn (even transitively), find an alternative or implement manually.

### Current synless patterns:
- **clap**: Use builder pattern (`Command::new()`), NOT derive macros
- **serde**: Use `facet` + `facet-toml` instead
- **Docker**: Shell out to docker commands, NOT bollard crate

## Module Organization

Follow `restrict(mod_module_files)` style:
- ✅ `foo.rs` + `foo/bar.rs` (with `pub mod bar;` in foo.rs)
- ❌ `foo/mod.rs` + `foo/bar.rs`

Example:
```
src/
├── build.rs           # Main module
└── build/
    └── docker.rs      # Submodule (declared in build.rs)
```

## Code Quality

### Run before committing:
```bash
cargo test
cargo clippy --all-targets
cargo fmt
```

### Clippy lints
Configured in Cargo.toml with pedantic warnings. Address clippy warnings before committing.

### Architecture notes:
- **No unwrap() in production code**: Use `.map_err()` or `?` operator
- **Device profiles**: Pre-defined in `devices.rs` (RV1103/RV1106, SPI-NAND/SD Card)
- **Binary formats**: RKFW (firmware container), RKAF (image archive), LDR (boot loader)
- **Project config**: `lf.toml` (parsed with facet-toml)

## Key Design Decisions

1. **Native Rust implementations**: Replaced proprietary tools (afptool, rkImageMaker, boot_merger) with pure Rust
2. **Docker for builds**: Alpine/Ubuntu rootfs builds use Docker with layer caching
3. **Cross-platform**: Runs on macOS/Linux, with Docker fallback for platform-specific tools (UBI/UBIFS)
4. **USB protocol**: Direct USB communication with Rockchip devices (maskrom/loader modes)

## File Structure

```
src/
├── main.rs           # CLI entry point (clap builder pattern)
├── build.rs          # Firmware image building (RKAF/RKFW)
├── build/
│   └── docker.rs     # Docker-based rootfs building
├── devices.rs        # Device profiles (11 Luckfox variants)
├── loader.rs         # Boot loader building (LDR format)
├── env.rs            # U-Boot environment image generation
├── rootfs.rs         # UBI/UBIFS rootfs image building
├── project.rs        # Project management (lf.toml)
├── firmware.rs       # Firmware parsing/inspection
├── flash.rs          # Flashing operations
├── usb_protocol.rs   # Rockchip USB protocol
├── adb.rs            # ADB over USB
└── ...
```

## Dependencies

Key dependencies and their purposes:
- `clap = "4"` - CLI (builder pattern, synless)
- `rusb = "0.9"` - USB communication
- `facet = "0.43"` + `facet-toml = "0.43"` - Reflection and TOML (synless serde alternative)
- `jiff = "0.2"` - Date/time (replaces deprecated chrono)

## Common Workflows

### Initialize project
```bash
lf init my-firmware --profile pico-pro-max
cd my-firmware
# Edit lf.toml
lf build
```

### Flash device
```bash
lf device list
lf flash update.img
```

### Build components individually
```bash
lf build pack package-file --profile pico-pro-max
lf build loader RKBOOT.ini --rkbin-base ~/rkbin
lf build env pico-pro-max
lf build rootfs rootfs/ pico-pro-max
```

## Commit Messages

Use conventional commits with Co-Authored-By footer:

```
Short summary (imperative mood, <72 chars)

Detailed explanation if needed. Use bullet points:
- What changed
- Why it changed
- Key technical details

Co-Authored-By: Claude Sonnet 4.5 <noreply@anthropic.com>
```

## Testing

Tests are integrated throughout modules:
```bash
cargo test                    # Run all tests
cargo test firmware::tests    # Run specific module tests
```

Current test count: 59 tests (all must pass)

## Platform Notes

- **macOS**: UBI/UBIFS tools (mtd-utils) unavailable → Use Docker for SPI-NAND builds
- **Linux**: Native mtd-utils available for direct rootfs building
- **Docker**: Required for cross-platform rootfs builds (Alpine, Ubuntu)

## References

- Spec: `FIRMWARE_BUILD_SPEC.md` - Complete firmware format documentation
- Guides: `BUILD_GUIDE.md`, `PLATFORM_NOTES.md`
- Rockchip RV1103/RV1106: ARM Cortex-A7, 64MB RAM, SPI-NAND/SD Card boot
