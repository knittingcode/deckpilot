# Physical hardware QA

Two development tools test a physical Stream Deck MK.2 with the real
agent. Neither is shipped; both live in `tools/dev` (`deckpilot-dev`).

| Tool | What it checks | Plan steps |
| ---- | -------------- | ---------- |
| `deckpilot-dev hardware-test` | discovery, model, key images and order, every key, brightness, profile and project switching, unplugging, an agent restart, several devices | H01, H02, H04, H09, H10 |
| `deckpilot-dev hardware-effects` | press and release, gestures, Run in terminal and its key effects (exit 0, exit 42, a stopped session, two runs of one key), cleanup, performance | H02, H03, H05–H08, H11, H12 |

`--mock` runs either one against a simulated MK.2 (`--mock-devices mk2
--no-usb`): presses are simulated and visual questions answered with yes.
That checks the procedure, **not the hardware**, and the report says so in
its header. CI runs both with `--mock` on Linux.

## The physical QA plan

The step ids are shared by both tools, their reports and the QA evidence of
a release (`docs/release-validation.md`, section 3).

| Id | Check | Covered by |
| -- | ----- | ---------- |
| H01 | Device detection and model | `hardware-test`: Device discovery, Model detection |
| H02 | Basic key press and release | `hardware-test`: Key press and release; `hardware-effects` H02 |
| H03 | Gestures: click, double click, long press | `hardware-effects` H03 |
| H04 | Key rendering, brightness, profile switching | `hardware-test`: Key images and text, Brightness, Profile switching |
| H05 | Run in terminal, exit 0: pulse, green flashes | `hardware-effects` H05 |
| H06 | Run in terminal, exit 42: pulse, red flashes | `hardware-effects` H06 |
| H07 | Stopping a session: grey flashes, its process gone | `hardware-effects` H07 |
| H08 | Two runs of one key, each with its own effects | `hardware-effects` H08 |
| H09 | Unplug and replug | `hardware-test`: Unplug and replug |
| H10 | Agent restart: keys cleared on stop, state restored | `hardware-test`: Keys cleared on stop, Agent restart |
| H11 | Performance (see [What is measured](#what-is-measured)) | `hardware-effects` H11 |
| H12 | Nothing left behind: no effect, no session, keys as before | `hardware-effects` H12 |

## Running

```sh
cargo build -p deckpilot-agent          # the agent under test (debug build)
make down                               # and quit DeckPilot and the Elgato app
cargo run -p deckpilot-dev -- hardware-test
cargo run -p deckpilot-dev -- hardware-effects
```

`hardware-effects` needs terminal sessions, so it runs on macOS and Linux;
on Windows it stops with "the Terminal module is disabled" until Windows
terminal sessions are released (§4f of the release validation).

| Option | |
| ------ | - |
| `--mock` | Simulated MK.2; a plugged-in Stream Deck is not opened |
| `--interactive` | (`hardware-effects --mock`) prompts still wait for stdin, to rehearse a session |
| `--steps H05,H07` | (`hardware-effects`) only these steps, in the plan's order |
| `--dir <dir>` | The test data directory (default `.dev/hardware-test`, `.dev/hardware-effects`) |
| `--agent <path>` | The agent to test (default: the debug build in `$CARGO_TARGET_DIR`, else `target/`) |
| `--force` | Start although another program that may hold the device runs |

Each step prints what to do and what to expect. On hardware every prompt
waits for a line: Enter to go on, `y`/`n` for what only a person can see,
`skip` (`hardware-effects`) to skip a step. A `hardware-effects` step is
judged from what the agent reported, never from the answer alone: a "y"
without matching agent evidence is INCONCLUSIVE, an "n" is FAIL.

## Safety and isolation

- **Own agent, own data.** Each run starts its own agent on the test data
  directory, with a new password-protected configuration (password
  `deckpilot-hardware-test`, a throwaway database). The user's database,
  profiles and credential store entries are never opened. The directory is
  deleted and made again only when it is empty or carries the marker file
  `.deckpilot-hardware-qa`; a directory with DeckPilot data but no marker
  (another checkout's `.dev/data`, say) is refused, not deleted. A tool refuses the
  user's DeckPilot data directory, the development session's `.dev/data`,
  the home directory, the checkout and any directory that contains one of
  them, also through `..`. No `DECKPILOT_*` variable of the shell reaches
  the agent except the data directory.
- **One owner of the device.** On hardware a run refuses to start while a
  `deckpilot-agent` (an installed DeckPilot, `make up`, an earlier run) or
  the Elgato Stream Deck app runs (`--force` overrides), and stops at once
  when the agent reports the device busy or access refused.
- **What it changes on the device.** Key images of the test layout and,
  in `hardware-test`, the brightness (10 %, 100 %, then 60 %, the agent's
  default). No firmware, reset or other device command is sent; the driver
  has none. The device keeps the last brightness until the next program
  sets it; DeckPilot sets its own when it starts.
- **Cleanup.** When the tool ends, fails, panics or is stopped with
  Ctrl+C or `SIGTERM`, the agent is shut down: it clears its keys and
  releases the HID handle; one that has not stopped after 10 s is killed.
  When the terminal closes, the agent (in the tool's process group) gets
  `SIGHUP` itself and ends at once, without clearing its keys; the tool
  still redacts the logs. The keys keep their last images until the next
  program draws on them. These exit with 130 and write no report (the
  events so far stay). Killing the tool with
  `SIGKILL` leaves the agent running: stop it with `kill <pid>`.
- **Terminal sessions** (`hardware-effects`) run `/bin/sh -c 'sleep …'` in
  the test data directory, allowed by that configuration only.
- **No identifiers in the evidence.** Serials are written as `sn:` and 8
  hex digits of a hash (the same for one device across runs, so reports
  can be compared; a pseudonym, not anonymization). The home directory is
  written as `~`, programs by their file name, terminal arguments other
  than the test's own by their count. When the tool ends, `agent-output.log`
  and the agent's own logs (`logs/*.log`, `logs/terminal-audit.jsonl`) are
  rewritten the same way. Check a directory before sharing it anyway.

## Reading a report

`<dir>/report.md` starts with a comment and a table:

```
<!-- deckpilot-hardware-report tool=hardware-effects format=2 run=0123456789ab -->
| Tool | `deckpilot-dev hardware-effects` `--mock` |
| Report format | 2 |
| Run id | `0123456789ab` |
| Started | 2026-12-16T06:30:18Z (Unix ms …) |
| DeckPilot | 0.22.1 (checkout `0123456789`) |
| System | macos aarch64 |
| Device | physical device |
```

- **Report format** changes whenever a field, a step id or a section
  changes meaning; compare reports of the same format only. Format 1 is
  every report before it (no run id; `hardware-test` wrote raw serials).
- **Run id** is random per run and is also the first line of
  `events.jsonl`. **Checkout** is the commit the tool ran from, `+dirty`
  with uncommitted changes.
- **Device** says *physical device* or *simulated MK.2 (procedure check,
  not a hardware test)*. A simulated result is never evidence about
  hardware.

`hardware-test` then lists each step with passed, **failed** or skipped
and its `t_ms`. `hardware-effects` lists each step with PASS, **FAIL** or
**INCONCLUSIVE**, the owner's answer and why, then the evidence lines of
each step and where each kind of evidence comes from.

### `events.jsonl` (`hardware-effects`)

One JSON object per line. `t_ms` is milliseconds since the tool started,
on a monotonic clock, so every event of a run can be ordered and timed
against the others; `source` says who saw it:

| Source | Events |
| ------ | ------ |
| `tool` | `run` (first line: `run`, `tool`, `format`, `started_unix_ms`), `step` (start and verdict), `answer`, `simulatedInput` (`--mock`), `cancelRequested`, `processCheck` |
| `ipc` | the agent's event stream: `state`, `device`, `action` (each probe press), `terminalStarted`, `terminalExited`, `keyEffect`, `keyEffectCleared`, `keyEffectExpired`, workflow events, `error` |
| `agent-log` | `gesture` (recognised by the agent), `log` (terminal sessions, key feedback, warnings and errors; redacted), `agentPerf` (one window of the [agent-side counters](#agent-side-counters)) |
| `mock-device` | `frame` (`--mock` only): images a simulated key got since the last poll (every 20 ms) |

`metrics.tsv` has the agent's CPU and resident memory, sampled with `ps`
once a second (`t_ms`, `cpu_percent`, `rss_kib`).

The keys a test profile binds to report presses run Clear Key Effect with
its defaults: an action meant for key presses and gestures that ends the
effects of its own run on the pressed key, of which a press has none. It
changes nothing, succeeds, and its `actionCompleted` event names the
input. (Log message, which the tools used before, is declared for Multi
Action steps and workflow nodes only, and every first press logged a
context warning.)

## What is measured

All numbers are **agent-side**: they are what the agent and this tool
observe on the computer. Nothing measures when the device actually shows
an image (photons) or when a key was physically pressed: display latency
on the device is **not measured** by either tool, and H11 says so in its
evidence.

| Measurement | Simulated MK.2 | Physical MK.2 |
| ----------- | -------------- | ------------- |
| Input → action (tool sends input, the action's `actionCompleted` arrives) | yes | no (the press time is unknown) |
| Effect frame intervals, images per flash (polled every 20 ms, ±20 ms) | yes | no |
| HID read → service task, dispatch, action, gesture times (agent counters) | yes | yes |
| Frame scheduling lag, image encoding, flush (USB write) times, writes per second (agent counters) | yes | yes |
| Agent CPU and memory (`ps`, `metrics.tsv`) | yes | yes |

H11 passes when the agent wrote at most 60 key images in any second, the
dispatch plus action time is at most 250 ms and, with `--mock`, the
polled pulse frames are at least 90 ms apart on average. Over a run, a
timing is shown as the median of the windows' p50s, the worst window's
p95 and the maximum; the 250 ms limit applies to the sum of the dispatch
and action medians. On hardware H11 is INCONCLUSIVE without agent counters
(an agent built before them) and when they saw no dispatch, no action or
no key image write: a timing without samples is unknown, not zero.

## Agent-side counters

`hardware-effects` starts its agent with `DECKPILOT_PERF_STATS=1` and
`DECKPILOT_PERF_RUN=<run id>`. Any agent can be started so, also a
release build and also for `hardware-test` or a session by hand:

```sh
DECKPILOT_PERF_STATS=1 DECKPILOT_PERF_RUN=manual-1 deckpilot-agent --headless
```

`1` gives one window a second; a number from 100 to 60000 is the window
in milliseconds. Off (the default) every hook costs one relaxed atomic
load and reads no clock. On, the agent logs one `INFO` line per window in
which anything happened, target `deckpilot_agent::perf`, never one per
event, so a busy device does not flood the log:

```
INFO deckpilot_agent::perf: perf run=0123456789ab seq=2 uptime_ms=2010 unix_ms=… window_ms=1000
  inputs=3 input_queue=n:3,p50:22us,p95:22us,max:28us dispatch=n:2,p50:27us,p95:27us,max:2231us
  gesture=… action=… detached=- frames=0 frame_lag=- images=0 image_queue=- flushes=0 flush=- brightness=0
```

(one line in the log; wrapped here). A timing is `n` (count), the 50th and
95th percentile (nearest rank: of two samples, the larger) and the
maximum, in microseconds, of up to 4096 samples a
window (beyond that only `n` and `max` grow); `-` is no sample.

| Field | Measures |
| ----- | -------- |
| `inputs` | inputs the device threads read from the HID driver |
| `input_queue` | from the HID read returning to the service task taking the input |
| `dispatch` | from an input (its read) or a recognised gesture (an input or a passed deadline) to its dispatch |
| `gesture` | from a sequence's first press to the dispatch of its gesture; includes the double-click window and a long press's hold |
| `action` | the binding's run on the service task: an action in place from dispatch to done; a plugin action, workflow or terminal session until it was handed off |
| `detached` | a plugin action's run on its own thread |
| `frames`, `frame_lag` | key effect and scrolling title frames sent on the animator's timer, and how late it woke for them |
| `images`, `image_queue` | key images handed to the driver, and encoding and queueing them |
| `flushes`, `flush` | the driver's flushes of queued images: the USB writes on a Stream Deck |
| `brightness` | brightness writes |

Correlation: `run` ties the lines to the tool's run (the tool ignores
others), `seq` and `uptime_ms` (monotonic, since the counters started)
order the windows, and `unix_ms` (the window's end, wall clock) places
them on the tool's `t_ms` (`window_end_t_ms` in `events.jsonl`, to within
the drift between the clocks). Individual presses are not correlated with
individual writes: the unit is the window. The lines hold no serial, name
or path. The counters live in `apps/agent/src/perf.rs`; the hooks are in
the agent's device thread (`devices.rs`, around every call into the
driver, which is how the HID driver's reads and writes are timed without
logging in `crates/deckpilot-hid`), the service task (`service.rs`,
`service/gestures.rs`) and the animator (`animation.rs`).

## Before sharing evidence

- The report header says *physical device*, and the format and run id are
  there.
- `grep -rn "$HOME" <dir>` and a search for the device's serial find
  nothing.
- A PASS that only a simulated device could produce is not reported as a
  physical result, and no agent-side number is reported as display
  latency.
