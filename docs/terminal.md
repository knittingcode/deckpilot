# Interactive terminal sessions

A Stream Deck key runs `bonprix start`; the program logs, asks
`Type TAK to continue:`, the user types `TAK` in DeckPilot and the same
process continues. This page describes how: the agent's terminal sessions,
IPC protocol 23 (capability `terminal`), and the `terminal.run` action of
the `terminal` module.

The agent runs the sessions; the configuration app's **Terminals** page
(the `terminal` module's page) shows them and sends what the user types.
Plugins cannot start sessions (see [Not yet](#not-yet)).

## The Terminals page

`apps/desktop/src/modules/terminal`: a list of the sessions the agent keeps
(newest first, with how each started and ended) and the chosen one in a
terminal widget (xterm.js 6, `@xterm/xterm`, MIT, with `@xterm/addon-fit`).

- The page attaches to the session on screen and detaches when it goes
  (another session, another page, a closed window, a reload: `beforeunload`);
  the program runs on.
  Coming back attaches again and shows what the session kept.
- What the user types goes to the program in order (input that arrives
  while a request is under way goes with the next one); the widget's size
  follows the page (`resizeTerminal`).
- **Interrupt (Ctrl+C)**, **Stop** (after a confirmation; the program and
  what it started) and, once ended, **Remove**.
- **Hidden input**: a password field under the terminal. Its text goes to
  the program followed by Enter (`terminalSecureInput`), the field is
  cleared at once, and it is never shown in the widget. When the program
  reads with echo off (a password prompt), the page says it waits for hidden
  input; when the agent refuses because the program shows typing, the page
  says why.
- **New session**: program, arguments (one per line), working folder and
  title, started with `startTerminal`. When the program is not an allowed
  executable (`terminal.notAllowed`), the dialog asks the agent which file
  it is (`resolveTerminalProgram`) and offers **Allow and start**: the
  user's explicit consent adds exactly that file to the allowed executables
  (Settings › Modules › Terminal) and starts it. For a program that never
  runs (`terminal.denied`) it says so and offers nothing.
- On Windows, while terminal sessions are off there (below, "Windows:
  off until the physical Windows 11 checks"), the module is unsupported,
  so the page is not in the rail; reached anyway, it says so and offers no
  New session.
- On Windows the agent refuses hidden input (it cannot tell whether the
  program would show it), and the page says to type into the terminal.
- A session a key starts (`terminal.run`) is chosen on the page if it is
  open, and a notification with **Open** says so on any other page.
- The widget opens no links: its `linkHandler` does nothing (xterm's
  default, used when it is `null`, asks and then opens the link), and the
  page listens to no title or bell; the agent has already removed the sequences that could
  reach outside it.

In the backend (`src-tauri/src/commands/terminal.rs`) one connection, the
*viewer*, carries the page's requests and the output of the attached
sessions (`agent-terminal` events to the main window); when it ends,
`agent-terminal-closed` makes the page attach again. `terminalsChanged`
reaches the page as `agent-terminals`. A secret arrives in the backend as
`SecureText` and is wiped once sent; the webview's own copy of what was
typed is the field's value, cleared on send.

**Windows: off until the physical Windows 11 checks.** The ConPTY
implementation described in this document is in the code and the
Windows CI runs its tests, but **terminal sessions are off on Windows in
every shipped build**. One constant decides it,
`WINDOWS_SESSIONS_RELEASED` in `modules/terminal/src/lib.rs` (read
through `deckpilot_modules::terminal::WINDOWS_SESSIONS`), and it is
`false`. While it is:

- the agent refuses every start on Windows, from the app, from keys
  (`terminal.run`) and from Interactive Terminal steps, before it opens a
  pseudo console (`terminal.unavailable`, "terminal sessions are not
  available on Windows yet"; the step fails with `terminal-unsupported`),
  exactly as 0.19.1 and 0.20.0 did;
- the `terminal` module declares macOS and Linux only, so the app shows it
  as unavailable and offers no Interactive Terminal step;
- the agent does not restrict its DLL search order nor clear its "ignore
  Ctrl+C" attribute (below, "Windows: what the agent does at start"),
  and an allowed program of a workflow's Run Command starts by the path
  it resolved to, not as its canonical file: nothing loads `conpty.dll`,
  and the Windows agent behaves as 0.20.0's, except that Run Command now
  also refuses a program whose name ends in a dot or a space and tells
  a batch file by the file it resolves to (below, "What runs").

It is not a setting, an environment variable or a command-line option:
nothing in a shipped build turns sessions on. The test-only cargo feature
`windows-terminal-sessions-tests` turns them on in a **debug** build, so
that the Windows CI runs `apps/agent/tests/terminal.rs` against ConPTY;
an optimized (release) build with that feature does not compile.

**Enabling them is one reviewed line**, `WINDOWS_SESSIONS_RELEASED`
from `false` to `true`, and only after the owner has passed every check of
[release-validation.md §4f](release-validation.md#4f-checks-for-windows-terminal-sessions-not-enabled)
on a physical Windows 11 computer with the release-candidate packages
built with it. CI results alone never enable it.

## Sessions belong to the agent

A session is a program the agent started in a pseudo terminal: a PTY on
macOS and Linux, a ConPTY on Windows (the `portable-pty` crate of the
wezterm project, MIT). The agent owns it (`apps/agent/src/terminal`):

- A window only **attaches** to a session. Hiding, closing or reopening the
  window, or the app's connection ending, never stops the program, and a
  window that attaches later gets what the session kept.
- A session ends when its program exits (with its code or, on Unix, the
  signal that ended it), when the user stops it (**Stop** in Terminals, `terminateTerminal`: `SIGHUP` to
  the program's process group, `SIGKILL` 2 s later; on Windows the
  program's job object is ended, see below), or when the agent stops, which
  ends every session (waiting up to 3 s). An ended session stays listed, with how
  it ended, until it is closed or room is needed.
- At most 8 sessions run at once; at most 32 are kept, and the oldest ended
  one is forgotten to make room.
- **Interrupt** is Ctrl+C typed into the terminal (`0x03`): the terminal
  turns it into `SIGINT` for the foreground program (Unix) or a Ctrl+C
  event (ConPTY), as in any terminal; a program in raw mode receives it as
  a key. On Windows a program ignores that Ctrl+C event if it inherited
  the "ignore Ctrl+C" attribute (`ConsoleFlags` bit 0 of its process
  parameters), which a process started with `CREATE_NEW_PROCESS_GROUP`
  has and passes on, as the agent the app and the launcher start does.
  So the agent clears its own attribute
  (`SetConsoleCtrlHandler(NULL, FALSE)`) before it starts a session's
  program; without that, Windows PowerShell in CI never ended on
  Interrupt (its `ConsoleFlags` were 7, with the reset 6). Windows
  PowerShell also does not act on Ctrl+C while it is still looking for the
  module of a command it runs (the first use of a cmdlet, which took 12 to
  43 s in CI before sessions kept `PSModulePath`).

Per session the agent runs three threads: the reader (output, filtered and
kept), the writer (input, so a program that does not read never blocks a
request) and the waiter (exit). After the program exits the waiter lets the
reader take the last output (on Unix until every process holding the
terminal closed it, at most 2 s, then what the program left running in its
process group is killed, also what ignores `SIGHUP` and no longer holds
the terminal; this happens before the program is reaped, while its zombie
keeps the group's id from being reused, [#707](https://github.com/knittingcode/deckpilot/issues/707);
when a process outside the group still holds the terminal, the terminal is
closed after 2 s more, and the exit is recorded at most 6 s after the
program exited; on Windows after closing the pseudo console,
which ConPTY needs to end its output) and only then records the exit, so a
window always receives the whole output before the exit.

What ends with a session, and what may not:

- **Windows, the console host's cursor query**: portable-pty creates the
  pseudo console with `PSEUDOCONSOLE_INHERIT_CURSOR`, so before it shows
  anything the console host asks where the cursor is (`CSI 6 n`) and waits
  for the answer. The agent answers it (row 1, column 1) and takes that
  query out of the output, so a terminal widget replaying the output never
  answers it a second time into the program. Without the answer no session
  printed anything or ended (the first CI run, before Windows was turned
  off). Only the first query is
  answered, with a constant, into the program's input, before anything
  the user typed. The query is looked for in the first 256 bytes of output
  only (ConPTY sends it first) and is found also when it arrives split
  across reads (the end of a read that may begin it is held back until
  the next one): the console host answers the queries of the program
  itself from its own screen, and a later query that does reach the output
  passes like any other sequence (an attached widget answers it, as any
  terminal would; with none attached, nothing does). The pseudo console is
  closed on a thread of its own: if `ClosePseudoConsole` blocks (older
  Windows versions wait for the console host), that thread and the pipes
  it holds wait with it, never the session; the program itself has ended
  by then, and the job object ends anything it left.
- **Windows**: the program runs in a job object that ends its processes
  when it is closed (`KILL_ON_JOB_CLOSE`, `deckpilot_apps::native_windows_job`).
  Stop ends the job; after an exit the job is closed, which ends what
  the program left running; and if the agent itself ends, crash included,
  the system closes the job and nothing is left behind. The program is put
  into the job just after it starts: `portable-pty` does not start it
  suspended, so a process it starts in that moment (`cmd /c start /b …` as
  its very first act) is not in the job and survives Stop and the
  end of the session. Closing that gap needs a suspended start, which
  `portable-pty` 0.9 does not offer (an open item, below;
  [#599](https://github.com/knittingcode/deckpilot/issues/599)). Without a job
  (it could not be created) Stop uses
  `%SystemRoot%\System32\taskkill.exe /T /F`.
- **Unix**: signals reach the program's process group (the program is a
  session leader, so the group is its id). A descendant that leaves the
  group (`setsid`, `setpgid`: daemons, a job-control shell's background
  jobs) is not reached by Stop or the after-exit kill; closing the
  terminal sends `SIGHUP` only to its foreground group. Such processes can
  outlive their session.

## What runs

A program and its arguments, never a command line: no shell parses
anything unless the user chose a shell (`/bin/sh`, `cmd.exe`,
`powershell.exe`) as the program, and listed it (below). The same rules hold
for a session the app starts and one a key starts (`terminal.run`)
(`apps/agent/src/terminal/policy.rs`):

- **Only allowed executables.** The user keeps the list of executables
  terminal sessions may run on this computer: Settings › Modules › Terminal,
  *Allowed executables* (`executableAllowList`, one absolute path per line,
  **empty by default**, machine-specific, never exported or imported). A
  program is compared as the file it is (links followed), so a link to a
  listed program counts as that program. Anything else is refused with
  `terminal.notAllowed`, and the audit log records the refusal.
  `resolveTerminalProgram` tells the app which file a program is, so it can
  offer to allow exactly that file; adding it to the list is the user's
  explicit consent.
- **Never**, whatever is listed (`terminal.denied`): programs that act as
  another user (privilege escalation: `sudo`, `sudoedit`, `su`, `doas`,
  `pkexec`, `runuser`, `run0`, `systemd-run`, `runas`, `gsudo`, `sudo-rs`,
  `pfexec`, `osascript`, `launchctl`, `psexec`, `paexec`, `nsudo`) and
  container runtimes, virtual machines and namespace tools (`docker`,
  `podman`, `nerdctl`, `containerd`, `ctr`, `crictl`, `colima`, `lima`,
  `wsl` and WSL's other launchers: `System32\bash.exe`, `ubuntu*.exe`,
  `debian.exe`, …; `lxc`, `incus`, `nsenter`,
  `unshare`, `chroot`, `qemu-*`, `vagrant`, … and the cluster tools
  `kubectl` and `oc`): the scripts bridge's lists
  (`deckpilot_core::script_grants::command_class`), checked against the
  name asked for, the path found and the file it is. A program that starts
  such a tool itself (a listed shell typing `sudo`) is not inspected: the
  list of executables is what the user vouches for.
- **Never** either: a program whose path (as found, or the file it is)
  holds a control character, such as a line break, or an invisible
  formatting character (`terminal.denied`); allowing it would add other
  lines to the allow-list or show the user another path than the one
  allowed.

- **The program** is an absolute path to an existing file, or a name looked
  up on the agent's `PATH` — the rule of `system.run-command`
  (`deckpilot_module_system::support::program`). On `PATH` it is the first
  file that can run, as a shell finds it: on macOS and Linux a file of
  that name without any execute permission bit is passed over. A relative path
  is refused. On Windows a batch file (`.bat`, `.cmd`) is refused, as
  starting one runs `cmd` with the arguments parsed again (and
  `portable-pty` quotes arguments by the C runtime's rules, which `cmd`
  does not follow); choose `cmd.exe` as the program and the file as an
  argument. It is told by the file the path resolves to, with the trailing
  dots and spaces Windows ignores taken off, and a program whose name ends
  in a dot or a space is refused outright: `deploy.bat.` would otherwise
  pass as having no extension and start `deploy.bat` (the bypass of
  CVE-2024-43402); this applies to Run Command too. Once sessions run on
  Windows (`WINDOWS_SESSIONS`), an allowed program starts as the file it
  is (its canonical path without the `\\?\` prefix), never as the
  spelling the start gave; until then it starts by the path it resolved
  to, as in 0.20.0. The agent's `PATH`
  is the one it was started with: an agent started at login on macOS may
  not have Homebrew's folders on it, so give such a program by its path.
- **The working folder** is an existing absolute folder, or the user's home
  folder.
- **The environment** is the agent's minimal one
  (`deckpilot_core::process::BASE_ENVIRONMENT`: `PATH`, `HOME`, the locale,
  the temporary folders and their Windows counterparts; no tokens or keys
  the agent happens to have), on Windows also `PSModulePath`,
  `TERM=xterm-256color` and `COLORTERM=truecolor`, then the entries the
  start adds. Without `PSModulePath`, Windows PowerShell searched for the
  module of the first cmdlet a session ran for 12 to 43 s in CI, and did
  not act on Ctrl+C until that search ended. A start may not
  set, in any case, the known names that load code into a program: the
  dynamic loader's `LD_*` and `DYLD_*`, and .NET's
  `COR_ENABLE_PROFILING`, `COR_PROFILER*`, `CORECLR_*`, `COMPLUS_*` and
  `DOTNET_*` (since .NET 5 `DOTNET_X` sets every runtime setting
  `COMPlus_X` does, such as `DOTNET_AltJitName` or `DOTNET_JitPath`, and
  there are `DOTNET_STARTUP_HOOKS` and `DOTNET_ADDITIONAL_DEPS`; Windows
  PowerShell and PowerShell are .NET programs), except the `dotnet`
  tool's own names that load no code (`DOTNET_ROOT`, `DOTNET_ROOT_*`,
  `DOTNET_CLI_*`, `DOTNET_NOLOGO`, `DOTNET_ENVIRONMENT`,
  `DOTNET_SKIP_FIRST_TIME_EXPERIENCE`); nor DeckPilot's own `DECKPILOT_*`
  (`terminal.invalidEnv`). The list is of known names, not a guarantee
  that nothing else a program reads can change what it runs; the
  environment a start adds comes only from the app.
- It runs as the user, like the agent: never with more privileges.

## Output and the escape filter

The contract with the app's terminal widget: the agent removes what
reaches outside the terminal (below); the widget (xterm.js in the app)
keeps its `windowOptions` off (its default), so the CSI window operations
and reports (`CSI … t`) that pass the filter neither move nor resize the
window nor report its title, opens no links, and its title and bell events
are not connected.

The reader removes the escape sequences that can reach outside a terminal
widget, with their content, before anything is kept or sent
(`apps/agent/src/terminal/filter.rs`): every OSC (`ESC ]`: clipboard
writes and reads with OSC 52, window and icon titles, hyperlinks with
OSC 8, notifications, the working folder, palette changes and queries),
DCS (`ESC P`: terminal queries and settings, images, pass-through), SOS,
PM and APC (`ESC X`, `ESC ^`, `ESC _`), also in their 8-bit forms (UTF-8
`C2 90`, `C2 98`, `C2 9D`, `C2 9E`, `C2 9F`). A string ends at BEL, ST, CAN,
SUB or the next `ESC`; one that never ends is dropped up to 64 KiB. The
filter keeps its state across reads, so a sequence split between two reads
is still removed. Colours, cursor movement, erasing and the other control
sequences pass: they only change what the terminal widget draws. Nothing a
program prints can set the clipboard, a title or open a link in the app.

A session keeps the last 1 MiB of filtered output (its scrollback), cut at
a line end where one is near, so memory stays bounded whatever a program
prints. Output is addressed by its offset since the session started; a
window that reads slower than a program writes misses only what was dropped
from the scrollback, and sees that from the offsets.

## Input, secure input and what is never kept

- `terminalInput` writes text (at most 16 KiB per request) as typed. The
  terminal echoes it as usual; the agent never logs or keeps input.
- `terminalSecureInput` is for passwords: the secret travels as
  `SecureText` (redacted from `Debug`, zeroized when dropped), is written
  to the program and nowhere else, and is wiped once written. What is
  zeroized is that final value: the IPC frame it arrived in and the JSON
  value the agent parsed first are freed, not wiped. On Unix the agent
  refuses it (`terminal.echoOn`) while the terminal echoes what is typed,
  so a program that would display a password cannot put it into the
  scrollback; a program that reads a password turns echo off first, and
  every output message says whether echo was on when it was read
  (`echo`), so the app can offer its secure field at a password prompt.
  The check comes right before the secret is queued for writing: a
  program that turns echo on again in between could still show it.
  ConPTY has no echo state, so on Windows the agent cannot tell (`echo` is
  absent) and **refuses** secure input (`terminal.echoUnknown`); a
  password is typed into the terminal there, as in any console.
- The agent's log names a session's id, program and how many arguments it
  got, how it ended and who stopped it; never an argument, input, or
  output. Scrollback lives in memory only and ends with the session or the
  agent: of a session only its audit records are written to disk.

## Audit log

Every start, refused start, interrupt, stop and exit is one JSON line in
`<log dir>/terminal-audit.jsonl` (`apps/agent/src/terminal/audit.rs`): the
time (`at`), the `event` (`started`, `refused`, `interrupted`,
`terminated`, `exited`), the `session`, who started it (`origin`: `app` or
`action`), the `executable`, the working folder (`cwd`), `startedAt`, and
for an exit `endedAt`, `code` or `signal` and whether it was stopped
(`terminated`); a refusal has its `reason`. Never the arguments, the input
(typed or secure), environment values or output. At 1 MiB the file moves
to `terminal-audit.1.jsonl` (one older file is kept).

## Run Command nodes of workflows

A workflow's Run Command node (`docs/workflow-graphs.md`) runs under the
same policy, in the agent (`apps/agent/src/service/commands.rs`):

1. Nothing runs while *Allow running commands* (Settings › System,
   `allowCommands`, this computer only) is off: `permission-commands-off`.
2. The program resolves as above; a denied class never runs and is never
   offered for consent (`command-denied-class`).
3. A shell or a program that runs what it is given
   (`deckpilot_core::script_grants`) never takes an argument that came from
   a variable or an earlier node (`command-shell-interpolation`), judged on
   the file it resolves to.
4. A program not on the allow-list pauses the run with a consent question
   that names the executable (never the arguments). Allowing it adds exactly
   the file the question showed — the same path, size and modification
   time — to `executableAllowList` and runs it; if the program now resolves
   to another file (a link repointed, an update), the run asks again about
   that one.
5. The folder is an existing absolute folder (as for terminal sessions),
   or the home folder when the node has none (`command-invalid-folder`).
   A folder from a variable or an earlier node that is empty (or only
   spaces) when the node runs fails the node before anything starts
   (`command-invalid-folder`, naming the reference): it never becomes the
   home folder, as with `terminal.run`.
6. It runs without a shell, with the minimal environment, its output kept
   up to the node's limit (`truncated`), stopped at its timeout or when the
   run is cancelled.

**What ends with a command.** The program runs in a process tree of its
own (`deckpilot_core::process::run_in`), and nothing it started is left
running when it ends, is stopped, or the agent stops:

- **Unix**: the program leads its own process group. A stop sends
  `SIGTERM` to the group and `SIGKILL` 2 s later; when the program exits
  by itself, what it left in its group gets `SIGKILL`.
- **Windows**: the program starts suspended, is put in a job object of its
  own (`KILL_ON_JOB_CLOSE`, no breakaway; `native_windows_job::JobTree`)
  and only then runs, so everything it starts is in the job, also a
  process whose parent already exited (which `taskkill /T` cannot find).
  A stop ends the job at once; after the program exits the job is closed,
  which ends what it left; if the agent ends, crash included, the system
  closes the job. A program that cannot be put in its job never runs
  (`command-start-failed`).
- **When the agent stops**, the runs are cancelled (the stop above) and
  the agent waits up to 5 s for the programs. What is left after that wait
  is ended at once — each program's process group (`SIGKILL`) or job —
  and the agent waits up to 3 s more. A command whose program had not
  started yet does not start it (on Unix, one that was starting at that
  very moment is killed at once).
- **Only the command's own tree is reached.** The program is reaped only
  after its group was signalled for the last time, and its tree ignores
  every request from then on; until then its id, and so its group's,
  cannot belong to another process. A job is reached through its handle,
  never by a process id.
- **What is not reached.** On Unix, a descendant that leaves the process
  group (`setsid`, `setpgid`: a daemon, a job-control shell's background
  job) is not signalled and can outlive the command and the agent. On
  Windows, a process the program has another part of the system start
  (a service, Task Scheduler, WMI `Win32_Process.Create`, an
  out-of-process COM server, Explorer through `ShellExecute`) is not in
  its job and can outlive it.

Before a Run Command node (or another node that acts) starts, the run's
progress is stored; if it cannot be, the node does not start and the run
asks (retry or cancel, `checkpoint-failed`).

Each start, refusal, exit, timeout (`timedOut`), cancellation
(`cancelled`) and consent answer (`consented`, `declined`) is an audit
record with `origin` `workflowCommand`, the `workflow`, `execution` and
`node` ids, the executable, the folder and the exit code; never arguments
or output. History never holds a command's output.
`system.run-command` keeps its own rules (decision 3).

An **Interactive Terminal** node starts its command as a session under the
gates of `terminal.run`: *Allow sessions* (`allowSessions`,
`terminal-sessions-off`), the same judge as Run Command (allow-list,
denied classes, the shell rule, consent bound to the file shown). The run
waits for the session (`terminalSessionId` on the paused run); when the
session ends, however it ends, the agent continues the run with its
result (`sessionFinished`, never an answer the app may send, like
`timedOut` and `event`; outputs and statuses as in
[Execution result and wait mode](#execution-result-and-wait-mode)). Since
0.22 a session ended by a signal DeckPilot did not send takes the error
path (`terminal-signal`) instead of leaving the run waiting for the user;
a session the user stopped (*Stop*) or closed still makes the run ask
(retry or mark as done), as decided for this step (D-L2). Sessions end with the agent:
after a restart the run asks instead (retry starts a new session, or mark
as done) and never starts one by itself.

## IPC (protocol 23)

Only desktop clients use the requests (`terminal.desktopOnly` otherwise) and
receive `terminalsChanged`; that is hygiene, the IPC token is the access
boundary (see [Security](security.md#trust-boundary-between-the-app-and-the-agent)).
Types are in `crates/deckpilot-ipc/src/terminal.rs`.

| Request | Answer | Purpose |
| ------- | ------ | ------- |
| `startTerminal {start}` | `terminalSession` | Runs `start`: `program`, `args`, `cwd`, `env`, `size` (`cols`, `rows`), `title` |
| `listTerminals` | `terminalSessions` | Every session kept, oldest first |
| `attachTerminal {session}` | `terminalAttached {session, start, end}` | This connection receives the session's output from `start` (what is kept), then what follows, then its exit |
| `detachTerminal {session}` | `ok` | Stops that |
| `terminalInput {session, data}` | `ok` | Writes text |
| `terminalSecureInput {session, data}` | `ok` | Writes a secret (above) |
| `resizeTerminal {session, size}` | `ok` | Up to 1000 × 500 |
| `interruptTerminal {session}` | `ok` | Ctrl+C |
| `terminateTerminal {session}` | `ok` | Stops the program and what it started |
| `closeTerminal {session}` | `ok` | Forgets an ended session (`terminal.running` while it runs) |
| `resolveTerminalProgram {program}` | `terminalProgram {program: {path, allowed, denied}}` | Which file a program is, whether it is allowed, and why it never runs if so |

An attached connection receives `{"type":"terminal","message":…}`
messages: `output` (`session`, `offset`, `data` as base64 of at most 16 KiB,
`echo`) and `exited` (`session`, `exit`: `code`, `signal`, `terminated`,
`endedAt`), the exit always after the last output. Subscribed desktop
clients receive the `terminalsChanged` event (every session) when a session
starts, ends or is closed.

Refusals carry a reason: `terminal.notFound`, `terminal.ended`,
`terminal.running`, `terminal.limit`, `terminal.programNotFound`,
`terminal.notAllowed`, `terminal.denied`, `terminal.echoUnknown`,
`terminal.invalidCwd`, `terminal.invalidEnv`, `terminal.spawnFailed`,
`terminal.echoOn`, `terminal.desktopOnly`, `terminal.unavailable`.

A client of protocol 22 or older never sends these requests (refused
locally, and by the agent from such a connection) and receives neither the
messages nor the event; see [Compatibility](compatibility.md).

## `terminal.run`

The `terminal` module's action, *Run in terminal*: either `command` (the
program, then its arguments, one item per line) or `program` (in one of
the three modes below) with `arguments` (one per line, nothing split or
interpreted); then `workingDirectory` (a folder, in the same three modes;
the home folder when empty), `title` and `completion`. It starts a session (origin `action`) and
succeeds at once with its id (output `session`, `status` `started`); it
does not wait for the program unless a workflow asks it to
(`completion: wait`, [Execution result and wait mode](#execution-result-and-wait-mode)).
The same rules as for the app apply, plus those of
`system.run-command`:

- **`command`** (decision OD-3) is a list: its first item is the program
  (an absolute path or a name on `PATH`), the others its arguments, each
  passed as it is. It is meant for a project variable of type `argv`,
  `{{ projects.current.command }}`: FRG's `bonprix start --frg` starts
  `bonprix` with the two arguments `start` and `--frg`. It goes with
  neither `program` nor `arguments` (`invalid-arguments` otherwise). `argv`
  values are machine-local (never exported, dropped on import), so an
  imported profile cannot name a program this way either.
- Whatever names it, the program must be an **allowed executable**
  (above): the allow-list, the programs that never run and the audit
  (which names the program, never an argument) apply to the file it
  resolves to, judged again at every start (never what the editor showed
  earlier). A variable grants nothing, and neither does the mode.
- Keys start sessions only after the user allowed it on this computer:
  Settings › Modules › Terminal, *Allow keys to start terminal sessions*
  (`allowSessions`, off by default, machine-specific, never exported or
  imported). Without it the action fails with
  `terminal-sessions-disabled`. The user's own configuration (the key, its
  program binding, this setting and the allowed executables) is the
  consent; nothing else asks.
- **No values into a shell** (`terminal-shell-interpolation`): when the
  program is a shell or a program that runs any program it is given (an
  interpreter, `env`, `xargs`, …), its `command` or `arguments` must be
  written as they are; a value from a variable, a template or another
  workflow step is refused before anything starts. The message says why,
  and names the setting below only where it can make the run work (never
  for a Program named by a variable or a mapping, nor for another step's
  output, which no setting lets through). A shell with arguments the user
  wrote keeps working as before, also when they are a workflow node's own
  value (`Provenance::Node`): only a value a node's mapping filled counts
  as mapped. Since the release after 0.22.1 the terminal judges a workflow
  node's own values as a key's override: Arguments written in the node with
  a template of project, shared or system variables can reach the opt-in
  below (a workflow variable's or another step's value never does), and a
  Program the node maps from a variable runs with Arguments written as
  they are (still only an allowed executable). Only the terminal takes
  `Provenance::Node` for the user's own value; everything else that needs
  a value the user wrote (a plugin's `connection` parameter,
  `url.openParam`) takes `Provenance::Literal` only and refuses a value
  written in a workflow node, as before.
- **Shells that may receive values from variables** (0.19.1,
  `variableShellAllowList`): the one, explicit exception. Settings ›
  Modules › Terminal lists them apart from the other settings; a shell is
  added only from the allowed executables, one at a time, after a warning
  the user confirms (the list is never typed, and empty by default). It is
  machine-specific: never exported or imported, and an older agent ignores
  it. A shell removed from the allowed executables loses its place here
  too, on every write of the settings (the app's and the agent's own, when
  a run's consent allows a program): allowing it again never restores it. A run passes values of variables to a shell only when **all** of
  these hold, else it is refused as above:
  1. the shell is the **Program** the user chose (written in the action,
     `Provenance::Literal`, or as a workflow node's own value, *Value for
     this node*: `Provenance::Node`), never named by a variable, a node's
     mapping, another step or `command`;
  2. the file the Program resolves to (links followed) is in **both** this
     list and the allowed executables; the agent applies the allow-list
     and the programs that never run to that resolved file again when the
     session starts;
  3. `arguments` is a reference or a template (never a mapping or another
     step's output: `steps.…`, `workflow.vars.…`);
  4. each reference is a **whole argument**: alone on its line, never
     joined with written text or another value. The value becomes exactly
     one `argv` element: nothing is split on spaces, quoted or
     concatenated, and a value with a line break is refused (OD-6). On
     Windows a program receives one command line, not an `argv`
     (`portable-pty` joins the arguments with the C runtime's quoting),
     and `cmd.exe` reads it again by rules of its own (`&`, `|`, `<`, `>`,
     `^`, `%`, whatever the quoting) while Windows PowerShell and
     PowerShell join their arguments into one script. So on Windows
     `cmd.exe`, `powershell.exe`, `pwsh.exe` and `powershell_ise.exe` never
     receive values of variables, even when listed in both settings
     (`terminal-shell-interpolation`, the message says why): a branch
     named `main&calc` would otherwise run `calc`. A shell that takes its
     arguments as the C runtime splits them (Git's `bash.exe`) can be
     opted in;
  5. no value is empty or only spaces (`terminal-empty-value`, naming the
     variable): an empty argument would be dropped and the next one would
     take its place, so `-lc`, an empty value and a name would run the
     name;
  6. no value is sensitive (below).

  The reported configuration, Program `bash` with Arguments `-lc` and
  `{{ projects.current.start_command }}`, runs PLG's `bonprix start --plg`
  as `argv` `["-lc", "bonprix start --plg"]`. The shell then runs that
  value as a command line with the user's permissions: whoever can change
  the variable can run anything. That is the risk the user accepts per
  shell; without the setting nothing changes.
- **References saved as plain text** (0.19.1,
  `terminal-literal-reference`): `command`, `arguments`, and the values the
  Program and Working folder resources are bound to, when written as they
  are, must not hold a well-formed reference (`{{ <root>.… }}` that parses
  by the reference grammar). Such text would reach the program with its
  braces (0.19.0 ran `bash -lc '{{ projects.current.start_command }}'`:
  `{{: command not found`), so the run is refused before anything starts
  and the message says to open the action and choose *Use as variables*.
  Other braces (`{{`, `{{ }}`, `{{ not a reference }}`) pass as written.
  The grammar has no escape, so a well-formed reference cannot be passed
  to a program literally.
- **Secrets** (`secretRef` variables) never fill `command` or `arguments`:
  they fill a credential parameter only (`reference-type`). A value of any
  sensitive variable never reaches `command`, `program`, `arguments`, the
  working folder or the title either (`terminal-sensitive-value`), whether
  the action's own reference or template put it there or a workflow node's
  mapping did (the node's mapped keys carry the flag), and the message
  never contains it.
- **Spaces around a reference** (0.19.1): in a one-per-line parameter, a
  line that is one reference with spaces written around it is that
  reference: the spaces are not part of the argument (the value's own
  spaces are kept). Anywhere else the text is kept as written.
- **An `argv` variable fills several arguments** (deliberate, OD-3): a
  whole-value reference to a command variable (`argv`) fills a
  one-per-line parameter item by item, one argument per item. That is how
  `command` works; into a shell's Arguments it is refused unless the shell
  is opted in, and then each item is one argument (an empty item is
  refused as above).
- **Missing variables and invalid references** fail before anything
  starts: `reference-missing` names the reference and what to do (define
  it, or set it for the project, in Projects › Variables); an unclosed
  `{{` or a reference that does not parse is reported by the template's
  validation with the grammar's message.
- **Project context**: values come from the context the run captured
  (`docs/variables.md`): a key press uses the active project at that
  moment, a switch changes the next run, and a running or paused workflow
  keeps the project it started in. Nothing resolves across projects.
- Other failures: `terminal-start-failed` (the agent refused the start:
  program not allowed, folder, session limit), `terminal-unavailable` (the
  action ran outside the agent), and `system.run-command`'s
  `invalid-path`, `not-found` and `invalid-arguments`.
- **Line breaks in values** (decision OD-6): a variable's value that
  contains a line break (or NUL) never fills `arguments` or `command`,
  whether it is referenced whole or inside a template: the run fails with
  `reference-type` ("… has a line break, which would add items …") instead
  of passing arguments nobody wrote. This also applies to shared variables
  (a behaviour change) and to every other one-item-per-line parameter. A
  project variable of type `argv` fills them item by item; its items never
  contain a line break. **Node outputs** (a plugin's, a web request's, a
  program's) with a line break or NUL are refused the same way, whole or
  inside a template, wherever they would become arguments of a program a
  workflow starts (`terminal.run`, the system's commands); the message
  names the output, never its value. What the user writes on several
  lines stays several arguments.

### Execution result and wait mode

Opening a terminal is not the same as the command succeeding. Every
`terminal.run` reports a `status`, and a workflow can wait for the
program's real result:

- **`completion`** (optional; `launch` or `wait`). **Absent means
  `launch`**, so every action saved before this parameter existed behaves
  exactly as before. `launch` starts the session and goes on at once with
  `status` `started`: DeckPilot claims nothing about success.
- **`wait`** applies to an action node of a workflow. The run waits for the
  supervised session the way it waits at an Interactive Terminal step:
  it pauses (*Terminal session*; the app shows the session and offers
  *Continue*), nothing blocks (no thread is held and the agent keeps
  answering), and when the session ends, however it ends, the agent
  continues the run with its result (`sessionFinished`, an answer only
  DeckPilot gives). Several runs can wait at once; each continues only
  with its own session's result. **A key never waits**: on a key, a
  gesture or in a Multi Action sequence the action only starts the
  session, whatever `completion` says. Inside a Loop or a Sub-workflow a
  run cannot pause, so the node fails with `terminal-wait-unavailable`
  and the session runs on in Terminals. Windows has no terminal sessions
  yet, so there is nothing to wait for there.
- **Outputs** (the same for an Interactive Terminal step, which also has
  `ended`; there a session the user stopped or closed makes the run ask
  instead, so `cancelled` and `lost` are `terminal.run`'s):

  | Output | When |
  |---|---|
  | `session` | the session's id |
  | `status` | `started` (launch), `succeeded`, `failed`, `cancelled`, `signaled`, `launchFailed`, `lost` |
  | `exitCode` | only when the program exited by itself |
  | `signal` | only when a signal ended it (the system's name, e.g. `Terminated`) |
  | `startedAt`, `finishedAt` | milliseconds since the Unix epoch (`finishedAt` once it ended) |
  | `durationMs` | `finishedAt − startedAt`, once it ended |
  | `errorCode` | on every status but `started` and `succeeded` |

- **Statuses.** `succeeded`: exit code 0 (an Interactive Terminal step's
  `acceptExitCodes` decide there). `failed`: another exit code
  (`command-exit`). `cancelled`: the session was stopped (Terminals ›
  *Stop*, or by DeckPilot for a cancelled run; `terminal-cancelled`),
  whatever the program did when told to stop. `signaled`: a signal
  DeckPilot did not send ended it, such as a crash or an external `kill`
  (`terminal-signal`). `launchFailed`: no session started (the program was
  not found or not allowed, the folder, the session limit, sessions off;
  `errorCode` is that refusal's code). A launch failure is **never** an
  exit code. `lost`: the session ended without DeckPilot seeing how (it
  was closed first); no exit code is invented (`terminal-lost`).
- **Ports.** `succeeded` goes on through `out`. Every other final status
  is a failure of the node: through `error` when it is connected, else as
  the node's error policy says (*Continue* goes on through `out` with the
  outputs set). A Condition node can branch on
  `{{ steps.<node>.output.status }}` (`succeeded`, `failed`, `cancelled`,
  …) or `exitCode`; no new control flow exists for this.
- **Cancelling the run** that waits for a `terminal.run` session stops that
  session (as *Stop* does) and the run ends as cancelled; so does a
  paused run that expires, and a run that pauses but cannot be kept (the
  database is locked or cannot store it): the run fails and says that the
  session it waited for was stopped, so no session is left running
  unobserved. The log tells these apart from the user's Stop ("stopped by
  DeckPilot: nobody waits for it any more"). A run cancelled while the action is starting
  the session stops it too, and the node reports `status` `cancelled`. An
  Interactive Terminal step's session is the user's: cancelling its run
  leaves it running, as before.
- **After an agent restart** sessions are gone (they end with the agent),
  so a run that waited for one asks instead (retry starts a new session,
  or mark as done), as for an Interactive Terminal step; it never starts a
  session by itself.

The owner's case, Program `/usr/bin/bash`, Arguments `-lc` and
`{{ projects.current.start_command }}` (with the shell opted in, above)
and `completion: wait`, waits for the project's start command and
continues with `succeeded` and `exitCode` `0` when it exits 0, or takes the
error path otherwise (`apps/agent/tests/terminal.rs`,
`a_project_s_start_command_can_be_waited_for`, with a harmless mock
program).

### Key appearance during execution (`keyFeedback`)

`terminal.run` can show the program's state on the key that started it
(`docs/key-effects.md`, "Automatic feedback"):

- **`keyFeedback`** (optional): the id of a key appearance profile. This
  version has the built-in `builtin:terminal-status`: a pulsing yellow
  border while the program runs; then 5 quick green flashes when it exits
  with 0, 5 red flashes for another exit code, a signal, a lost session or
  a program that could not start, and 2 grey flashes when it was stopped
  (Terminals › Stop, or by DeckPilot for a cancelled run). Afterwards the
  key shows its own image again. Its stored configuration never changes.
- **Off by default, for existing and new actions.** Absent means off, so
  every action saved before shows nothing new. The action editor's section
  *Key appearance during execution* writes the parameter only when the user
  ticks *Show the status on the key that started it*; unticked, it is not
  saved at all (so the action stays readable by 0.21 and older, which
  refuse a parameter they do not know).
- **Which key.** Only the key that started the run, where it was when it
  was pressed: a key's own action, a gesture, a Multi Action step, or a
  workflow a key started. Started any other way (the app's Run, a
  schedule, an event) there is no such key, so nothing is shown and no
  other key is picked; the program runs as always.
- **How.** The agent's launcher sets the running effect as the session
  starts and follows the supervised session on a thread of its own
  (`Terminals::wait_exit`), then sets the effect of how it ended. The
  effects belong to the session (`EffectOwner::Session`), not to the run,
  so they never stop an effect of the run or of anyone else. It works the
  same in `launch` and `wait` mode, and never blocks the agent.
- The value is a plain text profile id: `builtin:<name>` or a profile's
  lowercase UUID. Text that is not an id, or a built-in id that names
  none, is refused when the action is saved (`effect-invalid`). A profile
  that does not exist when the program starts (one of the user's own that
  was deleted, or that this version does not know) shows nothing; the
  program runs as always. Windows has no terminal sessions yet, so there
  is no feedback there either.

### Program modes

The Program is chosen in one of three ways; the editor's *Program mode*
selects one, and the type of the saved value is the mode (no other field),
so values saved before keep their meaning:

| Mode | Saved as | Resolves to |
| ---- | -------- | ----------- |
| **System program** | `{"type":"text","value":"/usr/bin/bash"}` (or a template) | That path, or the name looked up on the agent's `PATH` |
| **Active project resource** | `{"type":"resource","value":{"type":"projectRole","role":"shell"}}` | The resource the project active at the press assigns to the role, bound on this computer |
| **Fixed resource** | `{"type":"resource","value":{"type":"fixed","key":"tools.bash"}}` | The resource bound on this computer |

The parameter's kind is `resource` with `local_path: true`, which lets it
take text besides a resource (`deckpilot_core::ParameterKind`); only
`terminal.run`'s `program` and `workingDirectory` set it, and plugins
cannot. Switching modes in the editor never converts a value: a resource
key is never read as a path, nor a path as a key; switching back within
the editor restores what that mode held.

- **System program**: a searchable list of the **allowed executables**
  (Settings › Modules › Terminal; the absolute paths, which are the
  entries the agent uses), each with its name, the file it is
  (links followed), whether it is missing, never runs (`denied`) or is the
  same file as another entry; the editor asks the agent about each listed
  entry with `resolveTerminalProgram` and looks nowhere else (no scan of
  the file system). A path can also be typed (with spaces, as it is) or
  chosen with *Browse…*. Under the field the agent's verdict: allowed (and
  the file it runs), not allowed yet, never runs, or not found. A program
  that is not allowed yet can be allowed with *Allow…*, which asks first
  and then adds exactly the file the agent named to the allowed
  executables, the same consent as the Terminals page's *Allow and start*
  (it never touches the shells that may receive values of variables).
  Nothing is allowed silently, and a path with a line break, a control or
  an invisible formatting character (bidirectional overrides, zero-width
  spaces) is never offered: it could add other lines to the list or read
  as another path. A typed path with such a character is refused when the
  action is saved.
- A System program or folder may come from a variable (a template), never
  from another workflow step's output: such a template is refused when
  saved, and at run time too. The Program from a template is not the
  user's own choice for the shell opt-in.
- Windows paths: the list and the verdict show paths without the
  verbatim prefix the agent's canonical paths carry there (`\\?\C:\…`),
  and entries that differ only in case or slashes are the same file. The
  editor offers the modes wherever the agent lists the `terminal` module
  as supported; whether a session may start is the agent's decision at
  every start, nothing in the editor assumes a platform.
- **Active project resource**: as before. A project without the role, or
  no active project, fails the run (`resource-role-missing`,
  `no-active-project`): no other project's resource and no other binding
  is used. A running or paused workflow keeps the project it started in.
- **Fixed resource**: as before; an unbound key fails
  (`resource-unbound`), nothing replaces it.

The owner's case, `/usr/bin/bash -lc 'bonprix start fr --allow-local-cert'`,
is System program `/usr/bin/bash` with the Arguments `-lc` and
`bonprix start fr --allow-local-cert`: no quoting, and the second
argument reaches bash whole, `argv` `[/usr/bin/bash, -lc, "bonprix start
fr --allow-local-cert"]`, once bash is an allowed executable and keys may
start sessions. With `{{ projects.current.start_command }}` as the second
argument it runs each project's start command only under the shell opt-in
above (the System program is the Program the user chose, so rule 1
holds; a System program written as a template is not).

The **Working folder** takes the same three modes: a folder on this
computer (an absolute path, or a variable such as
`{{ projects.current.repositories.www.path }}`), the active project's
folder resource, or a fixed one. A relative path (`invalid-path`) or a
folder that does not exist (`not-found`) fails the run: it is never
created, and the home folder is used only when the field is empty.

**Preview.** Under the parameters, *Runs with* shows the program the mode
resolves to for the active project, each argument on its own line (whole,
spaces kept), the working folder and the permission (allowed, not
allowed, never runs, not found), and says when keys may not start sessions
on this computer. Sensitive values show as hidden; a reference without a
value is an error, never shown as an argument that looks valid, and a
folder from such a reference never as the home folder. The Terminals page
shows what the agent started.

A workflow file (`.workflow.json`) leaves out an action node's Working
folder typed as a path, as it leaves out its program and arguments; one
from a variable stays.

Residual: the agent resolves and judges the program right before it
starts it, comparing the file a link points to with the allowed files. On
macOS and Linux it then starts the program by the path as written, so a
program that acts on the name it was started by (a multi-call binary such
as `busybox`) keeps working; a link changed in the moment between that
check and the start could still start another file, as for any program
started by path. On Windows, once sessions run there
(`WINDOWS_SESSIONS`), the agent starts the file it judged (its
canonical path, without the `\\?\` prefix), never the spelling the start
gave: there Windows itself drops trailing dots and spaces from a name
(`deploy.bat.` is `deploy.bat`, a batch file), and programs do not act on
the name they were started by. A link or junction changed between the
check and the start remains the same residual as on the other systems.

### Variables in the editor (0.19.1)

Text and one-per-line parameters (Arguments, Command, a message) take
references typed, pasted or picked alike: once the text holds a
well-formed reference it is saved as a template and resolves when the
action runs. "Well formed" follows the agent's grammar exactly (the
same cases are checked on both sides,
`apps/desktop/src/lib/references.contract.json`). Each item of a list
takes the `{{` autocomplete and the picker. Under the field each reference shows its value for the active
project (sensitive values redacted) and, for more than one reference or a
list, the value the action runs with (*Runs with -lc "bonprix start
--plg"*), or why a reference does not resolve. *Use as literal text* keeps
the text as typed instead; text saved so (or by 0.19.0) shows a warning
with *Use as variables*, which converts it in one click. Text with braces
that are no reference stays text. The Terminals page shows what runs as
the agent started it, each argument whole (quoted when it has a space).

## Plugins and Scripts (design)

**Status: proposed, not implemented.** No plugin can start, see or stop a
terminal session: no plugin API level offers terminal sessions, the
manifest has no `terminal` permission, the broker no such request, and
the Scripts bridge of plugin API 1.14 (Scripts 0.1.0) runs programs only
with `process.run` and `shell.run`, never in a session. This section is
the design a plugin API level of its own after 1.14 would implement, and
the host-side pieces already written for it, which nothing calls. Raising
that level, its manifest, ABI and consent text need their own review;
nothing here is a commitment to a version. Where the agent runs no
terminal sessions (Windows, for now) a plugin's start would be refused
like any other.

**Written (host side, not reachable by any plugin, unused outside its
tests):**

- `apps/agent/src/terminal/plugin.rs`: the one rule a plugin's start would
  pass. A program runs for a plugin only when the plugin is first-party,
  the user's rules allow it (never escalation or container tools, only an
  executable on the user's allow-list), the plugin's manifest lists it, and
  the run's own grant names it; every list is compared as the files its
  entries are. Refusals: `terminal.notFirstParty`, `terminal.denied`,
  `terminal.notAllowed`, `terminal.notInManifest`, `terminal.notGranted`.
  Unit tests cover each, links included.
- `Terminals::wait_exit`: waits for a session's exit with a time limit,
  for a caller that runs a program to its end in a session (a script).

**The plugin permission** (a new level after 1.14, raised on its own):

- Manifest: `{"kind": "terminal", "executables": [...], "justification"}`,
  privileged (a per-version entry in the privileged policy, so only
  DeckPilot's own reviewed plugins), high tier. The validator refuses an
  executable that `command_class` calls escalation or a container
  runtime, so such a manifest never installs. Whether the privileged
  policy's process allow-list (`PROCESS_ALLOW_LIST`) also bounds these
  executables is open.
- Consent: the install or enable dialog names the executables. Consent is
  necessary but not enough: each executable must also be on the user's own
  allow-list (`executableAllowList`), which only the user edits (Settings,
  or *Allow and start* naming the file). A start of an executable that is
  not there fails with `terminal.notAllowed`, and the app says which
  plugin asked for which file.
- Host calls: `terminal.start {program, args, cwd, title}` answers the
  session id; `terminal.wait {session, timeoutMs}` its exit or that it
  still runs; `terminal.stop {session}`. A plugin never reads a session's
  output and never types into it: the user answers in Terminals. That
  keeps secrets the user types (and what a program echoes) away from the
  plugin, and keeps a plugin from answering a prompt on the user's behalf.
- The session is listed with origin `plugin` and the plugin's id (an
  optional field, and an origin older apps read as `other`); the audit log
  records the plugin (and the script) with every start, refusal and exit.
- Starts only in a run the user started (a key, the app); a schedule or an
  event cannot open a session nobody is there to answer
  (`notUserInitiated`).

**Scripts** (seams for the Scripts lane; nothing here changes plugin API
1.14 or Scripts 0.1.0):

1. Core: `ProcessGrant` gains `interactive: bool` (serde default `false`,
   so stored grants keep their meaning): the script may run
   this granted command in a terminal session. Grants of shells stay
   separate and are not interactive.
2. Manifest: the `scripts` permission gains an optional `terminal: true`,
   valid only at the new level; the plugin's executables are then the
   commands its scripts are granted, so `executables` is not repeated
   (for Scripts the gate's manifest list and grant list are then the same
   set, and the grant check is the one that narrows).
3. ABI: ops `terminal.start`, `terminal.wait` and `terminal.stop` (as
   above; not `terminal.run`, which is the action type's id) in
   `plugins/runtime/crates/abi`'s capability requests, with the shared
   request fixture, as for `process.run`.
4. Agent: the executor checks the script's grant (the command,
   `interactive`, the cwd rule and env as for `process.run`, in a run the
   user started), then `terminal::plugin::judge` with the user's
   allow-list, starts the session with origin `plugin`, and answers the
   id; `terminal.wait` uses `Terminals::wait_exit` within the run's time
   left. When the run ends, its sessions keep running (the user may still
   be answering); Stop of the run does not stop them, the session's
   Stop on the Terminals page does.
5. Tests at that level: an interactive grant runs in a session the app
   attaches to and answers; a non-interactive grant, an ungranted command,
   a third-party plugin, a command missing from the user's list, and a run
   nobody started are each refused with their reason; the audit names the
   plugin and the script.

## Not yet

- **Plugins** cannot start sessions. Plugin access is planned as a
  high-tier `terminal` permission for first-party plugins only, with an
  executable allow-list in the manifest on top of the user's, consent
  when it is installed or turned on, and the same audit log, and Scripts that need interactive
  input would run in a session. It needs a plugin API level of its own and
  is not part of the Scripts bridge (plugin API 1.14); "Plugins and
  Scripts (design)" above is the proposal.
- An update waits for running workflows but not yet for running terminal
  sessions: an update or a restart of the agent ends them.
- On Windows the program joins its job object just after it starts, not
  suspended (above): a process it starts in that moment escapes the job.
  A suspended start needs a change to `portable-pty`
  ([#599](https://github.com/knittingcode/deckpilot/issues/599)).

## Windows: what the agent does at start

Only once terminal sessions are on there (`WINDOWS_SESSIONS`, above);
while they are off the agent does neither.

- **The DLL search order.** `portable-pty` loads `conpty.dll` by name for
  the first session before it falls back to the system's ConPTY. The
  agent therefore restricts its DLL search first thing
  (`SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_APPLICATION_DIR |
  LOAD_LIBRARY_SEARCH_SYSTEM32)`,
  `deckpilot_apps::native_windows::load_dlls_from_app_and_system_only`): a
  DLL loaded by name comes only from the agent's own folder or System32,
  never from the current folder or a folder on `PATH`. A `conpty.dll`
  planted in a folder on `PATH` is not loaded. The restriction applies to
  every DLL the agent loads by name, also the dependencies of one loaded
  by its full path: a shell icon handler with private DLLs next to it (not
  in System32) no longer loads, and that program's icon is missing in the
  app. Nothing else the agent loads depends on the search order.
- **Ctrl+C.** The app and the launcher start the agent with
  `CREATE_NEW_PROCESS_GROUP`, which sets the "ignore Ctrl+C" attribute
  that every program it starts inherits. When the agent prepares terminal
  sessions it clears that attribute once
  (`SetConsoleCtrlHandler(NULL, FALSE)`). Only `CTRL_C_EVENT` is affected.
  The agent started by the app has no console, so nothing changes for the
  agent itself; an agent run in a console (development) then ends on
  Ctrl+C there, as a foreground program does.
