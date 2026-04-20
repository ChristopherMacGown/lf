//! Diagnostic check registry.
//!
//! Each check reports a structured Problem with a copy-pasteable remediation.
//! `lf doctor` iterates the registry; `lf build` preflights the Build-scoped subset.
//! Checks are pure function pointers; the runner tracks pass/fail per id so
//! dependent checks can honestly report "skipped — upstream failed" rather
//! than double-failing.

use crate::error::{Error, Result};
use crate::project::ProjectConfig;
use crate::reporter::Reporter;
use crate::sources;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

// ─── Types ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Always,
    Build,
}

pub struct Problem {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub remediation: Option<Remediation>,
}

pub struct Remediation {
    pub summary: String,
    pub commands: Vec<String>,
    pub has_autofix: bool,
}

pub enum CheckOutcome {
    Ok,
    Skipped(String),
    Problem(Problem),
}

pub struct CheckContext<'a> {
    pub project: Option<&'a ProjectConfig>,
    pub project_root: Option<&'a Path>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CheckId {
    DockerDaemon,
    DockerBuildx,
    BuildxArmv7,
    LfToml,
    Sources,
    MtdUtils,
}

impl std::fmt::Display for CheckId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::DockerDaemon => "docker-daemon",
            Self::DockerBuildx => "docker-buildx",
            Self::BuildxArmv7 => "buildx-armv7",
            Self::LfToml => "lf-toml",
            Self::Sources => "sources",
            Self::MtdUtils => "mtd-utils",
        })
    }
}

pub struct CheckDef {
    pub id: CheckId,
    pub scope: Scope,
    pub depends_on: &'static [CheckId],
    pub run: fn(&CheckContext<'_>) -> CheckOutcome,
    pub fix: Option<fn(&CheckContext<'_>, &Reporter) -> Result<()>>,
}

pub struct CheckReport {
    pub id: CheckId,
    pub outcome: CheckOutcome,
}

pub struct RunReport {
    pub reports: Vec<CheckReport>,
}

impl RunReport {
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.reports.iter().any(
            |r| matches!(&r.outcome, CheckOutcome::Problem(p) if p.severity == Severity::Error),
        )
    }

    #[must_use]
    pub fn has_warnings(&self) -> bool {
        self.reports.iter().any(
            |r| matches!(&r.outcome, CheckOutcome::Problem(p) if p.severity == Severity::Warning),
        )
    }

    #[must_use]
    pub fn problem_count(&self) -> usize {
        self.reports
            .iter()
            .filter(|r| matches!(r.outcome, CheckOutcome::Problem(_)))
            .count()
    }

    #[must_use]
    pub fn ok_count(&self) -> usize {
        self.reports
            .iter()
            .filter(|r| matches!(r.outcome, CheckOutcome::Ok))
            .count()
    }

    #[must_use]
    pub fn skipped_count(&self) -> usize {
        self.reports
            .iter()
            .filter(|r| matches!(r.outcome, CheckOutcome::Skipped(_)))
            .count()
    }
}

// ─── Registry ───────────────────────────────────────────────────────────

pub const REGISTRY: &[CheckDef] = &[
    CheckDef {
        id: CheckId::DockerDaemon,
        scope: Scope::Build,
        depends_on: &[],
        run: check_docker_daemon,
        fix: None,
    },
    CheckDef {
        id: CheckId::DockerBuildx,
        scope: Scope::Build,
        depends_on: &[CheckId::DockerDaemon],
        run: check_docker_buildx,
        fix: None,
    },
    CheckDef {
        id: CheckId::BuildxArmv7,
        scope: Scope::Build,
        depends_on: &[CheckId::DockerBuildx],
        run: check_buildx_armv7,
        fix: Some(fix_buildx_armv7),
    },
    CheckDef {
        id: CheckId::LfToml,
        scope: Scope::Always,
        depends_on: &[],
        run: check_lf_toml,
        fix: None,
    },
    CheckDef {
        id: CheckId::Sources,
        scope: Scope::Build,
        depends_on: &[CheckId::LfToml],
        run: check_sources,
        fix: None,
    },
    CheckDef {
        id: CheckId::MtdUtils,
        scope: Scope::Build,
        depends_on: &[],
        run: check_mtd_utils,
        fix: None,
    },
];

// ─── Runner ─────────────────────────────────────────────────────────────

#[must_use]
pub fn run(scope: Scope, ctx: &CheckContext<'_>) -> RunReport {
    let mut reports = Vec::new();
    let mut failed: HashSet<CheckId> = HashSet::new();

    for def in REGISTRY {
        if !scope_includes(scope, def.scope) {
            continue;
        }

        let blocker = def.depends_on.iter().find(|d| failed.contains(*d));
        let outcome = blocker.map_or_else(
            || (def.run)(ctx),
            |blocker| CheckOutcome::Skipped(format!("upstream check `{blocker}` failed")),
        );

        if matches!(outcome, CheckOutcome::Problem(_)) {
            failed.insert(def.id);
        }

        reports.push(CheckReport {
            id: def.id,
            outcome,
        });
    }

    RunReport { reports }
}

const fn scope_includes(requested: Scope, check_scope: Scope) -> bool {
    match (requested, check_scope) {
        (Scope::Always, _) => matches!(check_scope, Scope::Always),
        (Scope::Build, _) => matches!(check_scope, Scope::Always | Scope::Build),
    }
}

/// Preflight for `lf build`. Runs Build-scoped checks. Returns `Err` iff any
/// Error-severity problem fires — caller should abort.
pub fn preflight(ctx: &CheckContext<'_>, reporter: &Reporter) -> Result<()> {
    let report = run(Scope::Build, ctx);

    for r in &report.reports {
        render_outcome(r, reporter);
    }

    if report.has_errors() {
        return Err(Error::Build(
            "preflight checks failed. Run `lf doctor` for details, `lf doctor --fix` to auto-remediate, or rerun with --skip-preflight to bypass.".to_string(),
        ));
    }
    Ok(())
}

// ─── Remediation application (--fix) ────────────────────────────────────

pub fn apply_fixes(ctx: &CheckContext<'_>, report: &RunReport, reporter: &Reporter) -> Result<()> {
    for check_report in &report.reports {
        let CheckOutcome::Problem(problem) = &check_report.outcome else {
            continue;
        };
        let Some(remediation) = &problem.remediation else {
            continue;
        };
        if !remediation.has_autofix {
            continue;
        }
        let Some(def) = REGISTRY.iter().find(|d| d.id == check_report.id) else {
            continue;
        };
        let Some(fix) = def.fix else { continue };

        reporter.status(&format!("Applying fix for `{}`...", check_report.id));
        fix(ctx, reporter)?;
    }
    Ok(())
}

// ─── Output formatting ──────────────────────────────────────────────────

pub fn render_outcome(report: &CheckReport, reporter: &Reporter) {
    let color = reporter.use_color();
    match &report.outcome {
        CheckOutcome::Ok => {
            reporter.status(&format!("{} {}", tag("OK", color), report.id));
        }
        CheckOutcome::Skipped(reason) => {
            reporter.status(&format!("{} {} ({reason})", tag("SKIP", color), report.id));
        }
        CheckOutcome::Problem(problem) => {
            let severity_tag = match problem.severity {
                Severity::Info => tag("INFO", color),
                Severity::Warning => tag("WARN", color),
                Severity::Error => tag("ERROR", color),
            };
            reporter.status(&format!(
                "{} {} — {}",
                severity_tag, report.id, problem.title
            ));
            if !problem.detail.is_empty() {
                for line in problem.detail.lines() {
                    reporter.status(&format!("       {line}"));
                }
            }
            if let Some(rem) = &problem.remediation {
                reporter.status(&format!("       fix: {}", rem.summary));
                for cmd in &rem.commands {
                    reporter.status(&format!("         $ {cmd}"));
                }
                if rem.has_autofix {
                    reporter.status("       (can be auto-applied via `lf doctor --fix`)");
                }
            }
        }
    }
}

fn tag(label: &str, color: bool) -> String {
    if !color {
        return format!("[{label}]");
    }
    let code = match label {
        "OK" => "32",    // green
        "SKIP" => "2",   // dim
        "INFO" => "34",  // blue
        "WARN" => "33",  // yellow
        "ERROR" => "31", // red
        _ => "0",
    };
    format!("\x1b[{code}m[{label}]\x1b[0m")
}

// ─── Check implementations ──────────────────────────────────────────────

fn check_docker_daemon(_ctx: &CheckContext<'_>) -> CheckOutcome {
    let status = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    match status {
        Ok(s) if s.success() => CheckOutcome::Ok,
        Ok(_) => CheckOutcome::Problem(Problem {
            severity: Severity::Error,
            title: "Docker daemon is not reachable".to_string(),
            detail: "`docker version` returned a non-zero exit status. The Docker daemon may be stopped.".to_string(),
            remediation: Some(Remediation {
                summary: "start your Docker runtime (Docker Desktop, Colima, or OrbStack)".to_string(),
                commands: vec![
                    "colima start".to_string(),
                    "# — or —".to_string(),
                    "open -a Docker".to_string(),
                ],
                has_autofix: false,
            }),
        }),
        Err(e) => CheckOutcome::Problem(Problem {
            severity: Severity::Error,
            title: "`docker` command not found".to_string(),
            detail: format!("Failed to execute `docker`: {e}"),
            remediation: Some(Remediation {
                summary: "install a Docker runtime".to_string(),
                commands: vec![
                    "brew install --cask docker".to_string(),
                    "# — or —".to_string(),
                    "brew install colima docker docker-buildx".to_string(),
                ],
                has_autofix: false,
            }),
        }),
    }
}

fn check_docker_buildx(_ctx: &CheckContext<'_>) -> CheckOutcome {
    let status = Command::new("docker")
        .args(["buildx", "version"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    match status {
        Ok(s) if s.success() => CheckOutcome::Ok,
        _ => CheckOutcome::Problem(Problem {
            severity: Severity::Error,
            title: "Docker Buildx is not installed".to_string(),
            detail: "Buildx is required for multi-arch (armv7) rootfs builds.".to_string(),
            remediation: Some(Remediation {
                summary: "install docker-buildx".to_string(),
                commands: vec!["brew install docker-buildx".to_string()],
                has_autofix: false,
            }),
        }),
    }
}

fn check_buildx_armv7(_ctx: &CheckContext<'_>) -> CheckOutcome {
    let output = Command::new("docker").args(["buildx", "inspect"]).output();

    let output = match output {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            return CheckOutcome::Problem(Problem {
                severity: Severity::Error,
                title: "`docker buildx inspect` failed".to_string(),
                detail: String::from_utf8_lossy(&o.stderr).trim().to_string(),
                remediation: Some(Remediation {
                    summary: "create a working buildx builder".to_string(),
                    commands: fix_buildx_commands(),
                    has_autofix: true,
                }),
            });
        }
        Err(e) => {
            return CheckOutcome::Problem(Problem {
                severity: Severity::Error,
                title: "Failed to invoke `docker buildx inspect`".to_string(),
                detail: format!("{e}"),
                remediation: None,
            });
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let platforms_line = stdout
        .lines()
        .find(|l| l.trim_start().starts_with("Platforms:"));

    let Some(line) = platforms_line else {
        return CheckOutcome::Problem(Problem {
            severity: Severity::Error,
            title: "buildx inspect output has no Platforms line".to_string(),
            detail: "Could not parse output of `docker buildx inspect`.".to_string(),
            remediation: Some(Remediation {
                summary: "recreate the buildx builder".to_string(),
                commands: fix_buildx_commands(),
                has_autofix: true,
            }),
        });
    };

    let platforms: Vec<&str> = line
        .split(':')
        .nth(1)
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .collect();

    if platforms.contains(&"linux/arm/v7") {
        CheckOutcome::Ok
    } else {
        CheckOutcome::Problem(Problem {
            severity: Severity::Error,
            title: "Current buildx builder does not support linux/arm/v7".to_string(),
            detail: format!(
                "Rootfs builds target armv7 (Cortex-A7). The current builder lists:\n  {}\n\nThis usually means qemu-user emulators are not registered in the Docker runtime, or the builder was created before they were registered.",
                platforms.join(", ")
            ),
            remediation: Some(Remediation {
                summary: "register qemu emulators and create a fresh builder".to_string(),
                commands: fix_buildx_commands(),
                has_autofix: true,
            }),
        })
    }
}

fn fix_buildx_commands() -> Vec<String> {
    vec![
        "docker run --privileged --rm tonistiigi/binfmt --install all".to_string(),
        "docker buildx create --use --name lf --driver docker-container".to_string(),
        "docker buildx inspect --bootstrap".to_string(),
    ]
}

fn fix_buildx_armv7(_ctx: &CheckContext<'_>, reporter: &Reporter) -> Result<()> {
    run_shell_cmd(
        reporter,
        Command::new("docker").args([
            "run",
            "--privileged",
            "--rm",
            "tonistiigi/binfmt",
            "--install",
            "all",
        ]),
    )?;

    // Best-effort: if a builder named "lf" already exists, remove it first so
    // we get a fresh one. Ignore failure.
    let _ = Command::new("docker")
        .args(["buildx", "rm", "lf"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    run_shell_cmd(
        reporter,
        Command::new("docker").args([
            "buildx",
            "create",
            "--use",
            "--name",
            "lf",
            "--driver",
            "docker-container",
        ]),
    )?;

    run_shell_cmd(
        reporter,
        Command::new("docker").args(["buildx", "inspect", "--bootstrap"]),
    )?;

    reporter.complete("buildx builder `lf` is ready and supports linux/arm/v7.");
    Ok(())
}

fn run_shell_cmd(reporter: &Reporter, cmd: &mut Command) -> Result<()> {
    let rendered = render_cmd(cmd);
    reporter.status(&format!("  $ {rendered}"));
    let status = cmd
        .status()
        .map_err(|e| Error::Build(format!("Failed to spawn `{rendered}`: {e}")))?;
    if !status.success() {
        return Err(Error::Build(format!(
            "`{rendered}` exited with status {status}"
        )));
    }
    Ok(())
}

fn render_cmd(cmd: &Command) -> String {
    let mut out = cmd.get_program().to_string_lossy().into_owned();
    for arg in cmd.get_args() {
        let _ = write!(out, " {}", arg.to_string_lossy());
    }
    out
}

fn check_lf_toml(ctx: &CheckContext<'_>) -> CheckOutcome {
    if ctx.project.is_some() {
        CheckOutcome::Ok
    } else {
        CheckOutcome::Problem(Problem {
            severity: Severity::Error,
            title: "No lf.toml found".to_string(),
            detail: "Run from inside a project directory, or create one.".to_string(),
            remediation: Some(Remediation {
                summary: "initialize a new project".to_string(),
                commands: vec!["lf init <project-name>".to_string()],
                has_autofix: false,
            }),
        })
    }
}

fn check_sources(ctx: &CheckContext<'_>) -> CheckOutcome {
    let Some(project) = ctx.project else {
        return CheckOutcome::Skipped("no project loaded".to_string());
    };

    let missing = sources::check_sources(&project.sources);
    if missing.is_empty() {
        return CheckOutcome::Ok;
    }

    let mut detail = String::new();
    for m in &missing {
        let _ = writeln!(detail, "  {}: {} (missing)", m.name, m.path.display());
    }

    let mut commands = vec!["lf sources fetch".to_string()];
    for m in &missing {
        commands.push(format!("# — or manually — {}", m.fetch_hint));
    }

    CheckOutcome::Problem(Problem {
        severity: Severity::Error,
        title: format!("{} configured source(s) missing from disk", missing.len()),
        detail: detail.trim_end().to_string(),
        remediation: Some(Remediation {
            summary: "fetch missing sources".to_string(),
            commands,
            has_autofix: false,
        }),
    })
}

fn check_mtd_utils(_ctx: &CheckContext<'_>) -> CheckOutcome {
    if !cfg!(target_os = "linux") {
        return CheckOutcome::Skipped(
            "not applicable on this host (Docker fallback used)".to_string(),
        );
    }

    let have_mkfs = Command::new("mkfs.ubifs")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let have_ubinize = Command::new("ubinize")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if have_mkfs && have_ubinize {
        CheckOutcome::Ok
    } else {
        CheckOutcome::Problem(Problem {
            severity: Severity::Warning,
            title: "mtd-utils not installed — rootfs builds will fall back to Docker".to_string(),
            detail: "Native `mkfs.ubifs` + `ubinize` are faster than the Docker fallback."
                .to_string(),
            remediation: Some(Remediation {
                summary: "install mtd-utils".to_string(),
                commands: vec![
                    "sudo apt-get install -y mtd-utils".to_string(),
                    "# — or —".to_string(),
                    "sudo dnf install -y mtd-utils".to_string(),
                ],
                has_autofix: false,
            }),
        })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn scope_filter_always_runs_in_build() {
        assert!(scope_includes(Scope::Build, Scope::Always));
        assert!(scope_includes(Scope::Build, Scope::Build));
    }

    #[test]
    fn scope_filter_always_only_runs_always_scoped() {
        assert!(scope_includes(Scope::Always, Scope::Always));
        assert!(!scope_includes(Scope::Always, Scope::Build));
    }

    #[test]
    fn registry_has_unique_ids() {
        let mut seen = HashSet::new();
        for def in REGISTRY {
            assert!(seen.insert(def.id), "duplicate check id: {}", def.id);
        }
    }

    #[test]
    fn registry_dependencies_are_declared_earlier() {
        // Typed ids guarantee every dep names a real variant; the remaining
        // runtime invariant is ordering — a dep must appear before its dependent
        // so the runner can mark it failed before processing the dependent.
        let mut seen: HashSet<CheckId> = HashSet::new();
        for def in REGISTRY {
            for dep in def.depends_on {
                assert!(
                    seen.contains(dep),
                    "check `{}` depends on `{dep}` which is declared later",
                    def.id
                );
            }
            seen.insert(def.id);
        }
    }

    #[test]
    fn run_report_tallies() {
        let report = RunReport {
            reports: vec![
                CheckReport {
                    id: CheckId::DockerDaemon,
                    outcome: CheckOutcome::Ok,
                },
                CheckReport {
                    id: CheckId::DockerBuildx,
                    outcome: CheckOutcome::Skipped("x".to_string()),
                },
                CheckReport {
                    id: CheckId::BuildxArmv7,
                    outcome: CheckOutcome::Problem(Problem {
                        severity: Severity::Error,
                        title: "t".to_string(),
                        detail: String::new(),
                        remediation: None,
                    }),
                },
                CheckReport {
                    id: CheckId::MtdUtils,
                    outcome: CheckOutcome::Problem(Problem {
                        severity: Severity::Warning,
                        title: "t".to_string(),
                        detail: String::new(),
                        remediation: None,
                    }),
                },
            ],
        };
        assert_eq!(report.ok_count(), 1);
        assert_eq!(report.skipped_count(), 1);
        assert_eq!(report.problem_count(), 2);
        assert!(report.has_errors());
        assert!(report.has_warnings());
    }
}
