# CLI Ergonomics Report: `lf`

Simulated usability test — 4 personas x 12 tasks, February 2026.

## Friction Matrix

Attempts-to-success (1=perfect, 2-3=acceptable, 4+=friction, X=gave up):

| Task | Hannah (Hobbyist) | Emilio (Embedded) | Priya (Production) | Sam (Student) |
|------|:--:|:--:|:--:|:--:|
| 1. Flash stock firmware | 3 | 3 | 2 | 2 |
| 2. Init custom project | 2 | 2 | 2 | 2 |
| 3. Open device shell | **4** | 2 | 2 | 2 |
| 4. Rebuild and reflash | **X** | 2* | 3 | **X** |
| 5. Read back 1MB flash | 2 | 2 | 1 | 3 |
| 6. Flash second device | 3 | 2 | 3 | 3 |
| 7. Recover bricked device | 2 | **4** | 1 | 2 |
| 8. Diagnose failed flash | 3 | 3 | 2 | 2 |
| 9. Read/write serial | **4** | **5** | 1 | **4** |
| 10. Build env with vars | 2 | 2 | 1 | **4** |
| 11. CI pipeline (50 devices) | 3 | 3 | 2 | 3 |
| 12. Build firmware offline | 3* | 1 | 1 | 1* |

`*` = completed but hit the incomplete build pipeline (no final update.img)

### Universal Friction (all personas struggle)

- **Task 9: Serial read/write** — 3-level nesting (`device serial read`) is consistently hard to discover. All personas except Priya (who read help methodically) wasted 2+ attempts.
- **Task 4: Rebuild and reflash** — The build pipeline TODO at step 3/3 blocked both beginners entirely and confused the experienced users.

### Persona-Specific Friction

- **Emilio (Task 7)**: rkdeveloptool muscle memory (`db` -> `boot`) caused 4 attempts for maskrom recovery. He didn't know `lf flash` auto-handles maskrom.
- **Hannah (Task 3)**: `lf shell` → "unrecognized subcommand" → 4 attempts to find `device shell`.
- **Sam (Task 10)**: Needed `--help` to discover `--var KEY=VALUE`, then couldn't verify the variable was included in the output.
- **Priya (Task 6)**: Tried `--device /dev/ttyUSB0` (wrong path format), error didn't explain the expected format.

---

## Severity Ratings

### Severity 4 — Catastrophic (blocks core workflow)

**F1: Build pipeline does not produce flashable firmware**
- `lf build` step [3/3] is a TODO stub. Says "Build complete!" but produces no `update.img`.
- Blocked: Hannah (gave up), Sam (gave up). Confused: Emilio, Priya.
- Location: `src/main.rs:527-529`
- Fix: Complete the packaging step, OR change output to clearly state "Firmware packaging not yet implemented. Use `lf build pack` with a package-file."

### Severity 3 — Major (significant friction, workaround exists)

**F2: `lf shell` and `lf serial` not discoverable**
- `device shell` and `device serial read/write` are hidden behind nesting.
- `lf ls` already aliases `device list` — same pattern should apply to `shell` and `serial`.
- Affected: 3/4 personas on Task 9, 2/4 on Task 3.
- Fix: Add top-level aliases: `lf shell` -> `device shell`, `lf serial` -> `device serial`.

**F3: `lf flash` auto-maskrom recovery is undocumented**
- `lf flash` auto-detects maskrom, extracts boot from RKFW, uploads, transitions to loader, then flashes. This is the tool's best feature — and nobody knows about it.
- Emilio did a manual `lf boot` + `lf flash` two-step. Hannah discovered it by accident.
- Fix: Add to `lf flash --help`: "Handles maskrom devices automatically when firmware contains a boot section."

**F4: `--device` path format not explained in errors**
- Priya tried `--device /dev/ttyUSB0`. Error: "No Rockchip device found" (no format hint).
- Fix: Detect non-USB-path format and suggest: "Expected USB port path like '1-2.3' from `lf device list`."

### Severity 2 — Minor (cosmetic or low-frequency)

**F5: `--skip-unchanged` is a recovery tool disguised as an optimization**
- After partial flash, this is the correct resume mechanism. No persona discovered it.
- Fix: Add hint on flash error: "To resume, re-run with `--skip-unchanged`."

**F6: Error for multiple devices doesn't say how to list them**
- "Found 2 running devices; use --device or --serial to select one" — doesn't mention `lf device list`.
- Fix: Append "Run `lf device list` to see available devices."

**F7: `lf build pack` package-file format opaque**
- The `<package-file>` argument has no format description in help.
- Fix: Add "(tab-separated: name<TAB>path, one per line)" to help text.

**F8: No `--json` on `firmware info` or `device info`**
- Priya needs these for CI image validation and device inventory.
- Fix: Add `--json` flag to these two commands.

### Severity 1 — Cosmetic

**F9: `lf <file.img>` could suggest `flash`**
- Hannah typed `lf update.img` first. clap said "unrecognized subcommand" with no hint.
- Fix: Custom handler to detect `.img` argument and suggest `lf flash`.

**F10: rkdeveloptool command aliases**
- Emilio tried `uf`, `db`, `rd`. Could add hidden aliases or better fuzzy suggestions.

**F11: `device serial write` status message goes to stdout**
- "Serial written: X" should go to stderr for scriptability.

---

## What Works Well

These are genuine UX wins — protect them.

1. **Automatic maskrom recovery** — `lf flash` handles all device modes transparently. Killer feature.
2. **Sector-to-MB conversion in help** — `(2048 = 1 MB)` teaches domain units inline. Gold standard.
3. **Error hints with device lists** — "Unknown device: X / Available devices: ..." is perfect for enumerable inputs.
4. **Post-init "Next steps"** — `lf init` prints exactly what to do next. Strong onboarding.
5. **Differentiated exit codes** — 0/1/2/3/4/5 by error category. CI-friendly.
6. **`--json` on flash and device list** — JSONL streaming events for pipeline consumption.
7. **Multi-device disambiguation** — Error tells user exactly which flags to use.
8. **Offline build/flash separation** — All build commands work without hardware.

---

## Prioritized Recommendations

Ordered by (severity x frequency across personas):

| # | Change | Severity | Effort | Personas Helped |
|---|--------|:--------:|:------:|:---------------:|
| 1 | Complete build pipeline OR add clear "not implemented" message | 4 | High/Low | All 4 |
| 2 | Add `lf shell` alias for `device shell` | 3 | Low | Hannah, Sam, Emilio |
| 3 | Add `lf serial` alias for `device serial` | 3 | Low | All 4 |
| 4 | Document maskrom auto-recovery in `flash --help` | 3 | Low | Emilio, Hannah |
| 5 | Better `--device` format error message | 3 | Low | Priya |
| 6 | Add hint on flash failure: "re-run with --skip-unchanged" | 2 | Low | All 4 |
| 7 | Multi-device error: add "run `lf device list`" | 2 | Low | Sam, Hannah |
| 8 | `--json` on `firmware info` and `device info` | 2 | Medium | Priya |
| 9 | Describe package-file format in `build pack --help` | 2 | Low | Hannah, Sam |
| 10 | Detect `.img` argument and suggest `flash` | 1 | Low | Hannah, Sam |

Items 2-7 and 9-10 are all < 30 minutes of work each. Item 1 is either a large feature (complete the pipeline) or a one-line message fix (acknowledge the TODO in output).
