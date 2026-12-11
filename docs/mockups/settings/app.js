/* ri · settings redesign mockup behaviour
 *
 * Only what a mockup needs to be reviewable: the lucide icons the app already
 * ships, the light/Nord switch, section switching, sheets, switches and a
 * scroll-spy for the single-page direction. Every hook is opt-in through
 * data-* attributes so a page can also ship a static state.
 *
 * Hooks
 *   data-set-theme="light|nord"   palette switch, applied to <html>
 *   data-pane="id"                inside .shell: show #pane-id, mark the item
 *   data-tabgroup / data-tab      segmented tabs; panel ids are data-tabpanel
 *   data-sheet-open="id"          open #sheet-id, add .sheeted to its .window
 *   data-sheet-close              close the nearest sheet
 *   data-dirty                    toggle .dirty on the nearest .window (save bar)
 *   .switch                       toggles aria-checked
 *   [data-toggle-pressed]         toggles aria-pressed
 *   data-spy                      section id observed by the nearest .mmap
 */

const ICONS = {
  "arrow-left": '<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>',
  "arrow-up-right": '<path d="M7 7h10v10"/><path d="M7 17 17 7"/>',
  "chevron-right": '<path d="m9 18 6-6-6-6"/>',
  "chevron-down": '<path d="m6 9 6 6 6-6"/>',
  search: '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.35-4.35"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  settings:
    '<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/>',
  user: '<path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/>',
  users:
    '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>',
  key: '<path d="m15.5 7.5 2.3 2.3a1 1 0 0 0 1.4 0l2.1-2.1a1 1 0 0 0 0-1.4L19 4"/><path d="m21 2-9.6 9.6"/><circle cx="7.5" cy="15.5" r="5.5"/>',
  "credit-card": '<rect width="20" height="14" x="2" y="5" rx="2"/><line x1="2" x2="22" y1="10" y2="10"/>',
  wallet:
    '<path d="M19 7V4a1 1 0 0 0-1-1H5a2 2 0 0 0 0 4h15a1 1 0 0 1 1 1v4h-3a2 2 0 0 0 0 4h3a1 1 0 0 0 1-1v-2a1 1 0 0 0-1-1"/><path d="M3 5v14a2 2 0 0 0 2 2h15a1 1 0 0 0 1-1v-4"/>',
  gauge: '<path d="m12 14 4-4"/><path d="M3.34 19a10 10 0 1 1 17.32 0"/>',
  activity: '<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>',
  "bar-chart-3":
    '<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M18 17V9"/><path d="M13 17V5"/><path d="M8 17v-3"/>',
  "shield-check":
    '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>',
  "shield-alert":
    '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M12 8v4"/><path d="M12 16h.01"/>',
  globe:
    '<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>',
  network:
    '<rect x="16" y="16" width="6" height="6" rx="1"/><rect x="2" y="16" width="6" height="6" rx="1"/><rect x="9" y="2" width="6" height="6" rx="1"/><path d="M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3"/><path d="M12 12V8"/>',
  lock: '<rect width="18" height="11" x="3" y="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>',
  terminal: '<polyline points="4 17 10 11 4 5"/><line x1="12" x2="20" y1="19" y2="19"/>',
  clock: '<circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/>',
  "refresh-cw":
    '<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>',
  "external-link": '<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>',
  "trash-2":
    '<path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
  pencil:
    '<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
  x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  "alert-triangle":
    '<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>',
  info: '<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>',
  sparkles:
    '<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/>',
  cpu: '<rect width="16" height="16" x="4" y="4" rx="2"/><rect width="6" height="6" x="9" y="9" rx="1"/><path d="M15 2v2"/><path d="M15 20v2"/><path d="M2 15h2"/><path d="M2 9h2"/><path d="M20 15h2"/><path d="M20 9h2"/><path d="M9 2v2"/><path d="M9 20v2"/>',
  "folder-open":
    '<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>',
  "file-text":
    '<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>',
  "list-filter": '<path d="M3 6h18"/><path d="M7 12h10"/><path d="M10 18h4"/>',
  download: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/>',
  copy: '<rect width="14" height="14" x="8" y="8" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>',
  "more-horizontal": '<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>',
  plug: '<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z"/>',
  zap: '<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z"/>',
  bell: '<path d="M10.268 21a2 2 0 0 0 3.464 0"/><path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326"/>',
  "sliders-horizontal": '<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>',
  "panel-left": '<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/>',
  eye: '<path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/>',
  "log-in": '<path d="m10 17 5-5-5-5"/><path d="M15 12H3"/><path d="M15 3h4a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-4"/>',
  "ellipsis-vertical": '<circle cx="12" cy="12" r="1"/><circle cx="12" cy="5" r="1"/><circle cx="12" cy="19" r="1"/>',
};

function hydrateIcons(root = document) {
  for (const host of root.querySelectorAll("[data-ic]")) {
    const body = ICONS[host.dataset.ic];
    if (!body) continue;
    const size = host.dataset.size || "14";
    host.innerHTML =
      `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" ` +
      `stroke="currentColor" stroke-width="${host.dataset.sw || "2"}" stroke-linecap="round" ` +
      `stroke-linejoin="round" aria-hidden="true">${body}</svg>`;
  }
}

/* theme --------------------------------------------------------------- */

function applyTheme(name) {
  document.documentElement.dataset.theme = name;
  for (const button of document.querySelectorAll("[data-set-theme]")) {
    button.setAttribute("aria-pressed", String(button.dataset.setTheme === name));
  }
}

/* panes: nav items inside a .shell switch the visible .pane ------------- */

function showPane(windowEl, id) {
  const panes = windowEl.querySelectorAll("[data-pane-id]");
  let matched = false;
  for (const pane of panes) {
    const on = pane.dataset.paneId === id;
    pane.hidden = !on;
    if (on) matched = true;
  }
  if (!matched) return false;
  for (const item of windowEl.querySelectorAll("[data-pane]")) {
    if (item.dataset.pane === id) item.setAttribute("aria-current", "true");
    else item.removeAttribute("aria-current");
  }
  return true;
}

function wirePanes() {
  for (const item of document.querySelectorAll("[data-pane]")) {
    item.addEventListener("click", () => {
      const windowEl = item.closest(".window");
      if (!windowEl) return;
      showPane(windowEl, item.dataset.pane);
    });
  }
  for (const windowEl of document.querySelectorAll("[data-pane-initial]")) {
    showPane(windowEl, windowEl.dataset.paneInitial);
  }
}

/* tabs: segmented control switching sibling tab panels ------------------ */

function wireTabs() {
  for (const tab of document.querySelectorAll("[data-tab]")) {
    tab.addEventListener("click", () => {
      const group = tab.closest("[data-tabgroup]");
      const scope = group ? group.closest("[data-tabscope]") || group.parentElement : document;
      for (const other of group ? group.querySelectorAll("[data-tab]") : []) {
        if (other === tab) other.setAttribute("aria-pressed", "true");
        else other.setAttribute("aria-pressed", "false");
      }
      for (const panel of scope.querySelectorAll("[data-tabpanel]")) {
        panel.hidden = panel.dataset.tabpanel !== tab.dataset.tab;
      }
    });
  }
}

/* sheets --------------------------------------------------------------- */

function closeSheets() {
  for (const windowEl of document.querySelectorAll(".window.sheeted")) {
    windowEl.classList.remove("sheeted");
    for (const sheet of windowEl.querySelectorAll(".sheet")) sheet.hidden = true;
  }
}

function wireSheets() {
  for (const trigger of document.querySelectorAll("[data-sheet-open]")) {
    trigger.addEventListener("click", (event) => {
      event.stopPropagation();
      const windowEl = trigger.closest(".window");
      if (!windowEl) return;
      closeSheets();
      const sheet = windowEl.querySelector(`[data-sheet="${trigger.dataset.sheetOpen}"]`);
      if (!sheet) return;
      sheet.hidden = false;
      windowEl.classList.add("sheeted");
    });
  }
  for (const closer of document.querySelectorAll("[data-sheet-close]")) {
    closer.addEventListener("click", closeSheets);
  }
  for (const scrim of document.querySelectorAll(".scrim")) {
    scrim.addEventListener("click", closeSheets);
  }
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") closeSheets();
  });
}

/* small controls ------------------------------------------------------- */

function wireControls() {
  for (const toggle of document.querySelectorAll(".switch")) {
    toggle.addEventListener("click", () => {
      toggle.setAttribute("aria-checked", toggle.getAttribute("aria-checked") === "true" ? "false" : "true");
    });
  }
  for (const cb of document.querySelectorAll(".cb")) {
    cb.addEventListener("click", () => {
      cb.setAttribute("aria-checked", cb.getAttribute("aria-checked") === "true" ? "false" : "true");
    });
  }
  for (const pill of document.querySelectorAll("[data-toggle-pressed]")) {
    pill.addEventListener("click", () => {
      pill.setAttribute("aria-pressed", pill.getAttribute("aria-pressed") === "true" ? "false" : "true");
    });
  }
  for (const dirty of document.querySelectorAll("[data-dirty]")) {
    dirty.addEventListener("click", () => {
      const windowEl = dirty.closest(".window");
      if (windowEl) windowEl.classList.toggle("dirty");
    });
  }
}

/* scroll spy for the single-page direction ----------------------------- */

function wireSpy() {
  const map = document.querySelector("[data-spy-map]");
  if (!map) return;
  const links = [...map.querySelectorAll("[data-spy]")];
  const sections = links
    .map((link) => document.getElementById(link.dataset.spy))
    .filter(Boolean);
  if (!sections.length) return;
  const scroller = map.closest(".window")?.querySelector(".scroll-area, .pane-body") || null;
  const observer = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        for (const link of links) {
          if (link.dataset.spy === entry.target.id) link.setAttribute("aria-current", "true");
          else link.removeAttribute("aria-current");
        }
      }
    },
    { root: scroller, rootMargin: "-8% 0px -72% 0px", threshold: 0 },
  );
  for (const section of sections) observer.observe(section);
}

/* deep links: #pane-costs, #tab-general, or a plain element id ---------- */

function applyHash() {
  const raw = location.hash.replace(/^#/, "");
  if (!raw) return;
  const target = decodeURIComponent(raw).trim();
  if (target.startsWith("pane-")) {
    const id = target.slice(5);
    const windowEl = document.querySelector(`[data-pane-id="${id}"]`)?.closest(".window");
    if (windowEl) {
      showPane(windowEl, id);
      return;
    }
  }
  if (target.startsWith("tab-")) {
    const tab = document.querySelector(`[data-tab="${target.slice(4)}"]`);
    if (tab) {
      tab.click();
      return;
    }
  }
  document.getElementById(target)?.scrollIntoView({ block: "start" });
}

for (const button of document.querySelectorAll("[data-set-theme]")) {
  button.addEventListener("click", () => applyTheme(button.dataset.setTheme));
}

applyTheme(document.documentElement.dataset.theme || "light");
hydrateIcons();
wirePanes();
wireTabs();
wireSheets();
wireControls();
wireSpy();
requestAnimationFrame(applyHash);
window.addEventListener("hashchange", applyHash);
