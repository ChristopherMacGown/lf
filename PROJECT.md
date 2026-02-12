# WORK ORDER: Luckfox Pico Firmware Flash Tool

## WO-001: Project Setup

**Objective:** Create the scaffolding for a command-line tool that flashes firmware to Luckfox Pico devices over USB.

**Steps:**
1. Create a new C project (or language of your choice that has libusb bindings)
2. Add libusb-1.0 as a dependency
3. Create the following source file structure:
   - `main.c` — CLI entry point, argument parsing
   - `usb_protocol.c / .h` — Rockchip USB protocol implementation
   - `firmware.c / .h` — Firmware image parsing
   - `flash.c / .h` — High-level flash orchestration
   - `rc4.c / .h` — RC4 cipher (for maskrom boot)
   - `crc16.c / .h` — CRC-16 (for maskrom boot)
4. The tool must accept: `lf flash <firmware_file_path>`

**DONE-WHEN:** `lf flash test.img` compiles, runs, and prints "Usage" or "File not found" depending on arguments.

---

## WO-002: USB Device Discovery and Connection

**Objective:** Find and open a Rockchip device in either maskrom or loader mode.

### USB Identifiers
- **Vendor ID:** `0x2207` (all Rockchip devices)
- **Product ID for Luckfox Pico (RV1106/RK1106):** `0x110c`

Other known product IDs (for future expansion only):
| PID | Chip |
|------|------|
| 0x110c | RK1106 |
| 0x180a | RK1808 |
| 0x281a | RK2818 |
| 0x290a | RK2918 |
| 0x292a | RK2928 |
| 0x292c | RK3026 |
| 0x300a | RK3066 |
| 0x300b | RK3168 |
| 0x301a | RK3036 |
| 0x310b | RK3188 |
| 0x310c | RK3128 |
| 0x320a | RK3288 |
| 0x320b | RK3228 |
| 0x320c | RK3328 |
| 0x330a | RK3368 |
| 0x330c | RK3399 |
| 0x330d | PX30 |
| 0x330e | RK3308 |
| 0x350a | RK3568 |
| 0x350b | RK3588 |
| 0x350d | RK3562 |
| 0x350e | RK3576 |
| 0x350f | RK3506 |

### Detection Algorithm
```
1. Call libusb_get_device_list()
2. For each device:
   a. Get device descriptor
   b. If idVendor == 0x2207:
      - Match idProduct against known table
      - Open device with libusb_open()
      - Detach kernel driver if active on interface 0
      - Claim interface 0
3. Detect maskrom vs loader mode:
   - Read the device descriptor's bcdUSB field
   - If (bcdUSB & 0x0001) == 0x0000 → device is in MASKROM mode
   - If (bcdUSB & 0x0001) == 0x0001 → device is in LOADER mode
4. Find bulk endpoints:
   - Iterate config descriptor → interfaces → alt settings → endpoints
   - Find endpoints with bmAttributes type == BULK
   - Endpoint with LIBUSB_ENDPOINT_DIR_MASK bit set (bEndpointAddress & 0x80) → epin
   - Endpoint without that bit → epout
5. Store: device_handle, epin, epout, maskrom flag, chip info
```

### Context Structure
```
struct device_ctx {
    libusb_context      *usb_ctx;
    libusb_device_handle *handle;
    uint8_t              epin;      // bulk IN endpoint address
    uint8_t              epout;     // bulk OUT endpoint address
    int                  maskrom;   // 1 = maskrom mode, 0 = loader mode
    uint16_t             pid;       // product ID
    char                 chip_name[32];
};
```

**DONE-WHEN:** Running `lf flash test.img` with a Luckfox Pico connected in loader mode prints:
```
Found device: RK1106 (pid=0x110c), mode=loader
Endpoint IN: 0x81, OUT: 0x02
```
(Exact endpoint numbers may vary.)

---

## WO-003: Rockchip USB Wire Protocol

**Objective:** Implement the command/response protocol layer.

### Overview
The protocol uses USB Bulk-Only Transport (BOT) with a vendor-specific command set. Every operation follows one of three patterns:
- **Write:** Send CBW → Send Data → Receive CSW
- **Read:** Send CBW → Receive Data → Receive CSW
- **No-data:** Send CBW → Receive CSW

### Command Block Wrapper (CBW) — 31 bytes, packed
```
Offset  Size  Field       Encoding        Description
------  ----  ----------  --------------- -----------
0x00    4     signature   big-endian       Always 0x55534243 ("USBC")
0x04    4     tag         big-endian       Random value, echoed in response
0x08    4     length      LITTLE-endian    Data transfer length in bytes
0x0C    1     flag        raw byte         0x80 = IN (device→host), 0x00 = OUT (host→device)
0x0D    1     lun         raw byte         Flash chip select, normally 0
0x0E    1     cmdlen      raw byte         Command length: 6, 10, or 16
0x0F    1     opcode      raw byte         Operation code (see table below)
0x10    1     subcode     raw byte         Sub-operation code (usually 0)
0x11    4     address     big-endian       Sector address (for LBA operations)
0x15    1     reserved6   raw byte         0
0x16    2     size        big-endian       Sector count (for LBA) or byte count
0x18    1     reserved9   raw byte         0
0x19    1     reserved10  raw byte         0
0x1A    1     reserved11  raw byte         0
0x1B    4     reserved12  raw bytes        0
```
Total: 31 bytes (0x1F)

**CRITICAL: Mixed endianness.** The `signature` and `tag` fields are big-endian. The `length` field is **little-endian**. The `address` and `size` fields inside the command are big-endian.

### Command Status Wrapper (CSW) — 13 bytes, packed
```
Offset  Size  Field       Encoding        Description
------  ----  ----------  --------------- -----------
0x00    4     signature   big-endian       Always 0x55534253 ("USBS")
0x04    4     tag         big-endian       Must match the CBW tag
0x08    4     residue     raw bytes        Amount not transferred (or error code)
0x0C    1     status      raw byte         0 = OK, 1 = ERROR
```
Total: 13 bytes (0x0D)

### Tag Generation
```
tag = 0
for i in 0..3:
    tag = (tag << 8) | (rand() & 0xFF)
```

### Response Validation
After receiving a CSW:
1. Verify `signature == 0x55534253`
2. Verify `tag` matches the tag from the corresponding CBW
3. If either fails, treat as protocol error

### Bulk Transfer Details
- **Send chunk size:** Max 131072 bytes (128 KB). If sending more, split into chunks.
- **Receive:** No chunking needed on receive — libusb handles it.
- **Timeout:** 2000 milliseconds for all bulk transfers.

### Bulk Send Implementation
```
function bulk_send(handle, endpoint, buffer, total_length):
    MAX_CHUNK = 131072  // 128 * 1024
    offset = 0
    while offset < total_length:
        chunk = min(MAX_CHUNK, total_length - offset)
        bytes_sent = libusb_bulk_transfer(handle, endpoint, buffer + offset, chunk, timeout=2000)
        offset += bytes_sent
```

### Bulk Receive Implementation
```
function bulk_recv(handle, endpoint, buffer, total_length):
    offset = 0
    while offset < total_length:
        bytes_received = libusb_bulk_transfer(handle, endpoint, buffer + offset,
                                              total_length - offset, timeout=2000)
        offset += bytes_received
```

### Opcode Table
```
Opcode  Name              Flag   CmdLen  Data Direction  Data Size
------  ----------------  ----   ------  --------------  ---------
0x00    TestUnitReady     0x80   6       none            0
0x01    ReadFlashID       0x80   6       IN              5 bytes
0x14    ReadLBA           0x80   10      IN              count * 512 bytes
0x15    WriteLBA          0x00   10      OUT             count * 512 bytes
0x1a    ReadFlashInfo     0x80   6       IN              512 bytes
0x1b    ReadChipInfo      0x80   6       IN              16 bytes
0x25    EraseLBA          0x00   10      none            0
0xaa    ReadCapability    0x80   6       IN              8 bytes
0xff    ResetDevice       0x00   6       none            0
```

### Implementing Each Command

**TestUnitReady (opcode 0x00):**
```
CBW: signature=USBC, tag=random, length=0, flag=0x80, lun=0, cmdlen=6
     opcode=0x00, subcode=0x00, all else zero
Send CBW → Receive CSW
Return: CSW.status == 0
```

**ReadFlashInfo (opcode 0x1a):**
```
CBW: signature=USBC, tag=random, length=512, flag=0x80, lun=0, cmdlen=6
     opcode=0x1a, subcode=0x00, all else zero
Send CBW → Receive 512 bytes → Receive CSW
```
Response data (first 11 bytes meaningful):
```
Offset  Size  Field           Description
0       4     sector_total    Total flash size in sectors (512 bytes each)
4       2     block_size      Block size
6       1     page_size       Page size
7       1     ecc_bits        ECC bits
8       1     access_time     Access time
9       1     manufacturer    0=Samsung, 1=Toshiba, 2=Hynix, 3=Infineon, 4=Renesas, 5=ST, 6=Intel
10      1     chip_select     Chip select count
```

**ReadCapability (opcode 0xaa):**
```
CBW: signature=USBC, tag=random, length=8, flag=0x80, lun=0, cmdlen=6
     opcode=0xaa, subcode=0x00, all else zero
Send CBW → Receive 8 bytes → Receive CSW
```
Response data is a capability bitmask:
```
Byte 0, bit 0: DirectLBA
Byte 0, bit 1: VendorStorage
Byte 0, bit 2: First4MAccess
Byte 0, bit 3: ReadLBA
Byte 0, bit 4: NewVendorStorage
Byte 0, bit 5: ReadComLog
Byte 0, bit 6: ReadIDBConfig
Byte 0, bit 7: ReadSecureMode
Byte 1, bit 0: NewIDB
Byte 1, bit 1: SwitchStorage
Byte 1, bit 2: LBAParity
Byte 1, bit 3: ReadOtpChip
Byte 1, bit 4: SwitchUSB3
```

**ReadLBA (opcode 0x14):**
```
CBW: signature=USBC, tag=random, length=count*512 (LITTLE-endian),
     flag=0x80, lun=0, cmdlen=10
     opcode=0x14, subcode=0x00
     address=sector (big-endian uint32)
     size=count (big-endian uint16)
Send CBW → Receive (count * 512) bytes → Receive CSW
```

**WriteLBA (opcode 0x15):**
```
CBW: signature=USBC, tag=random, length=count*512 (LITTLE-endian),
     flag=0x00, lun=0, cmdlen=10
     opcode=0x15, subcode=0x00
     address=sector (big-endian uint32)
     size=count (big-endian uint16)
Send CBW → Send (count * 512) bytes → Receive CSW
```

**EraseLBA (opcode 0x25):**
```
CBW: signature=USBC, tag=random, length=0, flag=0x00, lun=0, cmdlen=10
     opcode=0x25, subcode=0x00
     address=sector (big-endian uint32)
     size=count (big-endian uint16)
Send CBW → Receive CSW
```

**ResetDevice (opcode 0xff):**
```
CBW: signature=USBC, tag=random, length=0, flag=0x00, lun=0, cmdlen=6
     opcode=0xff, subcode=0x00 (normal reset) or 0x03 (reset to maskrom)
Send CBW → Receive CSW
```

### LBA Chunking
All LBA operations (Read, Write, Erase) must be chunked to a maximum of **16384 sectors** (= 8 MiB) per raw command.
```
function write_lba(ctx, sector, total_sectors, data):
    offset = 0
    while total_sectors > 0:
        n = min(16384, total_sectors)
        write_lba_raw(ctx, sector, n, data + offset)
        sector += n
        offset += n * 512
        total_sectors -= n
```

**Sector size:** Always 512 bytes.

**DONE-WHEN:** With a Luckfox Pico in loader mode:
- `TestUnitReady` returns success
- `ReadFlashInfo` returns valid flash geometry (sector_total > 0)
- `ReadCapability` returns a non-zero bitmask
- Print: `Flash: <sector_total> sectors, Capabilities: 0x<hex>`

---

## WO-004: Firmware Image Parsing

**Objective:** Parse both RKFW (outer container) and RKAF (inner update image) formats.

### Format Detection
Read the first 4 bytes of the firmware file:
- `"RKFW"` (0x524B4657) → RKFW container (contains embedded RKAF inside)
- `"RKAF"` (0x524B4146) → RKAF update image (used directly)
- Anything else → error

### RKFW Container Format (outer wrapper)
All multi-byte fields are **little-endian** unless noted.
```
#pragma pack(1)
struct rkfw_header {
    uint8_t  tag[4];            // [0x00] "RKFW"
    uint16_t header_size;       // [0x04] Size of this header
    uint32_t version;           // [0x06] Firmware version
    uint32_t merge_version;     // [0x0A] Merge tool version
    // Release time:
    uint16_t year;              // [0x0E]
    uint8_t  month;             // [0x10]
    uint8_t  day;               // [0x11]
    uint8_t  hour;              // [0x12]
    uint8_t  minute;            // [0x13]
    uint8_t  second;            // [0x14]
    uint32_t chip_type;         // [0x15] See chip type table
    uint32_t boot_offset;       // [0x19] Byte offset of BOOT/LDR section in file
    uint32_t boot_size;         // [0x1D] Size of BOOT/LDR section in bytes
    uint32_t fw_offset;         // [0x21] Byte offset of embedded RKAF in file
    uint32_t fw_size;           // [0x25] Size of embedded RKAF in bytes
    uint8_t  reserved[61];      // [0x29] Reserved
};
// Total: 0x66 = 102 bytes
```

**Chip type values:**
| Value | Family |
|-------|--------|
| 0x36  | RV1106 (Luckfox Pico) |
| 0x38  | RK35xx |
| 0x41  | RK3368 |
| 0x50  | RK29xx |
| 0x60  | RK30xx |
| 0x70  | RK31xx |
| 0x80  | RK32xx |

**Processing RKFW:**
1. Read 102-byte header
2. Verify tag == "RKFW"
3. Extract boot section: file[boot_offset .. boot_offset + boot_size]
   - This starts with either "BOOT" or "LDR " signature
   - Needed only for maskrom boot (WO-006)
4. Extract embedded RKAF: file[fw_offset .. fw_offset + fw_size]
   - Verify it starts with "RKAF"
5. Continue processing as RKAF below

### RKAF Update Image Format
All multi-byte fields are **little-endian**.

**Header (0x8C = 140 bytes):**
```
Offset  Size  Field           Description
0x00    4     tag             "RKAF" signature
0x04    4     data_length     File size minus 4
0x08    64    model           Model string (null-terminated)
0x48    64    manufacturer    Manufacturer string (null-terminated)
0x88    4     entry_count     Number of partition entries
```

**Entries start at offset 0x8C. Each entry is 0x70 = 112 bytes:**
```
Offset  Size  Field           Description
0x00    32    name            Partition name, null-terminated (e.g., "parameter",
                              "uboot", "boot", "rootfs", "oem", "userdata", "misc")
0x20    64    path            File path, null-terminated (e.g., "Image/boot.img")
                              "SELF" means this entry is a self-reference, skip it
0x60    4     data_offset     Byte offset within the RKAF where this partition's
                              data begins
0x64    4     flash_offset    Sector offset on the device's flash where this
                              partition should be written. 0xFFFFFFFF = skip.
0x68    4     data_padded_sz  Padded data size in bytes (aligned to some boundary)
0x6C    4     data_size       Actual data size in bytes
```

**Note on the "parameter" partition:** The parameter partition's data is wrapped with an 8-byte header and 4-byte CRC footer. When extracting the raw parameter text, skip the first 8 bytes and remove the last 4 bytes. However, when writing to flash via WriteLBA, write the entire data blob as-is (including header/footer).

### Parsing Algorithm
```
function parse_firmware(filepath):
    data = read_file(filepath)

    if data[0:4] == "RKFW":
        rkfw = parse rkfw_header from data[0:102]
        boot_data = data[rkfw.boot_offset : rkfw.boot_offset + rkfw.boot_size]
        rkaf_data = data[rkfw.fw_offset : rkfw.fw_offset + rkfw.fw_size]
    elif data[0:4] == "RKAF":
        boot_data = NULL  (no boot section available)
        rkaf_data = data
    else:
        error("Unknown firmware format")

    assert rkaf_data[0:4] == "RKAF"
    entry_count = read_le32(rkaf_data + 0x88)

    entries = []
    for i in 0..entry_count:
        entry_ptr = rkaf_data + 0x8C + i * 0x70
        e.name         = string at entry_ptr + 0x00 (max 32 bytes)
        e.path         = string at entry_ptr + 0x20 (max 64 bytes)
        e.data_offset  = read_le32(entry_ptr + 0x60)
        e.flash_offset = read_le32(entry_ptr + 0x64)  // in sectors; 0xFFFFFFFF = skip
        e.padded_size  = read_le32(entry_ptr + 0x68)
        e.data_size    = read_le32(entry_ptr + 0x6C)   // actual size in bytes
        e.data_ptr     = rkaf_data + e.data_offset
        entries.append(e)

    return (boot_data, entries, rkaf_data)
```

**DONE-WHEN:** Given a real Luckfox Pico `update.img` file, print:
```
Format: RKFW, chip=0x36 (RV1106)
Boot section: offset=0x<hex>, size=<n> bytes
Embedded RKAF: offset=0x<hex>, size=<n> bytes
  Model: <string>
  Manufacturer: <string>
  Entries: <count>
    [0] name="parameter"  flash_offset=0x00000000  data_size=<n>
    [1] name="uboot"      flash_offset=0x00002000  data_size=<n>
    [2] name="boot"       flash_offset=0x00004000  data_size=<n>
    ...
```
All entries are listed with their names, flash offsets, and data sizes. No entry with flash_offset == 0xFFFFFFFF should be flagged for writing.

---

## WO-005: Flash Orchestration (Main Flash Flow)

**Objective:** Write each partition from the firmware image to the device's flash.

### Prerequisites
- Device is in **loader mode** (not maskrom). If device is in maskrom, WO-006 must be completed first.
- Firmware image has been parsed (WO-004).
- USB protocol is functional (WO-003).

### Flash Algorithm
```
function upgrade_firmware(ctx, firmware):
    // 1. Verify device is ready
    if not TestUnitReady(ctx):
        error("Device not ready")

    // 2. Read device capabilities and flash info
    flash_info = ReadFlashInfo(ctx)   // 512 bytes, first 11 meaningful
    capabilities = ReadCapability(ctx) // 8 bytes bitmask

    print("Flash size: %d sectors (%d MB)", flash_info.sector_total,
          flash_info.sector_total / 2048)

    // 3. Find and write the "parameter" entry FIRST
    for entry in firmware.entries:
        if entry.name == "parameter" AND entry.flash_offset != 0xFFFFFFFF:
            write_partition(ctx, entry, firmware.rkaf_data)
            break

    // 4. Write all other entries
    for entry in firmware.entries:
        if entry.name == "parameter":
            continue  // already written
        if entry.flash_offset == 0xFFFFFFFF:
            continue  // skip marker
        if entry.data_size == 0:
            continue  // no data
        if entry.path == "SELF":
            continue  // self-reference, skip
        write_partition(ctx, entry, firmware.rkaf_data)

    // 5. Reset device
    ResetDevice(ctx, subcode=0x00)  // normal reset
    print("Firmware upgrade complete, device resetting")
```

### write_partition Implementation
```
function write_partition(ctx, entry, rkaf_data):
    print("Writing %s to sector 0x%08X (%d bytes)...",
          entry.name, entry.flash_offset, entry.data_size)

    data = rkaf_data + entry.data_offset
    size = entry.data_size
    sector = entry.flash_offset

    // Calculate sector count, rounding up
    sector_count = (size + 511) / 512

    // Allocate a sector-aligned buffer (pad with zeros)
    buf = allocate(sector_count * 512, zero-filled)
    memcpy(buf, data, size)

    // Write via WriteLBA in chunks of up to 16384 sectors
    written = 0
    while written < sector_count:
        chunk = min(16384, sector_count - written)
        success = WriteLBA_raw(ctx, sector + written, chunk, buf + written * 512)
        if not success:
            error("WriteLBA failed at sector %d", sector + written)
        written += chunk

    free(buf)
    print("  Done: %s (%d sectors written)", entry.name, sector_count)
```

### Important Notes

1. **Sector size:** Always 512 bytes.
2. **Data padding:** If data_size is not a multiple of 512, the last sector must be zero-padded.
3. **WriteLBA chunk limit:** Max 16384 sectors per raw WriteLBA command.
4. **Bulk send chunk limit:** Max 131072 bytes (128 KB) per USB bulk transfer within a single WriteLBA data phase.
5. **Parameter partition first:** The "parameter" partition must be written before all others. It defines the partition table that the bootloader reads.
6. **Skip entries:** Skip any entry where `flash_offset == 0xFFFFFFFF` or `data_size == 0` or `path == "SELF"`.

**DONE-WHEN:** With a Luckfox Pico in loader mode and a valid firmware image:
```
$ lf flash update.img
Found device: RK1106 (pid=0x110c), mode=loader
Flash size: 131072 sectors (64 MB)
Capabilities: 0x<hex>
Writing parameter to sector 0x00000000 (1024 bytes)...
  Done: parameter (2 sectors written)
Writing uboot to sector 0x00002000 (262144 bytes)...
  Done: uboot (512 sectors written)
Writing boot to sector 0x00004000 (4194304 bytes)...
  Done: boot (8192 sectors written)
...
Firmware upgrade complete, device resetting
```
The device reboots with the new firmware.

---

## WO-006: Maskrom Boot Upload (Optional / Phase 2)

**Objective:** If the device is in maskrom mode, upload a boot loader to transition it to loader mode, then proceed with WO-005.

### When Needed
If the device detection (WO-002) reports `maskrom == 1`, the device has no bootloader running. A boot loader binary must be uploaded via USB control transfers before any CBW/CSW protocol commands will work.

### Boot Data Source
The boot loader data comes from the RKFW container's boot section (parsed in WO-004). It starts with either `"BOOT"` or `"LDR "` signature.

If the firmware is in RKAF format (no RKFW wrapper), there is no embedded boot section. In that case, the user must provide a separate boot loader file, or the device must already be in loader mode.

### RC4 Cipher
The boot data must be RC4-encrypted before upload.

**RC4 Key (16 bytes):**
```
{ 124, 78, 3, 4, 85, 5, 9, 7, 45, 44, 123, 56, 23, 13, 23, 17 }
```
In hex: `7C 4E 03 04 55 05 09 07 2D 2C 7B 38 17 0D 17 11`

**RC4 Algorithm (standard):**

Key Schedule (KSA):
```
function rc4_setkey(key, keylen):
    S = array of 256 bytes
    K = array of 256 bytes
    for i = 0 to 255:
        S[i] = i
        K[i] = key[i mod keylen]
    j = 0
    for i = 0 to 255:
        j = (j + S[i] + K[i]) & 0xFF
        swap(S[i], S[j])
    return S, i=0, j=0
```

Pseudo-Random Generation (PRGA) / Encryption:
```
function rc4_crypt(state, buffer, length):
    S, i, j = state
    for o = 0 to length-1:
        i = (i + 1) & 0xFF
        j = (j + S[i]) & 0xFF
        swap(S[i], S[j])
        buffer[o] ^= S[(S[i] + S[j]) & 0xFF]
    state.i = i
    state.j = j
```

### CRC-16 (CCITT / XMODEM)
A CRC-16 checksum is appended to the encrypted data before upload.

**Polynomial:** 0x1021 (CRC-CCITT)
**Initial value:** 0xFFFF

**Lookup table (256 entries, uint16):**
```
0x0000, 0x1021, 0x2042, 0x3063, 0x4084, 0x50a5, 0x60c6, 0x70e7,
0x8108, 0x9129, 0xa14a, 0xb16b, 0xc18c, 0xd1ad, 0xe1ce, 0xf1ef,
0x1231, 0x0210, 0x3273, 0x2252, 0x52b5, 0x4294, 0x72f7, 0x62d6,
0x9339, 0x8318, 0xb37b, 0xa35a, 0xd3bd, 0xc39c, 0xf3ff, 0xe3de,
0x2462, 0x3443, 0x0420, 0x1401, 0x64e6, 0x74c7, 0x44a4, 0x5485,
0xa56a, 0xb54b, 0x8528, 0x9509, 0xe5ee, 0xf5cf, 0xc5ac, 0xd58d,
0x3653, 0x2672, 0x1611, 0x0630, 0x76d7, 0x66f6, 0x5695, 0x46b4,
0xb75b, 0xa77a, 0x9719, 0x8738, 0xf7df, 0xe7fe, 0xd79d, 0xc7bc,
0x48c4, 0x58e5, 0x6886, 0x78a7, 0x0840, 0x1861, 0x2802, 0x3823,
0xc9cc, 0xd9ed, 0xe98e, 0xf9af, 0x8948, 0x9969, 0xa90a, 0xb92b,
0x5af5, 0x4ad4, 0x7ab7, 0x6a96, 0x1a71, 0x0a50, 0x3a33, 0x2a12,
0xdbfd, 0xcbdc, 0xfbbf, 0xeb9e, 0x9b79, 0x8b58, 0xbb3b, 0xab1a,
0x6ca6, 0x7c87, 0x4ce4, 0x5cc5, 0x2c22, 0x3c03, 0x0c60, 0x1c41,
0xedae, 0xfd8f, 0xcdec, 0xddcd, 0xad2a, 0xbd0b, 0x8d68, 0x9d49,
0x7e97, 0x6eb6, 0x5ed5, 0x4ef4, 0x3e13, 0x2e32, 0x1e51, 0x0e70,
0xff9f, 0xefbe, 0xdfdd, 0xcffc, 0xbf1b, 0xaf3a, 0x9f59, 0x8f78,
0x9188, 0x81a9, 0xb1ca, 0xa1eb, 0xd10c, 0xc12d, 0xf14e, 0xe16f,
0x1080, 0x00a1, 0x30c2, 0x20e3, 0x5004, 0x4025, 0x7046, 0x6067,
0x83b9, 0x9398, 0xa3fb, 0xb3da, 0xc33d, 0xd31c, 0xe37f, 0xf35e,
0x02b1, 0x1290, 0x22f3, 0x32d2, 0x4235, 0x5214, 0x6277, 0x7256,
0xb5ea, 0xa5cb, 0x95a8, 0x8589, 0xf56e, 0xe54f, 0xd52c, 0xc50d,
0x34e2, 0x24c3, 0x14a0, 0x0481, 0x7466, 0x6447, 0x5424, 0x4405,
0xa7db, 0xb7fa, 0x8799, 0x97b8, 0xe75f, 0xf77e, 0xc71d, 0xd73c,
0x26d3, 0x36f2, 0x0691, 0x16b0, 0x6657, 0x7676, 0x4615, 0x5634,
0xd94c, 0xc96d, 0xf90e, 0xe92f, 0x99c8, 0x89e9, 0xb98a, 0xa9ab,
0x5844, 0x4865, 0x7806, 0x6827, 0x18c0, 0x08e1, 0x3882, 0x28a3,
0xcb7d, 0xdb5c, 0xeb3f, 0xfb1e, 0x8bf9, 0x9bd8, 0xabbb, 0xbb9a,
0x4a75, 0x5a54, 0x6a37, 0x7a16, 0x0af1, 0x1ad0, 0x2ab3, 0x3a92,
0xfd2e, 0xed0f, 0xdd6c, 0xcd4d, 0xbdaa, 0xad8b, 0x9de8, 0x8dc9,
0x7c26, 0x6c07, 0x5c64, 0x4c45, 0x3ca2, 0x2c83, 0x1ce0, 0x0cc1,
0xef1f, 0xff3e, 0xcf5d, 0xdf7c, 0xaf9b, 0xbfba, 0x8fd9, 0x9ff8,
0x6e17, 0x7e36, 0x4e55, 0x5e74, 0x2e93, 0x3eb2, 0x0ed1, 0x1ef0
```

**CRC-16 computation:**
```
function crc16(crc, buffer, length):
    for i = 0 to length-1:
        crc = table[((crc >> 8) ^ buffer[i]) & 0xFF] ^ (crc << 8)
        crc = crc & 0xFFFF
    return crc
```

### Upload Algorithm
```
function maskrom_upload(ctx, boot_data, boot_length, use_rc4=true):
    // 1. Prepare buffer with space for CRC
    buffer = allocate(boot_length + 5, zero-filled)
    memcpy(buffer, boot_data, boot_length)

    // 2. RC4-encrypt if required
    if use_rc4:
        key = { 124, 78, 3, 4, 85, 5, 9, 7, 45, 44, 123, 56, 23, 13, 23, 17 }
        rc4_state = rc4_setkey(key, 16)
        rc4_crypt(rc4_state, buffer, boot_length)

    // 3. Handle alignment edge case
    pend = false
    switch (boot_length % 4096):
        case 4095: boot_length += 1; break    // extend by 1 byte
        case 4094: pend = true; break          // need trailing byte
        default: break

    // 4. Compute and append CRC-16
    crc = crc16(0xFFFF, buffer, boot_length)
    buffer[boot_length] = (crc >> 8) & 0xFF   // CRC high byte first
    buffer[boot_length + 1] = crc & 0xFF       // CRC low byte
    boot_length += 2

    // 5. Upload via USB control transfers in 4096-byte chunks
    code = 0x0471  // code parameter for control transfer (code471 area)
    total = 0
    while total < boot_length:
        chunk = min(4096, boot_length - total)
        result = libusb_control_transfer(
            ctx.handle,
            LIBUSB_REQUEST_TYPE_VENDOR | LIBUSB_ENDPOINT_OUT,  // bmRequestType = 0x40
            0x0C,           // bRequest
            0x0000,         // wValue
            code,           // wIndex
            buffer + total, // data
            chunk,          // length
            0               // timeout (no timeout)
        )
        if result != chunk:
            error("Maskrom upload failed at offset %d", total)
        total += chunk

    // 6. Send trailing byte if needed
    if pend:
        zero = 0x00
        libusb_control_transfer(ctx.handle,
            LIBUSB_REQUEST_TYPE_VENDOR | LIBUSB_ENDPOINT_OUT,
            0x0C, 0x0000, code, &zero, 1, 0)

    // 7. Wait for device to re-enumerate in loader mode
    sleep(3 seconds)
    // Close and re-open the USB device
    // The device should now appear with bcdUSB & 1 == 1 (loader mode)
```

**Control transfer parameters:**
- `bmRequestType`: `LIBUSB_REQUEST_TYPE_VENDOR | LIBUSB_ENDPOINT_OUT` = `0x40`
- `bRequest`: `0x0C`
- `wValue`: `0x0000`
- `wIndex`: `code` (typically `0x0471` for the first stage code)
- Data: the encrypted+CRC'd payload in 4096-byte chunks

### Integration with Main Flow
```
function main_flash(firmware_path):
    firmware = parse_firmware(firmware_path)
    ctx = open_device()

    if ctx.maskrom:
        if firmware.boot_data == NULL:
            error("Device in maskrom mode but firmware has no boot section")
        print("Device in maskrom mode, uploading boot loader...")
        maskrom_upload(ctx, firmware.boot_data, firmware.boot_size)
        close_device(ctx)
        ctx = open_device()  // re-enumerate
        assert ctx.maskrom == 0, "Device still in maskrom after boot upload"

    upgrade_firmware(ctx, firmware)  // WO-005
```

**DONE-WHEN:** With a Luckfox Pico in maskrom mode:
```
$ lf flash update.img
Found device: RK1106 (pid=0x110c), mode=maskrom
Device in maskrom mode, uploading boot loader...
Boot upload complete, waiting for device...
Found device: RK1106 (pid=0x110c), mode=loader
Writing parameter to sector 0x00000000...
...
Firmware upgrade complete, device resetting
```

---

## WO-007: Error Handling and Edge Cases

**Objective:** Handle all failure modes gracefully.

### Error Conditions to Handle
1. **No device found:** Print "No Rockchip device found. Is the device connected and in maskrom/loader mode?"
2. **WriteLBA failure:** If CSW returns error, retry once. If still fails, abort with the sector number that failed.
3. **Tag mismatch:** If CSW tag doesn't match CBW tag, abort with "Protocol error: tag mismatch"
4. **File too large:** If `entry.data_size > (flash_info.sector_total - entry.flash_offset) * 512`, abort with "Partition <name> too large for flash"
5. **USB timeout:** If bulk transfer returns LIBUSB_ERROR_TIMEOUT, retry once, then abort.
6. **Invalid firmware:** If signature doesn't match, abort with "Invalid firmware file format"
7. **Empty firmware:** If entry_count == 0, abort with "Firmware contains no partition entries"

### Progress Reporting
For each partition, print progress as a percentage:
```
Writing rootfs [=====>              ] 25% (2048/8192 sectors)
```
Update after each WriteLBA chunk.

**DONE-WHEN:** Each error condition is handled with a clear, actionable error message. The tool never hangs, segfaults, or produces silent failures.

---

## Implementation Order

1. **WO-001** → Project scaffolding
2. **WO-002** → USB device discovery
3. **WO-003** → Wire protocol (TestUnitReady, ReadFlashInfo, ReadCapability first, then WriteLBA)
4. **WO-004** → Firmware parsing (test with a real .img file)
5. **WO-005** → Flash orchestration (the main flash flow)
6. **WO-007** → Error handling
7. **WO-006** → Maskrom boot (optional, only needed if devices arrive in maskrom mode)

Each work order is independently testable with the DONE-WHEN criteria specified.
