//! A Win32 job object that ends its processes when it is closed: the
//! agent's terminal sessions put their program in one, so ending a
//! session, or the agent ending for any reason (a crash included, as the
//! system closes the agent's handles), leaves none of the program's
//! processes behind, also those that outlived their parent, which
//! `taskkill /T` cannot find. The handle is closed by [`KillOnCloseJob`]'s
//! `Drop`.
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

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
    /// A new job with process `pid` in it. What the process starts from
    /// then on is in the job too.
    pub fn for_process(pid: u32) -> std::io::Result<Self> {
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
