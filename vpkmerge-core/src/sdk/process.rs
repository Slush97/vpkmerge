use super::{CompileRequest, ResolvedSdkConfig};
use anyhow::{bail, ensure, Context, Result};
use std::process::{Command, Stdio};
use std::{
    io::Read,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(super) fn launch(
    config: &ResolvedSdkConfig,
    request: &CompileRequest,
    compiler: &Path,
    exe: &str,
    wine_log: &str,
    wine_list: &str,
    limit: Duration,
) -> Result<std::process::Output> {
    let mut command = Command::new(&config.proton);
    command
        .current_dir(compiler.parent().context("compiler parent")?)
        .env("STEAM_COMPAT_DATA_PATH", &config.compat_data_path)
        .env("RC_COMPAT_DATA_PATH", &config.compat_data_path)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &config.steam_root)
        .env("SteamAppId", "1422450")
        .env("SteamGameId", "1422450")
        .env("VPROJECT", "1")
        .env(
            "WINEDEBUG",
            std::env::var("WINEDEBUG")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "err+module,fixme-all".into()),
        )
        .args([
            "run",
            exe,
            "-game",
            "citadel",
            "-addon",
            &request.addon,
            "-fshallow",
            "-nop4",
            "-v",
            "-consoleapp",
            "-con_logfile",
            wine_log,
            "-toconsole",
            "-danger_mode_ignore_schema_mismatches",
        ])
        .args(&request.extra_args)
        .args(["-filelist", wine_list])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .context("launch resourcecompiler through Proton")?;
    let started = Instant::now();
    let stdout = drain(child.stdout.take().context("missing stdout")?);
    let stderr = drain(child.stderr.take().context("missing stderr")?);
    loop {
        // Descendants can inherit the pipes. Include draining in the deadline
        // and keep the group leader unreaped until both pipes close.
        if stdout.is_finished() && stderr.is_finished() {
            if let Some(status) = child.try_wait()? {
                return Ok(std::process::Output {
                    status,
                    stdout: stdout.join().ok().context("stdout reader panicked")??,
                    stderr: stderr.join().ok().context("stderr reader panicked")??,
                });
            }
        }
        if started.elapsed() >= limit {
            #[cfg(unix)]
            {
                use rustix::process::{kill_process_group, Pid, Signal};
                let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
            }
            let _ = child.kill();
            child.wait().context("reap timed-out resourcecompiler")?;
            bail!(
                "resourcecompiler through Proton timed out after {} seconds",
                limit.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<std::io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

pub(super) fn timeout(request: &CompileRequest) -> Result<Duration> {
    let secs = if let Some(value) = request.timeout_secs {
        value
    } else if let Some(value) = std::env::var_os("RC_TIMEOUT_SECS") {
        value
            .to_string_lossy()
            .parse::<u64>()
            .context("RC_TIMEOUT_SECS must be a positive integer")?
    } else {
        300
    };
    ensure!(secs > 0, "timeout_secs / RC_TIMEOUT_SECS must be positive");
    Ok(Duration::from_secs(secs))
}
