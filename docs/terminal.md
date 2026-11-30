# Interactive terminal sessions

A Stream Deck key runs `bonprix start`; the program logs, asks
`Type TAK to continue:`, the user types `TAK` in DeckPilot and the same
process continues. This page describes how: the agent's terminal sessions,
IPC protocol 23 (capability `terminal`), and the `terminal.run` action of
the `terminal` module.

What exists today: the agent side (sessions, the IPC requests and messages,
`terminal.run`). The configuration app's Terminals view, which shows a
session and sends what the user types, is the next step; until it ships the
`terminal` module is **off by default** and says it is not usable yet, as
nothing would show a session its action starts. Plugins cannot start
sessions (see [Not yet](#not-yet)).

## Sessions belong to the agent

A session is a program the agent started in a pseudo terminal: a PTY on
macOS and Linux, a ConPTY on Windows (the `portable-pty` crate of the
wezterm project, MIT). The agent owns it (`apps/agent/src/terminal`):

- A window only **attaches** to a session. Hiding, closing or reopening the
  window, or the app's connection ending, never stops the program, and a
  window that attaches later gets what the session kept.
- A session ends when its program exits (with its code or, on Unix, the
  signal that ended it), when the user stops it (**Terminate**: `SIGHUP` to
  the program's process group, `SIGKILL` 2 s later; on Windows the process
  tree is ended with `taskkill /T /F`), or when the agent stops, which ends
  every session (waiting up to 3 s). An ended session stays listed, with how
  it ended, until it is closed or room is needed.
- At most 8 sessions run at once; at most 32 are kept, and the oldest ended
  one is forgotten to make room.
- **Interrupt** is Ctrl+C typed into the terminal (`0x03`): the terminal
  turns it into `SIGINT` for the foreground program (Unix) or a Ctrl+C
  event (ConPTY), as in any terminal; a program in raw mode receives it as
  a key.

Per session the agent runs three threads: the reader (output, filtered and
kept), the writer (input, so a program that does not read never blocks a
request) and the waiter (exit). After the program exits the waiter lets the
reader take the last output (on Unix until every process holding the
terminal closed it, at most 2 s, then what the program left running in its
process group is killed; on Windows after closing the pseudo console,
which ConPTY needs to end its output) and only then records the exit, so a
window always receives the whole output before the exit.

## What runs

A program and its arguments, never a command line: no shell parses
anything unless the user chose a shell (`/bin/sh`, `cmd.exe`,
`powershell.exe`) as the program.

- **The program** is an absolute path to an existing file, or a name looked
  up on the agent's `PATH` — the rule of `system.run-command`
  (`deckpilot_module_system::support::program`). A relative path is
  refused. On Windows a batch file (`.bat`, `.cmd`) is refused, as
  starting one runs `cmd` with the arguments parsed again; choose
  `cmd.exe` as the program and the file as an argument. The agent's `PATH`
  is the one it was started with: an agent started at login on macOS may
  not have Homebrew's folders on it, so give such a program by its path.
- **The working folder** is an existing absolute folder, or the user's home
  folder.
- **The environment** is the agent's minimal one
  (`deckpilot_core::process::BASE_ENVIRONMENT`: `PATH`, `HOME`, the locale,
  the temporary folders and their Windows counterparts; no tokens or keys
  the agent happens to have), `TERM=xterm-256color` and
  `COLORTERM=truecolor`, then the entries the start adds. A start may not
  set `LD_*`, `DYLD_*` (they load code into a program) or `DECKPILOT_*`
  (`terminal.invalidEnv`).
- It runs as the user, like the agent: never with more privileges.

## Output and the escape filter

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
  `SecureText` (redacted from `Debug`, zeroized when dropped, in the app's
  process and the agent's), is written to the program and nowhere else,
  and is wiped once written. On Unix the agent refuses it
  (`terminal.echoOn`) while the terminal echoes what is typed, so a
  program that would display a password cannot put it into the
  scrollback; a program that reads a password turns echo off first, and
  every output message says whether echo was on when it was read
  (`echo`), so the app can offer its secure field at a password prompt.
  ConPTY has no such state, so on Windows the agent cannot tell (`echo` is
  absent) and a program that echoes a secret shows it, as in any console.
- The agent's log names a session's id, program and how many arguments it
  got, how it ended and who stopped it; never an argument, input, or
  output. Scrollback lives in memory only and ends with the session or the
  agent: nothing of a session is written to disk.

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

An attached connection receives `{"type":"terminal","message":…}`
messages: `output` (`session`, `offset`, `data` as base64 of at most 16 KiB,
`echo`) and `exited` (`session`, `exit`: `code`, `signal`, `terminated`,
`endedAt`), the exit always after the last output. Subscribed desktop
clients receive the `terminalsChanged` event (every session) when a session
starts, ends or is closed.

Refusals carry a reason: `terminal.notFound`, `terminal.ended`,
`terminal.running`, `terminal.limit`, `terminal.programNotFound`,
`terminal.invalidCwd`, `terminal.invalidEnv`, `terminal.spawnFailed`,
`terminal.echoOn`, `terminal.desktopOnly`.

A client of protocol 22 or older never sends these requests (refused
locally, and by the agent from such a connection) and receives neither the
messages nor the event; see [Compatibility](compatibility.md).

## `terminal.run`

The `terminal` module's action, *Run in terminal*: `program` (a resource
bound on this computer), `arguments` (one per line, nothing split or
interpreted), `workingDirectory` (a folder resource; the home folder when
empty) and `title`. It starts a session (origin `action`) and succeeds at
once with its id (output `session`); it does not wait for the program. The
same rules as for the app apply, plus those of `system.run-command`:

- The program must be a resource **bound on this computer**: an imported
  profile cannot name one.
- Keys start sessions only after the user allowed it on this computer:
  Settings › Modules › Terminal, *Allow keys to start terminal sessions*
  (`allowSessions`, off by default, machine-specific, never exported or
  imported). Without it the action fails with
  `terminal-sessions-disabled`. The user's own configuration (the key, its
  program binding and this setting) is the consent; nothing else asks.
- Other failures: `terminal-start-failed` (the agent refused the start:
  program, folder, session limit), `terminal-unavailable` (the action ran
  outside the agent), and `system.run-command`'s `invalid-path`,
  `not-found` and `invalid-arguments`.

## Not yet

- **The app's Terminals view** (xterm.js, the secure field, Polish and
  English): the next increment.
- **Plugins** cannot start sessions. Plugin access is planned as a
  high-tier `terminal` permission for first-party plugins only, with an
  executable allow-list in the manifest, consent on first use and an audit
  log, and Scripts that need interactive input would run in a session. It
  needs a plugin API level of its own and is not part of plugin API 1.13.
- An update waits for running workflows but not yet for running terminal
  sessions: an update or a restart of the agent ends them.
- On Windows `portable-pty` first loads a side-loaded `conpty.dll` by
  name, with the standard DLL search order (the agent's folder, the system
  folders, then the current folder and the folders on `PATH`), before it
  uses the system's ConPTY. A `conpty.dll` planted in a folder on `PATH`
  that is writable by the user would run in the agent; restricting the
  agent's DLL search (`SetDefaultDllDirectories`) is open.
