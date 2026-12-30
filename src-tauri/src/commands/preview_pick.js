(x, y) => {
  const node = document.elementFromPoint(x, y);
  if (!node) return null;
  const rect = node.getBoundingClientRect();
  const style = getComputedStyle(node);
  const tag = node.localName;
  const classes = [...node.classList].slice(0, 4).map(c => c.slice(0, 50));
  let source = "";
  for (let el = node; el && !source; el = el.parentElement) {
    source = el.getAttribute("data-source") || el.getAttribute("data-v-inspector") ||
      el.getAttribute("data-sentry-source-file") || "";
    const key = Object.keys(el).find(k => k.startsWith("__reactFiber$"));
    const hint = key && el[key]?._debugSource;
    if (!source && hint?.fileName) source = hint.fileName + ":" + hint.lineNumber;
  }
  return {
    tag, classes, id: node.id.slice(0, 80), source: source.slice(0, 300),
    text: node.matches("input,textarea,select,[contenteditable]") ? "" :
      (node.innerText || node.textContent || "").trim().replace(/\s+/g, " ").slice(0, 100),
    rect: [rect.left, rect.top, rect.width, rect.height].map(Math.round),
    style: [style.display, style.fontSize, style.color, style.backgroundColor].join(" · ")
  };
}