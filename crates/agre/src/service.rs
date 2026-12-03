//! `agre service`: runs agred in the background on macOS, started at login and restarted if it
//! stops, through a launchd LaunchAgent in the user's session.

use std::path::{Path, PathBuf};
use std::process::Command;

use agre_core::paths;
use anyhow::{Context, bail};

const LABEL: &str = "io.github.gedex.agred";

fn plist_path() -> PathBuf {
    paths::home().join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
}

fn domain() -> String {
    // SAFETY: getuid has no preconditions and cannot fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

pub fn install(port: u16) -> anyhow::Result<String> {
    require_macos()?;
    let agred = find_agred()?;
    let loaded = is_loaded();
    if !loaded && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
        bail!("something already listens on port {port}, probably an agred you started by hand. Stop it (Ctrl-C) and run this again.");
    }
    let log = paths::agre_home().join("agred.log");
    std::fs::create_dir_all(paths::agre_home())?;
    let path = plist_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // launchd starts agents with a bare PATH; agred needs the user's to find `tailscale`.
    let env_path = std::env::var("PATH").unwrap_or_default();
    let agre_home = std::env::var("AGRE_HOME").ok();
    std::fs::write(&path, plist(&agred, port, &log, &env_path, agre_home.as_deref()))
        .with_context(|| format!("cannot write {}", path.display()))?;
    if loaded {
        let _ = launchctl(&["bootout", &format!("{}/{LABEL}", domain())]);
    }
    launchctl(&["bootstrap", &domain(), &path.to_string_lossy()])?;
    Ok(format!(
        "agred now runs in the background and starts at login: http://127.0.0.1:{port}\nRunning {}\nLog: {}\nStop it with `agre service uninstall`.",
        agred.display(),
        log.display()
    ))
}

pub fn uninstall() -> anyhow::Result<String> {
    require_macos()?;
    let path = plist_path();
    if !path.exists() && !is_loaded() {
        return Ok("agred is not installed as a service.".to_owned());
    }
    if is_loaded() {
        launchctl(&["bootout", &format!("{}/{LABEL}", domain())])?;
    }
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok("agred stopped and will no longer start at login.".to_owned())
}

pub fn status() -> anyhow::Result<String> {
    require_macos()?;
    if !is_loaded() {
        return Ok("agred is not running as a service. Start it with `agre service install`.".to_owned());
    }
    let out = Command::new("launchctl").args(["print", &format!("{}/{LABEL}", domain())]).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |name: &str| {
        text.lines().find_map(|l| l.trim().strip_prefix(name).and_then(|rest| rest.trim().strip_prefix('=')).map(|v| v.trim().to_owned()))
    };
    let state = field("state").unwrap_or_else(|| "unknown".to_owned());
    Ok(match field("pid") {
        Some(pid) => format!("agred service: {state} (pid {pid})"),
        None => format!("agred service: {state}; see {} for errors", paths::agre_home().join("agred.log").display()),
    })
}

fn is_loaded() -> bool {
    Command::new("launchctl")
        .args(["print", &format!("{}/{LABEL}", domain())])
        .output()
        .is_ok_and(|out| out.status.success())
}

fn launchctl(args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("launchctl").args(args).output().context("cannot run launchctl")?;
    if !out.status.success() {
        bail!("launchctl {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

fn require_macos() -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        bail!("`agre service` supports macOS only for now; run `agred` yourself, for example from a systemd user unit.")
    }
}

/// agred on PATH (a stable link such as /opt/homebrew/bin/agred survives upgrades), else the
/// one next to this binary.
fn find_agred() -> anyhow::Result<PathBuf> {
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|dir| dir.join("agred"))
        .find(|candidate| candidate.is_file());
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("agred"))).filter(|p| p.is_file());
    on_path.or(beside).context("cannot find agred; is it installed next to agre?")
}

fn plist(agred: &Path, port: u16, log: &Path, env_path: &str, agre_home: Option<&str>) -> String {
    let mut env = format!("\t\t<key>PATH</key>\n\t\t<string>{}</string>\n", xml(env_path));
    if let Some(home) = agre_home {
        env.push_str(&format!("\t\t<key>AGRE_HOME</key>\n\t\t<string>{}</string>\n", xml(home)));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{agred}</string>
		<string>--port</string>
		<string>{port}</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
{env}	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>10</integer>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#,
        agred = xml(&agred.to_string_lossy()),
        log = xml(&log.to_string_lossy()),
    )
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_escapes_and_includes_optional_home() {
        let out = plist(Path::new("/opt/homebrew/bin/agred"), 7878, Path::new("/u/.agre/agred.log"), "/a&b:/usr/bin", Some("/tmp/<x>"));
        assert!(out.contains("<string>/opt/homebrew/bin/agred</string>"));
        assert!(out.contains("<string>7878</string>"));
        assert!(out.contains("<string>/a&amp;b:/usr/bin</string>"));
        assert!(out.contains("<key>AGRE_HOME</key>\n\t\t<string>/tmp/&lt;x&gt;</string>"));
        assert!(!plist(Path::new("/x"), 1, Path::new("/l"), "", None).contains("AGRE_HOME"));
    }
}
