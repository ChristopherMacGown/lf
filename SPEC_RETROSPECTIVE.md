# What FIRMWARE_BUILD_SPEC.md Should Have Said Differently

## The core problem

The spec is written as a *description* of what the firmware contains. It should have been written as a *recipe* that produces byte-identical output to a known-good reference. Every issue we hit came from the same root cause: the spec described intent ("a FIT image", "an ID block", "a U-Boot environment") without nailing down the exact bytes, and the gap between intent and reality bricked the device every time.

## 1. FIT format: five bugs from one paragraph

**What the spec says** (Section 6.2):
> For fastboot builds, a FIT (Flattened Image Tree) format is used, created with `mkimage -f boot.its -E -p 0x800 boot.img`

That's the entire FIT specification. One line. From this, a clean-room implementation has to figure out:

- **External data format is mandatory.** The `-E` flag means data-position/data-size, not inline data. The spec mentions this flag but doesn't explain that inline data *will not boot*. We built an inline FIT first and the device was completely dead.

- **The .its structure is not specified at all.** The spec says "The .its file references the kernel, DTB, and optional ramdisk" but never shows the actual ITS. A clean-room implementation needs to know:
  - Config node uses `multi = "resource"` (not `resource = "resource"`)
  - A `resource` node is required, with `type = "multi"` and *no* load address
  - DTB data must come before kernel data in the appended section
  - The SHA-256 hash node structure

- **fdt_totalsize alignment.** Rockchip's U-Boot FIT loader computes data offsets as `FIT_ALIGN(fdt_totalsize) + (data_position - fdt_totalsize)`. If totalsize isn't pre-aligned to 512 bytes, there's a ~224 byte offset error and the kernel is read from garbage. The `-p 0x800` flag to mkimage handles this, but a Rust reimplementation needs to know *why*.

**What it should have said:** A complete ITS template with every node and property, plus a byte-level description of the external-data FIT layout: FDT header → FDT structure (padded to DATA_ALIGN) → DTB data (padded to DATA_ALIGN) → kernel data. The fdt_totalsize field must equal the padded FDT size, not the raw size.

## 2. ID Block: the spec recommends a broken binary

**What the spec says** (Section 3.1):
> `rv1106_spl_spi_nand_tb_v1.00.bin` — SPL for SPI-NAND (FlashBoot)

**What's actually needed:** The rkbin "tiny boot" SPL (143 KB) does not work. The device is completely dead — no LED, no USB. The working idblock (188 KB) comes from compiling U-Boot's SPL via `make.sh --spl` in a Docker build. This was discovered only through binary size comparison with the reference firmware and component-substitution testing.

**What it should have said:** "The pre-built SPL blobs in rkbin are for Thunder Boot camera mode only. For standard Linux boot, build the SPL from U-Boot source using `make.sh --spl`. The resulting idblock.img should be ~188 KB. If it's ~143 KB, it's the wrong SPL and will not boot."

## 3. U-Boot environment: four wrong values in a five-line file

**What the spec says** (Section 7.1):
```
bootdelay=0
baudrate=1500000
mtdparts=...
sys_bootargs=console=ttyFIQ0,1500000 root=ubi0:rootfs ...
```

**What's actually needed:** Only 3 variables, none of which are bootdelay or baudrate:
```
mtdparts=...
sys_bootargs=root=ubi0:rootfs rootfstype=ubifs ubi.mtd=7 rk_dma_heap_cma=1M
sd_parts=...
```

The errors:
- `bootdelay` and `baudrate` don't belong — they interfere with U-Boot's built-in defaults
- `console=ttyFIQ0,1500000` doesn't belong in sys_bootargs — U-Boot prepends it
- `rk_dma_heap_cma=66M` was listed for RV1106 but the reference uses `1M` for headless builds (66M is camera/ISP only)

**What it should have said:** The exact env.txt, byte for byte, extracted from the reference firmware. Not a description of what it *should* contain — the actual content. Then explain each variable's purpose separately.

## 4. Partition layout: missing BBT reservation

**What the spec says** (Section 2.1): Rootfs extends to the end of flash.

**What's actually needed:** Reserve 1 MB at the end of SPI-NAND for the Bad Block Table. The reference firmware uses `209536K(rootfs)` on a 256 MB device, not all remaining space. Using all available flash causes UBI to attempt to use BBT-reserved blocks → attach failure → kernel panic.

**What it should have said:** "The last 1 MB of SPI-NAND is reserved for BBT. Rootfs size = total_flash - sum(other_partitions) - 1M."

## 5. Flash erasure: an undocumented prerequisite

**What the spec says:** Nothing.

**What's actually needed:** When reflashing a device that previously had firmware, stale UBI erase counters and volume tables from the old image confuse the new UBI attachment. The flash tool must erase the full partition extent before writing. First flash to a blank device works; second flash without erase fails.

**What it should have said:** "Before writing any UBI partition, erase the entire partition extent. Stale UBI metadata from previous firmware will cause attach failures."

## 6. Boot image assembly: contradictory descriptions

**What the spec says** (Section 6.2):
> For the standard Alpine build (non-fastboot), the boot partition contains just the kernel zImage and DTB, written as raw data

This implies there are two paths: raw concatenation (standard) and FIT (fastboot). In reality, the reference firmware uses FIT for everything. The "raw concatenation" path doesn't exist in practice.

**What it should have said:** "The boot partition always contains a FIT image. There is no raw concatenation mode."

---

## What a clean-room-ready spec looks like

The pattern in every failure: the spec described *what* at a conceptual level but not *how* at a byte level. For a clean-room implementation, the spec needs:

1. **Reference checksums.** For each generated artifact, include the SHA-256 of a known-good output from the reference firmware. "Your env.img should match `sha256:abc123...` for the pico-pro-max profile."

2. **Exact file contents, not descriptions.** Show the complete ITS template, the complete env.txt, the complete partition string — not summaries of what they contain.

3. **Binary format layouts with worked examples.** The RKFW/RKAF sections (8.5, 8.6) are the best part of the spec because they give exact byte offsets. The FIT section should have had the same treatment.

4. **Failure modes.** "If idblock is wrong, the device will show no LED and no USB. If env is wrong, U-Boot will boot but kernel will panic. If FIT is wrong, U-Boot will hang after 'Loading FIT'." This lets you diagnose without a serial console.

5. **The rkbin SPL warning in bold.** This was the single biggest time sink — a factual error where the spec recommends a binary that doesn't work.
