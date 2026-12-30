# Bungie Jump 1.0 — BUA Dive–Class Windows Computer-Use Agent (Rust)

Speak while it works. Change your mind mid-task. See every move.

## What's New in 1.0 (BUA Dive Parity)

- **Floating Dynamic Notch & Click-Through Desktop Overlay** (`src/overlay.rs`): Always-on-top Dynamic Notch pill (top or bottom docked) + click-through full-screen overlay displaying the animated **Agent Cursor**, **Speculative Pre-Glide** while reasoning, glowing **Screen Highlights** (`"Show me where Save is"`), and **Set-of-Mark (`#1..#48`)** badges (`"Show numbers"` / `"Click number 7"`).
- **Live 3-Word Mid-Flight Voice Steering & Keep-Mic-Alive** (`src/steer.rs`, `src/speech.rs`): Emits partial steering every ~3 words (`IncrementalWordSteerer`), acts on clear multi-clause prefixes (`"Open YouTube and ..."`), fences mid-sentence revisions via monotonic `intent_generation`, and keeps the microphone active while tasks run so you can redirect, interrupt, or say `"Stop"` anytime.
- **Structured Windows UIA DOM (`e1..eN`) + Live Target Verification** (`src/controls.rs`): Dedicated persistent STA UIA worker thread extracting compact ~180-token DOM snapshots with element IDs, roles, bounding rects, values (redacting passwords), browser tabs, `element_at_point` (`"What does this mean?"`), and `verify_live_target` pre-click staleness checks.
- **Pure-Rust GDI Screen Capture, 48-Tile CV & Set-of-Mark** (`src/vision.rs`): 96×54 luma + Sobel-edge 48-tile delta detection (`<8 ms`), PNG screenshot capture with image hash deduplication, and `#1..#48` Set-of-Mark badge stamping.
- **Persistent Warm ACP & Multi-Provider BYOS/BYOK Engine** (`src/planner.rs`, `src/provider.rs`): Warm `agy acp` and `opencode acp` sessions (`0 ms` cold boot after first turn), plus Claude Code CLI, Codex CLI, OpenAI, Anthropic (with `{"steps":[` zero-preamble prefill), Gemini, Ollama/local server, Offline, and BUADive desktop delegation. API keys stay strictly in RAM.
- **Batched `steps_first` + RIL v2 + Thought Pre-Glide + 10-Turn Pre-Compaction** (`src/task.rs`, `src/agenda.rs`, `src/gate.rs`): Batches tool chains, parses RIL v2 (`«click!e4>type!"hi">key!return»`), pre-glides the cursor during model reasoning, manages nested mid-task interruptions with a LIFO task stack (`"Scratch that"`, `"Don't do the previous task"`), enforces `ExecutionGate` + `excluded_apps` + un-bypassable consent before destructive actions, and exports millisecond-timed Markdown/JSON traces.
- **Built-in MCP Server (`--mcp`)** (`src/mcp.rs`): Exposes `desktop_observe`, `desktop_act`, `desktop_status`, and `desktop_stop` over JSON-RPC 2.0 `stdio`.

## Launch & Diagnostics

Double-click **Start.cmd** (or run `.\release\bungie-jump.exe`).

```powershell
# Run automated unit tests
cargo test --release

# Inspect live structured Windows UIA DOM & token count
.\release\bungie-jump.exe --uia-dump

# Probe detected local BYOS CLIs
.\release\bungie-jump.exe --providers

# Run built-in JSON-RPC 2.0 MCP Server (stdio)
.\release\bungie-jump.exe --mcp

# Test local voice engine offline (Cohere Nano or Moonshine Base)
.\release\bungie-jump.exe --test-voice
.\release\bungie-jump.exe --test-voice --moonshine
```

## Attribution

The native speech ABI declarations in `src/cohere.rs` and architectural concepts are inspired by and adapted from [BUADive](https://github.com/AliSharjeell/BUADive) by Ali Sharjeel under the MIT license in `BUADive-LICENSE.txt`. Other components include `sherpa-onnx`, ONNX Runtime, Moonshine, Silero VAD, CPAL, and `eframe`/`egui`.
