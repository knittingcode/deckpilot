//! The Win32 calls of Close Application, the only `unsafe` code of this
//! crate:
//!
//! - [`close_windows`]: `WM_CLOSE` to a process's visible, unowned
//!   top-level windows (what clicking their close button does), while a
//!   handle whose executable was checked pins the process id;
//! - [`terminate`]: `TerminateProcess`, on a handle whose executable is
//!   checked first, so a reused process id is never ended;
//! - [`aumid_of`]: a packaged application's `AppUserModelID`;
//! - [`session_of`]: the login session of a process;
//! - [`elevated`]: whether this process runs elevated;
//! - [`keep_std_handles_from_children`]: this process's standard output
//!   and error are no longer inherited by every program it starts;
//! - [`pass_ctrl_c_to_children`]: the programs this process starts act on
//!   Ctrl+C again, even if it was started to ignore it;
//! - [`load_dlls_from_app_and_system_only`]: a DLL loaded by name comes
//!   from the program's folder or System32, never `PATH` or the current
//!   folder.
//!
//! Every handle is closed by [`Handle`]'s `Drop`.
#![allow(unsafe_code)]

use std::path::PathBuf;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, HANDLE_FLAG_INHERIT, HWND, INVALID_HANDLE_VALUE, LPARAM,
    SetHandleInformation,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
    TerminateProcess,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    WM_CLOSE,
};

use crate::process::ProcessInfo;
use crate::{AppError, codes};

/// An open process handle, closed when dropped.
struct Handle(HANDLE);

impl Handle {
    fn open(pid: u32, access: u32) -> Option<Self> {
        // SAFETY: OpenProcess takes plain values and returns a handle or
        // null; a null handle is never wrapped.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        (!handle.is_null()).then_some(Self(handle))
    }

    /// The process's executable (`QueryFullProcessImageNameW`).
    fn image(&self) -> Option<PathBuf> {
        let mut buffer = vec![0u16; 32_768];
        let mut size = u32::try_from(buffer.len()).ok()?;
        // SAFETY: the buffer holds `size` UTF-16 units and outlives the
        // call; the function writes at most that many and updates `size`.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                self.0,
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &raw mut size,
            )
        };
        if ok == 0 {
            return None;
        }
        buffer.truncate(size as usize);
        Some(PathBuf::from(String::from_utf16_lossy(&buffer)))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess and is closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// The login session of process `pid`.
pub fn session_of(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: `session` is a valid place for the result.
    let ok = unsafe { ProcessIdToSessionId(pid, &raw mut session) };
    (ok != 0).then_some(session)
}

/// The `AppUserModelID` of a packaged application's process; `None` for
/// any other process.
pub fn aumid_of(pid: u32) -> Option<String> {
    let handle = Handle::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buffer = vec![0u16; 512];
    let mut length = u32::try_from(buffer.len()).ok()?;
    // SAFETY: the buffer holds `length` UTF-16 units and outlives the call;
    // the function writes at most that many, including the terminator.
    let status =
        unsafe { GetApplicationUserModelId(handle.0, &raw mut length, buffer.as_mut_ptr()) };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}

struct Search {
    pid: u32,
    windows: Vec<HWND>,
}

unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> i32 {
    // SAFETY: `data` is the `Search` that `close_windows` passed and that
    // outlives the enumeration; the callback runs on the calling thread.
    let search = unsafe { &mut *(data as *mut Search) };
    let mut owner_pid = 0u32;
    // SAFETY: `window` is the window being enumerated; `owner_pid` is a
    // valid place for the result.
    unsafe { GetWindowThreadProcessId(window, &raw mut owner_pid) };
    if owner_pid == search.pid {
        // SAFETY: plain queries of the enumerated window.
        let visible = unsafe { IsWindowVisible(window) } != 0;
        let unowned = unsafe { GetWindow(window, GW_OWNER) }.is_null();
        if visible && unowned {
            search.windows.push(window);
        }
    }
    1
}

/// This process runs elevated (as an administrator with UAC's full
/// token); `false` when that cannot be read.
pub fn elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process needs no closing; `token`
    // is a valid place for the opened token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return false;
    }
    let token = Handle(token);
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut length = 0u32;
    let size = u32::try_from(std::mem::size_of::<TOKEN_ELEVATION>()).unwrap_or(4);
    // SAFETY: `elevation` is a TOKEN_ELEVATION of `size` bytes that
    // outlives the call.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            (&raw mut elevation).cast(),
            size,
            &raw mut length,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Posts `WM_CLOSE` to the visible, unowned top-level windows of
/// `process`. A handle to it is opened first and its executable checked,
/// and it stays open while the windows are found and asked, so the process
/// id cannot be given to another program meanwhile. `Ok(false)` when it
/// has no window (only force can end it) or is no longer that program.
pub fn close_windows(process: &ProcessInfo) -> Result<bool, AppError> {
    let pid = process.pid;
    let Some(pinned) = Handle::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return Ok(false);
    };
    let same = match (pinned.image(), &process.exe) {
        (Some(image), Some(exe)) => crate::process::same_file(&image, exe),
        _ => false,
    };
    if !same {
        return Ok(false);
    }
    let mut search = Search {
        pid,
        windows: Vec::new(),
    };
    // SAFETY: the callback only reads windows and writes to `search`,
    // which lives until EnumWindows returns.
    unsafe { EnumWindows(Some(collect), (&raw mut search) as LPARAM) };
    let mut posted = 0;
    for window in &search.windows {
        // SAFETY: posting a message to a window handle is always allowed;
        // a window that closed meanwhile makes the call fail harmlessly.
        if unsafe { PostMessageW(*window, WM_CLOSE, 0, 0) } != 0 {
            posted += 1;
        }
    }
    drop(pinned);
    if search.windows.is_empty() {
        Ok(false)
    } else if posted == 0 {
        Err(AppError::new(
            codes::CLOSE_FAILED,
            format!("the windows of process {pid} could not be asked to close"),
        ))
    } else {
        Ok(true)
    }
}

/// Ends `process` with `TerminateProcess`, after checking on the same
/// handle that it still runs the matched executable.
pub fn terminate(process: &ProcessInfo) -> Result<(), AppError> {
    let Some(handle) = Handle::open(
        process.pid,
        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
    ) else {
        return Err(AppError::new(
            codes::CLOSE_FAILED,
            format!("process {} could not be opened to end it", process.pid),
        ));
    };
    let same = match (handle.image(), &process.exe) {
        (Some(image), Some(exe)) => crate::process::same_file(&image, exe),
        _ => false,
    };
    if !same {
        // Gone, and its id reused by another program: nothing to end.
        return Ok(());
    }
    // SAFETY: the handle is open with PROCESS_TERMINATE.
    if unsafe { TerminateProcess(handle.0, 1) } == 0 {
        return Err(AppError::new(
            codes::CLOSE_FAILED,
            format!("process {} could not be ended", process.pid),
        ));
    }
    Ok(())
}

/// Clears the inherit flag of this process's standard output and error
/// handles. `std::process::Command` starts programs with handle
/// inheritance on, so every program a process starts gets each of its
/// inheritable handles, whatever that program's own standard streams are.
/// The agent calls this when the configuration app gave it a log file as
/// its output (`--quiet-stderr`): programs launched from a key must not
/// hold that file open. A program started with `Stdio::inherit()` still
/// gets the streams: the standard library passes it a new inheritable
/// duplicate.
pub fn keep_std_handles_from_children() {
    for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle only reads this process's table of standard
        // handles; the handle it returns is not closed here.
        let handle = unsafe { GetStdHandle(id) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: the handle is this process's own and open; only its
        // inherit flag changes. A failure leaves it as it was.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Clears this process's "ignore Ctrl+C" attribute
/// (`SetConsoleCtrlHandler(NULL, FALSE)`), which every program it starts
/// afterwards inherits. A process started with `CREATE_NEW_PROCESS_GROUP`
/// has it set, as the agent has when the app or the launcher starts it,
/// and so may a process whose parent had it (CI: the agent's tests in some
/// jobs). With it, a terminal session's program ignores the Ctrl+C its
/// pseudo console sends. Only `CTRL_C_EVENT` is affected (not Ctrl+Break,
/// close, logoff or shutdown). The agent the app starts has no console of
/// its own, so it receives no Ctrl+C because of this; one run in a console
/// (development, tests) ends on Ctrl+C there, as a foreground program
/// does. Returns whether the call succeeded.
pub fn pass_ctrl_c_to_children() -> bool {
    // SAFETY: no handler routine is passed; only this process's attribute
    // changes.
    unsafe { SetConsoleCtrlHandler(None, 0) != 0 }
}

/// Makes every DLL this process loads by name come from the program's own
/// folder or System32 (`SetDefaultDllDirectories`), never from `PATH`,
/// the current folder or another user-writable place: `portable-pty`
/// loads `conpty.dll` by name for the first terminal session, and a
/// `conpty.dll` planted in a `PATH` folder would otherwise run inside the
/// agent. Called once, first thing, by the agent. Returns whether the call
/// succeeded.
///
/// It applies to every DLL the agent loads by name, also the dependencies
/// of one loaded by its full path: a shell icon handler (COM, for app
/// icons) whose private DLLs sit next to it, not in System32, would not
/// load, and that program's icon would be missing. Nothing else the agent
/// loads depends on the search order.
pub fn load_dlls_from_app_and_system_only() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: plain flags; only this process's DLL search order changes.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
            != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_session_and_no_aumid() {
        let me = std::process::id();
        assert!(session_of(me).is_some());
        assert_eq!(aumid_of(me), None);
        let image = Handle::open(me, PROCESS_QUERY_LIMITED_INFORMATION)
            .and_then(|h| h.image())
            .unwrap();
        assert!(crate::process::same_file(
            &image,
            &std::env::current_exe().unwrap()
        ));
        // Whatever the runner's account, the answer is read without failing.
        let _ = elevated();
    }
}
