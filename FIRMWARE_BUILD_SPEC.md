# Firmware Build Specification: Luckfox Pico (RV1103 / RV1106)

Self-contained specification for building flashable firmware images for Luckfox Pico
devices (RV1103 and RV1106 SoCs, SPI-NAND or SD Card). No SDK scripts are called.
Every tool invocation, file format, byte offset, and parameter is specified inline.

---

## 1. Target Hardware

### 1.1 Device Variants

| Device | SoC | RAM | Flash | DTS |
|--------|-----|-----|-------|-----|
| Pico | RV1103 | 64 MB | SD Card | `rv1103g-luckfox-pico.dts` |
| Pico Mini | RV1103 | 64 MB | SPI-NAND 128 MB | `rv1103g-luckfox-pico-mini.dts` |
| Pico Mini B | RV1103 | 64 MB | SPI-NAND 128 MB | `rv1103g-luckfox-pico-mini.dts` |
| Pico Plus | RV1103 | 64 MB | SPI-NAND 128 MB | `rv1103g-luckfox-pico-plus.dts` |
| Pico WebBee | RV1103 | 64 MB | SD Card / SPI-NAND | `rv1103g-luckfox-pico-webbee.dts` |
| Pico Zero | RV1106 | 256 MB | SD Card | `rv1106g-luckfox-pico-zero.dts` |
| Pico Pro Max | RV1106 | 256 MB | SPI-NAND 256 MB | `rv1106g-luckfox-pico-pro-max.dts` |
| Pico Ultra | RV1106 | 256 MB | SPI-NAND 256 MB | `rv1106g-luckfox-pico-ultra.dts` |
| Pico Ultra W | RV1106 | 256 MB | SPI-NAND 256 MB | `rv1106g-luckfox-pico-ultra-w.dts` |
| Pico Pi | RV1106 | 256 MB | SD Card | `rv1106g-luckfox-pico-pi.dts` |
| Pico Pi W | RV1106 | 256 MB | SD Card | `rv1106g-luckfox-pico-pi-w.dts` |

### 1.2 Common Properties

| Property | Value |
|---|---|
| CPU | ARM Cortex-A7 (both RV1103 and RV1106) |
| DDR frequency | 924 MHz |
| Flash page size | 2048 bytes (SPI-NAND) |
| Flash erase block | 131072 bytes (128 KB, SPI-NAND) |
| Serial console | ttyFIQ0, 1500000 baud |
| USB VID:PID | 0x2207:0x110c (both chips, both modes) |
| Rockchip chip code | RK1106 (both chips use `-RK1106` for rkImageMaker) |
| Architecture | ARM 32-bit (both chips) |
| Kernel defconfig | `luckfox_rv1106_linux_defconfig` (shared) |
| U-Boot defconfig | `luckfox_rv1106_uboot_defconfig` (shared) |

Both SoCs share the same toolchain, kernel config, and U-Boot config. They differ
in binary blobs, device trees, flash size, RAM, and CMA allocation.

---

## 2. Partition Layout

The partition table is encoded in U-Boot environment format and stored in the
`env` partition. The layout varies by device and boot medium.

### 2.1 RV1106 SPI-NAND (Pro Max, Ultra)

```
256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),10M(userdata),209536K(rootfs)
```

| # | Name | Offset | Size | MTD | Filesystem | Purpose |
|---|------|--------|------|-----|------------|---------|
| 0 | env | 0x00000000 | 256 KB | mtd0 | raw | U-Boot environment variables |
| 1 | idblock | 0x00040000 | 256 KB | mtd1 | raw | DDR init + SPL (ID block) |
| 2 | uboot | 0x00080000 | 512 KB | mtd2 | raw | U-Boot bootloader |
| 3 | vnvm | 0x00100000 | 512 KB | mtd3 | raw | Vendor storage (serial number, MACs) |
| 4 | boot | 0x00180000 | 4 MB | mtd4 | raw | Kernel + DTB (FIT image) |
| 5 | oem | 0x00580000 | 30 MB | mtd5 | ubifs | OEM data (can be empty) |
| 6 | userdata | 0x02380000 | 10 MB | mtd6 | ubifs | User data (can be empty) |
| 7 | rootfs | 0x02D80000 | ~209.5 MB | mtd7 | ubifs | Root filesystem |

Note: The `vnvm` (vendor NAND virtual memory) partition is required for
`/dev/vendor_storage` to work. See Section 16 for details.

### 2.2 RV1103 SPI-NAND (Mini, Mini B, Plus)

```
256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),6M(userdata),84480K(rootfs)
```

| # | Name | Offset | Size | MTD | Filesystem | Purpose |
|---|------|--------|------|-----|------------|---------|
| 0 | env | 0x00000000 | 256 KB | mtd0 | raw | U-Boot environment |
| 1 | idblock | 0x00040000 | 256 KB | mtd1 | raw | DDR init + SPL |
| 2 | uboot | 0x00080000 | 512 KB | mtd2 | raw | U-Boot bootloader |
| 3 | vnvm | 0x00100000 | 512 KB | mtd3 | raw | Vendor storage |
| 4 | boot | 0x00180000 | 4 MB | mtd4 | raw | Kernel + DTB |
| 5 | oem | 0x00580000 | 30 MB | mtd5 | ubifs | OEM data |
| 6 | userdata | 0x02380000 | 6 MB | mtd6 | ubifs | User data |
| 7 | rootfs | 0x02980000 | ~84.5 MB | mtd7 | ubifs | Root filesystem |

The RV1103 SPI-NAND variants have 128 MB total flash. The rootfs is ~84.5 MB
(vs ~209.5 MB on RV1106 with 256 MB flash). The 512 KB vnvm partition is
taken from what was previously rootfs space.

### 2.3 SD Card (Pico, Pico Plus, Zero, Pi, Pi W)

```
32K(env),512K@32K(idblock),512K(uboot),32M(boot),512M(oem),256M(userdata),6G(rootfs)
```

| # | Name | Size | Partition | Filesystem | Purpose |
|---|------|------|-----------|------------|---------|
| 0 | env | 32 KB | mmcblk1p1 | raw | U-Boot environment |
| 1 | idblock | 512 KB | mmcblk1p2 | raw | DDR init + SPL |
| 2 | uboot | 512 KB | mmcblk1p3 | raw | U-Boot bootloader |
| 3 | boot | 32 MB | mmcblk1p4 | raw | Kernel + DTB |
| 4 | oem | 512 MB | mmcblk1p5 | ext4 | OEM data |
| 5 | userdata | 256 MB | mmcblk1p6 | ext4 | User data |
| 6 | rootfs | 6 GB | mmcblk1p7 | ext4 | Root filesystem |

SD Card builds use ext4 instead of ubifs, and `blkdevparts=` instead of
`mtdparts=` in the kernel command line. The env partition is 32 KB (not 256 KB).

### 2.4 Sector Addressing (SPI-NAND)

The firmware image uses sector addressing (512 bytes per sector). Partition offsets
in the RKAF firmware entries are in sectors.

**RV1106 (256 MB flash):**

| Partition | Byte Offset | Sector Offset |
|-----------|-------------|---------------|
| env | 0x00000000 | 0x00000000 |
| idblock | 0x00040000 | 0x00000200 |
| uboot | 0x00080000 | 0x00000400 |
| vnvm | 0x00100000 | 0x00000800 |
| boot | 0x00180000 | 0x00000C00 |
| oem | 0x00580000 | 0x00002C00 |
| userdata | 0x02380000 | 0x00011C00 |
| rootfs | 0x02D80000 | 0x00016C00 |

**RV1103 (128 MB flash):**

| Partition | Byte Offset | Sector Offset |
|-----------|-------------|---------------|
| env | 0x00000000 | 0x00000000 |
| idblock | 0x00040000 | 0x00000200 |
| uboot | 0x00080000 | 0x00000400 |
| vnvm | 0x00100000 | 0x00000800 |
| boot | 0x00180000 | 0x00000C00 |
| oem | 0x00580000 | 0x00002C00 |
| userdata | 0x02380000 | 0x00011C00 |
| rootfs | 0x02980000 | 0x00014C00 |

### 2.5 U-Boot Environment Strings

RV1106 SPI-NAND:
```
mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),10M(userdata),209536K(rootfs)
```

RV1103 SPI-NAND:
```
mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),6M(userdata),84480K(rootfs)
```

SD Card:
```
blkdevparts=mmcblk1:32K(env),512K@32K(idblock),512K(uboot),32M(boot),512M(oem),256M(userdata),6G(rootfs)
```

Note: SD Card builds do not include `vnvm` — the MMC vendor storage backend
uses a fixed offset (7 MB into the device) that doesn't require a named partition.

---

## 3. Binary Blobs (Bootloader Components)

These are pre-compiled Rockchip binaries that cannot be built from source. They must
be obtained from the Rockchip rkbin distribution. All blobs live in `bin/rv11/`.

### 3.1 RV1106 Blobs

| File | Size | Purpose |
|------|------|---------|
| `rv1106_ddr_924MHz_tb_v1.15.bin` | 23 KB | DDR3 init at 924 MHz (CODE471) |
| `rv1106_usbplug_v1.09.bin` | 52 KB | USB recovery bootloader (CODE472) |
| `rv1106_spl_spi_nand_tb_v1.00.bin` | 113 KB | SPL for SPI-NAND (FlashBoot) |
| `rv1106_spl_emmc_tb_v1.00.bin` | 61 KB | SPL for eMMC |
| `rv1106_spl_spi_nor_tb_v1.00.bin` | 71 KB | SPL for SPI NOR |
| `rv1106_hpmcu_tb_v1.01.bin` | 139 KB | HPMCU for Thunder Boot (optional) |

### 3.2 RV1103 Blobs

| File | Size | Purpose |
|------|------|---------|
| `rv1103b_ddr_924MHz_v1.05.bin` | 18 KB | DDR init at 924 MHz (CODE471) |
| `rv1103b_usbplug_v1.00.bin` | 52 KB | USB recovery bootloader (CODE472) |
| `rv1103b_spl_v1.00.bin` | 154 KB | SPL, all storage types (FlashBoot) |
| `rv1103b_hpmcu_tb_v1.00.bin` | 124 KB | HPMCU for Thunder Boot (optional) |

Key differences from RV1106:
- RV1103 uses a single SPL binary for all storage types (not storage-specific)
- RV1103 DDR init is smaller (18 KB vs 23 KB)
- RV1103 blob filenames use `rv1103b_` prefix (the "b" is part of the chip revision)

### 3.3 RKBOOT Configuration — RV1106

```ini
[CHIP_NAME]
NAME=RV1106
[VERSION]
MAJOR=1
MINOR=1
[CODE471_OPTION]
NUM=1
Path1=bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin
Sleep=1
[CODE472_OPTION]
NUM=1
Path1=bin/rv11/rv1106_usbplug_v1.09.bin
[LOADER_OPTION]
NUM=3
LOADER1=FlashData
LOADER2=Hpmcu
LOADER3=FlashBoot
FlashData=bin/rv11/rv1106_ddr_924MHz_tb_v1.15.bin
Hpmcu=bin/rv11/rv1106_hpmcu_tb_v1.01.bin
FlashBoot=bin/rv11/rv1106_spl_spi_nand_tb_v1.00.bin
[LOADER2_PARAM]
LOAD_ADDR=0x40000
FLAG=0x10007
[OUTPUT]
PATH=rv1106_download_v1.15.108.bin
IDB_PATH=rv1106_idblock_v1.15.100.img
[SYSTEM]
NEWIDB=true
[FLAG]
471_RC4_OFF=true
RC4_OFF=true
CREATE_IDB=true
```

### 3.4 RKBOOT Configuration — RV1103

```ini
[CHIP_NAME]
NAME=RV110E
[VERSION]
MAJOR=1
MINOR=1
[CODE471_OPTION]
NUM=1
Path1=bin/rv11/rv1103b_ddr_924MHz_v1.05.bin
Sleep=1
[CODE472_OPTION]
NUM=1
Path1=bin/rv11/rv1103b_usbplug_v1.00.bin
[LOADER_OPTION]
NUM=2
LOADER1=FlashData
LOADER2=FlashBoot
FlashData=bin/rv11/rv1103b_ddr_924MHz_v1.05.bin
FlashBoot=bin/rv11/rv1103b_spl_v1.00.bin
[OUTPUT]
PATH=rv1103b_download_v1.05.100.bin
IDB_PATH=rv1103b_idblock_v1.05.100.img
[SYSTEM]
NEWIDB=true
[FLAG]
471_RC4_OFF=true
RC4_OFF=true
CREATE_IDB=true
```

Key differences from RV1106:
- `NAME=RV110E` (not RV1106)
- Only 2 loader entries (no HPMCU by default — omit for headless builds)
- Different output filenames (`rv1103b_download_*`, `rv1103b_idblock_*`)

To add HPMCU for Thunder Boot camera builds, change to `NUM=3` and add:
```ini
LOADER2=Hpmcu
LOADER3=FlashBoot
Hpmcu=bin/rv11/rv1103b_hpmcu_tb_v1.00.bin
FlashBoot=bin/rv11/rv1103b_spl_v1.00.bin
[LOADER2_PARAM]
LOAD_ADDR=0x3e000
FLAG=0x0
```

Note the different HPMCU load address: `0x3e000` for RV1103 vs `0x40000` for RV1106.

### 3.5 Common Flags

- `471_RC4_OFF=true` — DDR init is NOT RC4-encrypted
- `RC4_OFF=true` — Loader entries are NOT RC4-encrypted
- `CREATE_IDB=true` — Generate an ID block image
- `NEWIDB=true` — Use new IDB format

---

## 4. Root Filesystem Construction

### 4.1 Base System (Alpine Linux)

The rootfs is built inside an ARM container using Alpine Linux 3.21.

**Container:** `arm32v7/alpine:3.21`

**Package installation:**

```sh
apk update
apk add openrc          # Init system (OpenRC)
apk add agetty          # TTY getty for serial console
apk add shadow          # passwd command (removed after use)
apk add dropbear        # Lightweight SSH server
apk add mtd-utils-ubi   # UBI/MTD tools (ubiattach, ubimkvol, etc.)
apk add btop            # System monitor
apk add unudhcpd        # Lightweight DHCP server for USB gadget
```

**System configuration:**

```sh
# Set root password
echo -e "luckfox\nluckfox" | passwd
apk del -r shadow       # Remove shadow after setting password

# Enable OpenRC services
rc-update add devfs boot
rc-update add procfs boot
rc-update add sysfs boot
rc-update add networking default
rc-update add local default
rc-update add dropbear default

# Clean package cache
rm -rf /var/cache/apk/*
```

**Rootfs extraction:**

```sh
# Copy system directories
for d in bin etc lib sbin usr; do tar c "$d" | tar x -C /extrootfs; done
# Create empty mount points
for dir in dev proc root run sys var oem userdata; do mkdir /extrootfs/$dir; done
```

### 4.2 Overlay Files

After extracting the base rootfs, overlay these files on top.

#### `/etc/hostname`
```
luckfox
```

#### `/etc/securetty`
```
ttyFIQ0
```

#### `/etc/inittab`
```
::sysinit:/sbin/openrc sysinit
::sysinit:/sbin/openrc boot
::wait:/sbin/openrc default
ttyFIQ0::respawn:/sbin/agetty --autologin root ttyFIQ0 vt100
::ctrlaltdel:/sbin/reboot
::shutdown:/sbin/openrc shutdown
```

#### `/etc/network/interfaces`
```
auto lo
iface lo inet loopback
auto eth0
iface eth0 inet dhcp
auto usb0
iface usb0 inet static
    address 172.16.42.1
    netmask 255.255.255.0
```

#### `/etc/init.d/link_mount` (OpenRC service)
```sh
#!/sbin/openrc-run
command="/usr/bin/link_mount start || true"
```

#### `/etc/init.d/usb_gadget` (OpenRC service)
```sh
#!/sbin/openrc-run
start() {
    /usr/bin/usb_gadget start
    /sbin/ifdown usb0
    /sbin/ifup usb0
    /usr/bin/unudhcpd -i usb0 -s 172.16.42.1 -c 172.16.42.2
}
stop() {
    killall unudhcpd 2>/dev/null
    /sbin/ifdown usb0
    /usr/bin/usb_gadget stop
}
```

#### `/usr/bin/link_mount` (MTD partition symlink script)

Creates `/dev/block/by-name/` symlinks and mounts UBI volumes:

```sh
#!/bin/sh
bootmedium=spi_nand
linkdev(){
    if [ ! -d "/dev/block/by-name" ]; then
        mkdir -p /dev/block/by-name
        cd /dev/block/by-name
        ln -sf /dev/mtd0 env
        ln -sf /dev/mtd1 idblock
        ln -sf /dev/mtd2 uboot
        ln -sf /dev/mtd3 vnvm
        ln -sf /dev/mtd4 boot
        ln -sf /dev/mtd5 oem
        ln -sf /dev/mtd6 userdata
        ln -sf /dev/mtd7 rootfs
    fi
}
mount_part(){
    # $1 = partition name, $2 = mount point, $3 = filesystem type
    partname=$1
    mountpt=$2
    part_fstype=$3
    part_dev=/dev/block/by-name/$1
    part_realdev=$(realpath $part_dev)

    if [ ! -d $mountpt ]; then return 1; fi
    if ! test -h $part_dev; then return 1; fi

    case $bootmedium in
        spi_nand|slc_nand)
            if [ $partname = "rootfs" ]; then
                return 0  # rootfs already mounted by kernel
            elif [ "$part_fstype" = "ubifs" ]; then
                part_no=$(echo $part_realdev | grep -oE "[0-9]*$")
                ubi_dev=/dev/ubi${part_no}
                ubi_vol=${ubi_dev}_0
                if [ ! -e $ubi_vol ]; then
                    if [ ! -e $ubi_dev ]; then
                        ubiattach /dev/ubi_ctrl -m $part_no -d $part_no
                        if [ $? -ne 0 ]; then
                            ubiformat -y $part_realdev
                            ubiattach /dev/ubi_ctrl -m $part_no -d $part_no
                        fi
                    fi
                    avail=$(cat /sys/class/ubi/ubi${part_no}/avail_eraseblocks)
                    ebsize=$(cat /sys/class/ubi/ubi${part_no}/eraseblock_size)
                    ubimkvol $ubi_dev -N $partname -s $((avail*ebsize))
                fi
                mount -t ubifs $ubi_vol $mountpt
            fi
            ;;
    esac
}
case $1 in
    start)
        linkdev
        mount_part rootfs IGNORE ubifs
        mount_part oem /oem ubifs
        mount_part userdata /userdata ubifs
        ;;
esac
```

#### `/usr/bin/usb_gadget` (USB gadget configuration)

Configures USB gadget via configfs. Key parameters:

- **VID:** 0x2207 (Rockchip)
- **PID:** 0x0019 (composite gadget, default for ADB+ECM)
- **bcdUSB:** 0x0200 (USB 2.0)
- **Functions enabled:** ADB + ECM (Ethernet)
- **Serial:** Read from `/proc/cpuinfo` Serial field, fallback `0123456789ABCDEF`
- **MaxPower:** 500 mA

The script uses Linux USB configfs at `/sys/kernel/config/usb_gadget/rockchip/`.
It creates function directories, links them into the configuration, mounts
functionfs for ADB at `/dev/usb-ffs/adb`, and starts the `adbd` daemon.

ECM provides `usb0` interface on device side (172.16.42.1). The host sees an
Ethernet adapter. `unudhcpd` serves 172.16.42.2 to the host.

#### `/usr/bin/adbd`

Pre-compiled static ARM 32-bit ELF binary. Android Debug Bridge daemon. Listens
on USB functionfs for ADB protocol connections.

#### Service symlinks

```sh
ln -sf /etc/init.d/link_mount /etc/runlevels/default/link_mount
ln -sf /etc/init.d/usb_gadget /etc/runlevels/default/usb_gadget
```

### 4.3 Base System (Ubuntu)

The rootfs can alternatively be built using Ubuntu instead of Alpine. This uses
systemd as the init system instead of OpenRC.

**Container:** `arm32v7/ubuntu` (latest LTS)

**Package installation:**

```sh
apt-get update

# Init system
apt-get install -y systemd systemd-sysv

# Networking
apt-get install -y iproute2 iputils-ping net-tools ifupdown isc-dhcp-client

# SSH
apt-get install -y openssh-server dropbear

# Utilities
apt-get install -y sudo vim nano htop procps ca-certificates curl wget
```

**System configuration:**

```sh
# Set root password
echo "root:luckfox" | chpasswd

# Enable services via systemd
systemctl enable ssh || true
systemctl enable dropbear || true

# Clean package cache
apt-get clean
rm -rf /var/lib/apt/lists/*
```

**Rootfs extraction:**

```sh
# Copy system directories (includes var, unlike Alpine)
for d in bin etc lib sbin usr var; do tar c "$d" | tar x -C /extrootfs; done
# Create empty mount points
for dir in dev proc root run sys tmp oem userdata; do mkdir -p /extrootfs/$dir; done
```

Note: Ubuntu extracts `var` and `tmp` (Alpine does not). Ubuntu rootfs is
significantly larger (~150-200 MB uncompressed vs ~30-50 MB for Alpine), which
may not fit on RV1103 SPI-NAND devices with only 85 MB rootfs partition. Ubuntu
builds are primarily viable on RV1106 SPI-NAND (210 MB rootfs) or SD Card (6 GB rootfs).

### 4.4 Ubuntu Overlay Differences

Ubuntu uses systemd, so the OpenRC init.d scripts must be replaced with systemd
unit files. The shell scripts (`usb_gadget`, `link_mount`) remain the same — only
the service wrappers change.

#### `/etc/systemd/system/link-mount.service`
```ini
[Unit]
Description=Create MTD symlinks and mount UBI volumes
DefaultDependencies=no
After=local-fs.target
Before=sysinit.target

[Service]
Type=oneshot
ExecStart=/usr/bin/link_mount start
RemainAfterExit=yes

[Install]
WantedBy=sysinit.target
```

#### `/etc/systemd/system/usb-gadget.service`
```ini
[Unit]
Description=Configure USB gadget (ADB + ECM)
After=link-mount.service
Wants=link-mount.service

[Service]
Type=oneshot
ExecStart=/usr/bin/usb_gadget start
ExecStartPost=/sbin/ifdown usb0
ExecStartPost=/sbin/ifup usb0
ExecStartPost=/usr/bin/unudhcpd -i usb0 -s 172.16.42.1 -c 172.16.42.2
ExecStop=/usr/bin/usb_gadget stop
RemainAfterExit=yes

[Install]
WantedBy=multi-user.target
```

**Enable the services (during rootfs build):**

```sh
ln -sf /etc/systemd/system/link-mount.service /etc/systemd/system/sysinit.target.wants/link-mount.service
ln -sf /etc/systemd/system/usb-gadget.service /etc/systemd/system/multi-user.target.wants/usb-gadget.service
```

Ubuntu builds do NOT use `/etc/inittab`. Serial console access is configured via:

```sh
# Enable serial console getty
systemctl enable serial-getty@ttyFIQ0.service
```

The `/etc/securetty`, `/etc/hostname`, `/etc/network/interfaces`, `/usr/bin/link_mount`,
`/usr/bin/usb_gadget`, and `/usr/bin/adbd` overlay files are identical between
Alpine and Ubuntu builds. The only differences are the init system wrappers.

#### Ubuntu packages: `unudhcpd`

Alpine provides `unudhcpd` as a native package. On Ubuntu, this lightweight DHCP
server is not available via apt. Options:
1. Cross-compile `unudhcpd` from source (single C file) and include in overlay
2. Use `dnsmasq` instead: `apt-get install -y dnsmasq` and configure
   `/etc/dnsmasq.d/usb0.conf` with `interface=usb0`, `dhcp-range=172.16.42.2,172.16.42.2`
3. Use `udhcpd` from busybox: `apt-get install -y busybox` and configure

#### Ubuntu packages: `mtd-utils`

```sh
apt-get install -y mtd-utils
```

This provides `ubiattach`, `ubimkvol`, `ubiformat` needed by the `link_mount` script.

### 4.5 Rootfs Tarball

Package the complete rootfs (base + overlay) into a gzip-compressed tar:

```sh
# Alpine
tar czf rootfs-alpine.tar.gz -C /rootfs .

# Ubuntu
tar czf rootfs-ubuntu.tar.gz -C /rootfs .
```

This tarball is the input to the UBI image creation step (SPI-NAND) or is
extracted directly to an ext4 partition (SD Card).

---

## 5. UBI/UBIFS Image Creation

The rootfs partition uses UBI (Unsorted Block Images) with a UBIFS filesystem inside.

### 5.1 NAND Parameters

| Parameter | Value | Derivation |
|-----------|-------|------------|
| Page size (min I/O) | 2048 bytes | Hardware property |
| Erase block size | 131072 bytes (128 KB) | Hardware property |
| LEB size | 126976 bytes | erase_block - 2 * page_size |

**Partition-specific max LEB counts:**

| Partition | RV1106 (256 MB) | RV1103 (128 MB) |
|-----------|------------------|------------------|
| rootfs | 1730 (~209.5 MB) | 698 (~84.5 MB) |
| oem | 247 (30 MB) | 247 (30 MB) |
| userdata | 82 (10 MB) | 49 (6 MB) |

### 5.2 Create UBIFS Image

Extract the rootfs tarball into a staging directory, then:

```sh
mkfs.ubifs \
    -x lzo \
    -e 126976 \
    -m 2048 \
    -c MAX_LEB_COUNT \
    -d /path/to/rootfs_staging/ \
    -F \
    -v \
    -o /tmp/rootfs.ubifs
```

Where `MAX_LEB_COUNT` depends on the target device (see table in 5.1):
- RV1106 rootfs: `-c 1730`
- RV1103 rootfs: `-c 698`

| Flag | Meaning |
|------|---------|
| `-x lzo` | LZO compression |
| `-e 126976` | Logical erase block size |
| `-m 2048` | Minimum I/O size (page size) |
| `-c N` | Maximum logical erase block count (device-specific) |
| `-d <dir>` | Source directory |
| `-F` | Space fixup (allows free space reclaim) |
| `-v` | Verbose |
| `-o <file>` | Output UBIFS image |

### 5.3 Wrap in UBI Container

Create a ubinize configuration file:

```ini
[ubifs]
mode=ubi
vol_id=0
vol_type=dynamic
vol_name=rootfs
vol_alignment=1
vol_flags=autoresize
image=/tmp/rootfs.ubifs
```

| Field | Value | Meaning |
|-------|-------|---------|
| vol_type | dynamic | Read-write volume |
| vol_flags | autoresize | Expand to fill partition on first mount |

Then run ubinize:

```sh
ubinize \
    -o rootfs.img \
    -m 2048 \
    -p 131072 \
    -v \
    /tmp/ubinize.cfg
```

| Flag | Meaning |
|------|---------|
| `-m 2048` | Page size |
| `-p 131072` | Physical erase block size |
| `-v` | Verbose |

**Output:** `rootfs.img` — the UBI image ready to be written to the rootfs partition.

### 5.4 OEM and Userdata Partitions

The oem and userdata partitions follow the same UBI/UBIFS process but with their
respective sizes from the partition table (see max LEB counts in Section 5.1).

These can be created as empty UBIFS volumes (empty source directory) or omitted
from the firmware image entirely — the `link_mount` script will auto-format them
on first boot using `ubiformat` + `ubimkvol`.

---

## 6. Boot Image (Kernel + DTB)

### 6.1 Kernel Build

**Architecture:** ARM (32-bit)
**Defconfig:** `luckfox_rv1106_linux_defconfig` (shared by both RV1103 and RV1106)
**Cross-compiler:** `arm-rockchip830-linux-uclibcgnueabihf-` (or any arm-linux-gnueabihf)

**Device tree:** Select based on target device (see Section 1.1):
- RV1106 devices: `rv1106g-luckfox-pico-pro-max.dts`, `rv1106g-luckfox-pico-ultra.dts`, etc.
- RV1103 devices: `rv1103g-luckfox-pico-mini.dts`, `rv1103g-luckfox-pico-plus.dts`, etc.

```sh
make ARCH=arm luckfox_rv1106_linux_defconfig
make ARCH=arm CROSS_COMPILE=arm-rockchip830-linux-uclibcgnueabihf- zImage dtbs -j$(nproc)
```

**Outputs:**
- `arch/arm/boot/zImage` — compressed kernel (same binary for both SoCs)
- `arch/arm/boot/dts/<device>.dtb` — compiled device tree (device-specific)

### 6.2 Boot Image Assembly

The kernel and DTB are concatenated into a single `boot.img`. For the standard
(non-fastboot) build, this is a simple raw concatenation that the SPL/U-Boot
knows how to parse.

For fastboot builds, a FIT (Flattened Image Tree) format is used, created with
`mkimage`:

```sh
mkimage -f boot.its -E -p 0x800 boot.img
```

The `.its` file references the kernel, DTB, and optional ramdisk.

For the standard Alpine build (non-fastboot), the boot partition contains just
the kernel zImage and DTB, written as raw data to the boot partition. U-Boot
loads them by reading from fixed offsets within the boot partition.

### 6.3 Kernel Boot Arguments

The kernel command line is set via U-Boot environment. It varies by device and
boot medium.

**SPI-NAND (RV1106, 256 MB):**
```
console=ttyFIQ0,1500000 root=ubi0:rootfs rootfstype=ubifs
ubi.mtd=7 rk_dma_heap_cma=1M
mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),10M(userdata),209536K(rootfs)
```

**SPI-NAND (RV1103, 128 MB):**
```
console=ttyFIQ0,1500000 root=ubi0:rootfs rootfstype=ubifs
ubi.mtd=7 rk_dma_heap_cma=24M
mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),6M(userdata),84480K(rootfs)
```

**SD Card:**
```
console=ttyFIQ0,1500000 root=/dev/mmcblk1p7 rootfstype=ext4 rootwait
rk_dma_heap_cma=1M
blkdevparts=mmcblk1:32K(env),512K@32K(idblock),512K(uboot),32M(boot),512M(oem),256M(userdata),6G(rootfs)
```

Key arguments:
- `ubi.mtd=7` — attach UBI to MTD partition 7 (rootfs) at boot (SPI-NAND only)
- `root=ubi0:rootfs` — root filesystem is UBI volume "rootfs" (SPI-NAND)
- `root=/dev/mmcblk1p7` — root filesystem is 7th partition on SD card
- `rootfstype=ubifs` or `ext4` — filesystem type
- `rootwait` — wait for root device to appear (SD Card only)
- `rk_dma_heap_cma=` — CMA size:
  - `1M` — headless builds (RV1106, or RV1103 WebBee)
  - `24M` — RV1103 camera-capable builds
  - `66M` — RV1106 camera builds with ISP

---

## 7. U-Boot Environment Image

### 7.1 env.img

The env partition contains a U-Boot mkenvimage output. This binary blob encodes
the partition table and boot arguments.

**SPI-NAND:** env partition is 256 KB (0x40000)
**SD Card:** env partition is 32 KB (0x8000)

```sh
# SPI-NAND
mkenvimage -s 0x40000 -o env.img env.txt

# SD Card
mkenvimage -s 0x8000 -o env.img env.txt
```

Where `env.txt` contains key=value pairs (device-specific, see Section 6.3):

**RV1106 SPI-NAND:**
```
bootdelay=0
baudrate=1500000
mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),10M(userdata),209536K(rootfs)
sys_bootargs=console=ttyFIQ0,1500000 root=ubi0:rootfs rootfstype=ubifs ubi.mtd=7 rk_dma_heap_cma=1M
```

**RV1103 SPI-NAND:**
```
bootdelay=0
baudrate=1500000
mtdparts=spi-nand0:256K(env),256K@256K(idblock),512K(uboot),512K(vnvm),4M(boot),30M(oem),6M(userdata),84480K(rootfs)
sys_bootargs=console=ttyFIQ0,1500000 root=ubi0:rootfs rootfstype=ubifs ubi.mtd=7 rk_dma_heap_cma=24M
```

**SD Card:**
```
bootdelay=0
baudrate=1500000
blkdevparts=mmcblk1:32K(env),512K@32K(idblock),512K(uboot),32M(boot),512M(oem),256M(userdata),6G(rootfs)
sys_bootargs=console=ttyFIQ0,1500000 root=/dev/mmcblk1p7 rootfstype=ext4 rootwait rk_dma_heap_cma=1M
```

---

## 8. Firmware Image Assembly

The final `update.img` (or `sysupgrade.img`) is an RKFW container produced by
two Rockchip tools: `afptool` and `rkImageMaker`.

### 8.1 Input Files

All of these must be in a single directory:

| File | Source | Purpose |
|------|--------|---------|
| `download.bin` | boot_merger output | Combined loader (DDR + SPL + optional MCU) |
| `env.img` | mkenvimage output | Partition table / U-Boot environment |
| `uboot.img` | U-Boot build output | U-Boot bootloader |
| `boot.img` | Kernel + DTB | Boot partition image |
| `oem.img` | UBI image (or empty) | OEM data partition |
| `rootfs.img` | UBI image | Root filesystem |
| `userdata.img` | UBI image (or empty) | User data partition |

### 8.2 Package File

`afptool` reads a `package-file` that maps partition names to image files:

```
bootloader	download.bin
package-file	package-file
parameter	env.img
uboot	uboot.img
boot	boot.img
oem	oem.img
rootfs	rootfs.img
userdata	userdata.img
```

The `parameter` line must reference the file containing the partition table
(env.img). The `bootloader` line must reference the download/loader binary.

### 8.3 Pack with afptool

```sh
afptool -pack /path/to/images/ /path/to/images/update_tmp.img
```

This reads the `package-file`, collects all referenced image files, and
produces an RKAF-format intermediate image.

### 8.4 Wrap with rkImageMaker

```sh
rkImageMaker -RK1106 /path/to/images/download.bin \
    /path/to/images/update_tmp.img \
    /path/to/images/update.img \
    -os_type:androidos
```

| Argument | Meaning |
|----------|---------|
| `-RK1106` | Chip ID (RV1106 maps to RK1106) |
| `download.bin` | Loader binary (embedded as boot section) |
| `update_tmp.img` | RKAF image from afptool |
| `update.img` | Final output |
| `-os_type:androidos` | Required flag (despite not being Android) |

**Output:** `update.img` — an RKFW container with structure:

```
[RKFW header: 102 bytes]
[Boot/Loader section: download.bin]
[RKAF section: partition images packed by afptool]
```

### 8.5 RKFW Container Format

```
Offset  Size  Field        Description
0x00    4     tag          "RKFW" magic
0x04    2     header_size  Size of this header
0x06    4     version      Firmware version (LE)
0x0A    4     merge_ver    Merge tool version (LE)
0x0E    2     year         Build year (LE)
0x10    1     month        Build month
0x11    1     day          Build day
0x12    1     hour         Build hour
0x13    1     minute       Build minute
0x14    1     second       Build second
0x15    4     chip_type    Chip code (LE) — 0x36 for RV1106
0x19    4     boot_offset  Byte offset of loader section (LE)
0x1D    4     boot_size    Size of loader section (LE)
0x21    4     fw_offset    Byte offset of RKAF section (LE)
0x25    4     fw_size      Size of RKAF section (LE)
0x29    61    reserved     Zero-padded
```
Total: 102 bytes (0x66)

### 8.6 RKAF Section Format

```
Offset  Size  Field         Description
0x00    4     tag           "RKAF" magic
0x04    4     data_length   Total RKAF size minus 4
0x08    64    model         Model string (null-terminated)
0x48    64    manufacturer  Manufacturer string (null-terminated)
0x88    4     entry_count   Number of partition entries (LE)
```
Header: 140 bytes (0x8C)

Each entry is 112 bytes (0x70):
```
Offset  Size  Field          Description
0x00    32    name           Partition name (null-terminated)
0x20    64    path           Image file path (null-terminated)
0x60    4     data_offset    Byte offset within RKAF of this partition's data (LE)
0x64    4     flash_offset   Sector offset on flash (LE); 0xFFFFFFFF = skip
0x68    4     padded_size    Padded data size (LE)
0x6C    4     data_size      Actual data size (LE)
```

---

## 9. Loader / Download Binary

The `download.bin` is a combined bootloader image containing the DDR init, USB
plug, SPL, and optional MCU firmware. It is produced by the Rockchip `boot_merger`
tool (part of rkbin/tools) from the RKBOOT .ini configuration.

**RV1106 SPI-NAND:**
```sh
boot_merger RKBOOT/RV1106MINIALL_SPI_NAND_TB.ini
```
Produces:
- `rv1106_download_v1.15.108.bin` — the download/loader binary
- `rv1106_idblock_v1.15.100.img` — the ID block image

**RV1103 SPI-NAND:**
```sh
boot_merger RKBOOT/RV1103BMINIALL.ini
```
Produces:
- `rv1103b_download_v1.05.100.bin` — the download/loader binary
- `rv1103b_idblock_v1.05.100.img` — the ID block image

The download binary starts with an `"LDR "` signature and contains all boot
stages needed for USB flashing. Both RV1103 and RV1106 use `-RK1106` as the chip
argument to `rkImageMaker` (Section 8.4).

---

## 10. ID Block Image

The `idblock.img` (written to the idblock partition) contains the boot ROM's
lookup table, DDR initialization code, and SPL. It has a specific layout that
the boot ROM knows how to read from SPI-NAND or SD Card.

The ID block is generated by `boot_merger` with `CREATE_IDB=true`. Both RV1103
and RV1106 use the same ID block format — only the embedded blob binaries differ.

---

## 11. Build Pipeline Summary

### Prerequisites (host tools)

| Tool | Purpose | Source |
|------|---------|--------|
| `mkfs.ubifs` | Create UBIFS images | mtd-utils package |
| `ubinize` | Wrap UBIFS in UBI container | mtd-utils package |
| `mkenvimage` | Create U-Boot env image | u-boot-tools package |
| `mkimage` | Create FIT boot images | u-boot-tools package |
| `afptool` | Pack RKAF firmware | Rockchip rkbin/tools (Linux x86_64 binary) |
| `rkImageMaker` | Wrap RKAF in RKFW container | Rockchip rkbin/tools (Linux x86_64 binary) |
| `boot_merger` | Combine bootloader blobs | Rockchip rkbin/tools (Linux x86_64 binary) |
| Docker | ARM container for rootfs | Standard Docker install |
| ARM cross-compiler | Kernel + U-Boot build | arm-linux-gnueabihf toolchain |

### Build Steps

The steps below are parameterized by device variant. Choose the appropriate
rootfs distro, RKBOOT config, partition layout, and UBI parameters for the target.

```
Step 1: Build rootfs
    Alpine: docker run arm32v7/alpine:3.21 → apk add → extract → overlay → tar.gz
    Ubuntu: docker run arm32v7/ubuntu → apt-get → extract → overlay → tar.gz

Step 2: Create rootfs image
    SPI-NAND: extract tar.gz → mkfs.ubifs -c MAX_LEB → ubinize → rootfs.img
    SD Card:  extract tar.gz → mkfs.ext4 (or dd into partition directly)

Step 3: Create empty oem/userdata images (optional)
    SPI-NAND: empty dir → mkfs.ubifs → ubinize → oem.img, userdata.img
    SD Card:  mkfs.ext4 → oem.img, userdata.img

Step 4: Build kernel
    make ARCH=arm luckfox_rv1106_linux_defconfig
    make zImage dtbs → select DTB for target device → boot.img

Step 5: Build U-Boot
    make ARCH=arm luckfox_rv1106_uboot_defconfig
    make → uboot.img

Step 6: Generate loader
    RV1106: boot_merger RKBOOT/RV1106MINIALL_SPI_NAND_TB.ini
    RV1103: boot_merger RKBOOT/RV1103BMINIALL.ini
    → download.bin, idblock.img

Step 7: Generate env image
    mkenvimage -s SIZE → env.img (SIZE = 0x40000 for SPI-NAND, 0x8000 for SD)

Step 8: Pack firmware
    create package-file
    afptool -pack → update_tmp.img
    rkImageMaker -RK1106 → update.img
```

### Output

`update.img` — flashable firmware image. Approximate sizes:
- Alpine + RV1106 SPI-NAND: ~28 MB
- Alpine + RV1103 SPI-NAND: ~25 MB
- Ubuntu + RV1106 SPI-NAND: ~120-180 MB
- Ubuntu + SD Card: ~200+ MB (uncompressed ext4)

Flash with:

```sh
lf flash update.img
```

Or the Rockchip upgrade_tool:

```sh
upgrade_tool uf update.img
```

---

## 12. Alternative: Direct Partition Flashing

Instead of creating a packed `update.img`, individual partition images can be
written directly using `lf` commands. Sector addresses differ between layouts.

**RV1106 SPI-NAND (256 MB):**
```sh
lf write --sector 0x000 env.img           # env
lf write --sector 0x200 idblock.img       # idblock
lf write --sector 0x400 uboot.img         # uboot
                                           # vnvm — skip (managed at runtime)
lf write --sector 0xC00 boot.img          # boot
lf write --sector 0x2C00 oem.img          # oem
lf write --sector 0x11C00 userdata.img    # userdata
lf write --sector 0x16C00 rootfs.img      # rootfs
lf reset
```

**RV1103 SPI-NAND (128 MB):**
```sh
lf write --sector 0x000 env.img           # env
lf write --sector 0x200 idblock.img       # idblock
lf write --sector 0x400 uboot.img         # uboot
                                           # vnvm — skip (managed at runtime)
lf write --sector 0xC00 boot.img          # boot
lf write --sector 0x2C00 oem.img          # oem
lf write --sector 0x11C00 userdata.img    # userdata
lf write --sector 0x14C00 rootfs.img      # rootfs
lf reset
```

This is useful for partial updates (e.g., reflashing only the rootfs without
touching the bootloader). See Section 2.4 for the full sector address tables.

---

## 13. Runtime Boot Sequence

### 13.1 Bootloader Stages (common)

1. **ROM code** reads ID block from SPI-NAND (or SD Card), loads DDR init binary, initializes DRAM
2. **SPL** initializes flash controller, loads U-Boot from `uboot` partition
3. **U-Boot** reads `env` partition for boot arguments, loads kernel+DTB from `boot` partition
4. **Kernel** boots:
   - SPI-NAND: `ubi.mtd=7` attaches UBI to rootfs MTD partition, mounts `ubi0:rootfs`
   - SD Card: mounts `/dev/mmcblk1p7` as ext4

### 13.2 Init: Alpine (OpenRC)

5. **OpenRC** runs init scripts:
   - `devfs`, `procfs`, `sysfs` mounted
   - `link_mount` creates `/dev/block/by-name/` symlinks, mounts oem + userdata UBI volumes
   - `usb_gadget` configures USB configfs (ADB + ECM), starts adbd, brings up usb0 interface
   - `networking` brings up eth0 (DHCP) and usb0 (static 172.16.42.1)
   - `dropbear` starts SSH server
6. **Serial console** available on ttyFIQ0 via agetty with autologin as root

### 13.3 Init: Ubuntu (systemd)

5. **systemd** starts services:
   - `link-mount.service` (sysinit) creates symlinks, mounts UBI volumes
   - `usb-gadget.service` (multi-user) configures USB configfs, starts adbd, brings up usb0
   - `networking.service` brings up eth0 (DHCP) and usb0 (static 172.16.42.1)
   - `ssh.service` and/or `dropbear.service` start SSH server
6. **Serial console** available on ttyFIQ0 via `serial-getty@ttyFIQ0.service`

---

## 14. Device Connectivity

After boot, the device is accessible via:

| Method | Address | Credentials |
|--------|---------|-------------|
| Serial | ttyFIQ0, 1500000 baud | root (autologin on Alpine, login prompt on Ubuntu) |
| SSH over USB | 172.16.42.1:22 | root / luckfox |
| SSH over Ethernet | DHCP-assigned:22 | root / luckfox |
| ADB over USB | `adb connect` / `lf device shell` | N/A |

Connectivity is identical across all device variants (RV1103/RV1106) and both
distros (Alpine/Ubuntu). The USB gadget uses the same VID:PID and configfs
layout regardless of init system.

---

## 15. Device/Distro Compatibility Matrix

| Device | SPI-NAND Alpine | SPI-NAND Ubuntu | SD Card Alpine | SD Card Ubuntu |
|--------|-----------------|-----------------|----------------|----------------|
| Pico (RV1103) | N/A (no NAND) | N/A | Yes | Yes |
| Pico Mini (RV1103) | Yes | Tight fit* | N/A | N/A |
| Pico Plus (RV1103) | Yes | Tight fit* | N/A | N/A |
| Pico WebBee (RV1103) | Yes | Tight fit* | Yes | Yes |
| Pico Zero (RV1106) | N/A | N/A | Yes | Yes |
| Pico Pro Max (RV1106) | Yes | Yes | N/A | N/A |
| Pico Ultra (RV1106) | Yes | Yes | N/A | N/A |
| Pico Pi (RV1106) | N/A | N/A | Yes | Yes |

\* RV1103 SPI-NAND has ~84.5 MB rootfs partition. Ubuntu base install is ~150-200 MB
uncompressed. May fit with aggressive package trimming and LZO compression, but
Alpine is the recommended distro for 128 MB SPI-NAND devices.

---

## 16. Vendor Storage

Rockchip vendor storage provides a key-value store in flash for device-specific
data (serial numbers, MAC addresses, calibration data). It is accessed via
`/dev/vendor_storage` using ioctl. This is how `lf device serial read/write` works.

### 16.1 Kernel Configuration

The default kernel defconfig (`luckfox_rv1106_linux_defconfig`) already includes:

```
CONFIG_ROCKCHIP_VENDOR_STORAGE=y
```

The SPI Flash Controller driver (`CONFIG_SPI_ROCKCHIP_SFC=y`) implies
`CONFIG_ROCKCHIP_MTD_VENDOR_STORAGE=y` via the Kconfig `imply` directive.
For explicitness, add to the defconfig:

```
CONFIG_ROCKCHIP_MTD_VENDOR_STORAGE=y
```

The MMC variant (`CONFIG_ROCKCHIP_MMC_VENDOR_STORAGE`) is needed for SD Card
builds but is auto-selected when MMC is enabled.

### 16.2 The `vnvm` Partition (SPI-NAND)

The MTD vendor storage backend requires an MTD partition named `"vnvm"`. At boot,
the kernel driver calls `get_mtd_device_nm("vnvm")` — if this partition doesn't
exist, the driver defers indefinitely and `/dev/vendor_storage` never appears.

**The stock Luckfox SDK partition layout does NOT include `vnvm`.** This spec
adds it between `uboot` and `boot` (see Section 2.1, 2.2). The 512 KB partition
provides 4 erase blocks (128 KB each) — enough for the vendor data structure
plus bad block tolerance.

The vnvm partition is NOT included in the firmware image — it is managed at
runtime by the kernel driver. On first write, the driver initializes the
partition with tag `0x524B5644` and version tracking.

### 16.3 SD Card Builds

SD Card builds use the MMC vendor storage backend, which stores data at a fixed
offset (7 MB into the SD card, in a reserved area before the first partition).
No additional partition is needed — the driver uses raw sector I/O.

### 16.4 Device Node

`/dev/vendor_storage` is auto-created as a kernel misc device when the driver
probes successfully. No udev rules or mknod needed. No device tree entry needed —
the driver is purely Kconfig-driven with a platform device registered at init.

### 16.5 Vendor Item IDs

| ID | Name | Purpose |
|----|------|---------|
| 0 | RSV_ID | Reserved |
| 1 | SN_ID | Serial number (used by `lf device serial`) |
| 2 | WIFI_MAC_ID | WiFi MAC address |
| 3 | LAN_MAC_ID | Ethernet MAC address |
| 4 | BT_MAC_ID | Bluetooth MAC address |
| 14 | SENSOR_CALIBRATION_ID | Camera sensor calibration |
| 15 | IMEI_ID | IMEI number |

Each item can hold up to 1024 bytes. The data structure supports up to 62 items
total (for the MTD backend).

### 16.6 Userspace IOCTL Interface

```c
#define VENDOR_REQ_TAG    0x56524551

struct RK_VENDOR_REQ {
    uint32_t tag;       /* Must be VENDOR_REQ_TAG */
    uint16_t id;        /* Vendor item ID */
    uint16_t len;       /* Data length (max 1024) */
    uint8_t  data[1024];
};

/* ioctl numbers: _IOW('v', 0x01, uint32_t) and _IOW('v', 0x02, uint32_t) */
/* ARM Linux: dir=1(write), size=4, type='v'=0x76, nr=0x01/0x02 */
#define VENDOR_READ_IO   ((1 << 30) | (4 << 16) | (0x76 << 8) | 0x01)  /* 0x40047601 */
#define VENDOR_WRITE_IO  ((1 << 30) | (4 << 16) | (0x76 << 8) | 0x02)  /* 0x40047602 */
```

Usage: open `/dev/vendor_storage`, fill the struct, call `ioctl(fd, VENDOR_READ_IO, &req)`
or `ioctl(fd, VENDOR_WRITE_IO, &req)`.

### 16.7 Access Paths

Vendor storage can be accessed via two paths depending on device mode:

| Mode | Method | Tool |
|------|--------|------|
| Loader (RockUSB) | USB vendor storage commands (opcodes 0x26/0x27) | `lf device serial read/write` |
| Running (Linux) | ADB push helper binary → ioctl on `/dev/vendor_storage` | `lf device serial read/write` |
| Maskrom | Not available (need loader or running Linux) | N/A |

The `lf` tool auto-detects the device mode: loader mode uses RockUSB commands
directly; running mode pushes a static ARM helper binary via ADB that performs
the ioctl on-device.
