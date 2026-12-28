const { invoke } = window.__TAURI__.core;

const form = document.querySelector("#search-form");
const input = document.querySelector("#search-input");
const searchButton = document.querySelector("#search-button");
const addButton = document.querySelector("#add-folder");
const folderList = document.querySelector("#folder-list");
const noFolders = document.querySelector("#no-folders");
const statusLine = document.querySelector("#status");

let folderCount = 0;

function setStatus(message, isError = false) {
  statusLine.textContent = message;
  statusLine.classList.toggle("error", isError);
}

function updateSearchButton() {
  searchButton.disabled = folderCount === 0 || input.value.trim() === "";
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
  updateSearchButton();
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

addButton.addEventListener("click", addFolder);
input.addEventListener("input", updateSearchButton);
form.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!searchButton.disabled) {
    setStatus("Search isn't built yet. It arrives in the next stage.");
  }
});

invoke("list_folders")
  .then(({ folders, warning }) => {
    showFolders(folders);
    if (warning) setStatus(warning, true);
  })
  .catch((error) => setStatus(String(error), true));

input.focus();
