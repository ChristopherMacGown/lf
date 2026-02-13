# CLI Ergonomics Analysis Plan: lf

## Objective

Evaluate the learnability, efficiency, and error-recovery of the `lf` CLI across its
target user personas. Identify friction points where users guess wrong, get stuck, or
reach for `--help` more than once for the same task.

---

## Part 1: Heuristic Evaluation

Before any user testing, audit the CLI against established usability heuristics adapted
for command-line interfaces.

### 1.1 Nielsen's Heuristics (CLI-adapted)

| Heuristic | What to check |
|---|---|
| **Visibility of system status** | Does `lf flash` show progress? Does `lf build` indicate which phase it's in? Are long-running operations silent? |
| **Match between system and user's world** | Do subcommand names match what users would search for? ("flash" vs "write", "device list" vs "scan") |
| **User control and freedom** | Can the user Ctrl-C cleanly? Can they resume a partial flash? Is there a dry-run mode? |
| **Consistency and standards** | Is `--output`/`-o` used uniformly? Does `--device` mean the same thing in every context? Is "device" (hardware) vs "device" (profile name) ambiguous? |
| **Error prevention** | Does `lf erase` require confirmation? Does `lf flash` warn before overwriting a running system? |
| **Recognition rather than recall** | Can the user tab-complete subcommands? Are device profiles discoverable without memorization? |
| **Flexibility and efficiency** | Can power users skip subcommand nesting? (e.g., `lf flash` vs `lf device flash`) |
| **Aesthetic and minimalist design** | Is the help output scannable? Are rarely-used options hidden from the primary help? |
| **Help users recover from errors** | Do error messages suggest what to do next? (e.g., "Unknown device: foo. Available: pico-pro-max, ...") |
| **Help and documentation** | Does `lf` without arguments show enough to get started? Does `lf build` without a subcommand do the right thing? |

### 1.2 CLI-Specific Heuristics

- **Command depth**: Maximum nesting is 3 levels (`lf device serial write`). Is this too deep?
- **Argument ambiguity**: `lf build env pico-pro-max` — is `pico-pro-max` the device or the env name?
- **Positional vs named**: `lf flash update.img` (positional) vs `lf build pack package-file --profile pico-pro-max` (mixed). Consistent?
- **Defaults**: Do defaults match the 80% use case? (e.g., `--output update.img`)
- **Exit codes**: Does exit 0/1 follow convention? Are different failure modes distinguishable?
- **Composability**: Can output be piped? Is there `--json` for scripting? `--quiet` for CI?
- **Shell completion**: Is `clap_complete` integrated?

### 1.3 Comparative Analysis

Compare `lf` command structure against:
- `rkdeveloptool` (Rockchip's own tool — what users are migrating from)
- `fastboot` (Android flashing — widely known mental model)
- `esptool` (ESP32 — similar hobbyist audience)
- `cargo` (Rust CLI gold standard for subcommand ergonomics)

Document: what conventions does each follow that `lf` breaks?

---

## Part 2: Task-Based Walkthrough

Define concrete tasks that map to real user goals. For each task, record:
- **Steps taken** (commands typed, including wrong guesses)
- **Wrong turns** (commands that fail or do the wrong thing)
- **Help consultations** (how many `--help` invocations before success)
- **Time to completion** (for simulated users: number of attempts)

### Task Set

#### First-time setup tasks
1. "I just got a Luckfox Pico Pro Max. I want to flash the stock firmware."
2. "I want to create a custom firmware project for my Pico Mini."
3. "I have a running device. I want to open a shell to it."

#### Daily workflow tasks
4. "I changed my rootfs overlay. Rebuild and reflash."
5. "I need to read back the first 1MB of flash to verify my write."
6. "I have two devices plugged in. Flash firmware to the second one."

#### Troubleshooting tasks
7. "I bricked my device. It shows up in maskrom mode. Recover it."
8. "Flash failed halfway. What state is my device in?"
9. "I want to read/write the serial number."

#### Power user tasks
10. "I need to build just the U-Boot environment image with custom variables."
11. "I want to integrate `lf flash` into a CI pipeline flashing 50 devices."
12. "I need to build a firmware image without a device connected."

---

## Part 3: Simulated User Testing

Since real users are not available, use LLM-simulated personas to walk through each
task. The simulation works as follows:

### 3.1 Persona Definitions

Each persona has a background, mental model, and typical mistakes.

#### Persona A: "Hobbyist Hannah"
- **Background**: Raspberry Pi experience. Comfortable with `apt`, `ssh`, basic shell. Has never flashed firmware manually. Found lf from a blog post.
- **Mental model**: Expects something like `dd` or Raspberry Pi Imager. "I have an image file, I want to put it on my device."
- **Typical mistakes**: Doesn't know what "maskrom" means. Will try `lf write` before `lf flash`. Expects the tool to auto-detect the device.

#### Persona B: "Embedded Engineer Emilio"
- **Background**: 10 years embedded Linux. Uses `rkdeveloptool`, `fastboot`, `dfu-util` daily. Migrating to `lf` for the build system.
- **Mental model**: Knows Rockchip boot stages. Expects `lf` to be a drop-in for `rkdeveloptool` commands. Will look for `upgrade_firmware`, `db` (download boot).
- **Typical mistakes**: Tries `rkdeveloptool` syntax. Expects `lf db download.bin` to upload a bootloader. Wants `lf rd 0 1000` to read sectors.

#### Persona C: "Production Engineer Priya"
- **Background**: DevOps/manufacturing. Needs to script flashing for production line. Cares about exit codes, JSON output, parallel device handling.
- **Mental model**: Everything should be scriptable. No interactive prompts. Deterministic behavior.
- **Typical mistakes**: Expects `--serial` to accept a full serial (not a prefix). Wants `--json` output. Tries `lf flash --device /dev/ttyUSB0` (wrong path format).

#### Persona D: "Student Sam"
- **Background**: CS student, first embedded project. Following a tutorial word-for-word. Zero domain knowledge.
- **Mental model**: No model. Will type exactly what the tutorial says, panic if the output doesn't match.
- **Typical mistakes**: Doesn't have the firmware file. Runs `lf flash` without arguments and doesn't read the error. Types the device name wrong and doesn't know how to recover.

### 3.2 Simulation Protocol

For each (persona, task) pair:

1. **Prime the LLM** with the persona's background and mental model. Provide *only*
   the `lf --help` output (not the source code). The persona has never used `lf` before.

2. **Ask the persona to attempt the task**, thinking aloud. They can:
   - Type a command (we evaluate it against the actual CLI)
   - Read `--help` for any subcommand
   - Express confusion or frustration
   - Give up after 5 failed attempts

3. **Record for each attempt**:
   - Command typed
   - Would it succeed? (check against CLI definition)
   - If it fails: is the error message helpful enough to course-correct?
   - Persona's reaction / next guess

4. **Score the interaction**:
   - **Attempts to success**: 1 = perfect, 2-3 = acceptable, 4+ = friction point
   - **Help consultations**: 0 = intuitive, 1 = normal, 2+ = discoverability problem
   - **Gave up**: critical usability failure

### 3.3 Running the Simulations

Spawn one agent per persona. Each agent gets:
- The persona definition (from 3.1)
- The task list (from Part 2)
- The `lf --help` and subcommand help outputs (captured above)
- Instructions to roleplay the persona honestly — including making realistic mistakes

Agents must NOT have access to the source code. They can only discover the CLI through
`--help` and error messages.

### 3.4 Analysis

After all simulations complete, build a **friction matrix**:

```
              Task 1  Task 2  Task 3  ...  Task 12
Hannah          2       3       1           gave up
Emilio          1       2       1           3
Priya           2       4       1           2
Sam             4       gave up  3          gave up
```

Where the number is attempts-to-success.

Identify:
- **Universal friction**: Tasks where ALL personas struggle (CLI design problem)
- **Persona-specific friction**: Tasks where only one persona struggles (documentation/naming gap)
- **Error message failures**: Where the error didn't help the user recover
- **Missing features**: Where users expect something that doesn't exist

---

## Part 4: Specific Questions to Answer

The analysis should produce answers to these concrete questions:

### Naming & Discoverability
1. Should `lf device list` be the same as `lf list`? (shortcut for most common operation)
2. Is `lf build` (project build) vs `lf build pack` (package build) confusing?
3. Should `lf flash` accept a `--device` profile name (for auto-boot) in addition to USB path?
4. Is "device" overloaded? (USB device vs device profile in build)

### Command Depth
5. Is `lf device serial read` too many levels? Should it be `lf serial read`?
6. Should `lf firmware info` just be `lf info` (since firmware inspection is the only "info")?

### Missing Affordances
7. Should `lf flash` with no device connected give a "waiting for device..." prompt?
8. Should `lf build` show a summary of what it will do before starting?
9. Is there a need for `lf doctor` / `lf check` (verify prerequisites: Docker, mkenvimage, etc.)?
10. Should `lf flash` support `--verify` for read-back verification?
11. Should `lf device list` be the default when `lf` is run without arguments?

### Scripting & Automation
12. Is `--json` output needed for any command?
13. Should `--quiet` suppress progress output?
14. Are exit codes differentiated (1 for user error, 2 for device error, etc.)?
15. Should `lf flash` support `--no-reboot` for production flashing?

### Error Messages
16. When no device is found, does the error suggest checking USB connection?
17. When firmware format is invalid, does it suggest which format is expected?
18. When a build dependency is missing (Docker, mkenvimage), is the install command shown?

---

## Part 5: Deliverables

1. **Heuristic evaluation report** — findings from Part 1, with severity ratings
2. **Friction matrix** — from simulated user testing (Part 3)
3. **Prioritized recommendation list** — concrete CLI changes ordered by impact
4. **Before/after examples** — show current vs proposed command flow for top friction points
5. **Migration guide sketch** — if commands are renamed, what does the transition look like?

---

## Execution Timeline

| Phase | Work | Parallelizable? |
|---|---|---|
| Heuristic eval | Manual audit against checklist | No (single pass) |
| Comparative analysis | Review 4 competitor CLIs | Yes (one agent per tool) |
| Persona simulations | 4 personas × 12 tasks | Yes (one agent per persona) |
| Friction matrix | Consolidate simulation results | No (depends on simulations) |
| Recommendations | Synthesize all findings | No (depends on everything) |

Total: 4 parallel persona agents + 4 parallel comparison agents, then 2 serial synthesis passes.
