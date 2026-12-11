/* ri · terminal mockup behaviour
 *
 * Loads after ../left-panel/app.js (icons, themes, menus). Adds tab
 * switching, pane splitting, ⌘K palette, per-pane command echo and toast
 * notifications. Static without JS.
 */

/* ── tabs ──────────────────────────────────────────────────────────────── */

function wireTabs() {
  const tabs = [...document.querySelectorAll(".tabsbar .tab")];
  const panes = [...document.querySelectorAll(".termpane")];
  for (const tab of tabs) {
    tab.addEventListener("click", (event) => {
      if (event.target.closest(".x")) { tab.remove(); return; }
      for (const other of tabs) other.classList.toggle("is-active", other === tab);
      const split = document.querySelector("[data-panes]")?.classList.contains("split");
      if (!split) for (const pane of panes) pane.hidden = pane.dataset.pane !== tab.dataset.tab;
      focusInput(tab.dataset.tab);
    });
  }
}

function focusInput(paneId) {
  const input = document.querySelector(`.termpane[data-pane="${paneId}"] input`);
  if (input) input.focus();
}

/* ── split panes ───────────────────────────────────────────────────────── */

function wireSplit() {
  const panes = document.querySelector("[data-panes]");
  const button = document.querySelector("[data-split-toggle]");
  if (!panes || !button) return;
  button.addEventListener("click", () => {
    const split = !panes.classList.contains("split");
    panes.classList.toggle("split", split);
    button.setAttribute("aria-pressed", String(split));
    // the split neighbour is the next pane that is not the active tab
    const visible = [...panes.querySelectorAll(".termpane")].filter((p) => !p.hidden);
    if (split && visible.length < 2) {
      const next = [...panes.querySelectorAll(".termpane")].find((p) => p.hidden);
      if (next) next.hidden = false;
    } else if (!split) {
      const active = panes.querySelector(".termpane:not([hidden])");
      for (const pane of panes.querySelectorAll(".termpane")) {
        if (pane !== active) pane.hidden = true;
      }
    }
  });
}

/* ── command palette (⌘K) ──────────────────────────────────────────────── */

function wirePalette() {
  const scrim = document.querySelector("[data-palette-scrim]");
  const palette = document.querySelector("[data-palette]");
  if (!scrim || !palette) return;
  const input = palette.querySelector("input");
  const rows = [...palette.querySelectorAll(".prow")];

  function open() {
    scrim.hidden = false;
    palette.hidden = false;
    input.value = "";
    filter("");
    setTimeout(() => input.focus(), 0);
  }
  function close() { scrim.hidden = true; palette.hidden = true; }
  function filter(query) {
    const q = query.trim().toLowerCase();
    for (const row of rows) row.hidden = q && !row.textContent.toLowerCase().includes(q);
  }

  scrim.addEventListener("click", close);
  input.addEventListener("input", () => filter(input.value));
  for (const row of rows) row.addEventListener("click", close);
  document.addEventListener("keydown", (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      palette.hidden ? open() : close();
    }
    if (event.key === "Escape" && !palette.hidden) close();
  });
}

/* ── per-pane command echo ─────────────────────────────────────────────── */

function wireTerminals() {
  for (const pane of document.querySelectorAll(".termpane")) {
    const body = pane.querySelector("[data-term-body]");
    const input = pane.querySelector("[data-term-input]");
    if (!body || !input) continue;
    body.addEventListener("click", () => input.focus());
    input.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" || !input.value.trim()) return;
      const command = input.value.trim();
      input.value = "";
      const row = input.closest(".termrow");
      row.insertAdjacentHTML("beforebegin",
        `<span class="ln"><span class="prompt">~/ri</span> ${command.replace(/</g, "&lt;")}</span>`);
      if (command === "clear") body.innerHTML = "";
      else if (command === "help") out(body, "dim", "ri terminal mockup · try: ls, git log, clear");
      else if (command === "ls") out(body, "file", "Cargo.toml  crates/  docs/  bin/  justfile  README.md");
      else out(body, "dim", "(mockup — no PTY attached)");
      body.scrollTop = body.scrollHeight;
    });
  }
  function out(body, cls, text) {
    body.insertAdjacentHTML("beforeend", `<span class="ln ${cls}">${text}</span>`);
  }
}

/* ── toast notifications ───────────────────────────────────────────────── */

function showToast(title, message, kind = "info") {
  const stack = document.querySelector("[data-toasts]");
  if (!stack) return;
  const icon = kind === "success" ? "check" : kind === "warning" ? "x" : "shield-check";
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.innerHTML =
    `<span class="ic" data-ic="${icon}"></span><div class="grow">` +
    `<div class="t1">${title}</div><div class="t2">${message}</div></div>`;
  stack.appendChild(el);
  window.hydrateIcons(el);
  setTimeout(() => el.remove(), 6000);
}

function wireNotifications() {
  document.addEventListener("click", (event) => {
    const button = event.target.closest("[data-demo-toast]");
    if (!button) return;
    showToast(button.dataset.toastTitle, button.dataset.toastBody, button.dataset.demoToast);
  });
}

/* kit icons the terminal needs but app.js does not carry */
ICONS.columns = '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M12 3v18"/>';

wireTabs();
wireSplit();
wirePalette();
wireTerminals();
wireNotifications();
focusInput("main");