# Bungie Jump low-level design

[Overview](../README.md) · [System design, use cases and DFDs](HLD.md)

## Module structure

The crate has two entry paths. [main.rs](../src/main.rs) dispatches diagnostic switches and the stdio server before creating the eframe application. In GUI mode, `Studio` owns the current target, microphone receiver, speech settings, draft, recent transcripts, task controller and overlay state.

```mermaid
flowchart TD
    Entry["main.rs"] --> GUI["Studio"]
    Entry --> Tools["MCP and diagnostic commands"]
    GUI --> Audio["Mic and speech events"]
    GUI --> Run["Task"]
    GUI --> Display["OverlayState and theme"]
    Audio --> Run
    Run --> Schedule["TaskAgenda and pending approval"]
    Run --> Model["Config and provider adapters"]
    Run --> Gate["ExecutionGate"]
    Gate --> Native["Windows action"]
    Native --> Wait["Wait and fresh UI snapshot"]
    Wait --> Run
```

| Source | Contract and responsibility |
| --- | --- |
| [main.rs](../src/main.rs) | Poll events, reconcile transcripts, handle keyboard shortcuts and render Assistant, Models, Voice & Safety and Diagnostics. |
| [theme.rs](../src/theme.rs) | Fonts, colors, reusable controls, branding and microphone visualization. |
| [audio.rs](../src/audio.rs) | Enumerate CPAL inputs, open capture and resample to 16 kHz. |
| [speech.rs](../src/speech.rs) | Load settings and recognition engines, segment speech using Silero, decode speech and emit `Event` values. |
| [cohere.rs](../src/cohere.rs) | Bind the transcribe.cpp C ABI, validate structure sizes and manage model handles for optional packs. |
| [packs.rs](../src/packs.rs) | Catalog, runtime installation, download verification, progress and model selection. |
| [correction.rs](../src/correction.rs) | Collect allowed target vocabulary and return a corrected phrase plus an approximate-match flag. |
| [steer.rs](../src/steer.rs) | Classify speech signals, emit incremental decisions and track cancellation and intent generations. |
| [agenda.rs](../src/agenda.rs) | Track the active goal and suspended goals, including replacement and resumption. |
| [task.rs](../src/task.rs) | Route goals, poll planning workers, queue steps, stage visible input, coordinate approval and record outcomes. |
| [provider.rs](../src/provider.rs) | Provider configuration, capability checks, prompt construction, HTTP requests and parsing into `AgentDecision`. |
| [planner.rs](../src/planner.rs) | Open, reuse and reset ACP subprocess sessions. |
| [cli.rs](../src/cli.rs) | Adapt Claude Code and Codex process protocols to the planner interface. |
| [stream.rs](../src/stream.rs) | Read streaming responses, reject incomplete streams and identify retryable transport errors. |
| [gate.rs](../src/gate.rs) | Target exclusions, risk labels, action identities, duplicate detection, consent and trace records. |
| [desktop.rs](../src/desktop.rs) | Observe the target, route supported commands, launch apps or URLs and deliver Windows input. |
| [controls.rs](../src/controls.rs) | Own the UI Automation worker, enumerate accessible elements and installed apps, check live bindings and invoke controls. |
| [pointer.rs](../src/pointer.rs) | Resolve the receiving window, convert screen coordinates and deliver supported secondary clicks and scrolls. |
| [vision.rs](../src/vision.rs) | Capture pixels, compare visual tiles and prepare marked PNGs. |
| [wait.rs](../src/wait.rs) | Poll conditions, normalize changing labels and detect stale bindings. |
| [overlay.rs](../src/overlay.rs) | Track display state and render the independent command bar, including its native rounded window region. |
| [markers.rs](../src/markers.rs) | Draw cursor, highlights and numbered tags using small nonactivating layered windows. |
| [files.rs](../src/files.rs) | Recognize file queries, search supported profile folders and read bounded text. |
| [attachment.rs](../src/attachment.rs) | Convert a selected clipboard image into a planner attachment. |
| [mcp.rs](../src/mcp.rs) | Parse line-delimited JSON-RPC, dispatch desktop tools and return structured results over stdio. |

[build.rs](../build.rs) locates the Windows resource compiler and prepares the executable icon. [setup.ps1](../setup.ps1) manages the build fingerprint, model files and launch checks. [Start.cmd](../Start.cmd) starts that script from the repository directory.

## Command lifecycle

```mermaid
sequenceDiagram
    actor User
    participant UI as Studio
    participant Task
    participant Model as Planner
    participant Win as Windows
    User->>UI: Speak or type
    opt Recognition needs review
        UI-->>User: Show candidate and alternative
        User->>UI: Edit or accept
    end
    UI->>Task: Submit goal and target
    Task->>Win: Read target and accessible controls
    Win-->>Task: Snapshot if available
    alt Supported local goal
        Task->>Task: Route and queue steps
    else Planner needed and configured
        Task->>Model: Goal, context and history
        Model-->>Task: Proposed steps
    end
    loop Each eligible action
        Task->>Task: Check identity, target and policy
        opt Consent required
            Task-->>User: Display proposed effect
            User->>Task: Approve or decline
        end
        alt Permitted and still current
            Task->>Win: Dispatch action
            Win-->>Task: Result or fresh observation
        else Stale, blocked or declined
            Task-->>UI: Stop, ask or refresh
        end
    end
    Task-->>UI: Result, trace or uncertainty
    UI-->>User: Show outcome
```

### Recognition and correction

1. `audio::Sampler` converts the input rate to 16,000 samples per second. A 512-sample frame is 32 ms. The voice detector identifies utterance boundaries independently of transcription.
2. `speech::listen` sends microphone and transcript events to the UI. An alternate decoder is optional. Exact dictation comparisons preserve letter case and punctuation.
3. `correction::Context::collect` can consult installed applications for a launch command or request a bounded set of UI labels for an eligible window. It checks the process and window identity. Context collection uses separate control bindings so it cannot overwrite the executor's live IDs.
4. `Context::correct` checks saved phrases and supported target prefixes. Normalization and edit distance are limited to the target. Ties are left unchanged. The UI retains the original transcript and asks for review when the candidate lacks adequate support.
5. In Accuracy mode, the completed phrase drives dispatch. Partial steering has a separate path when enabled. Stop and changed intent invalidate in-flight work.

### Routing and planning

`task::dry_run_route` and normal local execution share the priority below. A forced AI request skips local routing.

| Order | RoutePreview variant | Result |
| --- | --- | --- |
| 1 | `FileSearch` | Run the local search worker and display matches. |
| 2 | `OfflineChain` | Queue dictation, note or supported sequential actions. |
| 3 | `LocalFast` | Queue a deterministic tool and preserve any remaining instruction. |
| 4 | `NeedsPlanner` | Ask the configured provider or explain the limitation in offline mode. |

For example, “Open YouTube and search for Rust tutorials and play the first one” produces a URL with the query `Rust+tutorials`. The remaining instruction is to play the first result. The planner needs fresh page context. Reissuing the original search would lose progress.

`Config::ask` chooses the transport. `extract_decision` normalizes supported replies into ordered `PlannedStep` values with a tool name and JSON arguments. Partial output may inform the UI before the decision is ready. An illustrative response for a result already expected on screen is shown below.

```json
{
  "steps": [
    {"tool": "wait", "args": {"wait_for": "Saved", "timeout_ms": 5000}},
    {"tool": "done", "args": {"summary": "The Saved label is visible.", "wait_for": "Saved"}}
  ]
}
```

The example exercises the condition parser. It does not create or save a document.

### State and concurrency

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Routing: goal accepted
    Routing --> Planning: planner required
    Routing --> Checking: local steps
    Planning --> Checking: plan ready
    Checking --> Approval: consent needed
    Approval --> Checking: approved and rechecked
    Approval --> Idle: declined
    Checking --> Acting: permitted
    Acting --> Observing: wait or navigation
    Acting --> Checking: next step
    Observing --> Checking: stable evidence
    Observing --> Planning: bounded recovery
    Checking --> Idle: finish or block
    Planning --> Idle: error or cancel
    Acting --> Idle: stop
    Observing --> Idle: timeout or stop
```

This is a conceptual lifecycle. The implementation represents pending work with fields on `Task`, an activity indicator, a step queue, worker events and optional approval, wait and visible-action state.

- The UI polls workers instead of running provider calls in its frame loop. A dedicated STA worker owns UI Automation objects. Snapshots carry serializable observations and per-snapshot IDs.
- `ActionKey` combines `run_id`, `plan_revision` and `seq`. The execution gate also tracks DOM generation, navigation changes, prior consequential attempts and uncertain actions. An old asynchronous reply cannot authorize a newer goal.
- `GateVerdict` can allow an operation, reject stale cancellation or intent, reject a duplicate or changed window, hold navigation, request consent or prevent an uncertain retry. The approval path rechecks context before delivery.
- Secondary pointer actions use window-relative messages where supported. Keyboard input and native focus remain shared resources. Staged typing and pointer movement are interruptible.
- A planner run has a 24-turn ceiling. The transient transport retry budget is at most three retries per turn and six across the run. Recovery from a failed observation has a separate limit of two replans. A transport retry is not permission to repeat desktop input.

### Observation and verification

| Condition | Interpretation |
| --- | --- |
| `wait_for` | An eligible label matches one of the pipe-separated alternatives. |
| `wait_gone` | No matching label is visible in a complete, nonempty observation. |
| `watch_id` | A bound node changes from a baseline. |
| `expect_text` | An exposed name or value matches the expected text. |
| `expect_focus` | The named control has keyboard focus. |
| `expect_window` | The window title contains the specified text. |

Use one condition per check. A conditional wait defaults to 8 seconds and clamps a requested timeout to 500–30,000 ms. Repeated observations guard against transient states. Navigation compares normalized snapshots so changing timers alone do not keep a page busy. A success message without supporting evidence after actions can be reported as unverified. An observed label establishes only what the UI exposed.

### MCP boundaries

`--mcp` runs a stdio server with protocol version `2024-11-05`. It handles initialization, tool listing and calls independently of the GUI task queue. A harmless discovery request is shown below.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}
```

- `desktop_status` reports process and foreground metadata. `desktop_observe` requests a bounded UI Automation snapshot.
- `desktop_act` dispatches one supported tool. Exclusion and approval checks depend on available context. A request requiring approval can return an error instead of opening a GUI prompt. This path does not implement the entire interactive execution gate.
- `desktop_stop` releases synthetic inputs in this server path. Use **Esc** in the GUI to cancel the active GUI task.
- Use trusted clients only. Do not treat the desktop server, screen capture or a provider subprocess as an isolation boundary.

## Verification plan

| Area | Repeatable check | What still needs an interactive test |
| --- | --- | --- |
| Speech | `cargo test --release --locked` and `--test-voice --moonshine` | Same commands recorded with the user's microphone in a quiet and a noisy room |
| Routing | `--check-command` with a chain and a search follow-up | Real browser navigation and playback |
| Context | `--check-speech` with a misspelled app and literal dictation | Similar labels, excluded windows and focus changes |
| Feedback | `--ui-check --check-overlay` and `--ui-check --check-pill` | Scaling, multiple monitors and visibility over different backgrounds |
| Recovery | Unit tests for cancellation, stale targets, waits and retry budgets | Stop during typing and verify no further characters appear |
| Provider | Parser and transport tests | Authentication, model permissions and live provider behavior |

See the [README](../README.md#diagnostics-and-development) for command examples and the setup build path.
