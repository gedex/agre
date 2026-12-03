//! `agre run`: starts an agent in a terminal agre owns, passing everything through to yours, so
//! agred can type a prompt into it or stop its turn. Without a terminal it just runs the command.
//!
//! Prompts go in as Ctrl-C (clearing whatever is in the input, such as an interrupted prompt the
//! agent put back), a bracketed paste, and Enter; this works whether or not the input is in vim
//! mode. Stopping is one Ctrl-C: Esc only leaves vim's insert mode, and a second
//! Ctrl-C on an empty, idle prompt would quit the agent, so agred sends it only while it works.
//!
//! The agent gets `AGRE_RUN_ID` and `AGRE_RUN_PID`; its hooks pass the id on to agred, which ties
//! the session to this run. Only hooks whose agent is that very process count (see `process`).

use std::fs::File;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use agre_core::api::RunMessage;
use agre_core::paths;

pub const RUN_ID_ENV: &str = "AGRE_RUN_ID";
pub const RUN_PID_ENV: &str = "AGRE_RUN_PID";

const RECONNECT: Duration = Duration::from_secs(2);
/// Lets the agent handle one key or paste before the next arrives.
const SUBMIT_DELAY: Duration = Duration::from_millis(150);
const RESIZE_POLL: Duration = Duration::from_millis(200);

pub fn run(command: &[String]) -> ExitCode {
    match start(command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("agre run: {error:#}");
            ExitCode::from(127)
        }
    }
}

fn start(command: &[String]) -> anyhow::Result<ExitCode> {
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !interactive {
        let status = Command::new(&command[0]).args(&command[1..]).status()?;
        return Ok(exit_code(status));
    }

    let saved = termios(0)?;
    let (master, slave) = open_pty(&saved, window_size(0))?;
    let run_id = random_id()?;

    // `sh` puts its own pid, which exec keeps, in AGRE_RUN_PID.
    let mut agent = Command::new("/bin/sh");
    agent
        .args(["-c", "export AGRE_RUN_PID=$$; exec \"$@\"", "agre-run"])
        .args(command)
        .env(RUN_ID_ENV, &run_id)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // SAFETY: setsid and ioctl are async-signal-safe; fd 0 is the pty slave by now.
    unsafe {
        agent.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = agent.spawn()?;
    // The Command holds this process's copies of the slave; the agent must own the only ones.
    drop(agent);

    let writer = Arc::new(Mutex::new(File::from(master.try_clone()?)));
    set_raw(0, &saved)?;

    let mut reader = File::from(master.try_clone()?);
    let keys = Arc::new(KeyMode::default());
    let watched = keys.clone();
    let (drained, output_done) = std::sync::mpsc::channel::<()>();
    thread::spawn(move || {
        let _done = drained;
        let mut stdout = std::io::stdout();
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            watched.observe(&buf[..n]);
            if stdout.write_all(&buf[..n]).and_then(|()| stdout.flush()).is_err() {
                break;
            }
        }
    });
    let keyboard = writer.clone();
    thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = stdin.read(&mut buf) {
            if keyboard.lock().expect("pty writer").write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    let master_fd = master.as_raw_fd();
    thread::spawn(move || {
        let mut last = window_size(0);
        loop {
            thread::sleep(RESIZE_POLL);
            let now = window_size(0);
            if (now.ws_row, now.ws_col) != (last.ws_row, last.ws_col) {
                // SAFETY: master stays open until the process exits; TIOCSWINSZ reads a winsize.
                unsafe { libc::ioctl(master_fd, libc::TIOCSWINSZ as _, &now) };
                last = now;
            }
        }
    });
    let remote = writer.clone();
    thread::spawn(move || serve_agred(&run_id, &remote, &keys));

    let status = child.wait();
    // Show the agent's last output, without waiting on anything it left running on the pty.
    let _ = output_done.recv_timeout(Duration::from_millis(500));
    restore(0, &saved);
    drop(master);
    Ok(exit_code(status?))
}

/// Keeps a connection to agred, reconnecting when it restarts, and acts on what it sends.
fn serve_agred(run_id: &str, pty: &Mutex<File>, keys: &KeyMode) {
    let hello = serde_json::to_string(&RunMessage::Hello { run_id: run_id.to_owned() }).expect("hello serializes");
    loop {
        if let Ok(mut stream) = UnixStream::connect(paths::socket())
            && writeln!(stream, "{hello}").is_ok()
        {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                match serde_json::from_str(&line) {
                    Ok(RunMessage::Input { text }) => type_text(pty, keys, &text),
                    Ok(RunMessage::Interrupt) => {
                        let _ = pty.lock().expect("pty writer").write_all(keys.ctrl_c());
                    }
                    _ => {}
                }
            }
        }
        thread::sleep(RECONNECT);
    }
}

/// Whether the agent turned on the kitty keyboard protocol, which encodes Ctrl-C as an escape
/// sequence instead of byte 3. Tracked from the mode switches it writes to the terminal.
#[derive(Default)]
struct KeyMode {
    kitty: AtomicBool,
    /// The end of the last chunk, in case a switch is split across reads.
    tail: Mutex<Vec<u8>>,
}

impl KeyMode {
    fn observe(&self, chunk: &[u8]) {
        let mut tail = self.tail.lock().expect("key mode");
        let mut window = std::mem::take(&mut *tail);
        window.extend_from_slice(chunk);
        if let Some(on) = kitty_switch(&window) {
            self.kitty.store(on, Ordering::SeqCst);
        }
        let keep = window.len().saturating_sub(16);
        *tail = window.split_off(keep);
    }

    fn ctrl_c(&self) -> &'static [u8] {
        if self.kitty.load(Ordering::SeqCst) { b"\x1b[99;5u" } else { b"\x03" }
    }
}

/// The last kitty keyboard switch in `bytes`: `CSI > flags u` or `CSI = flags u` turns it on
/// (when flags is not 0), `CSI < u` turns it off.
fn kitty_switch(bytes: &[u8]) -> Option<bool> {
    let mut last = None;
    for start in 0..bytes.len() {
        let Some(rest) = bytes[start..].strip_prefix(b"\x1b[") else { continue };
        let Some((&marker, rest)) = rest.split_first() else { continue };
        if !matches!(marker, b'>' | b'=' | b'<') {
            continue;
        }
        let digits = rest.iter().take_while(|b| b.is_ascii_digit() || **b == b';').count();
        if rest.get(digits) != Some(&b'u') {
            continue;
        }
        let flags: u32 = std::str::from_utf8(&rest[..digits]).ok().and_then(|d| d.split(';').next()?.parse().ok()).unwrap_or(0);
        last = Some(marker != b'<' && flags != 0);
    }
    last
}

/// Clears the input, pastes the text and presses Enter.
fn type_text(pty: &Mutex<File>, keys: &KeyMode, text: &str) {
    let _ = pty.lock().expect("pty writer").write_all(keys.ctrl_c());
    thread::sleep(SUBMIT_DELAY);
    let pasted = format!("\x1b[200~{}\x1b[201~", text.replace("\r\n", "\n").replace("\x1b", ""));
    let _ = pty.lock().expect("pty writer").write_all(pasted.as_bytes());
    thread::sleep(SUBMIT_DELAY);
    let _ = pty.lock().expect("pty writer").write_all(b"\r");
}

fn exit_code(status: std::process::ExitStatus) -> ExitCode {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitCode::from(code as u8),
        (None, Some(signal)) => ExitCode::from(128 + signal as u8),
        _ => ExitCode::FAILURE,
    }
}

fn termios(fd: i32) -> anyhow::Result<libc::termios> {
    // SAFETY: termios is plain data and tcgetattr fills it.
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut t) } < 0 {
        anyhow::bail!("cannot read terminal settings: {}", std::io::Error::last_os_error());
    }
    Ok(t)
}

fn set_raw(fd: i32, saved: &libc::termios) -> anyhow::Result<()> {
    let mut raw = *saved;
    // SAFETY: cfmakeraw only edits the struct; tcsetattr reads it.
    unsafe { libc::cfmakeraw(&mut raw) };
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } < 0 {
        anyhow::bail!("cannot switch the terminal to raw mode: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

fn restore(fd: i32, saved: &libc::termios) {
    // SAFETY: tcsetattr reads a termios we got from tcgetattr.
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, saved) };
}

fn window_size(fd: i32) -> libc::winsize {
    // SAFETY: winsize is plain data and TIOCGWINSZ fills it.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    unsafe { libc::ioctl(fd, libc::TIOCGWINSZ as _, &mut ws) };
    ws
}

/// A pty with the user's terminal settings and size. The master is close-on-exec.
fn open_pty(settings: &libc::termios, mut size: libc::winsize) -> anyhow::Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave) = (0, 0);
    let mut settings = *settings;
    // SAFETY: openpty writes two fds and reads the termios and winsize we pass.
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), &mut settings, &mut size) } < 0 {
        anyhow::bail!("cannot open a pseudo-terminal: {}", std::io::Error::last_os_error());
    }
    // SAFETY: both fds were just returned by openpty and are owned by nobody else.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // SAFETY: setting FD_CLOEXEC on a valid fd.
    unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    Ok((master, slave))
}

fn random_id() -> anyhow::Result<String> {
    let mut bytes = [0u8; 12];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_kitty_keyboard_switches() {
        let cases: [(&[u8], Option<bool>); 6] = [
            (b"plain text", None),
            (b"\x1b[>5u", Some(true)),
            (b"\x1b[>5u ... \x1b[<u", Some(false)),
            (b"\x1b[=1u", Some(true)),
            (b"\x1b[=0u", Some(false)),
            (b"\x1b[?u", None),
        ];
        for (bytes, expected) in cases {
            assert_eq!(kitty_switch(bytes), expected, "{}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn ctrl_c_follows_the_mode_across_split_reads() {
        let keys = KeyMode::default();
        assert_eq!(keys.ctrl_c(), b"\x03");
        keys.observe(b"hello \x1b[>");
        keys.observe(b"5u more output");
        assert_eq!(keys.ctrl_c(), b"\x1b[99;5u");
        keys.observe(b"\x1b[<u");
        assert_eq!(keys.ctrl_c(), b"\x03");
    }
}
