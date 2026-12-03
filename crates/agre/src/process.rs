//! Process ancestry: tells whether a hook belongs to the agent that `agre run` started, and not to
//! another agent that one launched (a `claude -p` from its Bash tool inherits the same env).

/// The parent pid and short name of a process.
struct Proc {
    ppid: i32,
    name: String,
}

#[cfg(target_os = "macos")]
fn info(pid: i32) -> Option<Proc> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: proc_bsdinfo is plain data; proc_pidinfo writes at most `size` bytes into it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if written != size {
        return None;
    }
    // SAFETY: pbi_comm is NUL-terminated within its fixed-size buffer.
    let name = unsafe { std::ffi::CStr::from_ptr(info.pbi_comm.as_ptr()) }.to_string_lossy().into_owned();
    Some(Proc { ppid: info.pbi_ppid as i32, name })
}

#[cfg(not(target_os = "macos"))]
fn info(pid: i32) -> Option<Proc> {
    // "pid (comm) state ppid ...", where comm may contain spaces and parentheses.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (head, tail) = stat.rsplit_once(')')?;
    let name = head.split_once('(')?.1.to_owned();
    let ppid = tail.split_whitespace().nth(1)?.parse().ok()?;
    Some(Proc { ppid, name })
}

fn is_shell(name: &str) -> bool {
    let name = name.trim_start_matches('-');
    let name = name.rsplit('/').next().unwrap_or(name);
    matches!(name, "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh")
}

/// True when the agent running this hook is `run_pid`, or a launcher's direct child of it.
/// The agent is the nearest ancestor that is not a shell.
pub fn belongs_to_run(run_pid: i32) -> bool {
    // SAFETY: getppid has no preconditions and cannot fail.
    let mut pid = unsafe { libc::getppid() };
    for _ in 0..4 {
        let Some(proc) = info(pid) else { return false };
        if !is_shell(&proc.name) {
            return pid == run_pid || proc.ppid == run_pid;
        }
        pid = proc.ppid;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells() {
        for (name, shell) in [("sh", true), ("-bash", true), ("/bin/zsh", true), ("claude", false), ("node", false), ("codex", false)] {
            assert_eq!(is_shell(name), shell, "{name}");
        }
    }

    #[test]
    fn reads_this_process() {
        let me = info(std::process::id() as i32).expect("own process info");
        // SAFETY: getppid has no preconditions and cannot fail.
        assert_eq!(me.ppid, unsafe { libc::getppid() });
        assert!(!me.name.is_empty());
    }
}
