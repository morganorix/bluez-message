//! Protection of the process memory, which holds SMS in clear.

/// Forbids core dumps of this process and the reading of its memory by other processes of the same
/// account (`ptrace`, `/proc/<pid>/mem`): a crash cannot write the SMS held in memory to disk, even
/// where core dumps are enabled (systemd-coredump). Called first in `main`; reset by `exec`, so a
/// restarted daemon calls it again. A failure is logged, never fatal.
pub fn forbid_core_dumps() {
    // SAFETY: PR_SET_DUMPABLE takes an integer and no pointer; it only changes a flag of this process.
    let result = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    if result != 0 {
        tracing::warn!("core dumps not disabled: {}", std::io::Error::last_os_error());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn process_no_longer_dumpable() {
        super::forbid_core_dumps();
        // SAFETY: PR_GET_DUMPABLE takes no argument and returns the flag.
        let dumpable = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
        assert_eq!(dumpable, 0);
    }
}
