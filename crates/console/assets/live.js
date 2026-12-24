// Keeps the parts marked with data-live up to date without touching forms.
const main = document.querySelector("main");
const parts = () => [...document.querySelectorAll("[data-live]")];

// The texts to change when nothing else is different, such as the time a run has taken.
// It is null when something else changed, or what a button says or does.
function newTexts(old, fresh) {
  if (old.childNodes.length !== fresh.childNodes.length) return null;
  const texts = [];
  for (const [i, child] of old.childNodes.entries()) {
    const other = fresh.childNodes[i];
    if (child.nodeType === Node.TEXT_NODE && other.nodeType === Node.TEXT_NODE) {
      if (child.data === other.data) continue;
      if (child.parentElement.closest("form, button")) return null;
      texts.push([child, other.data]);
      continue;
    }
    if (!child.cloneNode(false).isEqualNode(other.cloneNode(false))) return null;
    const inside = newTexts(child, other);
    if (!inside) return null;
    texts.push(...inside);
  }
  return texts;
}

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
    // The buttons stay as they are, so they do not flicker and can be clicked at any time.
    const texts = newTexts(part, fresh);
    if (texts) {
      for (const [node, text] of texts) node.data = text;
      continue;
    }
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
  // Something on the page is about to change.
  setTimeout(loop, document.querySelector("[data-busy]") ? 400 : 2000);
}
setTimeout(loop, 400);

document.addEventListener("click", async (event) => {
  const button = event.target.closest("[data-copy]");
  if (!button) return;
  await navigator.clipboard.writeText(button.dataset.copy);
  button.textContent = "已複製";
});
