const { invoke } = window.__TAURI__.core;

const bar = document.querySelector("#bar");
const requestInput = document.querySelector("#request");
const requestButton = document.querySelector("#request-button");
const settingsButton = document.querySelector("#settings-button");
const panel = document.querySelector("#panel");
const panelContent = document.querySelector("#panel-content");
const answerView = document.querySelector("#answer");
const settingsView = document.querySelector("#settings");
const settingsStatus = document.querySelector("#settings-status");
const filterDetails = document.querySelector("#filters");
const filterSummary = document.querySelector("#filter-summary");
const filterForm = document.querySelector("#filter-form");
const filterButton = document.querySelector("#filter-button");
const clearButton = document.querySelector("#clear-button");
const wordsInput = document.querySelector("#words");
const addButton = document.querySelector("#add-folder");
const folderList = document.querySelector("#folder-list");
const noFolders = document.querySelector("#no-folders");
const statusLine = document.querySelector("#status");

const typesInput = document.querySelector("#types");
const afterInput = document.querySelector("#after");
const beforeInput = document.querySelector("#before");
const minSizeInput = document.querySelector("#min-size");
const maxSizeInput = document.querySelector("#max-size");
const resultList = document.querySelector("#result-list");

const modelButton = document.querySelector("#choose-model");
const modelName = document.querySelector("#model-name");
const modelStatus = document.querySelector("#model-status");
const hotkeyLine = document.querySelector("#hotkey");
const quitButton = document.querySelector("#quit");

// The panel closes by itself after this long without any activity.
const IDLE_MS = 45_000;

const BYTES_PER_MB = 1024 * 1024;
const dateFormat = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium",
  timeStyle: "short",
});

let folderCount = 0;
let modelState = "starting";
let searching = false;
let dialogOpen = false;

// The window is only the bar until there's something to show.
function showView(view) {
  answerView.hidden = view !== answerView;
  settingsView.hidden = view !== settingsView;
  panel.hidden = view === null;
  panel.scrollTop = 0;
  settingsButton.setAttribute("aria-expanded", String(view === settingsView));
  if (view !== settingsView) setStatus(settingsStatus, "");
  fitWindow();
  restartIdleTimer();
}

let sentHeight = 0;

// Tells Rust how tall the content is. Rust sets the limits and the position.
function fitWindow() {
  const border = 1;
  const height =
    bar.offsetHeight + (panel.hidden ? 0 : panelContent.offsetHeight + border);
  if (height === sentHeight) return;
  sentHeight = height;
  invoke("set_window_height", { height }).catch(console.error);
}

let idleTimer = 0;

function restartIdleTimer() {
  clearTimeout(idleTimer);
  if (!panel.hidden) idleTimer = setTimeout(closeIfIdle, IDLE_MS);
}

function closeIfIdle() {
  const inUse = searching || dialogOpen || document.documentElement.matches(":hover");
  if (inUse) restartIdleTimer();
  else showView(null);
}

function setStatus(line, message, isError = false) {
  line.textContent = message;
  line.classList.toggle("error", isError);
}

function updateButtons() {
  const hasFilter = [...filterForm.querySelectorAll("input")].some(
    (field) => field.value.trim() !== "",
  );
  const canSearch = !searching && folderCount > 0;
  filterButton.disabled = !canSearch || !hasFilter;
  clearButton.disabled = searching || !hasFilter;
  requestButton.disabled = searching || requestInput.value.trim() === "";
  requestInput.placeholder =
    folderCount === 0 ? "Add a folder in settings to start" : "Ask macbar to find files";
  filterSummary.textContent = summarizeFilters();
}

function summarizeFilters() {
  const parts = [wordsInput.value.trim(), typesInput.value.trim()];
  if (afterInput.value || beforeInput.value) {
    parts.push(`${afterInput.value || "any date"} to ${beforeInput.value || "now"}`);
  }
  if (minSizeInput.value) parts.push(`over ${minSizeInput.value} MB`);
  if (maxSizeInput.value) parts.push(`under ${maxSizeInput.value} MB`);
  const text = parts.filter(Boolean).join(", ");
  return text === "" ? "" : `: ${text}`;
}

function toBytes(field) {
  return field.value === "" ? null : Math.round(Number(field.value) * BYTES_PER_MB);
}

// Rust checks all of these again before using them.
function readFilters() {
  return {
    name_words: wordsInput.value.split(/\s+/).filter(Boolean),
    extensions: typesInput.value.split(/[\s,;]+/).filter(Boolean),
    modified_after: afterInput.value || null,
    modified_before: beforeInput.value || null,
    min_size_bytes: toBytes(minSizeInput),
    max_size_bytes: toBytes(maxSizeInput),
  };
}

function showFilters(filters) {
  const toMb = (bytes) => (bytes === null ? "" : String(bytes / BYTES_PER_MB));
  wordsInput.value = filters.name_words.join(" ");
  typesInput.value = filters.extensions.join(", ");
  afterInput.value = filters.modified_after ?? "";
  beforeInput.value = filters.modified_before ?? "";
  minSizeInput.value = toMb(filters.min_size_bytes);
  maxSizeInput.value = toMb(filters.max_size_bytes);
}

function formatSize(bytes) {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${bytes.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${units[unit]}`;
}

function showResults({ files }) {
  resultList.replaceChildren(
    ...files.map((file) => {
      const item = document.createElement("li");
      const changed =
        file.modified_ms === null
          ? "Date unknown"
          : `Changed ${dateFormat.format(new Date(file.modified_ms))}`;
      for (const [className, text] of [
        ["file-name", file.name],
        ["file-folder", file.folder],
        ["file-details", `${changed}, ${formatSize(file.size_bytes)}`],
      ]) {
        const line = document.createElement("span");
        line.className = className;
        line.textContent = text;
        item.append(line);
      }
      return item;
    }),
  );
}

function describeResults({ files, total, timed_out, unreadable_folders, unavailable }) {
  const count = (n, word) => `${n.toLocaleString()} ${word}${n === 1 ? "" : "s"}`;
  const notes = [];
  if (total === 0) {
    notes.push("No files matched.");
  } else if (files.length < total) {
    notes.push(`Showing the newest ${files.length} of ${count(total, "file")}.`);
  } else {
    notes.push(`${count(total, "file")} found, newest first.`);
  }
  if (timed_out) {
    notes.push("The search stopped after 30 seconds, so some files may be missing.");
  }
  if (unreadable_folders > 0) {
    notes.push(`${count(unreadable_folders, "folder")} couldn't be read.`);
  }
  if (unavailable.length > 0) {
    notes.push(`Not searched, because it's missing or has moved: ${unavailable.join(", ")}.`);
  }
  return notes.join(" ");
}

// With a request, the model fills in the filters first. Either way, the search
// uses exactly what the filter boxes show.
async function search(request = null) {
  searching = true;
  updateButtons();
  resultList.replaceChildren();
  showView(answerView);
  try {
    if (request !== null) {
      filterDetails.hidden = true;
      filterDetails.open = false;
      setStatus(statusLine, "Reading your request…");
      showFilters(await invoke("read_request", { request }));
    }
    setStatus(statusLine, "Searching…");
    const results = await invoke("search_files", { filters: readFilters() });
    showResults(results);
    setStatus(statusLine, describeResults(results));
  } catch (error) {
    setStatus(statusLine, String(error), true);
  } finally {
    searching = false;
    filterDetails.hidden = false;
    updateButtons();
    restartIdleTimer();
  }
}

// Explains what's missing if a request can't be answered yet.
function ask() {
  if (folderCount === 0) {
    showView(settingsView);
    setStatus(settingsStatus, "Add a folder first. macbar only looks in folders you choose.");
  } else if (modelState === "ready") {
    search(requestInput.value);
  } else {
    resultList.replaceChildren();
    filterDetails.hidden = false;
    filterDetails.open = true;
    showView(answerView);
    setStatus(
      statusLine,
      modelState === "starting"
        ? "The AI model is still starting. Try again in a few seconds, or use the filters."
        : "Plain-English requests need the AI model. Check it in settings, or use the filters.",
    );
  }
}

// Windows dialogs open on top, so don't close the panel behind them.
async function withDialog(button, action) {
  dialogOpen = true;
  button.disabled = true;
  try {
    await action();
  } finally {
    dialogOpen = false;
    button.disabled = false;
    restartIdleTimer();
  }
}

// Paths are always added with textContent, never as HTML, so an oddly named
// folder cannot inject anything into the page.
function showFolders(folders) {
  folderCount = folders.length;
  noFolders.hidden = folderCount > 0;
  folderList.replaceChildren(
    ...folders.map(({ path, available }) => {
      const item = document.createElement("li");

      const label = document.createElement("span");
      label.className = "folder-path";
      label.textContent = path;
      if (!available) {
        const note = document.createElement("span");
        note.className = "folder-note";
        note.textContent = "Can't be found right now";
        label.append(note);
      }

      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "Remove";
      remove.setAttribute("aria-label", `Stop searching ${path}`);
      remove.addEventListener("click", () => removeFolder(path));

      item.append(label, remove);
      return item;
    }),
  );
  updateButtons();
}

async function addFolder() {
  try {
    // Rust opens the picker, so this page never supplies a path.
    const result = await invoke("add_folder");
    showFolders(result.folders);
    setStatus(settingsStatus, result.message);
  } catch (error) {
    setStatus(settingsStatus, String(error), true);
  }
}

async function removeFolder(path) {
  try {
    showFolders(await invoke("remove_folder", { path }));
    setStatus(settingsStatus, "Folder removed from the list. Its files are untouched.");
    addButton.focus();
  } catch (error) {
    setStatus(settingsStatus, String(error), true);
  }
}

const MODEL_MESSAGES = {
  not_chosen: "No model chosen. Pick a .gguf file to use one.",
  starting: "Starting…",
  ready: "Ready.",
};

function showModel({ name, status }) {
  modelState = status.state;
  updateButtons();
  modelName.hidden = name === null;
  modelName.textContent = name ?? "";
  modelButton.textContent = name === null ? "Choose model" : "Change model";
  const message = status.message ?? MODEL_MESSAGES[status.state];
  // Only write changes, so screen readers don't repeat the same status.
  if (modelStatus.textContent !== message) modelStatus.textContent = message;
  modelStatus.classList.toggle("error", status.state === "failed");
}

function showModelError(error) {
  modelStatus.textContent = String(error);
  modelStatus.classList.add("error");
}

async function chooseModel() {
  try {
    showModel(await invoke("choose_model"));
    setStatus(settingsStatus, "");
  } catch (error) {
    setStatus(settingsStatus, String(error), true);
  }
}

async function watchModel() {
  try {
    showModel(await invoke("model_status"));
  } catch (error) {
    showModelError(error);
  }
  setTimeout(watchModel, 1000);
}

modelButton.addEventListener("click", () => withDialog(modelButton, chooseModel));
addButton.addEventListener("click", () => withDialog(addButton, addFolder));
quitButton.addEventListener("click", () => invoke("quit"));
settingsButton.addEventListener("click", () =>
  showView(settingsView.hidden ? settingsView : null),
);
bar.addEventListener("input", () => {
  updateButtons();
  // Clearing the bar means you're done with the answer.
  if (requestInput.value === "" && !answerView.hidden && !searching) showView(null);
});
filterForm.addEventListener("input", updateButtons);
clearButton.addEventListener("click", () => {
  filterForm.reset();
  updateButtons();
  wordsInput.focus();
});
bar.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!requestButton.disabled) ask();
});
filterForm.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!filterButton.disabled) search();
});

invoke("list_folders")
  .then(({ folders, warning }) => {
    showFolders(folders);
    if (warning) {
      showView(settingsView);
      setStatus(settingsStatus, warning, true);
    }
  })
  .catch((error) => {
    showView(settingsView);
    setStatus(settingsStatus, String(error), true);
  });

invoke("hotkey_status")
  .then(({ keys, works }) => {
    hotkeyLine.textContent = works
      ? `${keys} shows or hides macbar.`
      : `${keys} is already used by another program, so it won't open macbar.`;
  })
  .catch(console.error);

// Escape closes the panel first, then hides the window.
document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  if (panel.hidden) {
    invoke("hide_window").catch(console.error);
  } else {
    showView(null);
    requestInput.focus();
  }
});
for (const type of ["pointermove", "pointerdown", "keydown", "wheel"]) {
  document.addEventListener(type, restartIdleTimer, { passive: true });
}
// When the hotkey brings the window back, be ready to type.
window.addEventListener("focus", () => {
  if (settingsView.hidden) requestInput.focus();
  restartIdleTimer();
});
new ResizeObserver(fitWindow).observe(panelContent);

watchModel();
requestInput.focus();
