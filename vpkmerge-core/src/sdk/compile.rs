use super::{
    inspect::{diagnostic, file_stat},
    preflight::{prepare_compile, resolved_destination, wine_path, PreparedCompile},
    process::{launch, timeout},
    Diagnostic, DiagnosticLevel, ResolvedSdkConfig, SdkConfig, SdkStatus,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompileRequest {
    pub addon: String,
    pub sources: Vec<PathBuf>,
    pub extra_args: Vec<String>,
    pub clean: bool,
    /// Overrides `RC_TIMEOUT_SECS` (default 300 seconds). Must be positive.
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompileSummary {
    pub compiled: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessStatus {
    pub success: bool,
    pub code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileReport {
    pub status: SdkStatus,
    pub log_path: PathBuf,
    pub filelist_path: PathBuf,
    pub summary: Option<CompileSummary>,
    pub process: ProcessStatus,
    pub compiled_paths: Vec<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    pub exit_code: i32,
}

impl CompileReport {
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }
}

pub fn read_filelist(path: &Path) -> Result<Vec<PathBuf>> {
    Ok(fs::read_to_string(path)
        .with_context(|| format!("read filelist {}", path.display()))?
        .lines()
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect())
}

pub fn compile(config: &SdkConfig, request: &CompileRequest) -> Result<CompileReport> {
    compile_resolved(&config.resolve()?, request)
}

fn lock_compat_prefix(compat_data_path: &Path) -> Result<fs::File> {
    fs::create_dir_all(compat_data_path)?;
    let lock_path = compat_data_path.join(".vpkmerge-rc.lock");
    ensure!(
        !fs::symlink_metadata(&lock_path).is_ok_and(|m| m.file_type().is_symlink()),
        "prefix lock path must not be a symlink: {}",
        lock_path.display()
    );
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open prefix lock {}", lock_path.display()))?;
    file.lock()
        .with_context(|| format!("acquire exclusive prefix lock {}", lock_path.display()))?;
    Ok(file)
}

pub fn compile_resolved(
    config: &ResolvedSdkConfig,
    request: &CompileRequest,
) -> Result<CompileReport> {
    let limit = timeout(request)?;
    let PreparedCompile {
        status,
        sources,
        outputs,
    } = prepare_compile(config, request)?;
    let compiler = status.compiler.as_ref().context("compiler missing")?;
    let log_path = config.log_path.clone().unwrap_or_else(|| {
        config.root.join("game/citadel/logs").join(format!(
            "rc_{}_{}.log",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    });
    validate_log(&log_path, &sources, &outputs, compiler)?;
    let lines = sources
        .iter()
        .map(|p| wine_path(p).map(|p| format!("{p}\r\n")))
        .collect::<Result<String>>()?;
    let exe = wine_path(compiler)?;
    let wine_log = wine_path(&log_path)?;
    let _prefix_lock = lock_compat_prefix(&config.compat_data_path)?;
    let before = outputs.iter().map(|p| file_stat(p)).collect::<Vec<_>>();
    let log_dir = log_path.parent().context("log parent")?;
    fs::create_dir_all(log_dir)?;
    if config.log_path.is_none()
        && fs::canonicalize(log_dir)? == fs::canonicalize(&config.root)?.join("game/citadel/logs")
    {
        prune_logs(log_dir)?;
    }
    if log_path.exists() {
        fs::remove_file(&log_path)?;
    }
    let mut filelist = tempfile::Builder::new()
        .prefix("rc_sources_")
        .suffix(".txt")
        .tempfile_in(log_dir)?;
    filelist.write_all(lines.as_bytes())?;
    let filelist_path = filelist.path().to_path_buf();
    let wine_list = wine_path(&filelist_path)?;
    if request.clean {
        for output in &outputs {
            if output.exists() {
                fs::remove_file(output)?;
            }
        }
    }
    let output = launch(
        config, request, compiler, &exe, &wine_log, &wine_list, limit,
    )?;
    let log_bytes = fs::read(&log_path).unwrap_or_default();
    let text = String::from_utf8_lossy(&log_bytes);
    let summary = parse_summary(&text);
    let mut diagnostics = compile_diagnostics(&status, &output, &text);
    let compiled_paths = outputs
        .iter()
        .zip(&before)
        .filter(|(path, old)| {
            path.is_file() && (request.clean || file_stat(path).as_ref() != old.as_ref())
        })
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    let exit_code = if summary.is_none() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "resourcecompiler produced no summary in this run's log",
        ));
        2
    } else if !output.status.success() || summary.is_some_and(|s| s.failed != 0) {
        1
    } else if compiled_paths.len() != outputs.len() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            "successful summary without fresh expected outputs",
        ));
        1
    } else {
        0
    };
    let (_, filelist_path) = filelist.keep().context("retain compiler filelist")?;
    Ok(CompileReport {
        status,
        log_path,
        filelist_path,
        summary,
        process: ProcessStatus {
            success: output.status.success(),
            code: output.status.code(),
        },
        compiled_paths,
        diagnostics,
        exit_code,
    })
}

fn compile_diagnostics(
    status: &SdkStatus,
    output: &std::process::Output,
    text: &str,
) -> Vec<Diagnostic> {
    let mut diagnostics = status.diagnostics.clone();
    for line in text.lines().filter(|line| {
        (line.contains("ERROR") || line.contains("Failed to"))
            && !line.contains("Failed loading resource")
            && !line.contains("Look for \"")
    }) {
        diagnostics.push(diagnostic(DiagnosticLevel::Error, line));
    }
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        if !text.trim().is_empty() {
            diagnostics.push(diagnostic(DiagnosticLevel::Warning, text.trim()));
        }
    }
    if !output.status.success() {
        diagnostics.push(diagnostic(
            DiagnosticLevel::Error,
            format!("resourcecompiler process failed: {}", output.status),
        ));
    }
    diagnostics
}

fn validate_log(
    log: &Path,
    sources: &[PathBuf],
    outputs: &[PathBuf],
    compiler: &Path,
) -> Result<()> {
    ensure!(
        log.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("log"))
            && !log
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("console.log")),
        "RC log must be a .log file other than console.log"
    );
    ensure!(
        !fs::symlink_metadata(log).is_ok_and(|m| m.file_type().is_symlink() || !m.is_file()),
        "RC log is not a regular file"
    );
    let resolved = resolved_destination(log)?;
    for path in sources
        .iter()
        .chain(outputs)
        .chain(std::iter::once(&compiler.to_path_buf()))
    {
        if resolved == resolved_destination(path)? {
            bail!("RC log conflicts with source, output or compiler");
        }
    }
    Ok(())
}

#[must_use]
pub fn parse_summary(text: &str) -> Option<CompileSummary> {
    let mut result = None;
    for line in text.lines() {
        let words = line.split_whitespace().collect::<Vec<_>>();
        for words in words.windows(4) {
            if words[1] == "compiled," && words[3].trim_end_matches(',') == "failed" {
                if let (Ok(compiled), Ok(failed)) = (words[0].parse(), words[2].parse()) {
                    result = Some(CompileSummary { compiled, failed });
                }
            }
        }
    }
    result
}

// Reserve one slot per kind for the run about to start, under the prefix lock.
fn prune_logs(dir: &Path) -> Result<()> {
    const RETAIN: usize = 40;
    let mut logs = Vec::new();
    let mut lists = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // "manual" also fits tempfile's six-character random suffix.
        if name.eq_ignore_ascii_case("rc_sources_manual.txt") {
            continue;
        }
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        let files = if name
            .strip_prefix("rc_")
            .and_then(|s| s.strip_suffix(".log"))
            .and_then(|s| s.split_once('_'))
            .is_some_and(|(pid, time)| digits(pid) && digits(time))
        {
            &mut logs
        } else if name
            .strip_prefix("rc_sources_")
            .and_then(|s| s.strip_suffix(".txt"))
            .is_some_and(|id| id.len() == 6 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
        {
            &mut lists
        } else {
            continue;
        };
        files.push((entry.metadata()?.modified()?, entry.path()));
    }
    for mut files in [logs, lists] {
        files.sort_unstable_by(|a, b| b.cmp(a));
        for (_, path) in files.into_iter().skip(RETAIN - 1) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
