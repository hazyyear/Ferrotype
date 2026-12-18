//! What the processor looks like, for splitting work: Apple Silicon (and other hybrid chips) mix fast
//! performance cores with slower efficiency cores, and work split into one equal task per thread then waits
//! for the slowest core.

/// Cores of each kind on this Mac: (fast, efficiency). The system numbers its kinds from the fastest; the last
/// is the efficiency cores and every kind before it counts as fast (M1 to M4 have two kinds, later chips can
/// have three, with "super" cores ahead of the performance cores). None where the system doesn't say (not
/// macOS, or a Mac with one kind of core).
pub fn core_kinds() -> Option<(usize, usize)> {
    #[cfg(target_os = "macos")]
    {
        let levels = mac::sysctl("hw.nperflevels")?;
        if levels < 2 {
            return None;
        }
        let count = |l: usize| mac::sysctl(&format!("hw.perflevel{l}.logicalcpu"));
        let fast = (0..levels - 1).map(count).sum::<Option<usize>>()?;
        return Some((fast, count(levels - 1)?));
    }
    #[allow(unreachable_code)]
    None
}

/// How many tasks to cut a stage into for each worker thread, where each task costs a little extra to start
/// (`detail_rows` works through two bands above its own first). One per thread where all cores run at the same
/// speed. Where some are efficiency cores, which take two to three times as long over the same task, smaller
/// tasks let the performance cores take over the rest instead of waiting.
pub fn tasks_per_thread() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        if let Some(n) = std::env::var("FERROTYPE_TASKS_PER_THREAD").ok().and_then(|v| v.parse().ok()) {
            return usize::max(n, 1);
        }
        if core_kinds().is_some() { 3 } else { 1 }
    })
}

/// Sets up the worker threads for the whole app. On macOS they ask for the "user-initiated" quality of
/// service, which the system schedules on the performance cores first (threads without one get "default",
/// which macOS moves to the efficiency cores sooner when the Mac is busy).
pub fn start_workers() {
    let b = rayon::ThreadPoolBuilder::new();
    #[cfg(target_os = "macos")]
    let b = b.start_handler(|_| mac::user_initiated());
    // Fails only if the pool was already made, which leaves rayon's own.
    let _ = b.build_global();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CString, c_char, c_int, c_void};

    unsafe extern "C" {
        fn sysctlbyname(name: *const c_char, oldp: *mut c_void, oldlenp: *mut usize, newp: *mut c_void, newlen: usize) -> c_int;
        fn pthread_set_qos_class_self_np(qos: u32, relative_priority: c_int) -> c_int;
    }

    /// QOS_CLASS_USER_INITIATED from <sys/qos.h>.
    const QOS_CLASS_USER_INITIATED: u32 = 0x19;

    pub fn sysctl(name: &str) -> Option<usize> {
        let name = CString::new(name).ok()?;
        let mut v: i32 = 0;
        let mut len = std::mem::size_of::<i32>();
        // SAFETY: `v` and `len` describe a writable 4-byte buffer; nothing is written to the system.
        let r = unsafe { sysctlbyname(name.as_ptr(), (&mut v as *mut i32).cast(), &mut len, std::ptr::null_mut(), 0) };
        (r == 0 && len == 4 && v > 0).then_some(v as usize)
    }

    pub fn user_initiated() {
        // SAFETY: changes only the calling thread's scheduling class.
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn core_kinds_are_sane() {
        if let Some((p, e)) = super::core_kinds() {
            assert!(p >= 1 && e >= 1, "{p} {e}");
            assert!(p + e <= std::thread::available_parallelism().map(|n| n.get()).unwrap_or(usize::MAX));
        }
        assert!(super::tasks_per_thread() >= 1);
    }
}
