# Bungie Jump

A Windows desktop assistant written in Rust. Speak or type a command, check which window is selected, and watch the assistant work. Local commands such as opening Downloads or numbering visible controls work without an AI account. An optional planner can interpret longer requests against the current screen.

![Assistant window with the voice button, command editor and example commands](docs/BungieJump-Assistant.png)

[High-level design](docs/HLD.md) · [Low-level design](docs/LLD.md) · [Module map](docs/HLD.md#module-map) · [Data flow](docs/HLD.md#data-flow) · [Use cases](docs/HLD.md#use-cases)

## Start on Windows

Use 64-bit Windows on x86-64, PowerShell, Git, `curl.exe`, `tar.exe` and Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. Install stable Rust with the MSVC toolchain, or let setup attempt to install it. The first build needs internet access for dependencies and speech files.

```powershell
git clone https://github.com/SushantBaarna/Bungie-Jump.git
Set-Location .\Bungie-Jump
.\Start.cmd
```

The launcher checks the build fingerprint. When a build is needed, setup downloads Moonshine Base English and Silero VAD, builds the release, runs tests and decodes a sample WAV before launching. Subsequent starts can reuse a verified build. Compiled binaries and downloaded weights are excluded from Git.

For a build without launching the interface, run the following from the repository root.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\setup.ps1 -NoLaunch
$env:BUNGIE_MODELS = (Resolve-Path .\models).Path
$app = Join-Path $env:LOCALAPPDATA 'BungieJumpRust\target\release\bungie-jump.exe'
& $app --check-command "Open Notepad then type Hello"
```

The examples below use `$app` from this PowerShell session. A manual Cargo build uses its own target directory unless you set `CARGO_TARGET_DIR`.

## First session

1. Choose **Models → Offline** to try local commands. Select your intended target window and check the title in the toolbar.
2. Press **Ctrl + K** to focus the command box or **Alt + Shift + Space** to toggle the microphone. Click a suggestion to edit it before running.
3. Choose **Run** for normal routing. **Ask AI** sends the goal to the selected planner. Review the proposed action when prompted.
4. Press **Esc** to interrupt execution and release synthetic inputs. This cannot undo a click or text already sent.

| Try saying | What to expect |
| --- | --- |
| Open Downloads | Open the local folder. |
| Show numbers | Label accessible controls in the target window. |
| Click number 7 | Use the current numbered target. Check its label first. |
| Find files named resume | Search supported folders under your Windows profile. |
| Take a note review the slides | Review a Markdown note before saving. |
| Open YouTube and search for Rust tutorials and play the first one | Separate the search from playback. Completing the follow-up requires a planner and an accessible page. |

## Voice and control settings

Under **Voice & Safety**, use **Voice** for input devices, models, gain, pauses and vocabulary. **Automation** controls hands-free execution and confirmations. **Appearance** controls the floating bar, cursor and highlights. **Privacy** manages excluded applications.

- **Accuracy mode** waits for the completed phrase, except for early stop handling. Compatible decoders can compare transcripts. Disagreement or an unsupported approximate correction brings the wording back for review.
- **Live steering** can act on partial speech when Accuracy mode is off. Use Accuracy mode if you often revise a sentence midway.
- **Personal vocabulary** accepts one name or mapping per line. For example, `pie charm = PyCharm` helps with launch targets. An exact saved phrase takes precedence. The contextual corrector leaves dictated and quoted payloads alone.
- **Secondary cursor** shows the agent’s position independently of the normal pointer. Some actions still require focus, and some applications do not support background interaction.

Stop listening to change models. Expand **Download Additional Voice Models**, select and verify a pack, then select it under **Speech model**. Optional GGUF packs use the local transcribe.cpp runtime. The [catalog](src/packs.rs) contains pinned downloads, sizes and checksums. Check each model’s license before use.

```powershell
& $app --install-voice-runtime
& $app --install-voice Cohere2Nano
& $app --test-voice --model=Cohere2Nano --compare
```

Moonshine Base works without that runtime. The optional catalog includes Cohere 2 Nano, Q6 and Q8, Moonshine Medium, Qwen3-ASR, Parakeet Ultra, GigaAM, IndicFlex Bengali and language-specific Whisper packs. Compare the same recording across engines before choosing one for your microphone.

## Planning and integrations

| Choice in Models | Connection |
| --- | --- |
| Offline | Local router, file search, notes and supported command chains |
| Antigravity or OpenCode | Installed CLI with an authenticated ACP session |
| Claude Code or Codex | Installed and signed-in CLI |
| OpenAI, Anthropic or Gemini | Session key or `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `GEMINI_API_KEY` respectively |
| Ollama / Local Server | Running OpenAI-compatible endpoint and an available model |

Use **Test Connection** before a multi-step run. Model availability, vision support and reasoning options depend on the provider. Keep credentials out of source files and terminal transcripts.

For a trusted Model Context Protocol client, use the absolute executable path as its command, `["--mcp"]` as arguments and the stdio transport. The server exposes `desktop_observe`, `desktop_act`, `desktop_status` and `desktop_stop`. This process can operate your desktop. Read the [MCP boundaries](docs/LLD.md#mcp-boundaries) before connecting a client.

## Data and permissions

Speech decoding runs locally. A planner request can include the transcript, window title, accessible UI text, recent actions, selected files or screenshots. Using a remote model or an authenticated CLI may send that data outside your machine. Exclusions and password-field checks do not redact every pixel of a screenshot. Close sensitive windows before sharing screen context.

| Location | Contents |
| --- | --- |
| `models/` | Baseline speech files, optional `voice/` weights and `voice-runtime/` DLLs |
| `%LOCALAPPDATA%\BungieJumpRust\audio.json` | Settings, saved phrases, personal vocabulary and exclusions |
| `%LOCALAPPDATA%\BungieJumpRust\` | Setup download cache and build output |
| `%USERPROFILE%\Bungie Jump Notes\` | Saved Markdown notes |

## Diagnostics and development

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\setup.ps1 -CheckOnly
& $app --providers
& $app --test-voice --moonshine
& $app --check-speech "Open get hub" "Type get hub"
& $app --check-command "Open Downloads" "Open Notepad then type Hello"
& $app --ui-check --check-overlay
& $app --ui-check --check-pill
cargo test --release --locked
```

The command probes print routes without acting. Speech probes omit live window context. The sample WAV checks decoding, not accuracy on your voice. The UI checks exercise display components without performing a user task.

| Symptom | Check |
| --- | --- |
| Compiler or linker missing | Install the C++ build tools and Windows SDK, then reopen PowerShell. |
| Missing or incomplete baseline model | Run `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\setup.ps1 -RefreshModels -NoLaunch`. |
| Optional downloads fail | Check GitHub and Hugging Face connectivity. Select Moonshine Base while offline. |
| Wrong target or missing controls | Refocus the intended window, inspect Diagnostics and refresh the numbered labels. Elevated or custom-rendered apps may expose limited controls. |
| Task stops as unverified | Inspect the target before retrying. A previous action may already have taken effect. |

## Credits

Bungie Jump draws on [BUADive](https://github.com/AliSharjeell/BUADive). Its [original MIT notice](docs/BUADive-LICENSE.txt) is retained for the upstream material. The Windows app uses eframe/egui, CPAL, sherpa-onnx, Silero, Moonshine, Windows UI Automation and optional [transcribe.cpp](https://github.com/handy-computer/transcribe.cpp). Third-party components and model weights have their own terms.
