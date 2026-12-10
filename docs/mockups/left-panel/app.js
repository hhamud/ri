/* ri · left panel mockup behaviour
 *
 * Only what a mockup needs to be reviewable: lucide icons from the app's own
 * asset set, the light/nord switch, dropdowns, collapsible sections, and a
 * draggable drawer edge. Every hook is opt-in through data-* attributes so a
 * page can ship a static state.
 */

const ICONS = {
  search: '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.35-4.35"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  "chevron-down": '<path d="m6 9 6 6 6-6"/>',
  "chevron-right": '<path d="m9 18 6-6-6-6"/>',
  "chevron-left": '<path d="m15 18-6-6 6-6"/>',
  "folder-open":
    '<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>',
  "folder-plus":
    '<path d="M12 10v6"/><path d="M9 13h6"/><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>',
  "git-branch":
    '<path d="M15 6a9 9 0 0 0-9 9V3"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/>',
  globe:
    '<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>',
  settings:
    '<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/>',
  pin: '<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>',
  "more-horizontal":
    '<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>',
  archive:
    '<rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8"/><path d="M10 12h4"/>',
  "archive-restore":
    '<rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h2"/><path d="M20 8v11a2 2 0 0 1-2 2h-2"/><path d="m9 15 3-3 3 3"/><path d="M12 12v9"/>',
  "trash-2":
    '<path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
  "file-code":
    '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M10 12.5 8 15l2 2.5"/><path d="m14 12.5 2 2.5-2 2.5"/>',
  send: '<path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z"/><path d="m21.854 2.147-10.94 10.939"/>',
  menu: '<path d="M4 5h16"/><path d="M4 12h16"/><path d="M4 19h16"/>',
  "bar-chart-3":
    '<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M18 17V9"/><path d="M13 17V5"/><path d="M8 17v-3"/>',
  "shield-check":
    '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>',
  x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
};

function hydrateIcons(root = document) {
  for (const host of root.querySelectorAll("[data-ic]")) {
    const body = ICONS[host.dataset.ic];
    if (!body) continue;
    const size = host.dataset.size || "14";
    host.innerHTML =
      `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" ` +
      `stroke="currentColor" stroke-width="2" stroke-linecap="round" ` +
      `stroke-linejoin="round" aria-hidden="true">${body}</svg>`;
  }
}

/* theme ------------------------------------------------------------- */

function applyTheme(name) {
  document.documentElement.dataset.theme = name;
  for (const button of document.querySelectorAll("[data-set-theme]")) {
    button.setAttribute("aria-pressed", String(button.dataset.setTheme === name));
  }
}

/* dropdowns --------------------------------------------------------- */

function closeMenus(except) {
  for (const menu of document.querySelectorAll("[data-menu]")) {
    if (menu === except) continue;
    menu.hidden = true;
    const trigger = document.querySelector(`[data-menu-toggle="${menu.dataset.menu}"]`);
    if (trigger) trigger.setAttribute("aria-expanded", "false");
  }
}

function wireMenus(root = document) {
  for (const trigger of root.querySelectorAll("[data-menu-toggle]")) {
    trigger.addEventListener("click", (event) => {
      event.stopPropagation();
      const menu = document.querySelector(`[data-menu="${trigger.dataset.menuToggle}"]`);
      if (!menu) return;
      const willOpen = menu.hidden;
      closeMenus(menu);
      menu.hidden = !willOpen;
      trigger.setAttribute("aria-expanded", String(willOpen));
    });
  }
}

/* collapsible workspace sections ------------------------------------ */

function wireSections(root = document) {
  for (const head of root.querySelectorAll("[data-toggle-section]")) {
    head.addEventListener("click", (event) => {
      if (event.target.closest(".wsacts")) return;
      const section = head.closest(".ws");
      if (!section) return;
      section.dataset.open = section.dataset.open === "0" ? "1" : "0";
    });
  }
}

/* scope picker ------------------------------------------------------ */

function wireScopes() {
  const list = document.querySelector("[data-scope-list]");
  if (!list) return;
  const items = document.querySelectorAll("[data-scope]");
  for (const item of items) {
    item.addEventListener("click", () => {
      const scope = item.dataset.scope;
      for (const section of list.querySelectorAll(".ws")) {
        section.hidden = scope !== "all" && section.dataset.ws !== scope;
      }
      for (const other of items) other.removeAttribute("data-current");
      item.setAttribute("data-current", "true");
      const label = document.querySelector("[data-scope-label]");
      const name = item.querySelector(".name");
      if (label && name) label.textContent = name.textContent;
      closeMenus();
    });
  }
}

/* pills ------------------------------------------------------------- */

function wirePills(root = document) {
  for (const pill of root.querySelectorAll("[data-toggle-pressed]")) {
    pill.addEventListener("click", () => {
      pill.setAttribute("aria-pressed", pill.getAttribute("aria-pressed") === "true" ? "false" : "true");
    });
  }
}

/* row selection ----------------------------------------------------- */

function wireRows(root = document) {
  for (const row of root.querySelectorAll(".row")) {
    row.addEventListener("click", (event) => {
      event.preventDefault();
      const drawer = row.closest(".drawer") || document;
      for (const other of drawer.querySelectorAll(".row.is-sel")) other.classList.remove("is-sel");
      row.classList.add("is-sel");
    });
  }
}

/* drawer resize ----------------------------------------------------- */

function wireResize() {
  const handle = document.querySelector(".dresize");
  const drawer = document.querySelector(".drawer");
  if (!handle || !drawer) return;
  handle.addEventListener("pointerdown", (event) => {
    event.preventDefault();
    handle.setPointerCapture(event.pointerId);
    const startX = event.clientX;
    const startW = drawer.getBoundingClientRect().width;
    const move = (moveEvent) => {
      const width = Math.min(340, Math.max(212, startW + moveEvent.clientX - startX));
      drawer.style.setProperty("--drawer-w", `${Math.round(width)}px`);
    };
    const up = () => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
  });
}

document.addEventListener("click", (event) => {
  if (!event.target.closest(".menu") && !event.target.closest("[data-menu-toggle]")) closeMenus();
});

document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") closeMenus();
});

for (const button of document.querySelectorAll("[data-set-theme]")) {
  button.addEventListener("click", () => applyTheme(button.dataset.setTheme));
}

applyTheme(document.documentElement.dataset.theme || "light");
hydrateIcons();
wireMenus();
wireSections();
wireRows();
wireScopes();
wirePills();
wireResize();
