const { invoke } = window.__TAURI__.core;

const bar = document.querySelector("#bar");
const requestInput = document.querySelector("#request");
const requestButton = document.querySelector("#request-button");
const stepBar = document.querySelector("#step");
const stepTitle = document.querySelector("#step-title");
const backButton = document.querySelector("#back-button");
const stopButton = document.querySelector("#stop-button");
const nav = document.querySelector("#nav");
const foldersButton = document.querySelector("#folders-button");
const settingsButton = document.querySelector("#settings-button");
const panel = document.querySelector("#panel");
const panelContent = document.querySelector("#panel-content");
const answerView = document.querySelector("#answer");
const startView = document.querySelector("#start");
const startStatus = document.querySelector("#start-status");
const startDownload = document.querySelector("#start-download");
const firstFolder = document.querySelector("#first-folder");
const addFirstButton = document.querySelector("#add-first-folder");
const examples = document.querySelector("#examples");
const exampleList = document.querySelector("#example-list");
const foldersView = document.querySelector("#folders");
const foldersStatus = document.querySelector("#folders-status");
const settingsView = document.querySelector("#settings");
const planView = document.querySelector("#plan");
const planTitle = document.querySelector("#plan-title");
const planSteps = document.querySelector("#plan-steps");
const planSkipped = document.querySelector("#plan-skipped");
const skippedList = document.querySelector("#skipped-list");
const approveButton = document.querySelector("#approve-plan");
const cancelButton = document.querySelector("#cancel-plan");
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
const undoButton = document.querySelector("#undo-button");
const undoLastButton = document.querySelector("#undo-last");

const similarLine = document.querySelector("#similar");
const suggestions = document.querySelector("#suggestions");
const suggestionList = document.querySelector("#suggestion-list");
const typesInput = document.querySelector("#types");
const afterInput = document.querySelector("#after");
const beforeInput = document.querySelector("#before");
const minSizeInput = document.querySelector("#min-size");
const maxSizeInput = document.querySelector("#max-size");
const resultList = document.querySelector("#result-list");

const barProgress = document.querySelector("#bar-progress");
const setupButton = document.querySelector("#setup-button");
const downloadView = document.querySelector("#download");
const downloadProgress = document.querySelector("#download-progress");
const downloadDetails = document.querySelector("#download-details");
const modelButton = document.querySelector("#choose-model");
const standardButton = document.querySelector("#standard-model");
const advanced = document.querySelector("#advanced");
const modelName = document.querySelector("#model-name");
const modelStatus = document.querySelector("#model-status");
const hotkeyLine = document.querySelector("#hotkey");
const quitButton = document.querySelector("#quit");

// The panel closes by itself after this long without any activity.
const IDLE_MS = 45_000;

// Clicking one only fills in the bar.
const EXAMPLES = [
  "PDFs about taxes",
  "biggest files",
  "photos from last month",
  "move invoices into Billing",
];

const BYTES_PER_MB = 1024 * 1024;
const dateFormat = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium",
  timeStyle: "short",
});

let folderCount = 0;
let modelState = "starting";
let downloadPercent = 0;
// True while macbar reads a request, searches or makes changes.
let searching = false;
// Changes can't be stopped halfway, so there is no Stop button for them.
let changing = false;
// Goes up when a request starts or is stopped, so late answers are ignored.
let run = 0;
let dialogOpen = false;
// The id of the plan on screen, or null if there isn't one.
let planId = null;

// The window is only the bar until there's something to show.
function showView(view) {
  if (searching && !changing && view !== answerView) stopThinking();
  if (view !== planView) dropPlan();
  if (view === null || view === startView) backTo = startView;
  planView.hidden = view !== planView;
  answerView.hidden = view !== answerView;
  startView.hidden = view !== startView;
  foldersView.hidden = view !== foldersView;
  settingsView.hidden = view !== settingsView;
  panel.hidden = view === null;
  // Nothing should draw attention away from a plan waiting for approval.
  nav.hidden = view === null || view === planView;
  panel.scrollTop = 0;
  foldersButton.setAttribute("aria-pressed", String(view === foldersView));
  settingsButton.setAttribute("aria-pressed", String(view === settingsView));
  showStep();
  if (view !== startView) setStatus(startStatus, "");
  if (view !== foldersView) setStatus(foldersStatus, "");
  if (view !== settingsView) setStatus(settingsStatus, "");
  fitWindow();
  restartIdleTimer();
}

// Where the Back button leads.
let backTo = startView;
// The step the answer screen is showing, such as "Results".
let answerStep = "";

function currentView() {
  const views = [startView, answerView, planView, foldersView, settingsView];
  return panel.hidden ? null : views.find((view) => !view.hidden);
}

// The line under the bar that says where you are.
function showStep() {
  const titles = new Map([
    [answerView, answerStep],
    [planView, changing ? "Making the changes…" : "Needs your approval"],
    [foldersView, "Folders"],
    [settingsView, "Settings"],
  ]);
  const view = currentView();
  const title = titles.get(view) ?? "";
  stepBar.hidden = title === "";
  stepBar.classList.toggle("busy", searching);
  stepBar.classList.toggle("waiting", view === planView);
  if (stepTitle.textContent !== title) stepTitle.textContent = title;
  backButton.hidden = searching;
  stopButton.hidden = !searching || changing;
}

function showAnswer(step) {
  answerStep = step;
  showView(answerView);
}

function openScreen(view) {
  const current = currentView();
  if (current === answerView) backTo = answerView;
  else if (current !== foldersView && current !== settingsView) backTo = startView;
  showView(view);
}

// The request stays in the bar, ready to change.
function goBack() {
  const view = backTo;
  backTo = startView;
  showView(view);
  if (view !== settingsView) requestInput.focus();
}

function stopThinking() {
  run += 1;
  searching = false;
  invoke("cancel_plan").catch(console.error);
  updateButtons();
}

function showStart() {
  showView(startView);
  requestInput.focus();
}

function useExample(text) {
  requestInput.value = text;
  updateButtons();
  showView(null);
  requestInput.focus();
}

let sentHeight = 0;

// Tells Rust how tall the content is. Rust sets the limits and the position.
function fitWindow() {
  const border = 1;
  const height =
    bar.offsetHeight +
    (panel.hidden ? 0 : panelContent.offsetHeight + border) +
    stepBar.offsetHeight +
    nav.offsetHeight;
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
  // A plan stays up until it's approved or cancelled.
  const inUse = searching || dialogOpen || planId !== null || document.documentElement.matches(":hover");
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
  foldersButton.disabled = searching;
  settingsButton.disabled = searching;
  requestInput.placeholder = placeholder();
  filterSummary.textContent = summarizeFilters();
}

function placeholder() {
  if (modelState === "downloading") return `Downloading the AI model: ${downloadPercent}%`;
  if (folderCount === 0) return "Add a folder to start";
  return "Describe a file, or what to organize";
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

// Says which other words were tried, so an odd result makes sense.
function showSimilar(loose) {
  const words = loose?.similar ?? [];
  similarLine.hidden = words.length === 0;
  similarLine.textContent = `Also tried: ${words.join(", ")}`;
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

// File names are untrusted text. Characters that reverse or hide part of a
// name are shown as a symbol, so a name can't pretend to be another one.
function textLine(className, text) {
  const line = document.createElement("span");
  line.className = className;
  line.textContent = text.replace(/[\p{Cc}\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\ufeff]/gu, "\ufffd");
  return line;
}

function showPlan({ id, title, steps, skipped }) {
  planTitle.textContent = title;
  planSteps.replaceChildren(
    ...steps.map((step) => {
      const item = document.createElement("li");
      if (step.kind === "create_folder") {
        item.append(textLine("file-name", "New folder"), textLine("file-folder", step.path));
      } else if (step.kind === "rename") {
        item.append(
          textLine("file-name", step.name),
          textLine("new-name", `New name: ${step.new_name}`),
          textLine("file-folder", `In ${step.folder}`),
        );
      } else {
        item.append(
          textLine("file-name", step.name),
          textLine("file-folder", `From ${step.from}`),
          textLine("file-folder", `To ${step.to}`),
        );
      }
      return item;
    }),
  );
  planSkipped.hidden = skipped.length === 0;
  skippedList.replaceChildren(...skipped.map(problemItem));
  planId = id;
  approveButton.disabled = false;
  showView(planView);
  // Not the Approve button, so an extra Enter can't approve by accident.
  planTitle.focus();
}

function problemItem({ name, reason }) {
  const item = document.createElement("li");
  item.append(textLine("", `${name}: ${reason}`));
  return item;
}

// Says what macbar can't do, with buttons for the closest things it can. Each
// one is an ordinary request, so changes still need approval.
function showStuck({ title, message, suggestions: ideas }) {
  showMessage(title, message);
  suggestions.hidden = ideas.length === 0;
  suggestionList.replaceChildren(
    ...ideas.map(({ label, request, complete }) => {
      const item = document.createElement("li");
      const button = document.createElement("button");
      button.type = "button";
      button.append(textLine("", label));
      button.addEventListener("click", () => {
        requestInput.value = request;
        updateButtons();
        requestInput.focus();
        if (complete) ask();
      });
      item.append(button);
      return item;
    }),
  );
}

// Leaving a plan any other way than Approve cancels it in Rust too.
function dropPlan() {
  if (planId === null) return;
  planId = null;
  invoke("cancel_plan").catch(console.error);
}

async function approvePlan() {
  const id = planId;
  if (id === null) return;
  planId = null;
  approveButton.disabled = true;
  cancelButton.disabled = true;
  searching = true;
  changing = true;
  updateButtons();
  showStep();
  try {
    const { message, problems, can_undo } = await invoke("approve_plan", { id });
    const allDone = problems.length === 0;
    showMessage(allDone ? "Done" : "Partly done", message, !allDone);
    undoButton.hidden = !can_undo;
    resultList.replaceChildren(...problems.map(problemItem));
    // Ready for the next request.
    if (allDone) requestInput.value = "";
  } catch (error) {
    showMessage(NOT_DONE, String(error), true);
  } finally {
    cancelButton.disabled = false;
    searching = false;
    changing = false;
    updateButtons();
    showStep();
    restartIdleTimer();
  }
}

const NOT_DONE = "That didn't work";

// Shows what undoing would change. Nothing happens until that's approved too.
async function undoLast() {
  if (searching) return;
  const from = currentView();
  try {
    const plan = await invoke("plan_undo");
    backTo = from === settingsView || from === answerView ? from : startView;
    showPlan(plan);
  } catch (error) {
    showMessage("Can't undo", String(error));
    if (from === settingsView) backTo = settingsView;
  }
}

function showMessage(step, message, isError = false) {
  clearAnswer();
  filterDetails.hidden = true;
  backTo = startView;
  showAnswer(step);
  setStatus(statusLine, message, isError);
  requestInput.focus();
}

function clearAnswer() {
  resultList.replaceChildren();
  suggestions.hidden = true;
  undoButton.hidden = true;
}

function showResults({ files }) {
  const firstClose = files.findIndex((file) => file.close);
  const items = files.map((file) => {
    const item = document.createElement("li");
    const changed =
      file.modified_ms === null
        ? "Date unknown"
        : `Changed ${dateFormat.format(new Date(file.modified_ms))}`;
    item.append(
      textLine("file-name", file.name),
      textLine("file-folder", file.folder),
      textLine("file-details", `${changed}, ${formatSize(file.size_bytes)}`),
    );
    return item;
  });
  // With only close matches, the status line already says so.
  if (firstClose > 0) {
    const heading = document.createElement("li");
    heading.className = "close-heading";
    heading.textContent = "Close matches";
    items.splice(firstClose, 0, heading);
  }
  resultList.replaceChildren(...items);
}

const ORDER_NAMES = {
  newest: "newest first",
  oldest: "oldest first",
  largest: "largest first",
  smallest: "smallest first",
};

function describeResults({ files, total, timed_out, unreadable_folders, unavailable }, loose) {
  const count = (n, word) => `${n.toLocaleString()} ${word}${n === 1 ? "" : "s"}`;
  const notes = [];
  const order = ORDER_NAMES[loose?.order ?? "newest"];
  if (files.length === 0) {
    notes.push(loose ? "No files matched. Try describing it another way." : "No files matched.");
  } else if (total === 0) {
    notes.push(
      files.length === 1 ? "No exact match, but this is close." : "No exact match, but these are close.",
    );
  } else if (files.length < total) {
    notes.push(`Showing ${files.length} of ${count(total, "file")}, ${order}.`);
  } else {
    notes.push(`${count(total, "file")} found, ${order}.`);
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

// With a request, the model fills in the filters first, and the search is
// forgiving. Searching from the filter boxes matches exactly what they show.
async function search(request = null) {
  run += 1;
  const thisRun = run;
  const wasStopped = () => thisRun !== run;
  searching = true;
  updateButtons();
  clearAnswer();
  if (request === null) showSimilar(null);
  backTo = startView;
  filterDetails.open = false;
  showAnswer("Thinking…");
  let step = NOT_DONE;
  try {
    let filters = null;
    if (request !== null) {
      filterDetails.hidden = true;
      setStatus(statusLine, "Reading your request…");
      const reply = await invoke("read_request", { request });
      if (wasStopped()) return;
      if (reply.kind === "plan") {
        searching = false;
        showPlan(reply.plan);
        return;
      }
      if (reply.kind === "stuck") {
        showStuck(reply.stuck);
        step = reply.stuck.title;
        return;
      }
      filters = reply.filters;
      showFilters(filters);
      showSimilar(filters.loose);
      filterDetails.hidden = false;
    }
    setStatus(statusLine, "Looking through your folders…");
    filters ??= readFilters();
    const results = await invoke("search_files", { filters });
    if (wasStopped()) return;
    step = results.files.length === 0 ? "No results" : "Results";
    showResults(results);
    setStatus(statusLine, describeResults(results, filters.loose));
  } catch (error) {
    if (!wasStopped()) setStatus(statusLine, String(error), true);
  } finally {
    if (!wasStopped()) {
      searching = false;
      answerStep = step;
      updateButtons();
      showStep();
      restartIdleTimer();
    }
  }
}

const NEEDS_MODEL =
  "Plain-English requests need the AI model. Check it in settings, or use the filters.";
const WAITING_MESSAGES = {
  starting: () =>
    "The AI model is still starting. Try again in a few seconds, or use the filters.",
  checking: () => "The AI model is almost ready. Try again soon, or use the filters.",
  downloading: () =>
    `The AI model is still downloading (${downloadPercent}%). Until it's ready, use the filters.`,
};

// Explains what's missing if a request can't be answered yet.
function ask() {
  if (searching) return;
  if (/^\s*undo\b/i.test(requestInput.value)) {
    undoLast();
  } else if (folderCount === 0) {
    showView(startView);
    addFirstButton.focus();
  } else if (modelState === "ready") {
    search(requestInput.value);
  } else {
    clearAnswer();
    filterDetails.hidden = false;
    filterDetails.open = true;
    backTo = startView;
    showAnswer("The AI model isn't ready");
    setStatus(statusLine, WAITING_MESSAGES[modelState]?.() ?? NEEDS_MODEL);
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
  firstFolder.hidden = folderCount > 0;
  examples.hidden = folderCount === 0;
  foldersButton.textContent = folderCount === 0 ? "Folders" : `Folders (${folderCount})`;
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

async function addFolder(statusLine) {
  try {
    // Rust opens the picker, so this page never supplies a path.
    const result = await invoke("add_folder");
    showFolders(result.folders);
    setStatus(statusLine, result.message);
  } catch (error) {
    setStatus(statusLine, String(error), true);
  }
}

async function removeFolder(path) {
  try {
    showFolders(await invoke("remove_folder", { path }));
    setStatus(foldersStatus, "Folder removed from the list. Its files are untouched.");
    addButton.focus();
  } catch (error) {
    setStatus(foldersStatus, String(error), true);
  }
}

const MODEL_MESSAGES = {
  downloading: "Downloading the AI model. This only happens once.",
  checking: "Checking the AI model…",
  paused: "Download paused.",
  starting: "Starting…",
  ready: "Ready.",
};
const SETUP_LABELS = {
  downloading: "Pause",
  checking: "Pause",
  paused: "Resume",
  failed: "Try again",
};

function showModel({ name, standard, status }) {
  const previousState = modelState;
  modelState = status.state;
  showDownload(status);
  updateButtons();

  // A new user needs to see the download, and can add a folder meanwhile.
  if (modelState === "downloading" && previousState !== "downloading" && !setupShown) {
    setupShown = true;
    if (panel.hidden) showView(startView);
  }

  // A model of your own is changed under Advanced instead.
  const label = standard ? SETUP_LABELS[modelState] : undefined;
  setupButton.hidden = label === undefined;
  if (label && setupButton.textContent !== label) setupButton.textContent = label;
  standardButton.hidden = standard;
  if (!standard && modelState === "failed" && previousState !== "failed") advanced.open = true;

  modelName.hidden = name === null;
  modelName.textContent = `In use: ${name ?? ""}`;
  const message = status.message ?? MODEL_MESSAGES[modelState];
  // Only write changes, so screen readers don't repeat the same status.
  if (modelStatus.textContent !== message) modelStatus.textContent = message;
  modelStatus.classList.toggle("error", modelState === "failed");
}

let setupShown = false;
// Recent amounts, to work out how long is left.
let samples = [];

function showDownload({ state, received, total }) {
  const active = state === "downloading";
  barProgress.hidden = !active;
  downloadView.hidden = !active && state !== "paused";
  startDownload.hidden = downloadView.hidden;
  if (!active) samples = [];
  if (downloadView.hidden) return;

  // Rounded down, so it never says 100% before it's finished.
  downloadPercent = Math.floor((received / total) * 100);
  for (const bar of [barProgress, downloadProgress]) {
    bar.max = total;
    bar.value = received;
  }
  const gb = (bytes) => (bytes / 1e9).toFixed(2);
  const parts = [`${downloadPercent}%`, `${gb(received)} of ${gb(total)} GB`];
  if (active) {
    samples.push({ time: performance.now(), received });
    samples = samples.slice(-15);
    const left = timeLeft(total - received);
    if (left) parts.push(left);
  }
  downloadDetails.textContent = parts.join(" · ");
  startDownload.textContent = `AI model ${active ? "download" : "paused"}: ${parts.join(" · ")}`;
}

function timeLeft(bytesLeft) {
  const [first, last] = [samples[0], samples.at(-1)];
  const seconds = (last.time - first.time) / 1000;
  const speed = (last.received - first.received) / seconds;
  if (seconds < 4) return "";
  if (speed <= 0) return "waiting for the connection";
  const minutes = Math.ceil(bytesLeft / speed / 60);
  if (minutes <= 1) return "less than a minute left";
  if (minutes < 90) return `about ${minutes} minutes left`;
  return `about ${Math.round(minutes / 60)} hours left`;
}

async function runModelCommand(command) {
  try {
    showModel(await invoke(command));
  } catch (error) {
    setStatus(settingsStatus, String(error), true);
  }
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

setupButton.addEventListener("click", () =>
  runModelCommand(SETUP_LABELS[modelState] === "Pause" ? "pause_download" : "set_up_model"),
);
standardButton.addEventListener("click", () => runModelCommand("set_up_model"));
modelButton.addEventListener("click", () => withDialog(modelButton, chooseModel));
addButton.addEventListener("click", () =>
  withDialog(addButton, () => addFolder(foldersStatus)),
);
addFirstButton.addEventListener("click", async () => {
  await withDialog(addFirstButton, () => addFolder(startStatus));
  requestInput.focus();
});
exampleList.append(
  ...EXAMPLES.map((text) => {
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = text;
    button.addEventListener("click", () => useExample(text));
    item.append(button);
    return item;
  }),
);
approveButton.addEventListener("click", approvePlan);
undoButton.addEventListener("click", undoLast);
undoLastButton.addEventListener("click", undoLast);
cancelButton.addEventListener("click", goBack);
backButton.addEventListener("click", goBack);
stopButton.addEventListener("click", goBack);
filterDetails.addEventListener("toggle", () => {
  if (filterDetails.open) filterDetails.scrollIntoView({ block: "nearest" });
});
quitButton.addEventListener("click", () => invoke("quit"));
// Pressing the one that's open goes back.
for (const [button, view] of [
  [foldersButton, foldersView],
  [settingsButton, settingsView],
]) {
  button.addEventListener("click", () => {
    if (view.hidden) openScreen(view);
    else goBack();
  });
}
bar.addEventListener("input", () => {
  updateButtons();
  // Clearing the bar means you're done with the answer. The start screen gets
  // out of the way while you type, unless it's asking for a first folder.
  if (searching) return;
  if (requestInput.value === "") showView(startView);
  else if (!startView.hidden && folderCount > 0) showView(null);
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
      showView(foldersView);
      setStatus(foldersStatus, warning, true);
    } else if (folders.length === 0) {
      showView(startView);
    }
  })
  .catch((error) => {
    showView(foldersView);
    setStatus(foldersStatus, String(error), true);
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
  if (panel.hidden) showStart();
  else if (!startView.hidden || !answerView.hidden) requestInput.focus();
  restartIdleTimer();
});
// Don't cover other programs with examples once you've moved on.
window.addEventListener("blur", () => {
  if (!startView.hidden && folderCount > 0 && !dialogOpen) showView(null);
});
requestInput.addEventListener("click", () => {
  if (panel.hidden) showView(startView);
});
new ResizeObserver(fitWindow).observe(panelContent);

watchModel();
requestInput.focus();
