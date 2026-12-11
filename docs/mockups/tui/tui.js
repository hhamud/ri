/* ri · TUI mockup behaviour — composer echo, ctrl-k palette, toasts, theme. */

/* composer: Enter appends a user event, fake agent ack */
const stream = document.querySelector("[data-stream]");
const input = document.querySelector("[data-composer]");
let ackTimer = null;

function appendUser(text) {
  const ev = document.createElement("div");
  ev.className = "ev user";
  ev.innerHTML = `<div class="who">❯ you</div><div class="body"></div>`;
  ev.querySelector(".body").textContent = text;
  stream.appendChild(ev);
  stream.scrollTop = stream.scrollHeight;
}

function appendAck() {
  const ev = document.createElement("div");
  ev.className = "ev agent";
  ev.innerHTML =
    `<div class="who">ri</div>` +
    `<div class="tools"><div class="tline"><span class="mark" style="color:var(--accent)">◐</span>` +
    `<span class="tname">thinking</span><span class="target">queued — mockup, no model attached</span></div></div>`;
  stream.appendChild(ev);
  stream.scrollTop = stream.scrollHeight;
}

input.addEventListener("keydown", (event) => {
  if (event.key !== "Enter" || !input.value.trim()) return;
  appendUser(input.value.trim());
  input.value = "";
  clearTimeout(ackTimer);
  ackTimer = setTimeout(appendAck, 450);
});

/* session rows select */
for (const row of document.querySelectorAll(".srow")) {
  row.addEventListener("click", () => {
    for (const other of document.querySelectorAll(".srow.sel")) other.classList.remove("sel");
    row.classList.add("sel");
  });
}

/* palette (ctrl-k) */
const scrim = document.querySelector("[data-scrim]");
const palette = document.querySelector("[data-palette]");
const pin = palette.querySelector("input");
const prows = [...palette.querySelectorAll(".prow")];

function pfilter(q) {
  q = q.trim().toLowerCase();
  for (const row of prows) row.hidden = q && !row.textContent.toLowerCase().includes(q);
}
function popen() { scrim.hidden = false; palette.hidden = false; pin.value = ""; pfilter(""); setTimeout(() => pin.focus(), 0); }
function pclose() { scrim.hidden = true; palette.hidden = true; }

scrim.addEventListener("click", pclose);
pin.addEventListener("input", () => pfilter(pin.value));
for (const row of prows) row.addEventListener("click", pclose);
document.addEventListener("keydown", (event) => {
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
    event.preventDefault();
    palette.hidden ? popen() : pclose();
  }
  if (event.key === "Escape" && !palette.hidden) pclose();
});

/* toasts */
function showToast(title, message, kind = "info") {
  const stack = document.querySelector("[data-toasts]");
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.innerHTML = `<div class="t1"></div><div class="t2"></div>`;
  el.querySelector(".t1").textContent = title;
  el.querySelector(".t2").textContent = message;
  stack.appendChild(el);
  setTimeout(() => el.remove(), 6000);
}
document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-demo-toast]");
  if (button) showToast(button.dataset.toastTitle, button.dataset.toastBody, button.dataset.demoToast);
});

/* theme */
for (const button of document.querySelectorAll("[data-set-theme]")) {
  button.addEventListener("click", () => {
    document.documentElement.dataset.theme = button.dataset.setTheme;
    for (const other of document.querySelectorAll("[data-set-theme]")) {
      other.style.color = other === button ? "var(--term-fg)" : "";
    }
  });
}