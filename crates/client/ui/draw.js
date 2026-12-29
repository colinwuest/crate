// Turns descriptions of elements into elements, and changes only what is different the
// next time: what has the focus, is being dragged or is moving stays as it is.

/** Describes an element. `on…` are its events, `key` tells it apart from its neighbours. */
export const h = (tag, props, ...inside) => ({
  tag,
  props: props ?? {},
  inside: there(inside),
});
/** Leaves out what is not there. */
const there = (list) => list.flat(Infinity).filter((d) => d !== null && d !== undefined && d !== false);

/** Whether what is drawn is older than what somebody has done here: then what they typed,
 *  moved or switched stays, until there is something newer. */
let old = false;
export const isOld = (is) => { old = is; };

const DRAWN = Symbol("drawn");
const IN_SVG = "http://www.w3.org/2000/svg";

function change(element, name, value, before) {
  if (name === "key" || name === "born") return;
  if (name === "value" || name === "checked") {
    // What somebody is typing or dragging is newer than what we know.
    const busy = old || (element === document.activeElement && name === "value" && element.tagName === "INPUT");
    if (!(busy && before !== undefined) && element[name] !== value) element[name] = value;
  } else if (value === before) {
    return;
  } else if (name.startsWith("on")) {
    element[name] = value;
  } else if (name === "style") {
    for (const property of Object.keys(before ?? {})) if (!(property in (value ?? {}))) element.style.removeProperty(property);
    for (const [property, v] of Object.entries(value ?? {})) element.style.setProperty(property, v);
  } else if (value === undefined || value === null || value === false) {
    element.removeAttribute(name);
  } else {
    element.setAttribute(name, value === true ? "" : value);
  }
}

function make(d) {
  if (typeof d !== "object") return document.createTextNode(d);
  const svg = ["svg", "path", "circle", "rect"].includes(d.tag);
  const element = svg ? document.createElementNS(IN_SVG, d.tag) : document.createElement(d.tag);
  // Its options first: only then can a list have a value.
  fill(element, d.inside);
  for (const [name, value] of Object.entries(d.props)) change(element, name, value);
  element[DRAWN] = d;
  if (d.props.born) queueMicrotask(() => d.props.born(element));
  return element;
}

const same = (node, d) =>
  typeof d === "object"
    ? node[DRAWN]?.tag === d.tag && node[DRAWN].props.key === d.props.key
    : node.nodeType === Node.TEXT_NODE;

function update(node, d) {
  if (typeof d !== "object") {
    if (node.data !== String(d)) node.data = d;
    return;
  }
  // Whoever makes it says that way that nothing is different.
  if (node[DRAWN] === d) return;
  const before = node[DRAWN].props;
  fill(node, d.inside);
  for (const name of Object.keys(before)) if (!(name in d.props)) change(node, name, undefined, before[name]);
  for (const [name, value] of Object.entries(d.props)) change(node, name, value, before[name]);
  node[DRAWN] = d;
}

/** Makes `parent` contain what is described. */
export function fill(parent, described) {
  let place = parent.firstChild;
  for (const d of there(described)) {
    let node = place;
    while (node && !same(node, d)) node = node.nextSibling;
    if (!node) {
      parent.insertBefore(make(d), place);
      continue;
    }
    update(node, d);
    if (node === place) place = place.nextSibling;
    else parent.insertBefore(node, place);
  }
  while (place) {
    const next = place.nextSibling;
    place.remove();
    place = next;
  }
}
