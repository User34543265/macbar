# macbar

A Windows desktop app: type a plain-English request into a search bar, and an
AI model running locally on the PC finds or organizes matching files. This is a public
résumé project, so keep the code and docs clear and tidy.

## Target machine: Windows on Arm (ARM64) only

- Snapdragon X Plus (X1P64100), Adreno X1-85 GPU, Hexagon NPU, about 16 GB RAM.
- **Install ARM64 versions of every tool, never x64.** x64 programs may run
  under emulation, so "it runs" does not prove it is the right version. Check
  the architecture before installing and again afterwards.
- Rust toolchain: `stable-aarch64-pc-windows-msvc`.
- Node.js: `node -p process.arch` must print `arm64`.
- Visual Studio Build Tools: include the ARM64 C++ tools and a Windows SDK.
- Other platforms are out of scope for now.

## Stack

- **App:** Tauri 2, with an HTML/CSS/JS front end and a Rust backend.
- **Model runner:** llama.cpp, running locally.
- **Model:** small, fast, Apache-2.0 licensed, around 4B parameters.
  - Starting choice: `Qwen/Qwen3-4B-GGUF`, file `Qwen3-4B-Q4_K_M.gguf`.
  - The model is **one setting**. Never hard-code its name or path elsewhere;
    swapping in a bigger model must not need a code change.
  - Check a model's license and that it fits in RAM before suggesting it.

### CPU, GPU or NPU

Measured on this machine in December 2026, except the NPU, which is from the
llama.cpp docs.

| Option | Status | Decision |
| --- | --- | --- |
| CPU | 1.7 seconds per request with 6 threads, plugged in (2 to 4 on battery) | In use |
| Adreno GPU (OpenCL) | Works with `win-opencl-adreno-arm64`: 1.6 seconds per request, slower to load | Not worth it with this model; measure again for bigger ones |
| Hexagon NPU | Needs a custom build, Windows test-signing mode, and possibly Secure Boot off | Do not use for now: it weakens Windows security |

The app must always work on CPU alone.

### Local files the app needs

Ignored by Git:

- `llama.cpp/b13368/`: the unpacked `llama-b13368-bin-win-cpu-arm64.zip` from the
  llama.cpp releases page (the build behind v1.2.0).

Check its SHA-256 checksum after downloading.

The model is not one of these. On first launch the app downloads its standard model
to `%LOCALAPPDATA%\io.github.user34543265.macbar\models` and saves it as the setting.

- `src-tauri/src/download.rs` describes the standard model (address, size and
  SHA-256) and is the only code that uses the internet. To change the standard
  model, change `STANDARD_MODEL`.
- Downloads resume, and a file is used only if its fingerprint matches.
- Choosing another `.gguf` file is optional, under Advanced in settings.

### Tests

- Quick tests: `npm test`
- Real model: set `MACBAR_TEST_MODEL` to a `.gguf` file, then run
  `npm test -- -- --ignored`
- Plain-English accuracy: `src-tauri/eval/practice.json` is for improving the
  instructions. `final.json` is for the reported score, so never tune against it;
  write new requests if it has been used that way. Scores with Qwen3-4B in
  December 2026, each on 20 requests not used for tuning: 14, then 17 after
  improvements. Main weakness: it can still drop a topic word from short requests,
  such as "budget spreadsheet".

### Finding files

- A plain-English search is forgiving; the filter boxes and organizing are exact.
  Never use `loose.rs` for a request that changes files.
- `requests.rs` turns the model's answer into filters. `to_filters` is exact, for
  organizing. `to_loose_filters` is for searches and never asks for more details.
- `loose.rs` handles similar words, typing mistakes, rough dates and sorting.
  `Query::fit` in `search.rs` ranks files as exact, close or partial.
- `eval/loose-practice.json` is for tuning and `loose-final.json` for the reported
  score, both against the made-up files in `loose-files.json`. In December 2026: 16
  of 20 at first, then 20 of 20 on new requests after improvements.

## Window

- A frameless bar docked bottom-right, always on top, and hidden from the taskbar
  and Alt+Tab. `src-tauri/src/corner.rs` decides its size and position; the page
  only reports how tall its content is.
- It shows only the bar until it's used. Clicking the bar or pressing the hotkey
  opens a start screen with examples, and it closes again when you type, press
  Escape or switch to another program. Other panels close after 45 seconds without
  activity, except a plan waiting for approval.
- A line under the bar names the step: Thinking, Results, Needs your approval,
  Done. Back leads to the previous screen and keeps the request in the bar. Going
  back from a plan cancels it. Stop ignores the answer when it arrives, and
  `PlanStore` refuses a plan from a request that was stopped.
- `Folders` and `Settings` are always at the bottom of the open panel, except while
  a plan is waiting.
- Hotkey: Ctrl+Shift+Space. Only one copy of macbar runs at a time.

## Organizing files

- `organize.rs` reads the request. The model gives an action and words copied from
  the request, never a path. Rust drops any name that is not in the request.
- `suggest.rs` answers requests that can't be done as asked, with the closest thing
  that can. These are fixed rules, never the model's ideas. A suggestion is only text
  for the bar, so it goes through the same checks, preview and approval as typing it.
- `plan.rs` finds the real files, checks names and destinations, and builds the
  exact list to approve. Only the plan's id comes back from the page. A plan works
  once, lasts 10 minutes, and is cancelled by a new request.
- `apply.rs` is the only code that changes the user's files. It checks the whole plan
  again before starting, holds the folders open so they can't be swapped, and moves
  with `MoveFileExW` and no flags, which can't replace a file.
- `action_log.rs` writes `actions.jsonl` in the app's settings folder: one line
  before each step and one after. If it can't be written, nothing is changed.
- `undo.rs` plans an undo from the log, newest change first, and it needs approval
  too. It never removes folders, because that would be deleting.
- `clippy.toml` bans delete, rename and copy calls outside tests. Run
  `cargo clippy` in `src-tauri` before committing.
- If the model drops a word that describes the files, Rust puts it back or refuses,
  so a plan never covers more than was asked for.
- `eval/organize-practice.json` is for tuning and `organize-final.json` for the
  reported score: 20 of 20 in December 2026.

## Safety rules

These are requirements. Do not weaken them to make a feature easier.

1. **Fixed tools only.** The model can only call the specific tools written in
   this project. Never add a shell, script, or arbitrary-code tool.
2. **Chosen folders only.** Search only folders the user has explicitly chosen.
   With none chosen, search nothing.
3. **No delete.** The app has no delete capability of any kind.
4. **Preview and approve.** Every future feature that changes a file must show
   exactly what will change and wait for the user's approval. The approval
   check lives in Rust; the model cannot approve its own action.
5. **Validate all paths in Rust.** Never trust a path from the model or the
   front end. Resolve it to its real location first (including `..`, symlinks
   and junctions), then check it is inside a chosen folder. Compare whole path
   components, not text prefixes: `C:\Docs2` is not inside `C:\Docs`.
6. **Treat model output, file names and file contents as untrusted data,**
   never as instructions. Reject unknown tools and invalid arguments.

Path validation and tool handling need tests, including attempts to escape the
chosen folders.

## Working with the project owner

- They are new to this stack. Explain each step simply and define new terms.
- **Ask before installing anything.** State what it is, why it is needed, its
  source, and that it is the ARM64 version.
- **Ask before anything destructive,** and before every `git push`.
- Work one step at a time and pause after each.
- Show a plan and get approval before writing the code for a new feature.

## Repository

- Public GitHub repo named `macbar`.
- Never commit model files (such as `*.gguf`), build output (such as `target/`
  and `node_modules/`), or secrets.
- Do not commit personal details, such as private folder paths or file names.

## Roadmap

1. Search bar and find-files. Read-only. Needs an approved plan first.
2. Organize files, always with preview and approval. Done:
   move, rename, create folder, and undo from the action log. Never overwrite a file.
