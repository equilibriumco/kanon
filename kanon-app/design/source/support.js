// Local stand-in for the design canvas runtime, enough to render these boards:
// <helmet> into <head>, the Component's renderVals(), <sc-for>, {{interpolation}}.
class DCLogic {}
document.addEventListener("DOMContentLoaded", () => {
  const src = document.querySelector("script[data-dc-script]");
  const Component = src ? new Function("DCLogic", src.textContent + "; return Component;")(DCLogic) : null;
  const vals = Component ? new Component().renderVals() : {};
  const get = (scope, path) => path.trim().split(".").reduce((o, k) => (o == null ? o : o[k]), scope);
  const fill = (text, scope) => text.replace(/\{\{([^}]+)\}\}/g, (_, p) => { const v = get(scope, p); return v == null ? "" : String(v); });
  const render = (node, scope) => {
    if (node.nodeType === 3) { node.textContent = fill(node.textContent, scope); return; }
    if (node.nodeType !== 1) return;
    if (node.tagName.toLowerCase() === "sc-for") {
      const list = get(scope, node.getAttribute("list").replace(/[{}]/g, "")) || [];
      const as = node.getAttribute("as");
      const frag = document.createDocumentFragment();
      for (const item of list) {
        for (const child of node.childNodes) {
          const copy = child.cloneNode(true);
          render(copy, { ...scope, [as]: item });
          frag.appendChild(copy);
        }
      }
      node.replaceWith(frag);
      return;
    }
    for (const attr of [...node.attributes]) attr.value = fill(attr.value, scope);
    for (const child of [...node.childNodes]) render(child, scope);
  };
  const helmet = document.querySelector("helmet");
  if (helmet) { for (const c of [...helmet.childNodes]) document.head.appendChild(c); helmet.remove(); }
  const root = document.querySelector("x-dc");
  render(root, vals);
  root.replaceWith(...root.childNodes);
});
