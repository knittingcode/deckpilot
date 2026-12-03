//! A Win32 job object that ends its processes when it is closed: the
//! agent's terminal sessions put their program in one, so ending a
//! session, or the agent ending for any reason (a crash included, as the
//! system closes the agent's handles), leaves none of the program's
//! processes behind, also those that outlived their parent, which
//! `taskkill /T` cannot find. The handle is closed by [`KillOnCloseJob`]'s
//! `Drop`.
//!
//! Workflow commands (Run Command) run in a [`JobTree`]: the program starts
//! suspended, is put in its job and only then runs, so nothing it starts
//! can be outside the job.
#![allow(unsafe_code)]

use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::{Mutex, PoisonError};

use deckpilot_core::process::{ProcessTree, TreeState};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, GetProcessIdOfThread, OpenProcess, OpenThread, PROCESS_SET_QUOTA,
    PROCESS_TERMINATE, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

/// A job whose processes end when it is closed (`KILL_ON_JOB_CLOSE`).
#[derive(Debug)]
pub struct KillOnCloseJob(HANDLE);

// SAFETY: the handle is a kernel object handle owned by this value only;
// the job functions used with it may be called from any thread.
unsafe impl Send for KillOnCloseJob {}
// SAFETY: as above; `&self` methods only pass the handle to thread-safe
// kernel calls.
unsafe impl Sync for KillOnCloseJob {}

impl KillOnCloseJob {
    /// A new, empty job. No breakaway is allowed: what a process in it
    /// starts is in it too.
    pub fn new() -> std::io::Result<Self> {
        // SAFETY: no name and default security; returns a handle or null.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self(handle);
        // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a
        // valid value (no limits); only the flag is set below.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
            .map_err(|_| std::io::Error::other("job information too large"))?;
        // SAFETY: `info` is the structure the class names, `size` its size,
        // and it outlives the call.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    /// A new job with process `pid` in it. What the process starts from
    /// then on is in the job too.
    pub fn for_process(pid: u32) -> std::io::Result<Self> {
        let job = Self::new()?;
        // SAFETY: OpenProcess takes plain values and returns a handle or
        // null, which is checked.
        let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
        if process.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: both handles are open; the process handle is closed once,
        // right after.
        let ok = unsafe { AssignProcessToJobObject(job.0, process) };
        let error = std::io::Error::last_os_error();
        // SAFETY: the process handle came from OpenProcess above.
        unsafe { CloseHandle(process) };
        if ok == 0 {
            return Err(error);
        }
        Ok(job)
    }

    /// Puts `child` in the job, by the process handle the `Child` holds
    /// (never by its id, which could name another process).
    pub fn assign(&self, child: &Child) -> std::io::Result<()> {
        // SAFETY: both handles are open: the job's while `self` lives, the
        // process's while `child` lives (it has all access rights).
        let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle().cast()) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// Ends every process in the job now.
    pub fn terminate(&self) {
        // SAFETY: the handle is open while `self` lives.
        unsafe { TerminateJobObject(self.0, 1) };
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateJobObjectW and is closed once;
        // closing it ends what is still in the job.
        unsafe { CloseHandle(self.0) };
    }
}

/// Resumes the threads of process `pid`, which was started suspended (it
/// has one thread). The caller holds the process's handle, so `pid` is
/// that process; each thread is checked to belong to it after it is
/// opened, so a thread id reused meanwhile is never resumed.
fn resume_suspended(pid: u32) -> std::io::Result<()> {
    // SAFETY: plain values; returns a handle or INVALID_HANDLE_VALUE.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let mut resumed = 0usize;
    let mut failure = None;
    // SAFETY: an all-zero THREADENTRY32 is valid; dwSize is set before use.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(std::mem::size_of::<THREADENTRY32>()).unwrap_or(u32::MAX);
    // SAFETY: the snapshot is open and `entry` is a sized THREADENTRY32.
    let mut more = unsafe { Thread32First(snapshot, &raw mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            match resume_thread(pid, entry.th32ThreadID) {
                Ok(()) => resumed += 1,
                Err(error) => failure = Some(error),
            }
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot, &raw mut entry) } != 0;
    }
    // SAFETY: the snapshot handle is closed once.
    unsafe { CloseHandle(snapshot) };
    match (failure, resumed) {
        (Some(error), _) => Err(error),
        (None, 0) => Err(std::io::Error::other("the program's thread was not found")),
        (None, _) => Ok(()),
    }
}

/// Resumes thread `tid` once, when it belongs to process `pid`.
fn resume_thread(pid: u32, tid: u32) -> std::io::Result<()> {
    // SAFETY: plain values; returns a handle or null, which is checked.
    let thread = unsafe {
        OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            tid,
        )
    };
    if thread.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the thread handle is open until it is closed below.
    let owner = unsafe { GetProcessIdOfThread(thread) };
    let result = if owner == pid {
        // SAFETY: the handle is open and has THREAD_SUSPEND_RESUME.
        if unsafe { ResumeThread(thread) } == u32::MAX {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    } else {
        Err(std::io::Error::other(
            "the thread belongs to another process",
        ))
    };
    // SAFETY: the handle came from OpenThread above and is closed once.
    unsafe { CloseHandle(thread) };
    result
}

/// A [`ProcessTree`] that is a [`KillOnCloseJob`]: the program starts
/// suspended (`CREATE_SUSPENDED`), is assigned to a new job and only then
/// resumed, so it and everything it starts — also a process whose parent
/// already exited — is in the job. Ending the tree ends the job;
/// releasing it closes the job, which ends what is left.
#[derive(Debug, Default)]
pub struct JobTree(Mutex<TreeState<KillOnCloseJob>>);

impl JobTree {
    fn state(&self) -> std::sync::MutexGuard<'_, TreeState<KillOnCloseJob>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ProcessTree for JobTree {
    /// Sets the creation flags to `CREATE_SUSPENDED` (replacing any set
    /// before: std's `creation_flags` does not add to them).
    fn prepare(&self, command: &mut Command) -> std::io::Result<()> {
        command.creation_flags(CREATE_SUSPENDED);
        self.state().open()
    }

    fn adopt(&self, child: &Child) -> std::io::Result<()> {
        let mut state = self.state();
        if !matches!(*state, TreeState::Empty) {
            return Err(std::io::Error::other("the program's tree was ended"));
        }
        let job = KillOnCloseJob::new()?;
        job.assign(child)?;
        state.adopt(job)?;
        // In the job: the program may run now. When it cannot be resumed,
        // the caller ends it (and releasing the tree closes the job).
        resume_suspended(child.id())
    }

    fn end(&self, force: bool) {
        if let Some(job) = self.state().held(force) {
            job.terminate();
        }
    }

    fn release(&self) {
        drop(self.state().release());
    }
}
