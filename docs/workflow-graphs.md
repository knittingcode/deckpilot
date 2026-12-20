# Workflow graphs

Workflows can be graphs of connected nodes instead of a list of steps. This
document describes the model, the contract modules implement to provide
nodes, and how the engine runs a graph. The code lives in
`crates/deckpilot-core/src/graph/`.

## Compatibility

A workflow has `steps` and, optionally, a `graph`. Without a graph it runs
with the sequential engine exactly as before; nothing is converted
automatically and no stored workflow changes. When the graph editor opens a
sequential workflow it converts the steps (`graph::from_steps`) and shows
**migration notes** where the graph behaves differently. The graph is stored
only when the user saves it; the step list stays untouched.

The one documented difference: a step with "previous step succeeded/failed"
checks the step directly before it in the graph, while the sequential engine
checks the last step that ran. The conversion notes every case where this
matters (the step before is itself conditional).

## Model

| Node | Ports | Purpose |
|---|---|---|
| Trigger | `out` | Start; exactly one |
| Action | `out`, `error` | Runs an action instance of the profile |
| Condition | `true`, `false` | Output equals a value, output not empty, node succeeded, active project is |
| Parallel | `out` (several) | Starts its branches at the same time |
| Join | `out` | Waits for all incoming branches |
| Loop | `out` | Runs another workflow of the profile 1–100 times |
| Sub-workflow (`call`) | `out`, `error` | Runs another workflow once with inputs; its outputs become the node's |
| Outputs (`output`) | `out` | Sets the workflow's declared outputs for the node that called it |
| Set variable (`setVariable`) | `out` | Assigns the run's variables for the nodes after it |
| Delay | `out` | Waits up to 10 minutes; cancellable |
| Question | `true`/`false`, `option<n>` or `out` | Asks the user; the run pauses until the answer ([interactive nodes](#interactive-nodes)) |
| Checklist | `out` | Items to tick; the run pauses until it is complete |
| Wait | `out` | Pauses the run for 1 minute to 7 days, across restarts |
| Stop | — | Ends the workflow successfully |

Graphs are acyclic; repetition is a Loop node, and a workflow may not run
itself through Loop or Sub-workflow nodes (directly or through others;
nesting at most four levels). Only
Parallel may connect one port to several nodes, and only Join may have
several incoming connections. At most 200 nodes.

Node ids are readable slugs (`git_status`) because data mappings refer to
them. Editor positions are stored with the nodes and ignored by the engine.
The stored format has a `version` (currently 1) for future migrations.

*Node succeeded* is the node's result: true only when the node itself
succeeded, never because it has outputs. A node that failed may still pass
outputs to its error path (or through `out` with *Continue*): a failed
Run Command or Interactive Terminal node its `exitCode` and `errorCode`,
and an Action node the `errorCode` the engine gave it (`declined`, a launch
failure's code, …), plus, for `terminal.run`, `status`, `exitCode` and the
other session results. A Condition can read those; *node succeeded* stays
false. A paused run knows it after a restart from the reports it stored.

### Data mapping

An action node's parameter can take its value from an earlier node or a
variable:

- **Output**: the whole value of `steps.<node>.output.<key>`, with an
  optional default when the output is missing;
- **Template**: text with `{{ … }}` placeholders: node outputs
  (`steps.<node>.output.<key>`), shared variables (`shared.<namespace>.<name>`)
  and system variables (`system.project.current.key`, `workflow.execution.id`,
  …; see `docs/action-architecture.md` §5–6);
- **Variable** (`{ "type": "variable", "reference": "shared.projects.favorite",
  "default": {…} }`): the whole value of a reference with any root, keeping
  its native type — a project id fills a project parameter, an integer an
  integer one, a resource a resource one. The optional default is a typed
  value used when the reference has no value.

Substitution is plain text. There are no expressions, filters or code; values
are never evaluated or passed to a shell, and placeholders inside values are
not expanded again. Validation checks that the referenced node runs before
(is an ancestor) and declares that output. At run time node outputs are
converted to the parameter's kind (whole numbers, true/false, project keys of
this profile); resource parameters cannot take a node output. Mappings refer
only to node ids, output keys and variable keys, so they are portable between
computers. The same mappings fill Sub-workflow inputs, Outputs and Set
variable values (as text, converted to the declared kind).

**Checks before the run.** Besides node references, validation checks the
type of every reference whose type is known: system variables always, shared
variables when the caller passes their definitions
(`WorkflowGraph::validate_with_variables`) — unknown variables, values that
cannot fill their parameter (a project id into a whole number), defaults of
the wrong type, credential names or resources inside a template, and
sensitive variables flowing into outputs, variables or inputs that are not
marked sensitive. A node output whose declared kind can never fit its
parameter is a warning, so graphs accepted before keep running. Stored
graphs, including `steps.` templates, load and run exactly as before; the
format version stays 1.

**Resolution at run time.** References other than node outputs are resolved
through the run's injected resolver (`RunServices`; the agent's resolver
comes with the variable store, until then such references fail with
`reference-unavailable`). Each node resolves in its own context: the run's
project as it is at that node — after a project selection earlier on its
path, and per parallel branch — never the application's active project; the
running workflow; and the run's execution id. Mappings are resolved once per
node, before its first attempt; retries reuse the values. A reference
without a value fails the node with `reference-missing`, `reference-type`,
`reference-denied` or `reference-unavailable` (routed through `error` like
any failure); messages name the parameter and the reference, never a value.
A sensitive value reaching an output, variable or input that is not marked
sensitive fails the node (`mapping`).

### Sub-workflows

A workflow can declare a typed interface (stored as optional `inputs` and
`outputs` of the workflow; workflows without them are unchanged):

- **Inputs**: `key`, `label`, `kind` (a `ValueKind`: text, whole number,
  yes/no, path, URL, project key), `required`, `default`, `sensitive`. The
  workflow's nodes read an input as an output of its start node
  (`steps.start.output.<key>`), with the same mappings as everywhere else.
- **Outputs**: `key`, `label`, `kind`, `sensitive`. An **Outputs** node
  (`{"type": "output", "values": {"<key>": <mapping>}}`) sets them from
  earlier nodes. Several may run (for example one per branch); the one that
  finishes later overrides the keys it sets. Outputs no Output node sets are absent.

A **Sub-workflow** node (`{"type": "call", "workflow": "<id>", "inputs":
{"<key>": <mapping>}, "policy": {...}}`) runs another workflow of the same
profile once:

- **Inputs** are mappings, exactly like action parameters: one earlier
  output or text with outputs; nothing is evaluated. An input without a
  mapping gets its default; a required input must be mapped. Values are
  converted to the input's kind when the node runs (whole numbers and
  yes/no must parse, project keys must belong to the profile); a value that
  does not convert fails the node with `mapping` before the callee starts.
- **Outputs**: the callee's declared outputs become the node's outputs, so
  later nodes map them as `steps.<node>.output.<key>`. Output values are
  converted to their kind by the Outputs node that sets them.
- **Execution.** The callee runs with the node's project context, under a
  token that is cancelled when the run is cancelled or at the node's
  timeout (default 10 minutes, at most 10). The callee shares the run's
  four node threads: when other branches hold them, its parallel branches
  run one after another on the node's thread, and that time counts against
  the timeout ("Concurrency and resource safety"). Its project changes
  continue after the node, as with a Loop. Its own nodes are not reported;
  the node reports its status, outputs and error. A failure of the callee
  fails the node with `subworkflow.failed` ("Greet failed: hello: …"), a
  timeout with `timeout`, a cancellation is `cancelled`. Failure handling
  works as for actions (`error` port, *continue*); sub-workflows are never
  retried.
- **Running on its own.** A workflow with required inputs cannot be run
  directly (from the app or a deck); it is meant to be called. Optional
  inputs take their defaults when it runs on its own.
- **Validation**: the callee exists in the profile; no recursion, directly
  or indirectly, through Sub-workflow and Loop nodes alike; at most four
  levels of nesting; every required input is mapped and only declared
  inputs are; references to a Sub-workflow node use outputs the callee
  declares; Outputs nodes set only declared outputs; declared keys are
  unique and valid and defaults fit their kind. A Loop cannot run a
  workflow with required inputs.
- **Sensitive values.** A value that comes from a sensitive output (an
  action's, a sensitive input, a sensitive sub-workflow output) may only be
  passed to a sensitive input or set as a sensitive output; validation
  rejects anything else. Mapped into an action's parameter, whole or in a
  template, or referenced (`steps.…`) in the action's own parameters, it
  keeps its flag like a sensitive variable does: the node's
  report leaves it out, and an action that never passes a sensitive value
  to a program (`terminal.run`: `terminal-sensitive-value`) or never shows
  one (`notifications.*`: `notification-sensitive-value`) refuses it.
  History and live events keep only a Sub-workflow
  or Outputs node's non-sensitive declared outputs, and never the inputs a
  start node received.

### Variables

A workflow can declare **variables** (optional `variables`: `key`, `label`,
`kind`, `initial`, `sensitive`): typed values that live for one run.

- **Setting.** A **Set variable** node (`{"type": "setVariable", "values":
  {"<key>": <mapping>}}`) assigns one or more variables with the usual
  mappings (one output, or text with outputs; nothing is evaluated).
  Values are converted to the variable's kind; a value that does not fit
  fails the node with `mapping`.
- **Reading.** Nodes read a variable as an output of the pseudo-node
  `vars`: `steps.vars.output.<key>` (in templates `{{ steps.vars.output.key
  }}`), with the same mappings and conditions as any output. No new syntax:
  in a workflow that declares variables the node id `vars` is reserved;
  workflows without variables are unchanged.
- **Values flow along the connections**, like the project context: a node
  sees the value set by the last Set variable node on its path, otherwise
  the initial value (a variable without one has no value; a mapping with a
  default can cover that). Branches of a Condition each set their own
  value; the node after the Join sees the value of the branch that ran.
- **Parallel branches** that set the same variable are resolved at the
  Join by the rule for project contexts: branches that set it since they
  split must end with the same value, a branch that did not set it agrees
  with anything, and different values fail the Join with
  `variable-conflict` — no branch silently wins. Validation warns about
  such writes.
- **Scope.** Variables belong to one run: every run starts from the initial
  values, and nothing is shared with other runs, workflows or profiles. A
  sub-workflow has its own variables and gets the caller's values only
  through its declared inputs.
- **Sensitive variables** follow the sensitive-value rule: a sensitive value
  may only be set into a sensitive variable, and a sensitive variable only
  passed on to sensitive inputs, outputs or variables. History and live
  events show a Set variable node's non-sensitive variables only.
- **Validation**: valid, unique keys (at most 32), initial values of their
  kind, Set variable nodes set only declared variables, references name
  declared variables, `vars` is not used as a node id.

## Interactive nodes

A **Question**, a **Checklist** and a **Wait** pause a run until the user
answers, ticks the items, or the time has passed. Code:
`crates/deckpilot-core/src/graph/interactive.rs` (model, answers),
`executor.rs` (pausing and continuing), `apps/agent/src/service/interactions.rs`
(storage, requests), `crates/deckpilot-storage/src/waiting_runs.rs`.
The example `docs/examples/daily-scrum.workflow.json` is the reference
scenario and runs in the tests of the core and of the agent.

```json
{"id": "attended", "type": "question", "prompt": "Did you attend the Scrum meeting?",
 "answer": {"type": "yesNo"}}
{"id": "project", "type": "question", "prompt": "Which project was discussed?",
 "answer": {"type": "choice", "fromProjects": true,
            "options": [{"key": "project_a", "label": "Project A"}]}}
{"id": "after", "type": "checklist", "title": "After the {{ steps.project.output.label }} Scrum",
 "items": [{"key": "report_jira", "label": "Report the meeting in JIRA"},
           {"key": "notes", "label": "Share notes", "optional": true,
            "condition": {"type": "equals", "reference": {"node": "attended", "output": "answer"}, "value": "true"}}],
 "completion": {"type": "allRequired"}, "autoContinue": true}
{"id": "later", "type": "wait", "minutes": 30}
```

**Questions** (`answer.type`):

| Type | Answer | Outputs | Ports |
|---|---|---|---|
| `yesNo` | yes or no | `answer` (`true`/`false`) | `true`, `false` |
| `confirm` | one button | `answer` (`true`) | `out` |
| `choice` | one option | `answer` (its key), `label` | `option0`… when `branch`, else `out` |
| `choice` with `multiple` | `min`…`max` options (default at least one) | `answer` (keys, `,`-separated, in option order), `count`, one yes/no output per option | `out` |
| `text` | `minLength`…`maxLength` characters (at most 2000), `multiline`, `sensitive` | `answer` | `out` |
| `number` | a whole number between `min` and `max` | `answer` | `out` |

A choice with `fromProjects` offers the profile's projects (key, name) as
they are when the question is asked; its own `options` are the fallback
when the profile has no projects. A **branching** choice (`branch`) has an
output per option; choosing an option that is not connected ends that
branch, like answering *No* to a yes/no question whose `false` is not
connected (the Daily Scrum's "No → end"). Other answers branch with
Condition nodes on the question's outputs. A sensitive text answer is used
like a sensitive action output (later nodes may use it; history and events
never show it).

**Checklists** have 1–32 items, each `key`, `label`, `optional` and an
optional `condition` (the predicates of a Condition node, decided when the
checklist is reached: a **conditional item** is shown or not). Labels, the
title, the prompt, descriptions and option labels may contain `{{ … }}`
placeholders (**dynamic labels**), resolved once when the node is reached;
a sensitive value cannot be shown. **Completion**: `allRequired` (default:
every shown item that is not optional), `all`, or `atLeast` *n*. Progress
(ticked / shown items) is the node's state while it waits. With
`autoContinue` (default) the run continues with the tick that completes
the checklist; otherwise the user continues once it is complete. Outputs:
one yes/no per shown item, `checked`, `total`.

**A tick is local.** Ticking an item records it in the run and nothing
else: it never completes a task in another system (a Jira issue, a
worklog). Only an action node that the workflow explicitly connects after
the checklist, reading the item's output, does something outside.

**Pausing.** A run that reaches interactive nodes resolves their texts,
lets every other branch run as far as it can (a Join waits), and then
**pauses**: its thread ends with status `waiting` and a snapshot — node
outputs, project contexts, variables, the node reports so far, the
interactions with their ticks. The agent stores the snapshot in the
encrypted database together with the **workflow definition the run started
with** and its version (a SHA-256 of its JSON). The execution record is
`waiting`; it is not finished and holds no thread, and does not count
towards the four workflows that may run at a time.

**Continuing.** An answer is checked by the core against what was asked
(kind, option keys, limits, lengths, completion) — the same check for every
client; a refused answer leaves the run waiting and says what is wrong. A
fitting answer continues the run on a new thread from the snapshot, with
the stored definition: **a run keeps the version it started with** even
when the workflow is edited (the Pending tasks list says so) or deleted.
The graph is validated again against today's actions, modules and projects;
a run that no longer validates fails instead of continuing. A Wait is due
at a wall-clock time and is continued by the agent's periodic check for the
active profile; a wait that passed while the agent was not running
continues at its next start. Cancelling a paused run (`cancelExecution`)
ends it.

**Bounded.** A workflow has at most one paused run. While it has one,
every start of it — a key, the app, a schedule, an event — is refused
with `workflowPaused` (logged for triggers, shown for keys) until that run
is answered or cancelled; a new start never joins or replaces it, so a
schedule cannot pile up unanswered runs. A profile has at most 64 paused
runs: an interactive workflow does not start beyond that
(`workflowPausedLimit`). A paused run nobody answered, ticked or continued
for 30 days is cancelled as expired (checked when the database opens and
hourly while the agent runs).

**Restarts.** Paused runs survive closing the app, restarting the agent
and rebooting. A run that was continuing from a pause when the agent
stopped continues from the last snapshot the engine handed the agent
(`EffectJournal`, below): read-only nodes run again, and a node that
opens or changes something (a Run Command node, an action whose effect is
not read-only) and was running then is never run again by itself — the
run waits with an **Interrupted** interaction (decision 11): *Retry* runs
it again (the user's explicit choice), *Mark as done* continues through
`out` with the output `interrupted` = `true`, or the run is cancelled.
(Before graph format 2 the nodes run since the pause ran again.)

**Safety.** Answers stay in the paused run's row (encrypted database) and
are deleted with it when the run ends or its profile is deleted.
**Private data** (a Run Command's `stdout` and `stderr`, an HTTP `body`
and `value`, the Website action's `fullUrl`) is kept in the snapshot only
while a node still to run may read it (`steps.<node>.output.<key>` anywhere
in that node's settings or in the parameters of its saved action, or, for
a Transition node, in the workflow's transition conditions;
`WorkflowGraph::readers`); the node reports in
the snapshot never keep it, nor do the outputs once every node reading it
has run. A checkpoint (what Back restores) keeps it on the same rule for
the state it holds. The engine leaves it out of every snapshot it hands
the agent (pauses and the `EffectJournal` checkpoints), so encrypted
migration backups, which copy `workflow_waiting_runs`, hold no more than
that (#692). A snapshot stored by an earlier version keeps what it holds
until the run continues, ends or expires. *Known gaps:* private data a Set
variable node copied into a (sensitive) run variable stays with the run's
variables; a Sub-workflow's or Loop's outputs and the start node's inputs
are not private data and are kept as they are. Execution
history and events never contain them: a question's or checklist's
outputs are not declared action outputs, so `safe_report` drops them.
Listing and answering are limited to the active profile and to the
configuration app (`listPendingInteractions`, `answerInteraction`,
`setChecklistItem` refuse other clients); a plugin sees an answer only when
the workflow maps it into one of its action's parameters.

**Validation** (errors unless noted): empty or overlong texts (500
characters), invalid or unknown references in texts, option and item keys
(valid, unique, not `answer`, `count`, `label`, `total`, `checked`), 1–16
options, 1–32 items, limits that contradict each other or the options,
branching with several answers or project options, a completion count
outside 1…items, a Wait outside 1 minute…7 days; warnings for a yes/no
question whose answers lead nowhere, options of a branching choice that are
not connected, and a checklist of optional items only that continues at
once. A workflow with interactive nodes cannot run inside another (Loop,
Sub-workflow). The checks that apply to every graph also cover the new
nodes: missing transitions to missing nodes, references to nodes that do
not run before, nodes the start does not reach, and cycles (loops are
bounded through Loop nodes only).

## Decision nodes (graph format 2)

Interactive Decision Workflows add nodes and options that only graph
format 2 holds. A graph is written as format 1 whenever it uses none of
them (`WorkflowGraph::required_version`, mirrored by the editor), so every
existing workflow and export stays exactly what it was; a DeckPilot that
reads only format 1 refuses a format 2 graph (`graph format 2 is not
supported`) instead of running part of it. No graph was ever written as
format 2 before. Code: `crates/deckpilot-core/src/graph/{decision, command,
url, states, test_mode}.rs`, `executor.rs`; reference example
`docs/examples/after-meeting.workflow.json`.

| Node | What it does | Ports | Outputs |
|---|---|---|---|
| `dynamicChoice` | asks to choose among options read from an earlier node's output or a variable | `out`, `empty`, `error` | `value`, `label`, `description`, `group`, `meta_<k>`; several: `values`, `count`; on `error`: `errorCode` |
| `command` | runs a program with arguments (Run Command) | `out`, `error` | `exitCode`, `stdout`, `stderr` (both sensitive), `truncated`, `timedOut`, `durationMs`; on `error`: `errorCode` |
| `buildUrl` | builds a web address from a base and encoded parts | `out`, `error` | `url`; on `error`: `errorCode` |
| `waitEvent` | waits for an event of `source` matching `match` | `out`, `timeout` | `eventId`, `source`, the matched fields, `timedOut` |
| `transition` | moves the run's business state | `out`, `error` | `state`, `previous`; on `error`: `errorCode` |
| `terminal` | Interactive Terminal: starts the program in a terminal session the user works in and waits until it ends or the user continues | `out`, `error` | `session`, `status`, `exitCode` (when the program exited), `signal`, `startedAt`, `finishedAt`, `durationMs`, `ended`; on `error`: `errorCode` |
| `wait` without `minutes` | Wait for User: until the user continues | `out` | — |
| `stop` with `outcome: failed` | ends the run as failed with `message` | — | — |

Extensions: questions take `required: false` (the user may skip; output
`skipped`, port `skipped` when connected, else `out` — `false` for yes/no),
`default` (a mapping shown pre-filled, never submitted for the user),
`visibleWhen` (a condition; not shown → skipped without asking), the
`dateTime` answer (`mode`: `date` `YYYY-MM-DD`, `time` `HH:MM`, `dateTime`
`YYYY-MM-DDTHH:MM`, local, with `min`/`max`), a text `pattern` (the
linear-time `regex` crate, at most 256 characters, matching the whole
answer) and a number `step`; checklists take `itemsFrom` (items read from
data like a Dynamic Choice's options, never from a sensitive value) and
`deadlineMinutes` (the waiting checklist carries `deadlineMinutes` and
the `dueAt` its caller sets; at that time the caller answers `timedOut`
and the checklist ends through `overdue` with the ticks so far, its
outputs plus `overdue` = `true`; the branch ends when `overdue` is not
connected); actions take `confirm`
(`{prompt}`: the run asks before the action runs, showing its name;
declined → `error` when connected, else the branch ends) and
`policy.onError: ask` (see *Failures* below); conditions take `compare`
(`left`, `op`: `eq ne lt le gt ge contains startsWith in`, `right`; each
side `{reference}` of any root or `{value}`), `isEmpty`, `all`, `any` and
`not` (at most 4 levels, 16 parts). A side without a value makes a
comparison false; a numeric comparison of text that is not a number fails
the node (`condition-not-a-number`). Values never appear in messages.

**Dynamic Choice** reads only what the run has — an earlier node's output
or a variable through the run's one resolver — never a source of its own:
the node that produces the data (a command, an HTTP request, a plugin
action) has its own permissions. `format`: `json` with an RFC 6901
pointer `items` to an array, each item mapped with pointers (`value`,
`label`, `description`, `group`, up to 8 `metadata`); or `lines` with
`skipLines`, a `delimiter` (`tab`, `pipe`, `comma`, `whitespace`) and
named `columns` (`/column`; the last takes the rest of the line). No
regular expressions. Limits: 256 KiB of source, 200 options, 10 000
lines, 16 columns, value 256 characters without control characters or
surrounding spaces, label 500, description 2000. Every problem is a code:
`choice-source-missing` (the producing node did not succeed),
`choice-invalid-json`, `choice-not-array`, `choice-missing-field`,
`choice-duplicate-value`, `choice-source-too-large`, `choice-too-many`,
`choice-invalid-value`; no options → `empty` (or `choice-empty` when it is
not connected). Nothing partial is offered, and **nothing is chosen for
the user**: one option still asks. Sensitive values are of two kinds
(`OutputSpec::sensitivity`): **private data** a program or service
returned — a Run Command node's or the Run Command action's `stdout` and
`stderr`, an HTTP request's `body` and extracted `value` — and
**secrets**: everything else that is sensitive (a sensitive answer, run
variable, workflow input or shared variable, a called workflow's output,
a secret reference, any output a plugin declares sensitive; plugins
cannot declare private data). Private data as the source is refused
unless the node says `showsSensitiveSource: true` (decision 4,
`choice-sensitive-source`); a secret is refused whatever the node says,
so it can never become an option. With the flag the options' `label`,
`description`, `group` and `meta_*` outputs are sensitive (out of history
and events, never shown again); the chosen `value` (one line, at most 256
characters) is the user's pick and stays usable, for example in a Build
URL.

*Residual risk:* the engine cannot tell what a program prints. A command
that prints a secret into the field mapped to `value` (a token in the
task list's `key`) makes it an option and, once chosen, an ordinary
value that later nodes may use and history may keep. Map `value` only
to fields that are identifiers, and do not set `showsSensitiveSource` for
a program that may print secrets.
Option texts are plain one-line text; the resolved options live only in
the paused run (encrypted database), never in history.

**Run Command** takes `command` — one item per line, the program first,
or a whole `argv` project variable — and never a shell string: nothing
splits, quotes or interprets it. `workingDirectory`, `timeoutSeconds`
(1–600, default 60), `maxOutputKib` (1–256, default 64), `acceptExitCodes`
(default `[0]`) and `confirm` are optional; it is never retried
automatically. The engine refuses, before anything runs: a node output or
variable with a line break in an item (`command-line-break`, the M1 and
OD-6 rules), a secret or any sensitive value — a sensitive variable or
node output, in the command or its working folder (`command-secret`:
other programs on this computer can read a command line) — a working
folder from a variable or a node output that is empty (or only spaces) there
(`command-invalid-folder`: it would run in the home folder) — more than 64
items or items
longer than 4096 characters (`invalid-arguments`); validation also refuses
a shell, a program that runs any program it is given, or one that runs
what its arguments say (`git`, `tar`, `rsync`, `scp`, `awk`, `sed`,
`nodejs`…; one list with the terminal,
`script_grants::RUNS_WHAT_ARGUMENTS_SAY`) typed into the command with
interpolated arguments (`command-shell-interpolation`; the agent's runner
judges the program it actually finds, by the same list) and a privileged or
container program (`command-denied-class`). Everything that needs this
computer is the agent's `CommandRunner` (`graph/command.rs`): the
machine-local *Allow running commands*, the terminal's executable
allow-list and denied classes, the consent and the audit log (program
only, never arguments or output). A program that is not allowed yet makes
the run wait with a **Consent** interaction; *Allow* adds exactly that file
to the allow-list and runs the command, *Don't allow* takes `error`
(`command-not-allowed`). A request says whether any item came from a
reference (`interpolated`), so the runner refuses a shell with it. Exit
codes outside `acceptExitCodes` fail the node (`command-exit`; the
outputs stay readable on the error path); `timeout` when it ran out of
time.

**Interactive Terminal** (`terminal`) takes the same `command`,
`workingDirectory`, `acceptExitCodes`, `confirm` and `policy` as Run
Command, under the same rules (no shell with interpolated arguments, no
line breaks, no secrets or sensitive values, never retried by itself);
`timeoutSeconds` and `maxOutputKib` do not apply (the user ends the
session). The agent's runner starts it with `CommandRunner::start_session`
through the terminal's gates (sessions allowed, allow-list, denied
classes, consent, audit; refused where sessions are not supported) and
the run waits with a **Terminal session** interaction (`session`,
`program`). When the session ends, however it ends, the agent answers
`sessionFinished` with the session's result (`status`, `exitCode` only
when the program exited, `signal`, times): an accepted code continues
through `out`; another code (`command-exit`) or a signal DeckPilot did not
send (`terminal-signal`) fails the node. A session the user stopped or
closed makes the run ask instead (retry or mark as done). `sessionEnded` (`exitCode`), what
agents before 0.22 sent, is still accepted. The user may also continue
while it runs (`ended` = `false`, `status` = `started`, no `exitCode`). A
test run mocks or skips it. `terminal.run` with `completion: wait` waits
the same way as an action node ([terminal.md](terminal.md#execution-result-and-wait-mode)).

**Build URL** takes `base` (a variable such as
`{{ projects.current.jira_base_url }}` or a literal; `https`, or `http`
with `allowHttp`; no user name or password), `path` segments, `query`
parameters and a `fragment`. Each part is percent-encoded for where it
goes, so no value can change the scheme, host or port, add a path level
(`/` is `%2F`; a segment of `.` or `..` is refused), start a query or a
fragment; the result keeps the base's origin (`url-origin-changed`) and is
at most 4096 characters. A sensitive value is refused. It builds the
address only: opening it is another node's (an Open URL action, with
`confirm` if wanted). Examples never name a host (decision 14).

**Business states** (per run, decision 5): a workflow may declare
`states` (`initial`, `states` with `key`, `label`, `terminal`,
`transitions` with `from`, `to`, an optional `when` condition and
`reopen` to leave a terminal state, and `onEnter`/`onExit` workflows run
as non-interactive sub-workflows). A `transition` node moves the run's
state along a declared transition whose condition holds, else `error`
(`transition-not-allowed`). `workflow.state` reads the state; history
shows its label.

**Failures that ask** (`policy.onError: ask`, actions and Run Command):
a failure pauses the run with a **Failure** interaction: *Retry* runs the
node again (an explicit choice, never automatic), *Continue* takes `error`
when connected, else `out`, or the run is cancelled.

**Back**: from a waiting interactive node the run may go back to the one
before it (`RunSnapshot::rewind`), which asks again, only when no node
that opens or changes something ran in between; otherwise Back names that
node (`RunSnapshot::back_target`). The snapshot keeps the state before
each of the last 8 interactive nodes.

**Crash safety**: before a node that acts starts, and after it was
recorded, the engine hands the agent a snapshot of the run whose
`inFlight` lists the acting nodes running (`EffectJournal::checkpoint`,
runs that can pause only). See *Restarts*.

**Test runs** (decision 8, `Invocation::test`): a node with a mock returns
it and never runs (a mocked `exitCode` outside `acceptExitCodes` fails the
Run Command node like the command would); without one a Run Command node
and an action that opens or changes something are skipped (`skipped
(test)`, empty outputs) unless side effects are allowed for the run;
read-only actions run. Workflows run by Call, Loop or a state's entry or
exit run as tests too — steps that act are skipped the same way — without
the mocks, which name the started workflow's nodes only (mock the Call or
Loop node to replace a nested workflow). A test run continues after a
pause only with its own test settings (`resume_workflow_as` refuses a
test snapshot without them, and a real run with them): the agent never
continues a test run after a restart.

**Snapshots** are version 3: `revision`, `businessState`, `checkpoints`,
`inFlight` and `test` are new; the captured project context of version 2
is unchanged. Versions 1 and 2 still continue.

**Validation codes** (`GraphIssue.code`): `graph-version-unsupported`,
`branch-unconnected` (warning), `condition-invalid`, `pointer-invalid`,
`choice-sensitive-source`, `command-shell-interpolation`,
`command-denied-class`, `command-secret`, `url-base-invalid`,
`state-unknown`, `transition-invalid`, `action-unsupported` (a paused run
continues past it: the node asks when reached, design D18).

## Module node SDK

Modules provide nodes through their action types. `ActionType::node`
(`NodeSpec`) declares how an action behaves as a node; the editor reads it
from the module list and never imports module code.

| Field | Meaning |
|---|---|
| `version` | Version of the node's parameter and output schema |
| `icon` | Icon name |
| `outputs` | Structured outputs (`key`, `label`, `kind`, `always`) |
| `timeoutMs` | Default deadline (default 30 s) |
| `retrySafe` | Retrying after a failure is safe; retries are refused otherwise |
| `idempotent` | Running twice equals running once |
| `changesContext` | Selects a project: changes the run's project context for the nodes after it |
| `cancellable` | Stops promptly when cancelled or at its timeout (default `false`) |

Together with the action type (namespaced id such as `projects.select`,
name, description, category, parameter schema) and the module manifest
(module id, capabilities, platforms), this is the complete node contract.
Outputs are the `data` of a successful `ActionResult`.

Execution uses the handler interface
`ActionHandler::execute(parameters, context) -> ActionResult`. The complete
contract — schemas, execution context, capabilities, cancellation, timeouts,
retries, errors, progress and compatibility — is in
[Feature modules](modules.md#workflow-node-contract).

The Projects plugin (`deckpilot.projects`, the former built-in `projects`
module, removed in WP-C6) declares its nodes: `select`, `next`/`previous` change
the project (next/previous are not retry-safe), `active` and the resource
actions are idempotent; all output the project's id, key and name, the
resource actions also the resource, its key, kind and value.

## Execution semantics

- **Validation first.** A graph runs only if validation reports no errors:
  node types exist and their module is enabled, the action exists in the
  profile, parameters are valid, references point to earlier nodes and
  declared outputs, projects belong to the profile, loops are bounded, and
  no context-changing action runs in a parallel branch. Errors are attached
  to nodes so the editor can show them in place.
- **Scheduling.** A node starts as soon as all its incoming connections are
  resolved; nodes ready together start in topological order (ties by id).
  Only after a Parallel node do several nodes run at once (at most four at a
  time). Each branch moves on as soon as its node finishes — it does not
  wait for its sibling branches — and each node is reported and recorded
  when it finishes. A Join waits for all its incoming branches. What a node
  sees (earlier outputs, context, variables) depends only on the graph,
  never on timing.
- **Branches.** A node runs if its incoming connection was taken; otherwise it
  is skipped along with everything only reachable through it. A Join runs if
  at least one incoming branch was taken, after all of them are resolved.
- **Failures.** A failed action continues through `error` if connected
  (handled), through `out` with *continue*, and otherwise fails the workflow:
  nodes already running finish, nothing new starts. Errors have a stable code
  (`action.failed`, `timeout`, `mapping`, `parallel-context`, `loop.failed`,
  `subworkflow.failed`, `context-conflict`, `variable-conflict`,
  `unavailable`), a message and whether a retry could help.
- **Retries** (retry-safe actions only): up to five, with exponential backoff.
- **Deadlines.** Each attempt's token is cancelled at its timeout, so
  cooperative actions stop there. A result that arrives after the timeout
  counts as a timeout and its effects (project changes, outputs) are
  discarded.
- **Cancellation** reaches running actions through their token (cooperative
  actions stop at once), and interrupts delays and retry waits; everything
  not yet run is reported as cancelled. A node stopped by a cancellation is
  *cancelled*, never *failed* or *timed out*; an action that finished
  successfully despite a cancellation keeps its result.
- **Project context.** Each run has its own project context; see
  [Project context and the active project](#project-context-and-the-active-project).
  Workflows belong to a profile and only ever see that profile's actions,
  projects and workflows.

A run produces a report with, per node, status, attempts, start and duration,
message, outputs and error, and progress events (`nodeStarted`, `retrying`,
`nodeFinished`) for visualization.

## Project context and the active project

Three things are kept apart:

- **The active project** of DeckPilot: what the deck and the app show, chosen
  by the user (project switcher, Stream Deck controls, the app) — explicit
  operations that change it immediately.
- **A run's project context**: the project a workflow run works with. It
  starts as the active project at the moment the run starts (recorded as the
  run's `initialProject`) and belongs to that run alone.
- **An explicit change of the active project by a workflow**: allowed only
  for workflows with the permission described below.

Inside a run:

- A project-selecting action (its node spec declares `changesContext`)
  changes the context for the nodes after it, along the connections. Nothing
  else — not the active project, not other runs — sees the change.
- Parallel branches each carry their own copy, so branches cannot overwrite
  one another. Project changes in parallel branches are allowed.
- A **Join** merges the contexts of its taken branches deterministically:
  every context carries the nodes that changed it; changes all branches share
  happened before they split. Branches without changes of their own agree
  with anything. Branches with changes of their own must end on the same
  project; otherwise the Join fails with `context-conflict` — no branch
  silently wins.
- The run's **final context** is that of the nodes it ended with, by the same
  rule. When they disagree the final context is the initial one and the
  report says so (`contextConflict`).

The **project scope** of a workflow (`projectScope`) decides whether its runs
may change the active project:

- `execution` — project changes stay in the run. New workflows use this.
- `application` — a permission the user grants per workflow ("May change the
  active project" in the editor). When a run ends on another project than it
  started with, that project becomes the active project, by
  **compare-and-set**: only if the active profile and project are still the
  ones the run started with, and the Projects plugin is active. If the user,
  a device or another run changed the active project meanwhile, their change
  stands; the run records that its change was not made and why. With several
  permitted runs, the first to finish switches and the others are refused.

**Compatibility.** Workflows saved before the setting existed have no
`projectScope`. They behave as before: a workflow whose actions select
projects changes the active project (`application`), any other keeps
changes in its runs (`execution`). The editor shows this derived value and
stores it explicitly when the workflow is saved again. No stored data is
rewritten.

Each finished run records what happened (`project`): `unchanged`,
`keptInRun`, `applied`, or `notApplied` with a reason.

## Concurrency and resource safety

- **Bounded.** At most four workflows run at a time, a workflow runs once at
  a time, and a run runs at most four nodes at a time; nested Loop and
  Sub-workflow runs execute inside their node and share the run's four
  node threads. A run never has more than four node threads active at
  once, however deeply its workflows nest. A nested node that finds none
  free runs on its parent's thread instead of waiting for one, so the
  parallel branches of a nested workflow may run one after another while
  other branches of the run hold the threads; that time counts against
  the Sub-workflow node's timeout.
- **Deterministic inputs.** A node's inputs come only from the nodes on its
  path and from Joins, which merge by fixed rules, so the order in which
  parallel branches finish never changes what a node sees. Only the order
  of reports (finishing order) and which of several parallel Outputs nodes
  setting the same key is last can depend on timing.
- **No shared mutable state.** A run works on its own copies of the profile,
  machine configuration and project context. Action handlers receive
  read-only views; resources are resolved against the node's own context, so
  two runs on different projects resolve different resources.
- **Retries and timeouts** each attempt on a fresh copy of the node's input
  context; a failed or late attempt's changes are discarded.
- **Reentrancy.** A workflow cannot start while it runs; a Loop or
  Sub-workflow cannot run its own workflow (validation rejects recursion
  and limits nesting). Nested runs execute inside their node's thread.
- **One writer.** Only the agent's single task changes runtime state and
  writes execution history; run threads report through a channel.
- **Shutdown.** Running workflows are recorded as interrupted when the agent
  stops; a record still marked running when the database opens (a crash) is
  marked interrupted then. The agent waits for its IPC connections to close
  before it reports that it stopped.

## Triggers

A workflow can start by itself: its optional `triggers` (stored with the
workflow; workflows without them are unchanged) are schedules and lifecycle
events, and `triggersPaused` pauses all of them.

```json
"triggers": [
  { "type": "schedule", "schedule": { "every": "interval", "minutes": 15 } },
  { "type": "schedule", "schedule": { "every": "weekly", "days": ["mon", "fri"], "at": "09:00" } },
  { "type": "lifecycle", "event": "deviceConnected",
    "inputs": { "serial": { "type": "event", "field": "deviceId" } } }
]
```

- **Schedules**: every *n* minutes (1 minute to 7 days), every day at a
  local time, or on chosen weekdays at a local time (`HH:MM`).
- **Lifecycle events**: `agentStarted` (once per agent start, when the
  configuration is first unlocked), `profileActivated`, `projectChanged`
  (within the active profile), `deviceConnected`, `deviceDisconnected`.
- **Inputs.** A trigger gives the workflow's inputs a fixed value or a
  field of the event: `firedAt` (local `YYYY-MM-DD HH:MM`), `profileName`,
  `projectKey`, `projectName`, `previousProjectKey` (project changed),
  `deviceId` (the serial) and `deviceModel` (device events). Values are
  converted to the input's kind as for sub-workflows; a field fits a text
  input or one of its own kind (project keys). Inputs without a value get
  their default.
- **Validation**: intervals of at least one minute, valid times and
  weekdays, only declared inputs, fields the event has, fixed values of the
  input's kind, a value for every required input, and no self-triggering:
  a workflow started by project changes may not change the active project
  (its project scope must be `execution`), or it would start itself again.

**When triggers fire.** The agent runs one scheduler and watches its own
state after every event it handles (active profile, active project,
connected devices):

- only for the **active profile**, and only while the configuration is
  **unlocked** — nothing that happened while locked is replayed; unlocking
  takes the current state as the starting point, and devices connected
  while locked do not count as connected;
- a firing is **skipped** while the previous run of the workflow still
  runs, while its triggers are paused, and when four workflows already run;
- runs are recorded in history with the trigger kind (`schedule`,
  `lifecycle`) and which one (`every 15 min`, `deviceConnected`).

**Time.** The scheduler is checked every few seconds:

- An interval counts real time from when the trigger was first seen (agent
  started and unlocked, profile activated, workflow saved or resumed).
- Daily and weekly times are local wall-clock times in the computer's time
  zone and fire at most once per local date.
- **No catch-up.** A firing may be up to two minutes late; one that is
  later — the computer slept, the agent did not run, the configuration was
  locked — is skipped and never made up. An interval then continues with
  its next due time; a time first seen within its minute waits for the
  next day.
- **Daylight saving time.** A local time that does not exist on a day
  (clocks go forward) does not fire that day; a time that occurs twice
  (clocks go back) fires once. The next day (or week) it fires as usual.
  This also holds where clocks change at midnight or by 30 minutes; tests
  run it in real time zones (Berlin, New York, Santiago, Lord Howe Island).
  Intervals are not affected.

**Event triggers** start a workflow when a part of DeckPilot reports an
occurrence of a named event:

```json
{ "type": "event", "source": "calls.callEnded", "dedupeMinutes": 10,
  "inputs": { "call": { "type": "event", "field": "eventId" } } }
```

- **Sources** are `<owner>.<event>` names registered by the part of
  DeckPilot that observes the event (`EVENT_SOURCES` in
  `crates/deckpilot-core/src/trigger.rs`), only once it reports real
  occurrences — a source never reports one it guessed (a call that ended is
  reported by the Calls engine from the operating system's call state, never
  made up; without such a signal the workflow is started by hand). The one
  registered source is `calls.meetingEnded`: the user pressed a *Meeting
  ended (manual)* key ([calls.md](calls.md#meeting-ended-manual)). A trigger
  naming an unknown source is kept with a warning and does not fire. The
  editor offers the registered sources in the trigger's event list.
- **Reporting** (agent): `AgentHandle::host_event(source, id)` (or
  `host_event_with` and the occurrence's fields, which a Wait for Event's
  `match` compares), or `Agent::host_event_with` inside the agent, with an
  id unique per occurrence (for example the call's id).
- **De-duplication.** Each occurrence starts a trigger once: the same id
  reported again within `dedupeMinutes` (1 minute to 1 day, default 10) is
  ignored. The agent remembers occurrences in the database
  (`workflow_trigger_events`, schema 20, for a day), so one reported again
  after the agent restarted is still ignored; while the database is locked
  it remembers them in memory.
- **Rules** as for every trigger: the active profile only, only while the
  configuration is unlocked (nothing reported while locked is replayed),
  skipped while the workflow runs or its triggers are paused. Fields:
  `firedAt`, `profileName`, `projectKey`, `projectName` and `eventId`.
  Runs are recorded with the trigger kind `event` and the source as detail;
  older readers see the kind as `other`.

In the editor, triggers are edited in the workflow panel (nothing
selected): add a schedule or an event, choose values for the workflow's
inputs, pause them. The start node shows them.

## Running in the agent

Workflows run in the background agent, whether they are started from the
app, a Stream Deck control or another client; no window has to be open.

- **Executions.** Every run gets an execution id. `startWorkflow` answers
  immediately; `runWorkflow` (older clients) answers when the run ends. A
  workflow runs at most once at a time, and at most four workflows run
  together.
- **Snapshot.** A run executes on its own thread with a copy of the active
  profile, the machine configuration and the project selection, so the agent
  keeps serving devices and requests, and configuration changes during a run
  do not affect it. What a run's project changes mean for the active project
  is described below. Workflows without a graph run their steps, reported as
  nodes
  `step_1`, `step_2`, … — the ids the graph conversion gives them.
- **Progress.** Subscribers receive `executionStarted`, `executionProgress`
  (a node started, finished or is retried, with resolved and total nodes) and
  `executionFinished`. Progress is the share of resolved nodes, never an
  estimate of time.
- **Cancellation** (`cancelExecution`) stops a run before its next node or
  attempt and interrupts delays and retry waits; an action already running
  finishes. Locking the configuration cancels every run.
- **History.** Runs are recorded in the encrypted database when they start
  and when they end: state, trigger, times, progress and the report of every
  node. The newest 50 runs per workflow and 500 per profile are kept;
  `clearExecutionHistory` deletes them, and deleting a profile deletes its
  history. Records are runtime state and are not exported.
- **Interruption.** When the agent stops, running workflows are recorded as
  interrupted. The program of a Run Command node is stopped with
  everything it started; what is still running after the agent's 5 s
  wait is ended at once (`docs/terminal.md`, *What ends with a
  command*). A run still marked running when the database is opened (the
  agent crashed or the computer lost power) is marked interrupted then.
  Runs paused at a question, checklist or wait are not interrupted: they
  are `waiting` and continue after the restart
  ([interactive nodes](#interactive-nodes)).
- **Safe outputs.** Reports, events and records only contain the outputs the
  node's action type declares in its node spec (for Sub-workflow and
  Outputs nodes: the workflow's declared outputs), never sensitive ones,
  and messages are shortened to 500 characters. Parameters, workflow inputs
  and other action data are never recorded.
- **Profiles.** Lists, details and cancellation are limited to the active
  profile's runs.

The configuration app reads the agent's list when it opens or the agent
reconnects, so runs started from the deck or before the app restarted appear
with their real progress; running workflows show in the status bar with
progress and a Cancel button.

## Editor

Workflows → a workflow opens in the graph editor (`apps/desktop/src/workflow-builder`):

- **Catalog** (left): the flow nodes (Condition, Parallel, Join, Loop,
  Sub-workflow, Outputs, Delay, Question, Checklist, Wait, Stop) and, per enabled module, the profile's actions of the action types
  the module provides, with a button to create a new action of each type.
  The catalog is built from the module registry; the editor has no
  module-specific code. Search filters by name, description and module.
  Entries are dragged onto the canvas (placed where dropped), or added with
  a click or the keyboard (Enter/Space) after the selected node, connected
  through its first free output and placed where they cover no other node.
- **Canvas** (centre): zoom, pan, minimap, typed outputs (*Next*, *On error*,
  *Yes*, *No*). Connections the engine would reject — into the start node,
  a second connection from an output (other than a Parallel node's), a
  second incoming connection (other than a Join's), cycles — are refused
  while dragging, and dropping one says why. Existing connections can be
  dragged to another node (reconnect) under the same rules. Nodes move by
  dragging or with the arrow keys (selected nodes); each move is one undo
  step. Undo and redo (⌘Z, ⇧⌘Z), copy, cut and paste (⌘C, ⌘X, ⌘V, with
  new node ids), duplicate (⌘D), delete (⌫), save (⌘S); each is one undo
  step, and in a text field these keys stay the field's.
- **Arrange** lays the graph out in columns by distance from the start and
  orders each column to keep branches together and connections from
  crossing (Yes above No). It only runs when asked for and is undoable;
  otherwise node positions are always the user's.
- **View.** A workflow opens where it was left (viewport remembered per
  workflow in this window); a workflow opened for the first time fits small
  graphs and starts larger ones at a readable zoom at the start node.
  Saving keeps the view, selection and panels. Which panels are open is
  remembered; narrow windows start without the catalog.
- **Inspector** (right): the selected node — label, id, problems, its run
  result, and its settings: the action and, per parameter, the action's
  value, a value for this node, or a value **from earlier nodes or
  variables**. Mappings are edited as parts: one output (chosen from the
  declared outputs of nodes that run before, with their types), one
  variable (`shared.…`, `system.…`, `workflow.…`, keeping its type; the only
  way to fill a resource parameter), or text composed of text parts,
  outputs and variables. The editor shows a preview (with the shown run's
  values where known; variables appear as placeholders, their values only
  in the variable picker), references that are missing, malformed or do not
  run before the node, and whether the value fits the parameter (numbers,
  yes/no, choices and projects must convert; a variable's type must fit, a
  credential name or resource never goes into text). Variable references
  are typed until the universal variable picker is connected
  (`VARIABLE_PICKER` in `workflow-builder/variable-reference.ts`). Nothing
  is evaluated in the editor. Then failure handling, retries (only for retry-safe
  actions), timeout (saying whether the action can be interrupted), and
  **about this node**: its type id and version, module, the module's
  permissions, behaviour (retry-safe, idempotent, interruptible, selects a
  project) and its inputs and outputs with their types. A **Sub-workflow**
  node chooses the workflow, maps each of its inputs (required ones say so;
  optional ones show their default), sets failure handling and timeout,
  and lists the outputs it provides. An **Outputs** node maps each of the
  workflow's declared outputs.
- **Inputs and outputs** of the open workflow are edited in the workflow
  panel (nothing selected): key, type, label, required, default and
  sensitive. The start node then offers the inputs to mappings.
- **Variables** are declared in the workflow panel too (key, type, label,
  initial value, sensitive). A **Set variable** node maps each of them, and
  every output picker offers them as *Variable · …*.
- **Validation** is the engine's (`validate_workflow_graph`), run as the
  graph changes. Problems show on the nodes, in the minimap and in the
  status bar. A workflow with errors cannot be saved, so a stored graph
  always runs.
- **Interactive nodes.** A **Question** sets its prompt and description
  (both may hold `{{ … }}` placeholders) and its answer: yes/no,
  confirmation, choice (options with a label and a key; from the
  profile's projects, several answers with limits, or a branch per
  option), text (length limits, several lines, sensitive) or a whole
  number (limits). A yes/no question shows *Yes* and *No* outputs, a
  branching choice one output per option, labelled with the option;
  removing or reordering an option takes its connection along, and
  connections through outputs a question no longer has are removed. A
  **Checklist** sets its title, items (label, key, optional, and *Only
  when…* with the predicates of a Condition node), when it is complete and
  whether it continues by itself; a **Wait** its minutes (1 to 10 080).
  Their outputs appear in the output pickers of later nodes.
- **Pending tasks.** With an agent of protocol 24, the Workflows page has
  *Pending tasks* in its titlebar (with the number of paused runs; in the
  overflow menu while there are none). It opens a panel with every paused
  run of the active profile — workflow, start time, whether the workflow
  was edited or deleted since — and what it waits for: Yes/No, Confirm,
  the options, a text or number field, a checklist whose ticks are stored
  at once (with its progress, and *Continue* once complete), or the time a
  Wait continues. A refused answer shows the agent's reason on the run;
  *Cancel run* ends it. The list is read again on every
  `pendingInteractionsChanged` event and when the agent reconnects. The
  agent's `workflowWaiting` notification is shown in the window's
  language. A paused run is not a running operation in the status bar.
- **Workflows without a graph** keep their step editor. *Open in graph
  editor* converts the steps (`convert_workflow`) and shows the notes where
  the graph behaves differently. Nothing is stored until the graph is saved,
  and the steps are kept.

## Watching runs

The editor shows runs of the open workflow on the canvas, whether they were
started in the editor, from a Stream Deck or while the app was closed:

- **Live.** The newest run is followed automatically: running nodes are
  highlighted (with the attempt when an action is retried), finished nodes
  show succeeded, failed, skipped or cancelled with their duration, and the
  connections a run took are emphasized. The toolbar shows the run's state
  and real progress (resolved nodes of all nodes); the titlebar's Run
  button becomes *Cancel run*.
- **Node details.** Selecting a node shows what it did in the shown run:
  result, attempts, start and duration, its message, a structured error
  (code, message, whether a retry may help) and its outputs — only the
  outputs its action declares.
- **Run details.** Below the history, the shown run is broken down: total
  and summed node time with the slowest nodes, failures with error code,
  action code and whether a retry may help, and a timeline of every node's
  start and duration relative to the run, with parallel branches marked.
  Choosing a node shows its retries, failure and declared outputs (shortened
  previews; sensitive outputs are shown as *not kept*). Retry waits are known
  only for runs watched live; the history keeps only the final attempt.
- **History.** Without a selection, the inspector lists the workflow's last
  20 runs with state, trigger (app or Stream Deck), start time and duration;
  a run is shown on the canvas by selecting it. Running entries have
  progress and Cancel. The history can be cleared. Runs started by a
  schedule or an event show which one.
- **Reconnection.** The list is read again when the window opens or the
  agent reconnects, and node reports of finished runs are loaded on demand,
  so closing and reopening the app loses nothing.
- **Status bar.** Running workflows of the active profile appear as
  background activity with progress and Cancel; failures and interruptions
  raise a notification.

## Roadmap

Milestones: the model, SDK and engine; running graphs in the agent; the
visual editor; watching runs on the graph with their history; sub-workflows
with typed inputs and outputs.
