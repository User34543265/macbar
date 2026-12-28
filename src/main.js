const { invoke } = window.__TAURI__.core;

const requestForm = document.querySelector("#request-form");
const requestInput = document.querySelector("#request");
const requestButton = document.querySelector("#request-button");
const requestHint = document.querySelector("#request-hint");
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
const resultsSection = document.querySelector("#results");
const resultList = document.querySelector("#result-list");

const modelButton = document.querySelector("#choose-model");
const modelName = document.querySelector("#model-name");
const modelStatus = document.querySelector("#model-status");

const BYTES_PER_MB = 1024 * 1024;
const dateFormat = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium",
  timeStyle: "short",
});

let folderCount = 0;
let modelState = "starting";
let searching = false;

function setStatus(message, isError = false) {
  statusLine.textContent = message;
  statusLine.classList.toggle("error", isError);
}

function updateButtons() {
  const hasFilter = [...filterForm.querySelectorAll("input")].some(
    (field) => field.value.trim() !== "",
  );
  const canSearch = !searching && folderCount > 0;
  filterButton.disabled = !canSearch || !hasFilter;
  clearButton.disabled = searching || !hasFilter;
  requestButton.disabled =
    !canSearch || modelState !== "ready" || requestInput.value.trim() === "";
  requestHint.hidden = modelState === "ready";
  requestHint.textContent =
    modelState === "starting"
      ? "The AI model is starting. You can use the filters now."
      : "Plain-English search needs an AI model. Choose one below, or use the filters.";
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
  resultsSection.hidden = files.length === 0;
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
  try {
    if (request !== null) {
      setStatus("Reading your request…");
      showFilters(await invoke("read_request", { request }));
    }
    setStatus("Searching…");
    const results = await invoke("search_files", { filters: readFilters() });
    showResults(results);
    setStatus(describeResults(results));
  } catch (error) {
    resultsSection.hidden = true;
    setStatus(String(error), true);
  } finally {
    searching = false;
    updateButtons();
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
  addButton.disabled = true;
  try {
    // Rust opens the picker, so this page never supplies a path.
    const result = await invoke("add_folder");
    showFolders(result.folders);
    setStatus(result.message);
  } catch (error) {
    setStatus(String(error), true);
  } finally {
    addButton.disabled = false;
  }
}

async function removeFolder(path) {
  try {
    showFolders(await invoke("remove_folder", { path }));
    setStatus("Folder removed from the search list. Its files are untouched.");
    addButton.focus();
  } catch (error) {
    setStatus(String(error), true);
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

let choosingModel = false;

async function chooseModel() {
  choosingModel = true;
  modelButton.disabled = true;
  try {
    showModel(await invoke("choose_model"));
  } catch (error) {
    showModelError(error);
    // Leave the message up for a moment before normal updates resume.
    await new Promise((resolve) => setTimeout(resolve, 6000));
  } finally {
    choosingModel = false;
    modelButton.disabled = false;
  }
}

async function watchModel() {
  try {
    const view = await invoke("model_status");
    if (!choosingModel) showModel(view);
  } catch (error) {
    if (!choosingModel) showModelError(error);
  }
  setTimeout(watchModel, 1000);
}

modelButton.addEventListener("click", chooseModel);
addButton.addEventListener("click", addFolder);
requestForm.addEventListener("input", updateButtons);
filterForm.addEventListener("input", updateButtons);
clearButton.addEventListener("click", () => {
  filterForm.reset();
  updateButtons();
  wordsInput.focus();
});
requestForm.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!requestButton.disabled) search(requestInput.value);
});
filterForm.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!filterButton.disabled) search();
});

invoke("list_folders")
  .then(({ folders, warning }) => {
    showFolders(folders);
    if (warning) setStatus(warning, true);
  })
  .catch((error) => setStatus(String(error), true));

watchModel();
requestInput.focus();
