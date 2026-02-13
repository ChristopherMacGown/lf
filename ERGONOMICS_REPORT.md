# Ergonomics Report: lf CLI

Consolidated from 9 parallel analyses:
- **4 simulated user personas**: Hannah (hobbyist), Emilio (embedded engineer), Priya (production), Sam (student)
- **1 heuristic evaluation**: 20 heuristics, severity-rated 0-4
- **4 competitive comparisons**: rkdeveloptool, fastboot, esptool, cargo

---

## Friction Matrix

Attempts-to-success for each persona on each task. Lower is better. "---" = gave up or N/A.

| Task | Hannah | Emilio | Priya | Sam | Consensus |
|------|:------:|:------:|:-----:|:---:|-----------|
| 1. Flash firmware | 2 | 2 | 2 | 2 | Low friction — one wrong guess then success |
| 2. Init project | 4 | 4 | 3 | 4 | **Profile discovery is broken** |
| 3. Open shell | 4 | 2 | 1 | 2 | Moderate — `lf shell` tried first by 2/4 |
| 4. Rebuild + reflash | 2 | 2 | 4 | 5 | Build-to-flash pipeline unclear |
| 5. Read back 1MB | 2 | 2 | 2 | 3 | **Sector terminology blocks beginners** |
| 6. Multi-device flash | 3 | 3 | 3 | 3 | Consistent: list → select → flash |
| 7. Maskrom recovery | 2 | 1 | 2 | 1 | **Best UX moment** — unanimous |
| 8. Post-failure check | 2 | 3 | 4 | 3 | No device status command; anxiety |
| 9. Serial read/write | 3 | 5 | 1 | 2 | Emilio hurt by rkdeveloptool muscle memory |
| 10. Build env + vars | 3 | 1 | 1 | 3 | Clean once found; help needed to find it |
| 11. CI/50 devices | --- | 1* | partial | 3 | **Blocker for production** (no JSON, no --serial on flash) |
| 12. Build offline | 1 | 1 | 1 | 2 | Works perfectly; Docker dependency surprise |

*Emilio could design a script but noted it would be fragile.

### Key Patterns

- **Universal friction (all 4 personas)**: Profile discovery for `lf init`, sector terminology in `read`/`erase`
- **Persona-specific**: Priya blocked by missing scriptability; Sam blocked by incomplete build→flash pipeline
- **Universal delight**: Maskrom auto-recovery (`lf flash` handles maskrom→loader transparently)

---

## Heuristic Evaluation Summary

| Rating | Count | Heuristics |
|--------|:-----:|------------|
| **4 (Catastrophe)** | 2 | H5: Error Prevention, H16: Destructive Operation Safety |
| **3 (Major)** | 7 | H2: System/User Match, H3: User Control, H4: Consistency, H13: Global/Local Options, H17: Scriptability, H19: Naming Collisions, H20: Missing Features |
| **2 (Minor)** | 9 | H1, H6, H7, H11, H12, H14, H15, H18 |
| **1 (Cosmetic)** | 2 | H8: Aesthetics, H10: Help/Docs |

**Overall score: 2.4 / 4.0**

The two catastrophe-rated issues (`erase` with no confirmation, `flash` with no safety) are mitigated by the fact that rkdeveloptool also has none — but every competitor comparison flagged this.

---

## Competitive Analysis Summary

### What lf already does better than competitors

| Feature | vs rkdeveloptool | vs fastboot | vs esptool |
|---------|:---:|:---:|:---:|
| Automatic maskrom→loader | lf wins | lf wins | Comparable (both auto-stub) |
| Multi-device by USB path | lf wins | Comparable | lf wins (USB vs serial port) |
| Built-in verification | lf wins | lf wins | Comparable (both verify) |
| Single-image flash | lf wins | Different model | lf wins |
| Integrated build system | lf wins | N/A | lf wins |
| ADB shell | lf wins | Different tool | lf wins |
| Unique-prefix serial matching | lf wins | Not available | Not available |

### What competitors do that lf should adopt

| Feature | Source | Priority | Effort |
|---------|--------|----------|--------|
| `--serial` on all commands | fastboot `-s` | **P0** | Trivial |
| Machine-parseable device list | fastboot `devices` | **P0** | Low |
| Environment variable defaults | fastboot `ANDROID_SERIAL`, esptool `ESPTOOL_PORT` | **P1** | Trivial |
| `wait-for-device` command | fastboot | **P1** | Trivial (code exists) |
| `--verbose` / `--quiet` | cargo, fastboot | **P1** | Medium |
| Partition-level flash | fastboot `flash <partition> <image>` | **P1** | Medium |
| `write` command (raw LBA) | rkdeveloptool `wl` | **P1** | Trivial (code exists) |
| `boot` command (maskrom upload only) | rkdeveloptool `db` | **P2** | Trivial (code exists) |
| `--skip-unchanged` | esptool `--skip-flashed` | **P2** | Medium |
| Device info command | esptool `chip_id`/`flash_id` | **P2** | Low (code exists) |
| Shell completions | cargo | **P2** | Low (clap built-in) |
| Richer error messages | esptool, cargo | **P2** | Medium |
| Reset mode selection | rkdeveloptool `rst <mode>` | **P3** | Trivial |
| `erase --all` | esptool `erase_flash` | **P3** | Trivial |

### What lf should NOT adopt

- rkdeveloptool's 2-letter abbreviations — lf's full words are better for all audiences
- fastboot's `$ANDROID_PRODUCT_OUT` implicit paths — explicit is safer
- fastboot's `boot` (RAM-only) — Rockchip protocol doesn't support it
- fastboot's A/B slot management — irrelevant for 128-256MB flash
- esptool's `--baud` — irrelevant for USB (not serial)

---

## Prioritized Recommendations

### Tier 1: Fix before any release (safety + blocking issues)

#### 1.1 Add `--serial` to `flash` command
**Evidence**: Heuristic H4/H13 (severity 3), Priya (P0 blocker), Emilio (noted inconsistency), fastboot comparison.
`--serial` exists on `read`, `erase`, `reset`, `device shell`, `device serial` — its absence on the *highest-stakes* command is exactly backwards.
**Effort**: ~10 lines. Copy pattern from `read`.

#### 1.2 Add confirmation to `erase`
**Evidence**: Heuristic H5/H16 (severity 4 — catastrophe). All competitor tools either confirm or require unlock.
`lf erase 0 65536` silently wipes a device. Add "Erase 65536 sectors (32 MB) at sector 0? [y/N]" prompt, bypassed with `--yes`.
**Effort**: ~20 lines.

#### 1.3 Fix `<device>` → `<profile>` naming collision
**Evidence**: Heuristic H2/H19 (severity 3), all 4 personas confused. `--device 1-4.3` (USB path) coexists with `<device>` (profile name) in `build env` and `build rootfs`.
Rename to `<profile>` in `build env`, `build rootfs`, and `init`.
**Effort**: String replacements in `build_cli()`.

#### 1.4 Add `--json` to `device list`
**Evidence**: Priya (P0 blocker), Emilio (noted), heuristic H17 (severity 3). Parsing human-readable text with embedded ANSI codes is fragile.
Emit `[{"path":"1-4.3","chip":"RV1106","mode":"loader","serial":"ABC123"}]`.
**Effort**: ~40 lines.

#### 1.5 Fix unreachable!() panics on missing subcommand
**Evidence**: cargo comparison (critical bug). `lf device` or `lf firmware` without subcommand triggers panic.
Add `.subcommand_required(true).arg_required_else_help(true)` to `device`, `firmware`, and `device serial` commands.
**Effort**: 3 lines.

### Tier 2: Essential ergonomics (high impact, moderate effort)

#### 2.1 Add `LF_DEVICE` / `LF_SERIAL` environment variables
**Evidence**: fastboot `ANDROID_SERIAL`, esptool `ESPTOOL_PORT`. Every production user and power user wants this.
Clap supports `.env("LF_DEVICE")` natively in builder mode.
**Effort**: 2 lines per flag.

#### 2.2 Add `lf write <sector> <file>` command
**Evidence**: rkdeveloptool comparison (top migration blocker). `write_lba` exists in `usb_protocol.rs`. The most common developer iteration loop (write single partition) is impossible without it.
**Effort**: ~30 lines in `main.rs` + CLI definition.

#### 2.3 Add `lf device info` command
**Evidence**: esptool comparison (chip_id/flash_id), rkdeveloptool (rid/rfi/rci), all 4 personas wanted "what is this device?" `read_flash_info()` and `read_capability()` already exist.
**Effort**: ~40 lines.

#### 2.4 Add `--verbose` / `--quiet` global flags
**Evidence**: cargo comparison, heuristic H20 (severity 3). No way to debug USB failures. No way to suppress progress for CI.
**Effort**: Medium (threading verbosity through protocol layer).

#### 2.5 Expose `lf wait-for-device [--timeout N]`
**Evidence**: fastboot comparison. `wait_for_device()` already exists in `usb_protocol.rs`. Essential for scripting where devices power-cycle asynchronously.
**Effort**: ~15 lines.

#### 2.6 Move `list-devices` to top level (or add alias)
**Evidence**: All 4 personas struggled to find device profiles. `lf build list-devices` is not discoverable from `lf init` context.
Add `lf list-devices` as top-level alias. Add "(see `lf list-devices`)" to `--profile` help text.
**Effort**: ~5 lines.

### Tier 3: Quality of life

#### 3.1 Add shell completions
**Evidence**: Heuristic H20. `clap_complete` makes this trivial. 11 profile names + nested subcommands benefit enormously from tab completion.

#### 3.2 TTY-detect ANSI codes
**Evidence**: Heuristic H17. `format_serial()` unconditionally emits `\x1b[1;36m`. Add `--no-color` flag or auto-detect.

#### 3.3 Add sector size to `read`/`erase` help
**Evidence**: Sam (3 attempts), Hannah (2 attempts). The help says "Number of sectors" but never says "(512 bytes each)". One string change.

#### 3.4 Rename `--target` to `--variant` in `lf build`
**Evidence**: cargo comparison. `--target` means Rust target triple to every Rust developer. lf uses it for named build configurations from lf.toml.

#### 3.5 Differentiated exit codes
**Evidence**: Priya (P0), heuristic H9. Map error variants: 1=general, 2=usage, 3=device not found, 4=firmware error, 5=protocol error.

#### 3.6 Add `lf boot <loader>` for standalone maskrom upload
**Evidence**: rkdeveloptool comparison (migration pain point 2). `maskrom_upload()` exists. Some users need to upload a bootloader without immediately flashing.

#### 3.7 Add `--dry-run` to `flash` and `erase`
**Evidence**: Heuristic H3 (severity 3). Parse firmware, validate against device, report what would happen.

#### 3.8 Add `--skip-unchanged` to `flash`
**Evidence**: esptool comparison. Read before write, skip matching partitions. Saves time during iterative development.

#### 3.9 Improve error messages with recovery hints
**Evidence**: esptool comparison, heuristic H9. For "no device found": suggest holding BOOT button. For firmware format error: name expected format.

---

## Before/After Examples

### Multi-device production flashing (Priya's workflow)

**Before:**
```bash
# Fragile: parsing human text with ANSI codes
DEVICES=$(lf device list | grep -oP 'path=\K[^ ,]+')
for path in $DEVICES; do
    lf flash --device "$path" firmware.img  # no --serial on flash!
done
```

**After:**
```bash
export LF_SERIAL=PROD-             # env var default
lf device list --json | jq -r '.[].path' | while read path; do
    lf flash --device "$path" firmware.img --yes -q
done
```

### Finding device profiles (Hannah's workflow)

**Before:**
```
$ lf init my-project --profile ???
# Where do I find valid profiles?
# Not in lf init --help...
# Need to discover lf build list-devices somehow
$ lf build list-devices  # how would I know to look here?
```

**After:**
```
$ lf init my-project --profile ???
error: missing required --profile <PROFILE>

Available profiles (see also: lf list-devices):
  pico-mini, pico-pro-max, pico-pi, ...

$ lf list-devices  # top-level alias
```

### Developer iteration (Emilio's workflow)

**Before:**
```bash
# Must reflash entire firmware to update rootfs
lf build
lf flash output/update.img
# 2+ minutes even though only rootfs changed
```

**After:**
```bash
lf write 0x16c00 rootfs.img          # write single partition
# OR
lf flash update.img --skip-unchanged # auto-skip matching partitions
```

### Sector confusion (Sam's workflow)

**Before:**
```
$ lf read --help
  <sector>   Starting sector
  <count>    Number of sectors
# What's a sector? How big? Sam guesses 1000000 for 1MB...
```

**After:**
```
$ lf read --help
  <sector>   Starting sector (1 sector = 512 bytes)
  <count>    Number of sectors (1 sector = 512 bytes; 2048 sectors = 1 MB)
# OR: lf read --addr 0x0 --size 1M dump.bin
```

---

## What's Working Well (Do Not Change)

These are strengths confirmed across multiple data sources — protect them:

1. **Maskrom auto-recovery**: Every persona succeeded at Task 7 with minimal friction. This is lf's killer feature. Do not add a required `lf boot` step before `lf flash` — keep auto-detection.

2. **Multi-device error message**: "Multiple Rockchip devices found. Use --device to select one." All 4 personas found this helpful and actionable.

3. **USB port path addressing**: Stable across reconnects (unlike serial port names). Critical for production jigs. Emilio specifically praised this over rkdeveloptool.

4. **`lf device serial read` clean output**: Single line, no decoration. Immediately usable in `$()` capture.

5. **`lf build` dual-mode**: Project build from `lf.toml` (no args) vs component build (with subcommand) is a well-designed progressive disclosure pattern.

6. **`init` next-steps output**: "cd my-project / lf build" guidance after project creation. Cargo-quality onboarding.

7. **Unique-prefix serial highlighting**: `lf device list` bold-highlights the shortest unique prefix. Thoughtful and novel.

---

## Implementation Roadmap

| Phase | Items | Effort | Impact |
|-------|-------|--------|--------|
| **Quick fixes** (1 day) | 1.1 `--serial` on flash, 1.3 rename `<device>` to `<profile>`, 1.5 fix panics, 3.3 sector size in help, 2.6 top-level `list-devices` | ~2 hours | Eliminates 3 major heuristic violations |
| **Safety** (1 day) | 1.2 erase confirmation, 3.7 `--dry-run` | ~3 hours | Fixes both catastrophe-rated heuristics |
| **Scriptability** (2 days) | 1.4 `--json`, 2.1 env vars, 2.4 `--verbose`/`--quiet`, 3.2 TTY color detect, 3.5 exit codes | ~8 hours | Unblocks production adoption |
| **Missing commands** (2 days) | 2.2 `lf write`, 2.3 `lf device info`, 2.5 `wait-for-device`, 3.6 `lf boot` | ~6 hours | Closes rkdeveloptool migration gap |
| **Polish** (1 day) | 3.1 shell completions, 3.4 rename `--target`, 3.8 `--skip-unchanged`, 3.9 error hints | ~4 hours | Developer delight |
