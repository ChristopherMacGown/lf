# Firmware Build Guide

Complete guide for building flashable firmware images for Luckfox Pico devices.

## Prerequisites

### System Tools Required

**macOS:**
```bash
brew install u-boot-tools  # mkenvimage

# Note: mtd-utils is NOT available on macOS (Linux-specific)
# For SPI-NAND builds, use Docker (see below)
# For SD Card builds, use: brew install e2fsprogs
```

**Ubuntu/Debian:**
```bash
sudo apt-get install u-boot-tools mtd-utils
```

**Arch Linux:**
```bash
sudo pacman -S uboot-tools mtd-utils
```

### macOS: Docker for UBI/UBIFS (SPI-NAND only)

Since `mtd-utils` is Linux-specific, macOS users building for **SPI-NAND devices** need Docker:

```bash
# Start Ubuntu container with current directory mounted
docker run -it --rm -v "$PWD:/work" -w /work ubuntu:22.04 bash

# Inside container, install tools
apt-get update && apt-get install -y mtd-utils

# Now run lf commands as normal
./lf build rootfs rootfs-alpine.tar.gz --device pico-pro-max -o images/rootfs.img
exit
```

**For SD Card devices** (pico, pico-pi, pico-zero), no Docker needed - use ext4 directly.

### Source Materials

1. **rkbin repository** - Binary blobs (DDR init, SPL, USB plug)
   ```bash
   git clone https://github.com/rockchip-linux/rkbin.git
   ```

2. **Kernel** - Built separately or from Luckfox SDK
   - Output: `zImage` + device-specific DTB
   - Build: `make ARCH=arm CROSS_COMPILE=arm-linux-gnueabihf- zImage dtbs`

3. **U-Boot** - Built separately or from Luckfox SDK
   - Output: `uboot.img`
   - Build: `make ARCH=arm CROSS_COMPILE=arm-linux-gnueabihf-`

4. **Rootfs** - Alpine/Ubuntu tarball or directory
   - Alpine: `rootfs-alpine.tar.gz` (~30-50 MB)
   - Ubuntu: `rootfs-ubuntu.tar.gz` (~150-200 MB)
   - See FIRMWARE_BUILD_SPEC Section 4 for details

## Build Workflow

### Step 1: Prepare Workspace

```bash
mkdir -p firmware-build/images
cd firmware-build
```

### Step 2: Build Boot Loader (download.bin)

```bash
# For RV1106 SPI-NAND device
lf build loader ~/rkbin/RKBOOT/RV1106MINIALL_SPI_NAND_TB.ini \
  --rkbin-base ~/rkbin \
  --output images/download.bin

# For RV1103 device
lf build loader ~/rkbin/RKBOOT/RV1103BMINIALL.ini \
  --rkbin-base ~/rkbin \
  --output images/download.bin
```

**Output:** `images/download.bin` (~130 KB)

### Step 3: Build U-Boot Environment (env.img)

```bash
# Auto-generate from device profile
lf build env pico-pro-max --output images/env.img

# With custom variables
lf build env pico-pro-max \
  --output images/env.img \
  --var "custom_setting=value" \
  --var "another=test"
```

**Output:** `images/env.img` (256 KB for NAND, 32 KB for SD)

### Step 4: Copy Pre-Built Components

```bash
# Copy kernel + DTB boot image
cp /path/to/boot.img images/

# Copy U-Boot
cp /path/to/uboot.img images/
```

### Step 5: Build Root Filesystem (rootfs.img)

**For SPI-NAND devices:**
```bash
# From tarball
lf build rootfs rootfs-alpine.tar.gz \
  --device pico-pro-max \
  --output images/rootfs.img

# From directory
lf build rootfs /path/to/rootfs/ \
  --device pico-mini \
  --output images/rootfs.img
```

**For SD Card devices:**
```bash
# Create ext4 image directly (no UBI needed)
dd if=/dev/zero of=images/rootfs.img bs=1M count=2048
mkfs.ext4 images/rootfs.img
mkdir /tmp/mnt
sudo mount images/rootfs.img /tmp/mnt
sudo tar -xzf rootfs-alpine.tar.gz -C /tmp/mnt
sudo umount /tmp/mnt
```

**Output:** `images/rootfs.img` (~25-180 MB depending on distro and device)

### Step 6: Create package-file

```bash
cat > images/package-file << EOF
bootloader	download.bin
parameter	env.img
uboot	uboot.img
boot	boot.img
rootfs	rootfs.img
EOF
```

Optional partitions (if needed):
```
oem	oem.img
userdata	userdata.img
```

### Step 7: Build Final Firmware

```bash
lf build pack images/package-file \
  --device pico-pro-max \
  --base-dir images \
  --output update.img
```

**Output:** `update.img` (flashable firmware, 25-180 MB)

### Step 8: Verify and Flash

```bash
# Inspect firmware structure
lf firmware info update.img

# Flash to device (auto-handles maskrom if needed)
lf flash update.img
```

## Device-Specific Examples

### RV1106 Pro Max (256 MB SPI-NAND)

```bash
# Full build
lf build loader ~/rkbin/RKBOOT/RV1106MINIALL_SPI_NAND_TB.ini --rkbin-base ~/rkbin -o images/download.bin
lf build env pico-pro-max -o images/env.img
lf build rootfs rootfs-alpine.tar.gz --device pico-pro-max -o images/rootfs.img
# ... copy boot.img, uboot.img ...
lf build pack images/package-file --device pico-pro-max -o update.img
lf flash update.img
```

### RV1103 Mini (128 MB SPI-NAND)

```bash
lf build loader ~/rkbin/RKBOOT/RV1103BMINIALL.ini --rkbin-base ~/rkbin -o images/download.bin
lf build env pico-mini -o images/env.img
lf build rootfs rootfs-alpine.tar.gz --device pico-mini -o images/rootfs.img
# ... copy boot.img, uboot.img ...
lf build pack images/package-file --device pico-mini -o update.img
lf flash update.img
```

### Pico Pi (SD Card)

```bash
lf build loader ~/rkbin/RKBOOT/RV1106MINIALL_EMMC_TB.ini --rkbin-base ~/rkbin -o images/download.bin
lf build env pico-pi -o images/env.img
# Create ext4 rootfs (no UBI for SD cards)
dd if=/dev/zero of=images/rootfs.img bs=1M count=2048
mkfs.ext4 images/rootfs.img
# ... mount, extract tarball, unmount ...
lf build pack images/package-file --device pico-pi -o update.img
lf flash update.img
```

## Quick Reference

### List Available Devices
```bash
lf build list-devices
```

### Build Commands Summary

| Command | Purpose | Input | Output |
|---------|---------|-------|--------|
| `lf build loader` | Boot loader | RKBOOT .ini + rkbin blobs | download.bin |
| `lf build env` | U-Boot environment | Device profile | env.img |
| `lf build rootfs` | Root filesystem | Tarball/directory + device | rootfs.img |
| `lf build pack` | Final firmware | package-file + images | update.img |

### Partition Sizes

**RV1106 SPI-NAND (256 MB):**
- env: 256 KB
- idblock: 256 KB
- uboot: 512 KB
- vnvm: 512 KB
- boot: 4 MB
- oem: 30 MB
- userdata: 10 MB
- rootfs: ~209.5 MB

**RV1103 SPI-NAND (128 MB):**
- env: 256 KB
- idblock: 256 KB
- uboot: 512 KB
- vnvm: 512 KB
- boot: 4 MB
- oem: 30 MB
- userdata: 6 MB
- rootfs: ~84.5 MB

**SD Card (both SoCs):**
- env: 32 KB
- idblock: 512 KB
- uboot: 512 KB
- boot: 32 MB
- oem: 512 MB
- userdata: 256 MB
- rootfs: 6 GB

## Troubleshooting

### mkenvimage not found
```bash
# Install u-boot-tools
brew install u-boot-tools  # macOS
sudo apt-get install u-boot-tools  # Ubuntu
```

### mkfs.ubifs not found
```bash
# Install mtd-utils (only needed for SPI-NAND)
brew install mtd-utils  # macOS
sudo apt-get install mtd-utils  # Ubuntu
```

### Rootfs too large for RV1103
- RV1103 has only ~84.5 MB for rootfs
- Use Alpine instead of Ubuntu
- Strip unnecessary packages
- Consider SD Card variant instead

### Device not found during flash
```bash
# List devices
lf device list

# Try with specific device path
lf flash update.img --device /dev/bus/usb/001/002
```

### Maskrom mode issues
- Hold maskrom button while connecting USB
- Boot loader will be uploaded automatically
- Device should reappear in loader mode

## Complete Automated Script

```bash
#!/bin/bash
set -e

DEVICE="pico-pro-max"
RKBIN_PATH="$HOME/rkbin"
KERNEL_PATH="path/to/kernel"
UBOOT_PATH="path/to/uboot"
ROOTFS_TARBALL="rootfs-alpine.tar.gz"

echo "Building firmware for $DEVICE..."

# Create workspace
mkdir -p firmware-build/images
cd firmware-build

# Determine RKBOOT based on device
case "$DEVICE" in
  pico-pro-max|pico-ultra|pico-ultra-w)
    RKBOOT="RV1106MINIALL_SPI_NAND_TB.ini"
    ;;
  pico-mini|pico-mini-b|pico-plus)
    RKBOOT="RV1103BMINIALL.ini"
    ;;
  pico-pi|pico-pi-w)
    RKBOOT="RV1106MINIALL_EMMC_TB.ini"
    ;;
  *)
    echo "Unknown device: $DEVICE"
    exit 1
    ;;
esac

# Build components
echo "Building boot loader..."
lf build loader "$RKBIN_PATH/RKBOOT/$RKBOOT" --rkbin-base "$RKBIN_PATH" -o images/download.bin

echo "Building environment..."
lf build env "$DEVICE" -o images/env.img

echo "Building rootfs..."
lf build rootfs "$ROOTFS_TARBALL" --device "$DEVICE" -o images/rootfs.img

echo "Copying kernel and u-boot..."
cp "$KERNEL_PATH/boot.img" images/
cp "$UBOOT_PATH/uboot.img" images/

echo "Creating package file..."
cat > images/package-file << EOF
bootloader	download.bin
parameter	env.img
uboot	uboot.img
boot	boot.img
rootfs	rootfs.img
EOF

echo "Building final firmware..."
lf build pack images/package-file --device "$DEVICE" --base-dir images -o update.img

echo "Done! Firmware: firmware-build/update.img"
lf firmware info update.img
```

Save as `build-firmware.sh`, chmod +x, and run!
