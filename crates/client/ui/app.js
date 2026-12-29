// Draws what the program says there is to see, and tells it what is clicked.
import { fill, h, isOld } from "./draw.js";
import { icon } from "./icons.js";

const invoke = window.__TAURI_INTERNALS__.invoke;
/** One after the other, or the last of two letters typed might be overtaken by the first. */
const act = (action) => {
  sent += 1;
  acting = acting.then(() => invoke("act", { action })).catch(reportError);
};
const set = (name, value) => act({ set: { [name]: value } });
const percent = (share) => `${Math.round(share * 100)}%`;
/** Below the last of these lines nothing is cut off. */
const within = (value, most) => Math.max(8, Math.min(value, most));

let acting = Promise.resolve();
/** How many actions the program will have seen after these. */
let sent = 0;

/** What the program last said, and what only matters in here. */
let view = null;
let countries = [];
let dialog = null; // { kind: "password" | "kick" | "ban", id, name }
let menu = null; // { id, name, x, y }
let picker = null; // { number, x, y, above } of a message
let tip = null; // { text, x, y }
let part = "audio"; // of the settings
let chatting = false; // in a window too narrow for both
const drafts = new Map(); // by conversation
/** From this width on, what is open is beside the channels, not instead of them. */
const WIDE = 760;

// ---- Small parts

const button = (label, onclick, props) => h("button", { type: "button", onclick, ...props }, label);
/** Says what it means when pointed at, and to screen readers. */
const iconButton = (name, label, onclick, props) =>
  h("button", { type: "button", class: "small", "aria-label": label, "data-tip": label, onclick, ...props }, icon(name));
const symbol = (name, label, kind, crossed) =>
  h("span", { class: `symbol ${kind}`, role: "img", "aria-label": label, "data-tip": label }, icon(name, crossed));

const flag = ([place, name]) =>
  h("span", { class: "flag", role: "img", "aria-label": name, "data-tip": name, style: { "--column": place % 16, "--row": Math.floor(place / 16) } });

function slider(label, value, most, change, props) {
  const share = (v) => ({ "--share": Math.min(1, v / most) });
  return h(
    "span",
    { class: "slider" },
    h("input", {
      type: "range", min: 0, max: most, step: 0.01, "aria-label": label, value: String(value), style: share(value),
      oninput: (e) => change(Number(e.target.value)),
      ...props,
    }),
    h("input", {
      type: "text", class: "number", "aria-label": `${label} in percent`, value: percent(value),
      onfocus: (e) => e.target.select(),
      onchange: (e) => {
        const typed = parseFloat(e.target.value);
        if (Number.isNaN(typed)) e.target.value = percent(value);
        else change(Math.min(most, Math.max(0, typed / 100)));
      },
      onkeydown: (e) => e.key === "Enter" && e.target.blur(),
    }),
  );
}

const toggle = (label, on, name, explanation) =>
  h("label", { class: "row toggle", "data-tip": explanation }, h("span", {}, label),
    h("input", { type: "checkbox", role: "switch", checked: on, onchange: (e) => set(name, e.target.checked) }));

/** `ones`: { key, label, icon, open, count, onclick, onclose } */
const tabs = (label, ones) =>
  h("div", { class: "tabs", role: "tablist", "aria-label": label }, ones.map((t) =>
    h("span", { key: t.key, class: `tab${t.open ? " open" : ""}${t.gone ? " gone" : ""}` },
      h("button", { type: "button", role: "tab", "aria-selected": String(t.open), "aria-label": t.count ? `${t.label} (${t.count} new)` : t.label, onclick: t.onclick },
        t.icon, h("span", { class: "text" }, t.label), badge(t.count)),
      t.onclose && iconButton("close", `Close ${t.label}`, t.onclose))));
const badge = (count) => count > 0 && h("span", { class: "badge" }, count > 99 ? "99+" : count);

const row = (label, ...value) => h("div", { class: "row" }, h("span", { class: "label" }, label), h("span", { class: "value" }, value));
const card = (...inside) => h("div", { class: "card" }, inside);
const section = (title, ...inside) => h("section", { key: title }, h("h2", {}, title), card(inside));

// ---- Above everything else

const statistics = (s) =>
  h("header", { class: "statistics" },
    h("div", { class: "parts", "data-tip": s.meaning },
      s.parts.map((p) => h("span", { class: p.bad ? "part bad" : "part", role: "img", "aria-label": `${p.name} ${p.value}` }, icon(p.icon), p.value))),
    iconButton("leave", "Disconnect", () => act("disconnect")));

const news = () => [
  view.update && h("div", { key: "update", class: "news good" }, h("p", {}, view.update.text),
    button("Restart now", () => act("restart"), {
      disabled: !view.update.possible,
      "data-tip": view.update.possible ? "Otherwise it is installed at the next start" : "Not while Arma is connected",
    })),
  view.warning && h("div", { key: "warning", class: "news fair", role: "status" }, h("p", {}, view.warning),
    iconButton("close", "OK", () => act("close_warning"))),
  view.problems.map((p) => h("div", { key: p.text, class: "news poor", role: "alert" }, h("p", {}, p.text),
    p.identity && button("Trust the new identity", () => act("trust_identity")))),
];

// ---- Before there is a connection

const mark = () => h("div", { class: "mark" }, h("img", { src: "logo.svg", alt: "" }), h("h1", {}, "CRATE"));

function login(l) {
  const field = (label, name, more) =>
    h("label", { class: "field" }, h("span", {}, label),
      h("input", { type: "text", spellcheck: "false", autocomplete: "off", "aria-label": label, value: l[name], oninput: (e) => set(name, e.target.value), ...more }));
  return h("form", { key: "login", class: "alone", onsubmit: (e) => { e.preventDefault(); act("connect"); } },
    mark(),
    h("div", { class: "card padded" },
      field("Your name", "name"),
      field("Server", "server", { placeholder: "voice.example.org" }),
      field("Password", "password", { type: "password" }),
      toggle("Connect when started", l.connect_on_start, "connect_on_start"),
      h("button", { type: "submit", class: "primary", disabled: !l.name.trim() || !l.server.trim() }, "Connect")));
}

const waiting = (w) =>
  h("div", { key: "waiting", class: "alone" }, mark(), h("p", { role: "status" }, w.text), h("div", { class: "spinner" }),
    // Its place stays, or the other would jump away when an attempt ends.
    button("Now", () => act("connect"), { class: w.paused ? "primary" : "primary hidden" }),
    button("Cancel", () => act("disconnect")));

// ---- Channels and people

/** The lines from a channel down to those inside it: where they are, and which part this is. */
function rails(all, i) {
  const { depth } = all[i];
  const rest = all.slice(i + 1).map((c) => c.depth);
  // Whether there is another one further down that belongs to the same line.
  const goesOn = (level) => rest.find((d) => d <= level) === level;
  const levels = Array.from({ length: depth }, (_, n) => n + 1);
  return [
    ...levels.filter(goesOn).map((level) => ["through", level]),
    depth > 0 && ["turn", depth],
    rest[0] > depth && ["start", depth + 1],
  ].filter(Boolean).map(([part, level]) => h("i", { key: `${part} ${level}`, class: `rail ${part}`, style: { "--level": level } }));
}

function room(c, i, all) {
  const name = c.locked ? `${c.name} (password)` : c.name;
  const join = () => {
    if (c.here) return;
    if (c.locked) dialog = { kind: "password", id: c.id, name: c.name };
    else act({ join: { channel: c.id, password: "" } });
    draw();
  };
  return h("div", { key: c.id, class: "room", role: "group", "aria-label": name, style: { "--depth": c.depth } },
    rails(all, i),
    h("div", { class: c.here ? "name here" : "name", ondblclick: join, "aria-current": c.here ? "true" : undefined },
      c.symbol && h("span", { class: "emoji", "aria-hidden": "true" }, c.symbol),
      h("span", { class: "text", "data-tip": c.here ? undefined : "Double-click to join" }, c.name),
      c.locked && symbol("lock", "needs a password", "weak"),
      h("span", { class: "gap" }),
      !c.here && iconButton("enter", "Join", join),
      h("span", { class: "count" }, c.people.length || "")),
    c.people.map(person));
}

function person(p) {
  const muted = p.sound_muted ? symbol("sound", "sound off", "poor", true) : p.microphone_muted && symbol("microphone", "mic off", "poor", true);
  const open = (e) => {
    e.preventDefault();
    const at = e.target.getBoundingClientRect();
    // From the keyboard there is no place.
    menu = { id: p.id, name: p.name, x: e.clientX || at.left + 40, y: e.clientY || at.bottom };
    draw();
  };
  return h("div", {
    key: `person ${p.id}`, class: `person${p.talking ? " talking" : ""}${p.me ? " me" : ""}`, tabindex: p.me ? undefined : 0,
    oncontextmenu: p.me ? null : open, ondblclick: p.me || !view.chat ? null : () => writeTo(p.name),
  },
    h("span", { class: "dot" }),
    p.flag ? flag(p.flag) : h("span", { class: "no flag" }),
    h("span", { class: "text", "data-tip": p.me ? undefined : view.admin || view.chat ? "Right-click for more" : "Right-click for volume" }, p.name),
    h("span", { class: "gap" }),
    p.admin && symbol("shield", "administrator", "weak"),
    p.volume === 0 && symbol("sound", "silenced by you", "fair", true),
    // Each kind has its place, so that one finds it at a glance.
    h("span", { class: "place" }, muted),
    h("span", { class: "place" }, p.in_game && symbol("game", "in game", "weak")),
    h("span", { class: "ping" }, p.line?.ping ?? ""),
    p.line ? h("span", { class: `bars ${p.line.grade}`, role: "img", "aria-label": p.line.meaning.split("\n")[0], "data-tip": p.line.meaning }, h("i"), h("i"), h("i")) : h("span", { class: "bars" }));
}

/** What is inside another is on the same card. */
function channels() {
  const cards = [];
  for (const c of view.channels) {
    if (c.depth === 0 || !cards.length) cards.push([]);
    cards.at(-1).push({ ...c, depth: Math.min(c.depth, 6) });
  }
  return h("div", { key: "channels", class: "channels" }, cards.map((c) => h("div", { key: c[0].id, class: "card rooms" }, c.map(room))));
}

// ---- Settings

function device(label, name, d) {
  return row(label, h("select", { "aria-label": label, value: d.chosen ?? "", onchange: (e) => set(name, e.target.value || null) },
    h("option", { value: "" }, "Windows default"),
    d.unplugged && h("option", { key: "unplugged", value: d.chosen }, "Unplugged (using default)"),
    d.all.map(([id, text]) => h("option", { key: id, value: id }, text))));
}

function flagChoice(s) {
  const value = typeof s.country === "string" ? s.country : s.country.chosen;
  return row("Flag", h("select", {
    "aria-label": "Flag", value,
    onchange: (e) => set("country", e.target.value.length === 2 ? { chosen: e.target.value } : e.target.value),
  },
    h("option", { value: "windows" }, `As in Windows (${s.region})`),
    h("option", { value: "nothing" }, "None"),
    countries.map(([code, name], i) => h("option", { key: code, value: code }, flag([i, name]), name))));
}

const keyChoice = (k) =>
  row(k.label, k.choosing
    ? h("span", { class: "asking", role: "status" }, "Press a key, or Esc to cancel")
    : [
        button(k.name ?? "Choose…", (e) => { e.target.blur(); act({ choose: k.key }); }, { class: k.name ? "key" : "", "aria-label": k.name ? `${k.label}: ${k.name}` : "Choose…" }),
        k.name && iconButton("close", "Clear", () => act({ clear: k.key })),
      ]);

const administration = (s) =>
  card(s.admin
    ? s.bans.length
      ? s.bans.map((b) => h("div", { key: b.number, class: "row ban" }, h("span", { class: "label" }, h("strong", {}, b.name), h("small", {}, b.why)),
          iconButton("close", "Lift this ban", () => act({ lift_ban: b.number }))))
      : h("p", { class: "note" }, "Nobody is banned")
    : h("form", { class: "row", onsubmit: (e) => { e.preventDefault(); act({ log_in: e.target.password.value }); e.target.reset(); } },
        h("span", { class: "label" }, "Password"),
        h("span", { class: "value" }, h("input", { type: "password", name: "password", autocomplete: "off", required: true, "aria-label": "Administrator password" }),
          h("button", { type: "submit" }, "Log in"))));

const PARTS = {
  audio: ["Audio", "sound", (s) => [
    section("Sound",
      device("Speakers", "speakers", s.speakers),
      row("Voice volume", slider("Voice volume", s.volume, 2, (v) => set("volume", v)))),
    section("Microphone",
      device("Microphone", "microphone", s.microphone),
      row("Mic level", h("span", { class: "level", role: "meter", "aria-label": "Mic level", "aria-valuenow": s.level, style: { "--share": s.level } })),
      toggle("Automatic volume", s.automatic_gain, "automatic_gain", "Brings your voice to the same loudness as everyone else's"),
      !s.automatic_gain && row("Mic volume", slider("Mic volume", s.microphone_gain, 4, (v) => set("microphone_gain", v))),
      toggle("Remove background noise", s.noise_suppression, "noise_suppression"),
      toggle("Remove echo", s.echo_cancellation, "echo_cancellation", "For speakers instead of a headset: keeps others from hearing themselves")),
  ]],
  talking: ["Talking", "microphone", (s) => card(
    h("div", { class: "row" }, h("div", { class: "either", role: "group" },
      [["push_to_talk", "Push to talk"], ["voice", "Voice activation"]].map(([way, text]) =>
        button(text, () => set("activation", way), { "aria-pressed": String(s.activation === way), disabled: !s.voice_activation })))),
    !s.voice_activation && h("p", { class: "note fair" }, "This server allows only push to talk."),
    s.activation === "voice" && row("Sensitivity",
      h("span", { class: s.hears_speech ? "hears on" : "hears" }, s.hears_speech ? "Hears speech" : ""),
      h("span", { class: "slider" }, h("input", {
        type: "range", min: 0.02, max: 0.95, step: 0.01, "aria-label": "Sensitivity", value: String(1 - s.voice_threshold),
        style: { "--share": (0.98 - s.voice_threshold) / 0.93 }, oninput: (e) => set("voice_threshold", 1 - Number(e.target.value)),
      }))),
    s.keys.map(keyChoice),
    h("p", { class: "note" }, "Direct speech in game uses the push-to-talk key too. Radio keys are set in Arma, as before."))],
  general: ["General", "settings", (s) => card(
    flagChoice(s),
    toggle("Move to the ACRE channel when Arma connects", s.follow_game, "follow_game"),
    toggle("Install updates automatically", s.automatic_updates, "automatic_updates", "Asks GitHub for new versions every few hours. Never restarts by itself"),
    h("p", { class: "note" }, s.version))],
  admin: ["Admin", "shield", administration],
};

function settings(s) {
  // Not every server has administrators.
  const shown = Object.entries(PARTS).filter(([key]) => key !== "admin" || s.admin !== null);
  const [open, [, , inside]] = shown.find(([key]) => key === part) ?? shown[0];
  return h("div", { key: "settings", class: "pane" },
    tabs("Kinds of settings", shown.map(([key, [label, name]]) =>
      ({ key, label, icon: icon(name), open: key === open, onclick: () => { part = key; draw(); } }))),
    h("div", { key: open, class: "scroll settings" }, inside(s)),
    h("div", { key: "close", class: "bar" }, button("Close settings", () => openSettings(false))));
}

// ---- Chat

/** Beside the channels it stays as it was the last time; instead of them it is only for now. */
const chatShown = () => Boolean(view.chat) && !view.settings && (wide() ? view.chat_beside : chatting);
function showChat(show) {
  if (wide()) set("chat_beside", show);
  else chatting = show;
  if (view.settings) openSettings(false);
  draw();
}

function writeTo(name) {
  act({ open_chat: name });
  showChat(true);
}

const clock = (at) => {
  const time = new Date(at * 1000);
  const day = time.toDateString() === new Date().toDateString() ? {} : { day: "numeric", month: "short" };
  return time.toLocaleString([], { ...day, hour: "2-digit", minute: "2-digit" });
};

/** Addresses in a text can be clicked; what ends a sentence does not belong to them. */
const withLinks = (text) =>
  text.split(/(https?:\/\/[^\s<>"]*[^\s<>".,;:!?)\]'])/i).map((t, i) =>
    i % 2 ? h("a", { href: t, onclick: (e) => { e.preventDefault(); act({ open_link: t }); } }, t) : t);

/** Each a single character, which is all the server takes. */
const EMOJI = [..."👍👎😂🤣😄😉😍🥳😎🤔🙄😬😮😢😭😡🥱🤡💀🫡👏🙏💪👀👋🤝🔥🎉💯✅❌❓🧡🍻🍪📻🚑🚁💣🎯"];

function choose(e, m) {
  const at = e.currentTarget.getBoundingClientRect();
  picker = { number: m.number, x: at.right, y: at.bottom + 4, above: at.top - 4 };
  draw();
}

const WIDTH = 240, HEIGHT = 190;
function emojiMenu() {
  const m = view.chat?.lines.find((l) => l.number === picker.number);
  if (!m || !chatShown()) return (picker = null);
  const below = picker.y + HEIGHT < innerHeight;
  return h("div", { key: `picker ${m.number}`, class: "menu emojis", role: "dialog", "aria-label": "Reactions", born: (e) => e.querySelector("button").focus(),
    style: { left: `${within(picker.x - WIDTH, innerWidth - WIDTH - 8)}px`, top: `${within(below ? picker.y : picker.above - HEIGHT, innerHeight - HEIGHT - 8)}px` } },
    EMOJI.map((e) => h("button", { key: e, type: "button", "aria-label": e, onclick: () => { picker = null; react(m, e, true); draw(); } }, e)));
}

const react = (m, emoji, on) => act({ react: { to: view.chat.talks.find((t) => t.open).who, number: m.number, emoji, on } });

function reactions(m, here) {
  return m.reactions.length > 0 && h("div", { key: "reactions", class: "reactions" }, m.reactions.map(({ emoji, names }) => {
    const mine = names.includes(view.chat.me);
    const who = names.map((n) => (n === view.chat.me ? "you" : n)).join(", ");
    return h("button", { key: emoji, type: "button", class: mine ? "reaction own" : "reaction", "aria-pressed": String(mine), "aria-label": `${emoji} ${names.length}`, "data-tip": who, disabled: !here, onclick: () => react(m, emoji, !mine) },
      h("span", { class: "emoji" }, emoji), names.length);
  }));
}

/** Several in a row from the same person have their name only once. */
function message(m, i, all, here) {
  const before = all[i - 1];
  const more = before?.name === m.name && before.mine === m.mine && m.at - before.at < 300;
  return h("div", { key: m.number, class: `message${more ? " more" : ""}${m.mine ? " mine" : ""}` },
    !more && h("div", { class: "by" }, h("strong", {}, m.name), h("time", {}, clock(m.at))),
    h("p", {}, withLinks(m.text)),
    here && iconButton("smile", "React", (e) => choose(e, m), { class: picker?.number === m.number ? "small react open" : "small react" }),
    reactions(m, here));
}

function chat({ talks, lines }) {
  const open = talks.find((t) => t.open);
  const to = open.who;
  const send = (field) => {
    if (field.value.trim()) act({ say: { to, text: field.value } });
    field.value = "";
    drafts.delete(to);
  };
  return h("div", { key: "chat", class: "pane" },
    h("div", { key: "head", class: "head" }, tabs("Conversations", talks.map((t) => ({
      key: `with ${t.who}`, label: t.name, open: t.open, count: t.unread, gone: !t.here,
      icon: t.who ? icon("person") : t.symbol ? h("span", { class: "emoji", "aria-hidden": "true" }, t.symbol) : icon("people"),
      onclick: () => act({ open_chat: t.who }),
      onclose: t.who && (() => { drafts.delete(t.who); act({ close_chat: t.who }); }),
    }))), iconButton("fold", "Hide chat", () => showChat(false))),
    // From below, so that the newest stays in sight.
    h("div", { key: `lines ${to}`, class: "scroll lines", role: "log", "aria-label": `Messages: ${open.name}`, tabindex: 0 }, h("div", {}, lines.map((m, i) => message(m, i, lines, open.here)))),
    h("form", { key: `form ${to}`, class: "bar write", onsubmit: (e) => { e.preventDefault(); send(e.target.text); } },
      h("textarea", {
        name: "text", rows: 1, maxlength: 500, "aria-label": `Message to ${open.name}`, placeholder: `Message to ${open.name}`, disabled: !open.here,
        born: (t) => { t.value = drafts.get(to) ?? ""; if (to || !wide()) t.focus(); },
        oninput: (e) => drafts.set(to, e.target.value),
        onkeydown: (e) => {
          if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
          e.preventDefault();
          send(e.target);
        },
      }),
      h("button", { type: "submit", class: "small", "aria-label": "Send", "data-tip": "Send", disabled: !open.here }, icon("send"))));
}

/** Tells the program once somebody has had a look. */
function seen({ talks }) {
  const open = talks.find((t) => t.open);
  if (!open.unread || !document.hasFocus()) return;
  open.unread = 0;
  act({ read: open.who });
}

// ---- Below everything else

function controls() {
  const { speaking, game, me, microphone_muted: mic, sound_muted: sound } = view;
  const small = (name, label, off, onclick, open, count) =>
    h("button", { key: name, type: "button", class: off ? "off" : open ? "open" : "", "aria-label": count ? `${label} (${count} new)` : label, "data-tip": label, "aria-pressed": String(Boolean(off || open)), onclick },
      icon(name, off), badge(count));
  const unread = view.chat?.talks.reduce((n, t) => n + t.unread, 0);
  return h("footer", {},
    view.needs_key && h("button", { key: "needs key", type: "button", class: "poor link", onclick: () => { part = "talking"; if (!view.settings) openSettings(true); draw(); } }, "No push-to-talk key yet: choose one in Settings."),
    h("div", { key: "dock", class: "dock" },
      h("span", { class: speaking.on ? "face on" : "face" }, me.flag ? flag(me.flag) : icon("person")),
      h("div", { class: "who" }, h("strong", {}, me.name), h("small", { class: speaking.on ? "good" : "" }, speaking.on && icon(speaking.icon), speaking.on ? speaking.text : me.how)),
      symbol("game", game.connected ? ["Arma 3 connected", game.version].filter(Boolean).join(", ") : "Waiting for Arma 3", game.connected ? "game good" : "game"),
      small("microphone", mic ? "Mic is off" : "Mute mic", mic, () => act({ mute: { microphone: !mic, sound } })),
      small("sound", sound ? "Sound is off" : "Mute sound", sound, () => act({ mute: { microphone: mic, sound: !sound } })),
      view.chat && !(wide() && chatShown()) && small("speech", "Chat", false, () => showChat(!chatShown()), chatShown(), unread),
      small("settings", "Settings", false, () => openSettings(!view.settings), view.settings)));
}

const openSettings = (open) => act({ open_settings: open });

// ---- On top of everything else

function question() {
  const { kind, id, name } = dialog;
  const close = () => { dialog = null; draw(); };
  const [title, what] = { password: [`Password for ${name}`, "Join"], kick: [`Kick ${name}?`, "Kick"], ban: [`Ban ${name}?`, "Ban"] }[kind];
  const submit = (e) => {
    e.preventDefault();
    const text = e.target.text.value;
    act(kind === "password" ? { join: { channel: id, password: text } } : { dismiss: { id, ban: kind === "ban", reason: text } });
    close();
  };
  return h("dialog", { key: "dialog", "aria-label": title, born: (d) => d.showModal(), oncancel: close },
    h("form", { onsubmit: submit },
      h("h2", {}, title),
      h("input", kind === "password"
        ? { name: "text", type: "password", autocomplete: "off", autofocus: true, "aria-label": "Password" }
        : { name: "text", type: "text", autocomplete: "off", autofocus: true, "aria-label": "Reason", placeholder: "Reason, if you like" }),
      kind === "ban" && h("p", { class: "note" }, "Applies to this person's PC, under any name."),
      h("div", { class: "buttons" }, button("Cancel", close), h("button", { type: "submit", class: kind === "password" ? "primary" : "danger" }, what))));
}

/** Belongs to a person, not a place: it must not pass to somebody else when the list moves. */
function personMenu() {
  const p = view.channels.flatMap((c) => c.people).find((p) => p.id === menu.id && p.name === menu.name);
  if (!p) return (menu = null);
  const close = () => { menu = null; draw(); };
  const dismiss = (kind) => { dialog = { kind, id: p.id, name: p.name }; close(); };
  const height = (view.admin ? 172 : 100) + (view.chat ? 30 : 0);
  return h("div", { key: `menu ${p.id}`, class: "menu", role: "dialog", "aria-label": `Volume of ${p.name}`, born: (m) => m.querySelector("input").focus(),
    style: { left: `${within(menu.x, innerWidth - 248)}px`, top: `${within(menu.y, innerHeight - height - 8)}px` } },
    h("p", {}, `Volume of ${p.name}`),
    h("div", { class: "line" }, slider(`Volume of ${p.name}`, p.volume, 3, (volume) => act({ volume: { name: p.name, volume } }))),
    button("Reset", () => { act({ volume: { name: p.name, volume: null } }); close(); }, { class: "item" }),
    (view.admin || view.chat) && h("hr"),
    view.chat && button("Message", () => { close(); writeTo(p.name); }, { class: "item" }),
    view.admin && button("Kick…", () => dismiss("kick"), { class: "item" }),
    view.admin && button("Ban…", () => dismiss("ban"), { class: "item poor" }));
}

function explanation() {
  return h("div", { key: "tip", class: "tip", role: "tooltip", born: placeTip, style: { "--x": tip.x, "--y": tip.y } }, tip.text);
}

/** Where there is room for it, now that its size is known. */
function placeTip(t) {
  const { width, height } = t.getBoundingClientRect();
  const { left, right, top, bottom } = tip.of;
  const below = bottom + 6 + height < innerHeight;
  t.style.left = `${within((left + right - width) / 2, innerWidth - width - 8)}px`;
  t.style.top = `${below ? bottom + 6 : top - 6 - height}px`;
}

// ---- All of it

const installer = ({ error }) =>
  h("div", { class: "installer" }, mark(), error
    ? [h("p", { role: "alert" }, error), button("Close", () => act("close"))]
    : [h("p", { role: "status" }, "Installing…"), h("div", { class: "spinner" })]);

const wide = () => innerWidth >= WIDE;

function draw() {
  isOld(view.actions < sent);
  if (view.setup) return fill(document.body, [installer(view.setup)]);
  const chats = chatShown();
  const pane = view.settings ? settings(view.settings) : chats && chat(view.chat);
  const both = Boolean(pane && view.statistics && wide());
  document.body.classList.toggle("both", both);
  fill(document.body, [
    view.statistics && statistics(view.statistics),
    h("div", { key: "news", class: "all news" }, news()),
    (both || !pane) && h("main", { key: "main" }, view.login ? login(view.login) : view.waiting ? waiting(view.waiting) : channels()),
    pane,
    controls(),
    menu && personMenu(),
    picker && emojiMenu(),
    dialog && question(),
    tip && explanation(),
  ]);
  if (chats) seen(view.chat);
  // What had the focus may be gone.
  checkTyping();
}

// ---- Pointer and keyboard

/** While somebody writes, letters must not switch the microphone on. */
let typing = null; // not told yet: before this page there may have been another
function checkTyping() {
  if (!view) return;
  const now = document.hasFocus() && document.activeElement.matches("textarea, input:is([type=text], [type=password])");
  if (now !== typing) act({ typing: (typing = now) });
}
for (const event of ["focusin", "focusout", "focus", "blur"]) addEventListener(event, () => queueMicrotask(checkTyping));

let later = 0;
let over = null;
function point(element) {
  if (element === over) return;
  over = element;
  clearTimeout(later);
  if (tip) { tip = null; draw(); }
  if (element) later = setTimeout(() => {
    // It may have gone meanwhile.
    const text = element.isConnected && element.dataset.tip;
    if (text) tip = { text, of: element.getBoundingClientRect() };
    draw();
  }, 450);
}
addEventListener("pointerover", (e) => point(e.target.closest?.("[data-tip]") ?? null));
document.documentElement.addEventListener("pointerleave", () => point(null));

function closeMenus() {
  menu = picker = null;
  draw();
}

addEventListener("pointerdown", (e) => {
  point(null);
  if ((menu || picker) && !e.target.closest(".menu")) closeMenus();
}, true);
addEventListener("resize", () => view && draw());
addEventListener("focus", () => view && draw());
addEventListener("blur", () => (menu || picker) && closeMenus());

addEventListener("keydown", (e) => {
  // The key to talk with is being chosen, not used.
  if (view?.settings?.keys.some((k) => k.choosing)) return e.preventDefault();
  if (e.key === "Escape" && (menu || picker)) closeMenus();
  // This is no page to reload, print or search.
  if (/^F\d+$/.test(e.key) || (e.ctrlKey && !e.altKey && /^[fgjnoprsu]$/i.test(e.key))) e.preventDefault();
}, true);
addEventListener("contextmenu", (e) => e.target.matches("input[type=text], input[type=password], textarea, .message *") || e.preventDefault());
// Side buttons of the mouse are for talking, not for going back.
addEventListener("mouseup", (e) => e.button > 2 && e.preventDefault());

countries = await invoke("countries");
for (let known = 0; ;) {
  let news;
  try {
    news = await invoke("look", { known });
  } catch {
    break; // It is closing.
  }
  if (!known) sent += news.actions;
  known = news.number;
  // Older than what was done here last: it would undo that for a moment.
  if (news.actions < sent) continue;
  view = news;
  // Should one ever fail, the next one may be better.
  queueMicrotask(draw);
}
