// Keeps the parts marked with data-live up to date without touching forms.
const main = document.querySelector("main");
const parts = () => [...document.querySelectorAll("[data-live]")];

async function update() {
  if (document.hidden || parts().length === 0) return;
  const response = await fetch(location.href, { headers: { "X-Live": "1" }, redirect: "manual" });
  if (response.status === 401) {
    document.getElementById("signed-out").hidden = false;
    return "stop";
  }
  if (!response.ok) return;
  document.getElementById("offline").hidden = true;
  const page = new DOMParser().parseFromString(await response.text(), "text/html");
  if (page.querySelector("main").dataset.step !== main.dataset.step) {
    location.reload();
    return "stop";
  }
  for (const part of parts()) {
    const fresh = page.getElementById(part.id);
    if (!fresh || fresh.innerHTML === part.innerHTML) continue;
    // Do not take away what the owner is typing or has selected.
    if (part.contains(document.activeElement) && document.activeElement.matches("input")) continue;
    if (part.contains(getSelection().anchorNode) && !getSelection().isCollapsed) continue;
    part.innerHTML = fresh.innerHTML;
    // A click meant for what was here before must not allow something else.
    if (part.querySelector("button")) {
      part.inert = true;
      setTimeout(() => (part.inert = false), 800);
    }
  }
}

async function loop() {
  try {
    if ((await update()) === "stop") return;
  } catch {
    document.getElementById("offline").hidden = false;
  }
  setTimeout(loop, 2000);
}
setTimeout(loop, 2000);
