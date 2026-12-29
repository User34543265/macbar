# macbar

Find and organize files on your PC by asking in plain English. The AI model runs
entirely on your own computer, so your requests and file names never leave it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/organize-dark.png">
  <img src="docs/organize-light.png" width="440" alt="macbar with the request 'move invoices into Billing'. Under the heading 'Needs your approval' it lists a new folder and two files to move, with Cancel and Approve buttons and the note 'Nothing changes until you approve'.">
</picture>

macbar is a Windows on Arm desktop app built with [Tauri](https://tauri.app)
(Rust, HTML, CSS and JavaScript) and [llama.cpp](https://github.com/ggml-org/llama.cpp).
It's a small bar in the corner of the screen that a hotkey shows or hides.

## What you can ask

- **Find:** "PDFs about taxes from last month", or just "that tax thing from the charity"
- **Move:** "move invoices into Billing"
- **Rename:** "rename the IMG photos to Lake Trip"
- **Create a folder:** "create a folder called Receipts"
- **Undo:** "undo" puts back the last move or rename

Not sure what to type? The start screen has examples to click. Every step after that
is labeled, with **Stop** while macbar is thinking and **Back** once it has answered.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/search-dark.png">
  <img src="docs/search-light.png" width="440" alt="macbar with the request 'PDFs about taxes from last month'. It shows two matching files, with the filters it used in a line below them.">
</picture>

If macbar can't do something, it says why and, where it can, suggests the closest
thing it can do:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/suggest-dark.png">
  <img src="docs/suggest-light.png" width="440" alt="macbar with the request 'delete old invoices'. It says macbar can't delete files, and offers two buttons: 'Find old invoices' and 'Move invoices into &quot;To delete&quot;'.">
</picture>

## How it works

1. A small local model, [Qwen3-4B](https://huggingface.co/Qwen/Qwen3-4B-GGUF),
   turns your request into a short form: what to do, which files, and any names
   you gave.
2. Rust checks the form, works out exact dates and sizes, and searches the folders
   you chose.
3. A search is forgiving. It allows for typing mistakes, similar words ("cv" finds
   a resume), rough dates ("a few weeks ago") and one wrong detail. Files that only
   nearly fit are listed separately as close matches.
4. You can change the filters it used under **Adjust filters**. These match exactly,
   and work on their own without a model.
5. To organize, Rust builds the exact list of changes. Nothing happens until you
   approve it, and each step is logged so it can be undone. This never uses the
   forgiving matching, so a loose guess can't move a file.
6. Suggestions come from fixed rules in Rust, not from the model. Choosing one is the
   same as typing it, so changes still need your approval.

## Safety

A language model can be wrong, or be talked into things, so macbar doesn't rely
on it to behave. The Rust code sets the limits:

- **It can only fill in a form.** There is no shell or code tool, and it never
  writes a path. Folder and file names must be words from your request.
- **It can't choose where to look.** Only folders picked in the Windows dialog are
  searched or changed.
- **It never sees your files.** Results go from Rust to the screen.
- **Nothing changes without approval.** You approve the exact list of moves,
  renames and new folders first. Undo works the same way. Rust checks everything again first, and
  logs each step before doing it.
- **Nothing can be deleted or replaced.** There is no delete code, and a move
  or rename fails if the name is already taken. For the same reason, undo leaves
  new folders in place. It never reads what is inside your files.
- **Searches can't leave your folders.** Links are never followed, and each
  result's real location is checked. Tests cover `..`, similarly named folders
  and Windows junctions.
- **It uses the internet once.** It downloads one fixed model file and uses it only
  if its SHA-256 fingerprint matches. Nothing about you or your files is sent.
- **The model is private to the app.** Its server accepts connections only from
  this PC, needs a random key, and is ended by Windows if macbar crashes.

## Results

Measured on a Snapdragon X Plus laptop with 16 GB of memory.

**Loose descriptions.** Each request searches a list of 46 made-up files. It counts
as correct if a wanted file comes first and any others are in the first five.

| Version | Correct |
| --- | --- |
| First | 16 of 20 |
| After showing partial matches, with 20 new requests | 20 of 20 |

A real PC has far more files, so expect more unrelated results there.

**Exact filters.** Here a request counts as correct only if every filter
is exactly right.
Each score uses 20 requests that weren't used for tuning.

| Version | Correct |
| --- | --- |
| First | 14 of 20 |
| Current | 17 of 20 |

All three current misses dropped a topic word. For example, "budget
spreadsheet" searched for every spreadsheet. The requests are in
[`src-tauri/eval`](src-tauri/eval).

**Organizing.** A separate set of 20 requests scored 20 of 20. All of these
requests were written for this project, so other people's wording may do worse.

**CPU or GPU.** Median of 8 requests, in the slower of two runs. This was measured
before the model also suggested similar words, which makes requests a little slower:

| | CPU | Adreno GPU (OpenCL) |
| --- | --- | --- |
| Each request | 1.7 s | 1.6 s |
| Loading the model | 10.4 s | 37.4 s |
| Loading it again | 3.0 s | 7.8 s |

The GPU saved about a tenth of a second per request but took longer to load, so
macbar uses the CPU.

## Run it

You need a Windows on Arm PC with about 5 GB of free memory, and the ARM64
versions of [Git](https://git-scm.com), [Rust](https://rustup.rs),
[Node.js](https://nodejs.org) and the
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
(the C++ workload, with the ARM64 tools and a Windows 11 SDK).

**1. Get the code**

```powershell
git clone https://github.com/User34543265/macbar.git
cd macbar
npm ci
```

**2. Download llama.cpp** (15 MB)

```powershell
curl.exe -L --create-dirs -o llama.cpp\cpu.zip https://github.com/ggml-org/llama.cpp/releases/download/b13368/llama-b13368-bin-win-cpu-arm64.zip
Get-FileHash llama.cpp\cpu.zip
Expand-Archive llama.cpp\cpu.zip llama.cpp\b13368
```

The hash should be
`657C75770F99E64AD1BE8714244AF0889E68FA77CB12FC080867E497286C7598`.

**3. Start macbar**

```powershell
npm run dev
```

macbar opens as a small bar in the bottom-right corner. The first time, it downloads
its AI model (2.5 GB) and shows the progress. You can pause it, and it carries on
where it stopped if the connection drops or you close macbar. Meanwhile, choose
**Add folder** to pick a folder it can search.

After that, macbar opens ready to use. To try a different `.gguf` model, open
**Advanced** in settings.

**Ctrl+Shift+Space** shows or hides macbar from any app. Escape closes the panel,
then hides the window. To close macbar completely, use **Quit macbar** in settings.

## Tests

```powershell
npm test
```

To score the real model on the 20 requests as well, after macbar has downloaded it:

```powershell
$env:MACBAR_TEST_MODEL = "$env:LOCALAPPDATA\io.github.user34543265.macbar\models\Qwen3-4B-Q4_K_M.gguf"
npm test -- -- --ignored --nocapture real_model_final_score
```

## Limits

- It searches file names, types, dates and sizes, not the text inside files.
- Words such as "old" and "recent" work for finding files, but are too vague for
  moving or renaming them.
- One plan can change up to 200 files, and can't combine requests such as "photos
  and invoices".
- It runs only on Windows on Arm, and there is no installer yet.
- Requests in languages other than English haven't been tested.

## License

[MIT](LICENSE). llama.cpp (MIT) and Qwen3-4B (Apache 2.0) are downloaded
separately and have their own licenses.
