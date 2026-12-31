# Bungie Jump high-level design

[Getting started](../README.md) · [Implementation details](LLD.md)

Bungie Jump is a single-user Windows assistant. Its main job is to turn a spoken or typed goal into actions against a particular window while giving the user a chance to review, redirect or stop execution. The desktop application and the stdio tool server are separate launch modes of one executable.

## System context

```mermaid
flowchart TD
    User["Desktop user"] -->|Speech, text, decisions| App["Bungie Jump"]
    App -->|Transcript, markers, results| User
    App <-->|UI Automation, input, pixels| Desktop["Windows applications"]
    App <-->|Optional planning| Planner["Model endpoint or CLI"]
    App <-->|Settings, models, notes| Disk[("Local files")]
    Client["Trusted MCP client"] <-->|JSON-RPC over stdio| Server["Bungie Jump in MCP mode"]
    Server <-->|Observe and act| Desktop
    Server -->|Read settings| Disk
```

A local command can finish without a planner. An offline model can still open a website, and a local CLI can call a remote service. The connection used for planning and the network effects of a desktop action are separate decisions.

## Use cases

The rounded nodes represent user goals. Dotted arrows show optional extensions. A confirmation or transcript review interrupts only the paths that require it.

```mermaid
flowchart TD
    U["Desktop user"] --> Speak(["Speak or type a command"])
    U --> Settings(["Configure models and permissions"])
    U --> Interrupt(["Pause, redirect or stop"])
    Speak -.-> Review(["Review uncertain wording"])
    Speak --> Local(["Run a supported local command"])
    Speak --> Plan(["Plan a multi-step goal"])
    P["Selected provider"] --- Plan
    Local --> Act(["Operate the target window"])
    Plan --> Act
    Act -.-> Confirm(["Approve a sensitive step"])
    U --- Confirm
    Act --> Inspect(["Inspect the outcome"])
    Interrupt --> Inspect
```

```mermaid
flowchart TD
    Client["MCP client"] --> Status(["Read desktop status"])
    Client --> Observe(["Inspect the foreground window"])
    Client --> Request(["Request one action"])
    Client --> Release(["Release synthetic input"])
    Request --> Check(["Apply action checks"])
    Check --> Allowed(["Execute permitted tool"])
    Check --> Denied(["Return a refusal or error"])
```

| Scenario | Starting condition | Expected outcome | Exception |
| --- | --- | --- | --- |
| Open Downloads | Desktop session available | Local route opens the folder | Report a launch error |
| Correct a name | Accuracy mode enabled | Review an uncertain target or accept a saved mapping | Ambiguous candidates are left unchanged |
| Click a numbered control | Current UI snapshot available | Resolve and recheck the target | Refresh stale bindings before another attempt |
| Search and play a video | Planner and accessible browser available | Route search, inspect results, attempt playback and check evidence | Missing evidence yields an uncertain outcome |
| Save a note | Dictated note body present | Confirm and write a Markdown file | Rejecting the prompt leaves the note unsaved |
| Interrupt a task | A run is active | Drop stale work and release input on Stop | Completed external effects persist |

## Module map

The application keeps presentation, coordination and platform work in Rust modules within the same crate. The arrows show responsibility handoffs. They are not a complete list of Rust imports.

```mermaid
flowchart TD
    Main["main.rs · Studio and entry points"]
    Main --> View["theme · overlay · markers"]
    Main --> Speech["audio · speech · correction · steer"]
    Speech --> Models["packs · cohere"]
    Main --> Task["task · agenda"]
    Speech -->|Final goal or steering| Task
    Task --> Planning["provider · planner · cli · stream"]
    Task --> Local["files · attachment"]
    Task --> Policy["gate · wait"]
    Main --> MCP["mcp · stdio mode"]
    MCP --> Policy
    Policy --> Platform["desktop · controls · pointer · vision"]
    Platform -->|Observations| Task
    Task -->|Execution state| View
```

| Subsystem | Main decision | Design consequence |
| --- | --- | --- |
| Voice | Decode locally and use the selected accuracy policy | Optional model downloads are independent of the planner account |
| Routing | Prefer deterministic routes when the user selects Run | Supported actions avoid a model round trip |
| Planning | Translate provider replies into a common ordered action list | Provider-specific transports stay outside the Windows executor |
| Execution | Bind target identity, revision and consent to the active run | A screen change can invalidate a previously useful step |
| Feedback | Draw small native marker windows and an independent command bar | The main window can lose focus while the user watches the target |
| Persistence | Keep preferences and notes on disk, with active work in memory | Closing the process interrupts the run. There is no durable task queue |

## Data flow

### Level 0 · Context

```mermaid
flowchart LR
    Human["User"] -->|Audio, commands, approvals| BJ(("0. Assistant"))
    BJ -->|Feedback and results| Human
    BJ -->|Input and launch requests| OS["Windows"]
    OS -->|Window state and pixels| BJ
    BJ -->|Goal and selected context| AI["Optional planner"]
    AI -->|Proposed steps or response| BJ
```

### Level 1 · Desktop session

```mermaid
flowchart TD
    User["User"] -->|Audio| Decode(("1. Recognize speech"))
    Config[("D1. Settings and vocabulary")] --> Decode
    Models[("D2. Model files")] --> Decode
    Decode -->|Transcript and alternative| Route(("2. Review and route"))
    User -->|Typed goal or correction| Route
    Route -->|Local steps| Check(("4. Check and execute"))
    Route -->|Unresolved goal| Plan(("3. Prepare plan"))
    Plan <-->|Context and response| Provider["Planner"]
    Plan -->|Proposed steps| Check
    Config --> Check
    User -->|Consent or stop| Check
    Check -->|Input| Windows["Windows applications"]
    Check -->|Confirmed note| Notes[("D3. Markdown notes")]
    Windows -->|Current state| Observe(("5. Observe and verify"))
    Observe -->|Updated context| Plan
    Observe -->|Result or uncertainty| User
    Check -->|Action events| Trace[("D4. In-memory run trace")]
```

### Level 2 · Speech review

```mermaid
flowchart TD
    Mic["Microphone"] -->|PCM| Sample(("1.1 Resample"))
    Sample -->|16 kHz frames| Detect(("1.2 Detect speech"))
    Detect -->|Utterance| ASR(("1.3 Decode"))
    ASR -->|Primary and optional alternate| Correct(("1.4 Correct target"))
    Context[("Aliases, vocabulary and app names")] --> Correct
    Screen["Eligible window labels"] --> Correct
    Correct -->|Candidate and confidence flags| Decide(("1.5 Apply review policy"))
    Decide -->|Uncertain| Edit["Editable transcript"]
    Decide -->|Eligible for dispatch| Route["Command router"]
    Edit -->|User accepts or edits| Route
```

This last diagram describes completed speech. Live steering can send partial events earlier. A recognized stop can interrupt work without waiting for a second transcript.

## Deployment and failure boundaries

- **Windows process.** The eframe UI owns session state. Audio capture, UI Automation, planning and downloads use workers. The desktop must be interactive for actions that need focus.
- **Runtime files.** Setup prepares the baseline ONNX models and native runtime dependencies. The optional transcribe.cpp DLL and GGUF weights live under the model directory. The Git repository carries source, icons and documentation.
- **Provider boundary.** Screen text is untrusted and may contain private data. Provider calls can include UI labels, goal history and images. Authentication belongs to the selected CLI, session key or environment. A local server's downstream behavior is outside this app.
- **Failure handling.** The task controller bounds planner retries and recovery. It can request a fresh observation after navigation. An uncertain action must be checked before repeating it. Stop cannot reverse a side effect that has reached Windows.
- **Limits.** UI Automation coverage varies by application. Custom graphics surfaces, modal windows, elevation boundaries, scaling and changing focus can invalidate observations. Recognition quality depends on the audio and selected model. A matching label alone does not prove a transaction completed.
