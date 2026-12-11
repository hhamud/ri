/* ri · TUI mockup behaviour — scene switcher, theme, composer echo,
 * ctrl-k palette, toasts. */

/* scenes --------------------------------------------------------------- */

const sceneButtons = [...document.querySelectorAll("[data-scene]")];
const sceneBodies = [...document.querySelectorAll("[data-scene-body]")];

for (const button of sceneButtons) {
  button.addEventListener("click", () => {
    for (const other of sceneButtons) {
      other.setAttribute("aria-pressed", String(other === button));
    }
    for (const body of sceneBodies) {
      body.hidden = body.dataset.sceneBody !== button.dataset.scene;
    }
  });
}

/* composer echo (every scene has its own stream + input) --------------- */

let ackTimer = null;

function wireComposer() {
  const input = document.querySelector("[data-scene-body]:not([hidden]) [data-composer]");
  const stream = document.querySelector("[data-scene-body]:not([hidden]) [data-stream]");
  if (!input || !stream) return;
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || !input.value.trim()) return;
    const text = input.value.trim();
    input.value = "";
    const user = document.createElement("div");
    user.className = "ev user";
    user.innerHTML = '<div class="who">you</div><div class="body"></div>';
    user.querySelector(".body").textContent = text;
    stream.appendChild(user);
    stream.scrollTop = stream.scrollHeight;
    clearTimeout(ackTimer);
    ackTimer = setTimeout(() => {
      const ev = document.createElement("div");
      ev.className = "ev agent";
      ev.innerHTML =
        '<div class="who">ri</div><div class="tools"><div class="tline">' +
        '<span class="mark pending">◐</span><span class="tname">thinking</span>' +
        '<span class="target">queued — mockup, no model attached</span></div></div>';
      stream.appendChild(ev);
      stream.scrollTop = stream.scrollHeight;
    }, 450);
  });
}
wireComposer();

/* session rows select --------------------------------------------------- */

for (const row of document.querySelectorAll(".srow")) {
  row.addEventListener("click", () => {
    for (const other of row.closest(".plist").querySelectorAll(".srow.sel")) {
      other.classList.remove("sel");
    }
    row.classList.add("sel");
  });
}

/* palette (ctrl-k) ------------------------------------------------------ */

const palette = document.querySelector("[data-scene-body='running'] .palette") ||
  document.querySelector(".palette");
const prows = [...document.querySelectorAll(".prow")];

/* toasts ---------------------------------------------------------------- */

function showToast(title, message, kind = "info") {
  const stack = document.querySelector("[data-toasts]");
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.innerHTML = '<div class="t1"></div><div class="t2"></div>';
  el.querySelector(".t1").textContent = title;
  el.querySelector(".t2").textContent = message;
  stack.appendChild(el);
  setTimeout(() => el.remove(), 6000);
}
document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-demo-toast]");
  if (button) showToast(button.dataset.toastTitle, button.dataset.toastBody, button.dataset.demoToast);
});

/* theme ----------------------------------------------------------------- */

for (const button of document.querySelectorAll("[data-set-theme]")) {
  button.addEventListener("click", () => {
    document.documentElement.dataset.theme = button.dataset.setTheme;
    for (const other of document.querySelectorAll("[data-set-theme]")) {
      other.setAttribute("aria-pressed", String(other === button));
    }
  });
}