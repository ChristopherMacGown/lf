# Firmware Build Implementation Status

## ✅ Completed

### Core Infrastructure (Phase 1)
- [x] **RKAF packing** - Native Rust implementation (replaces `afptool`)
  - Parses package-file format
  - Builds RKAF containers with proper header structure
  - Supports multiple partition entries with flash offsets

- [x] **RKFW wrapping** - Native Rust implementation (replaces `rkImageMaker`)
  - Wraps RKAF + boot loader into RKFW container
  - Proper header with timestamps, chip type, version
  - Boot section embedding

- [x] **Device profiles** - Pre-defined configurations for all 11 Luckfox devices
  - RV1103: pico, pico-mini, pico-mini-b, pico-plus, pico-webbee
  - RV1106: pico-zero, pico-pro-max, pico-ultra, pico-ultra-w, pico-pi, pico-pi-w
  - Each profile includes: SoC type, boot medium, partition layout, blob paths, DTB name, CMA size

- [x] **Partition layouts** - Accurate sector offsets for all device variants
  - RV1106 SPI-NAND (256 MB flash): rootfs @ 0x16C00
  - RV1103 SPI-NAND (128 MB flash): rootfs @ 0x14C00
  - SD Card (common layout): rootfs @ 0x190840

- [x] **CLI integration**
  - `lf build pack <package-file>` - Build firmware from components
  - `lf build list-devices` - Show available device profiles
  - `--device` flag to select device profile
  - Auto-detection of chip type, partition offsets

- [x] **Testing** - 41 tests passing
  - RKAF building
  - RKFW wrapping
  - Package-file parsing
  - Device profile loading
  - Partition map generation

### Phase 2: Boot Loader Assembly
- [x] **LDR format building** - Native Rust implementation (replaces `boot_merger`)
  - Parses RKBOOT .ini format (CODE471, CODE472, LOADER sections)
  - Reads DDR init, SPL, USB plug, optional HPMCU blobs
  - Assembles LDR container with proper 102-byte header
  - Builds entry descriptors (57 bytes each) with wide-char names
  - Aligns data sections to 2048 bytes (LOADER to 512 then 2048)
  - Calculates and appends custom CRC32
  - CLI: `lf build loader <rkboot.ini> --rkbin-base <path>`

### Phase 3: Image Generation Tools
**Status: ✅ Complete**

- [x] **U-Boot environment image** (`env.rs`)
  - Auto-generates env.txt from device profile
  - Includes mtdparts/blkdevparts, sys_bootargs, CMA size
  - Shells out to `mkenvimage`
  - Size: 256 KB (SPI-NAND) or 32 KB (SD Card)
  - CLI: `lf build env <device> --output env.img --var KEY=VALUE`

- [x] **UBI/UBIFS image creation** (`rootfs.rs`)
  - Shells out to `mkfs.ubifs` + `ubinize`
  - Input: rootfs tarball or directory
  - Device-specific LEB counts (RV1106: 1730, RV1103: 698)
  - Proper NAND parameters (page 2048, erase 131072, LEB 126976)
  - CLI: `lf build rootfs <source> --device <profile> --output rootfs.img`

## 🚧 TODO (Next Steps)

### Phase 4: Complete Build Pipeline
- [ ] **End-to-end builder** - From source artifacts to update.img
  - Input: rootfs tarball, kernel zImage, DTB, U-Boot binary, rkbin path
  - Output: complete update.img ready to flash
  - Orchestrate all build steps

### Phase 5: Advanced Features
- [ ] **ID block generation** - Create idblock.img (Section 10)
  - Currently expects pre-built idblock.img
  - Could be generated from loader components

- [ ] **Parameter file parsing** - Extract partition layout from env.img
  - Currently uses device profiles
  - Could parse mtdparts= from parameter file for validation

- [ ] **Rootfs building** - Docker-based Alpine/Ubuntu rootfs (Section 4)
  - Not strictly necessary (users can provide pre-built rootfs)
  - Would be a convenience feature

## Architecture Notes

### Design Decisions
1. **Native Rust tools** - Implemented RKAF/RKFW packing natively instead of depending on opaque x86_64 binaries
2. **Device profiles** - Pre-defined configurations eliminate need for complex config files
3. **Image assembly focus** - Assumes pre-built kernel/u-boot/rootfs, focuses on Rockchip-specific packing
4. **Test coverage** - All core functionality has unit tests

### File Format Implementations
- ✅ **RKFW** - Parse (firmware.rs) + Build (build.rs)
- ✅ **RKAF** - Parse (firmware.rs) + Build (build.rs)
- ✅ **LDR** - Parse (usb_protocol.rs:maskrom_upload) + Build (loader.rs)
- ✅ **RKBOOT .ini** - Parse (loader.rs:parse_rkboot)
- ❌ **UBI/UBIFS** - Shell out to tools (no need to reimplement)
- ❌ **U-Boot env** - Shell out to mkenvimage (no need to reimplement)

## Usage Example

```bash
# List available devices
lf build list-devices

# Build boot loader (download.bin)
lf build loader RKBOOT/RV1106MINIALL.ini \
  --rkbin-base ~/rkbin \
  --output images/download.bin

# Build U-Boot environment (auto-generated from device profile)
lf build env pico-pro-max --output images/env.img

# Build root filesystem (from tarball or directory)
lf build rootfs rootfs-alpine.tar.gz \
  --device pico-pro-max \
  --output images/rootfs.img

# Build final firmware (requires package-file + all images)
lf build pack images/package-file \
  --device pico-pro-max \
  --base-dir images \
  --output update.img

# Verify result
lf firmware info update.img

# Flash to device (auto-handles maskrom if needed)
lf flash update.img
```

See **BUILD_GUIDE.md** for complete workflow and examples.

## Dependencies

### Build-time (Cargo.toml)
- jiff: Timestamp generation
- clap: CLI parsing

### Dev dependencies
- tempfile: Test fixtures

### External tools (optional, for future phases)
- mkfs.ubifs, ubinize: UBI image creation
- mkenvimage: U-Boot env image creation

### User-provided
- rkbin repository: Binary blobs (DDR init, SPL, USB plug)
- Pre-built images: kernel, u-boot, rootfs

## Testing

All tests pass:
```
cargo test
# test result: ok. 55 passed; 0 failed; 0 ignored
```

Test coverage:
- RKAF/RKFW building and parsing (Phase 1)
- LDR/download.bin building and parsing (Phase 2)
- Device profile loading and partition mapping
- env.txt generation from device profiles (Phase 3)
- NAND parameter calculations (Phase 3)

Test firmware build:
```
cd /tmp/lf-test
cat > package-file << 'EOF'
bootloader	download.bin
parameter	env.img
uboot	uboot.img
boot	boot.img
rootfs	rootfs.img
EOF

# Create dummy images
for f in *.bin *.img; do echo "FAKE_DATA" > "$f"; done

# Build
lf build pack package-file --device pico-pro-max --output update.img

# Verify
lf firmware info update.img
```
