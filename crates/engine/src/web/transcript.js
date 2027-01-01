import { clear, el, formatClock, formatDuration } from "./util.js";

const encoder = new TextEncoder();
const STICK_THRESHOLD = 96;

const SCROLL_BUTTON_THRESHOLD = 320;
const AT_BOTTOM_PX = 2;

function byteLength(text) {
  return encoder.encode(text || "").length;
}

function collapse(text) {
  return String(text ?? "").replace(/\s+/g, " ").trim();
}

function partKey(entryId, partId) {
  return `${entryId}\u0000${partId}`;
}

const INLINE_PATTERNS = [
  { re: /`([^`\n]+)`/y, kind: "code" },
  { re: /\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/y, kind: "link" },
  { re: /\*\*([^*\n]+)\*\*/y, kind: "strong" },
  { re: /__([^_\n]+)__/y, kind: "strong" },
  { re: /\*([^*\n]+)\*/y, kind: "em" },
  { re: /_([^_\n]+)_/y, kind: "em" },
  { re: /~~([^~\n]+)~~/y, kind: "del" },
  { re: /(https?:\/\/[^\s<>()]+)/y, kind: "autolink" },
];

function appendInline(parent, text) {
  if (!text) return;
  let plain = "";
  let i = 0;
  const flushPlain = () => {
    if (!plain) return;
    const lines = plain.split("\n");
    lines.forEach((line, ix) => {
      if (ix > 0) parent.append(el("br"));
      if (line) parent.append(document.createTextNode(line));
    });
    plain = "";
  };
  while (i < text.length) {
    const ch = text[i];
    if (ch === "\n") {
      plain += "\n";
      i++;
      continue;
    }
    if (ch === "`" || ch === "[" || ch === "*" || ch === "_" || ch === "~" || ch === "h") {
      let matched = null;
      for (const pattern of INLINE_PATTERNS) {
        pattern.re.lastIndex = i;
        const m = pattern.re.exec(text);
        if (m && m.index === i) {
          if (!matched || m[0].length > matched.m[0].length) {
            matched = { ...pattern, m };
          }
        }
      }
      if (matched) {
        const { kind, m } = matched;
        flushPlain();
        if (kind === "code") {
          parent.append(el("code", "md-inline-code", m[1]));
        } else if (kind === "strong") {
          const node = el("strong");
          appendInline(node, m[1]);
          parent.append(node);
        } else if (kind === "em") {
          const node = el("em");
          appendInline(node, m[1]);
          parent.append(node);
        } else if (kind === "del") {
          const node = el("del");
          appendInline(node, m[1]);
          parent.append(node);
        } else if (kind === "link" || kind === "autolink") {
          const href = kind === "link" ? m[2] : m[1];
          const label = m[1];
          const a = el("a", "md-link");
          a.href = href;
          a.target = "_blank";
          a.rel = "noopener noreferrer";
          appendInline(a, label);
          parent.append(a);
        }
        i += m[0].length;
        continue;
      }
    }
    plain += ch;
    i++;
  }
  flushPlain();
}

function isFence(line) {
  const m = /^\s*```(.*)$/.exec(line);
  return m ? m[1].trim() : null;
}

function splitTableRow(line) {
  const text = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  const cells = [];
  let current = "";
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "\\" && text[i + 1] === "|") {
      current += "|";
      i++;
    } else if (ch === "|") {
      cells.push(current.trim());
      current = "";
    } else {
      current += ch;
    }
  }
  cells.push(current.trim());
  return cells;
}

function tableDelimiter(line) {
  if (!line.includes("-")) return null;
  const cells = splitTableRow(line);
  if (!cells.length) return null;
  const align = [];
  for (const cell of cells) {
    if (!/^:?-+:?$/.test(cell)) return null;
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    align.push(left && right ? "center" : right ? "right" : "left");
  }
  return align;
}

function renderTable(header, rows, align) {
  const cols = Math.max(header.length, ...rows.map((row) => row.length));
  const wrap = el("div", "md-table-wrap");
  const table = el("table", "md-table");
  const thead = el("thead");
  const headRow = el("tr");
  for (let c = 0; c < cols; c++) {
    const th = el("th");
    if (align[c]) th.style.textAlign = align[c];
    appendInline(th, header[c] || "");
    headRow.append(th);
  }
  thead.append(headRow);
  const tbody = el("tbody");
  for (const row of rows) {
    const tr = el("tr");
    for (let c = 0; c < cols; c++) {
      const td = el("td");
      if (align[c]) td.style.textAlign = align[c];
      appendInline(td, row[c] || "");
      tr.append(td);
    }
    tbody.append(tr);
  }
  table.append(thead, tbody);
  wrap.append(table);
  return wrap;
}

function lineIndent(line) {
  return line.match(/^\s*/)[0].replace(/\t/g, "    ").length;
}

function listMarker(line) {
  const m = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/.exec(line);
  if (!m) return null;
  return {
    indent: m[1].replace(/\t/g, "    ").length,
    ordered: /^\d/.test(m[2]),
    start: /^\d/.test(m[2]) ? parseInt(m[2], 10) : 1,
    text: m[3],
  };
}

function renderList(lines, start, baseIndent) {
  const first = listMarker(lines[start]);
  const list = el(first.ordered ? "ol" : "ul", "md-list");
  if (first.ordered && first.start !== 1) list.start = first.start;
  let i = start;
  while (i < lines.length) {
    const marker = listMarker(lines[i]);
    if (!marker || marker.indent !== baseIndent || marker.ordered !== first.ordered) break;
    const item = el("li");
    appendInline(item, marker.text);
    i++;
    while (i < lines.length) {
      const line = lines[i];
      if (!line.trim()) break;
      const nested = listMarker(line);
      if (nested) {
        if (nested.indent <= baseIndent) break;
        const child = renderList(lines, i, nested.indent);
        item.append(child.node);
        i = child.next;
        continue;
      }
      if (lineIndent(line) <= baseIndent) break;
      const cont = el("div", "md-list-cont");
      appendInline(cont, line.trim());
      item.append(cont);
      i++;
    }
    list.append(item);
  }
  return { node: list, next: i };
}

function renderMarkdownBlocks(container, source) {
  const lines = String(source ?? "").replace(/\r\n?/g, "\n").split("\n");
  let i = 0;
  let paragraph = [];
  const flushParagraph = () => {
    if (!paragraph.length) return;
    const p = el("p", "md-p");
    appendInline(p, paragraph.join("\n"));
    container.append(p);
    paragraph = [];
  };
  while (i < lines.length) {
    const line = lines[i];
    const fence = isFence(line);
    if (fence !== null) {
      flushParagraph();
      const lang = fence;
      i++;
      const codeLines = [];
      while (i < lines.length && isFence(lines[i]) === null) {
        codeLines.push(lines[i]);
        i++;
      }
      if (i < lines.length) i++;
      const pre = el("pre", "md-code");
      if (lang) pre.dataset.lang = lang;
      pre.append(el("code", null, codeLines.join("\n")));
      container.append(pre);
      continue;
    }
    if (!line.trim()) {
      flushParagraph();
      i++;
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      flushParagraph();
      const level = Math.min(heading[1].length + 2, 6);
      const h = el(`h${level}`, "md-heading");
      appendInline(h, heading[2]);
      container.append(h);
      i++;
      continue;
    }
    if (/^\s*(?:---+|\*\*\*+|___+)\s*$/.test(line)) {
      flushParagraph();
      container.append(el("hr", "md-hr"));
      i++;
      continue;
    }
    if (line.includes("|") && i + 1 < lines.length) {
      const header = splitTableRow(line);
      const align = tableDelimiter(lines[i + 1]);
      if (align && align.length === header.length) {
        flushParagraph();
        i += 2;
        const rows = [];
        while (i < lines.length && lines[i].trim() && lines[i].includes("|")) {
          rows.push(splitTableRow(lines[i]));
          i++;
        }
        container.append(renderTable(header, rows, align));
        continue;
      }
    }
    if (/^\s*>\s?/.test(line)) {
      flushParagraph();
      const quoteLines = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        quoteLines.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      const quote = el("blockquote", "md-quote");
      renderMarkdownBlocks(quote, quoteLines.join("\n"));
      container.append(quote);
      continue;
    }
    const marker = listMarker(line);
    if (marker) {
      flushParagraph();
      const rendered = renderList(lines, i, marker.indent);
      container.append(rendered.node);
      i = rendered.next;
      continue;
    }
    paragraph.push(line);
    i++;
  }
  flushParagraph();
}

function renderMarkdown(container, source) {
  clear(container);
  if (!source) return;
  renderMarkdownBlocks(container, source);
}

const TOOL_ICONS = {
  exec: "/icons/terminal.svg",
  readFile: "/icons/document.svg",
  applyPatch: "/icons/document.svg",
  writeFile: "/icons/document-add.svg",
  editFile: "/icons/pen.svg",
  search: "/icons/magnifer.svg",
  glob: "/icons/folder-with-files.svg",
  webFetch: "/icons/global.svg",
  webSearch: "/icons/global.svg",
  todo: "/icons/checklist.svg",
  mcp: "/icons/widget.svg",
  unknown: "/icons/widget.svg",
};

function isAgentCall(call) {
  const name = call?.kind === "mcp" ? call.tool : call?.name;
  const label = typeof name === "string" ? name : "";
  return label === "Agent" || label.startsWith("Agent: ") || label === "Wait for agents";
}

function toolIconPath(call) {
  if (isAgentCall(call)) return "/icons/bot.svg";
  return TOOL_ICONS[call?.kind] || "/icons/widget.svg";
}

function plural(count, singular, many) {
  return `${count} ${count === 1 ? singular : many}`;
}

function toolGroupSummary(parts) {
  let commands = 0;
  const edited = [];
  let reads = 0;
  let searches = 0;
  let fetches = 0;
  let todos = 0;
  let other = 0;
  let failed = 0;
  let thoughts = 0;
  let toolCount = 0;
  for (const part of parts) {
    if (part.kind === "reasoning") {
      thoughts++;
      continue;
    }
    toolCount++;
    if (part.isError) failed++;
    const call = part.call || {};
    switch (call.kind) {
      case "exec":
        commands++;
        break;
      case "writeFile":
      case "editFile":
      case "applyPatch": {
        const path = call.path || "patch";
        if (!edited.includes(path)) edited.push(path);
        break;
      }
      case "readFile":
        reads++;
        break;
      case "search":
      case "glob":
      case "webSearch":
        searches++;
        break;
      case "webFetch":
        fetches++;
        break;
      case "todo":
        todos++;
        break;
      default:
        other++;
        break;
    }
  }
  const segments = [];
  if (thoughts === 1) segments.push("thought process");
  else if (thoughts > 1) segments.push(`thought ${thoughts} times`);
  const calls = [];
  if (commands) calls.push(`ran ${plural(commands, "command", "commands")}`);
  if (edited.length) calls.push(`edited ${plural(edited.length, "file", "files")}`);
  if (reads) calls.push(`read ${plural(reads, "file", "files")}`);
  if (searches) calls.push(`searched ${plural(searches, "time", "times")}`);
  if (fetches) calls.push(`fetched ${plural(fetches, "page", "pages")}`);
  if (todos) calls.push("updated todos");
  if (other) calls.push(`called ${plural(other, "tool", "tools")}`);
  if (!calls.length && toolCount) calls.push(plural(toolCount, "tool", "tools"));
  if (failed) calls.push(`${failed} failed`);
  if (calls.length) {
    const base = calls.join(" \u00b7 ");
    segments.push(base[0].toUpperCase() + base.slice(1));
  }
  const summary = segments.join(" \u00b7 ");
  return summary[0].toUpperCase() + summary.slice(1);
}

function railBranchSvg() {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("class", "tool-rail-branch");
  svg.setAttribute("viewBox", "0 0 48 32");
  svg.setAttribute("fill", "none");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", "M12.5 10Q12.5 16 18.5 16H28");
  path.setAttribute("stroke", "currentColor");
  path.setAttribute("stroke-width", "1");
  svg.append(path);
  return svg;
}

function maskedIcon(className) {
  return el("span", className);
}

function chipHeader(iconPath, label) {
  const summary = el("summary", "chip-header");
  const well = el("span", "chip-icon-well");
  const icon = maskedIcon("chip-icon");
  icon.style.webkitMaskImage = `url("${iconPath}")`;
  icon.style.maskImage = `url("${iconPath}")`;
  well.append(icon);
  summary.append(well, el("span", "chip-label", label));
  return summary;
}

function chipTrail() {
  const trail = el("span", "chip-trail");
  trail.append(maskedIcon("chip-chevron"));
  return trail;
}

function toolFileBadge(path) {
  const badge = el("span", "tool-file-badge");
  const iconWell = el("span", "tool-file-icon-well");
  const icon = maskedIcon("tool-file-icon");
  icon.style.webkitMaskImage = 'url("/icons/file-document.svg")';
  icon.style.maskImage = 'url("/icons/file-document.svg")';
  iconWell.append(icon);
  badge.append(iconWell, el("span", "tool-file-name", fileBasename(path)));
  return badge;
}

function fileBasename(path) {
  const text = String(path || "");
  return text.split(/[\\/]/).filter(Boolean).pop() || text;
}

export function toolInfo(call) {
  if (!call || typeof call !== "object") return ["Tool", ""];
  switch (call.kind) {
    case "exec":
      return ["Run", collapse(call.command)];
    case "readFile":
      return ["Read", collapse(call.path)];
    case "writeFile":
      return ["Write", collapse(call.path)];
    case "editFile":
      return ["Edit", collapse(call.path)];
    case "applyPatch":
      return ["Patch", collapse(call.path) || "workspace"];
    case "search":
      return [
        "Search",
        call.path ? `${collapse(call.pattern)} in ${collapse(call.path)}` : collapse(call.pattern),
      ];
    case "glob":
      return ["Glob", collapse(call.pattern)];
    case "webFetch":
      return ["Fetch", collapse(call.url)];
    case "webSearch":
      return ["Web", collapse(call.query)];
    case "todo": {
      const items = Array.isArray(call.items) ? call.items : [];
      const done = items.filter((item) => item && (item.done || item.status === "completed")).length;
      return ["Todo", `${done}/${items.length} done`];
    }
    case "mcp":
      return ["MCP", `${call.server ?? ""} \u00b7 ${call.tool ?? ""}`];
    case "unknown": {
      const name = typeof call.name === "string" ? call.name : "";
      if (name.startsWith("Agent: ")) return ["Agent", name.slice("Agent: ".length)];
      if (name === "Agent") return ["Agent", ""];
      return ["Tool", name];
    }
    default:
      return ["Tool", String(call.kind ?? "")];
  }
}

function toolBodyExtras(call) {
  const extras = [];
  if (!call || typeof call !== "object") return extras;
  if (call.kind === "exec" && call.command) {
    extras.push(["Command", call.command]);
  }
  if (call.kind === "editFile") {
    const oldText = call.oldString ?? call.old_string;
    const newText = call.newString ?? call.new_string;
    if (oldText) extras.push(["Before", oldText, "diff-old"]);
    if (newText) extras.push(["After", newText, "diff-new"]);
  }
  if ((call.kind === "mcp" || call.kind === "unknown") && call.input !== undefined) {
    let text;
    try {
      text = JSON.stringify(call.input, null, 2);
    } catch {
      text = String(call.input);
    }
    extras.push(["Input", text]);
  }
  return extras;
}

export class TranscriptView {

  constructor({ scroller, inner, jumpButton, loadImage, onDesync }) {
    this.scroller = scroller;
    this.inner = inner;
    this.jumpButton = jumpButton || null;
    this.loadImage = loadImage || null;
    this.onDesync = onDesync || null;

    this.chatId = null;
    this.entries = [];
    this.entryNodes = new Map();
    this.partNodes = new Map();
    this.groupFolds = new Map();
    this.stick = true;
    this.showJumpButton = false;
    this.generation = 0;
    this.scrollScheduled = false;

    this.scroller.addEventListener(
      "scroll",
      () => {
        const distance = this.distanceFromBottom();
        this.stick = distance <= STICK_THRESHOLD;
        this.updateJump(distance);
      },
      { passive: true },
    );
    if (this.jumpButton) {
      this.jumpButton.addEventListener("click", () => {
        this.stick = true;
        this.scroller.scrollTop = this.scroller.scrollHeight;
        this.updateJump(0);
      });
    }
  }

  get isEmpty() {
    return this.entries.length === 0;
  }

  reset(chatId) {
    this.chatId = chatId ?? null;
    this.generation += 1;
    this.entries = [];
    this.entryNodes.clear();
    this.partNodes.clear();
    this.groupFolds.clear();
    clear(this.inner);
    this.stick = true;
    this.updateJump(0);
  }

  forgetPartNodes(entryId) {
    const prefix = `${entryId}\u0000`;
    for (const key of [...this.partNodes.keys()]) {
      if (key.startsWith(prefix)) this.partNodes.delete(key);
    }
    const groupPrefix = `${entryId}#g`;
    for (const key of [...this.groupFolds.keys()]) {
      if (key.startsWith(groupPrefix)) this.groupFolds.delete(key);
    }
  }

  applyUpdate(update) {
    if (!update || typeof update !== "object") return { desync: "invalid update" };

    if (Array.isArray(update.reset)) {
      this.rebuild(update.reset);
      return { ok: true };
    }

    const remove = Array.isArray(update.remove) ? update.remove : [];
    const upsert = Array.isArray(update.upsert) ? update.upsert : [];
    const append = Array.isArray(update.append) ? update.append : [];
    const hasDelta = remove.length > 0 || upsert.length > 0 || append.length > 0;
    const hasCount = typeof update.count === "number";
    if (!hasDelta && !hasCount) return { ok: true };

    for (const id of remove) {
      if (typeof id !== "string") return { desync: "malformed remove" };
      const ix = this.entries.findIndex((entry) => entry.id === id);
      if (ix >= 0) this.entries.splice(ix, 1);
      const node = this.entryNodes.get(id);
      if (node) node.remove();
      this.entryNodes.delete(id);
      this.forgetPartNodes(id);
    }

    for (const item of upsert) {
      if (!item || !item.entry || typeof item.entry.id !== "string") {
        return { desync: "malformed upsert" };
      }
      const entry = item.entry;
      if (!Array.isArray(entry.parts)) entry.parts = [];
      const existingIx = this.entries.findIndex((e) => e.id === entry.id);
      if (existingIx >= 0) this.entries.splice(existingIx, 1);
      const oldNode = this.entryNodes.get(entry.id);
      if (oldNode) oldNode.remove();
      this.entryNodes.delete(entry.id);
      this.forgetPartNodes(entry.id);

      let at;
      if (item.after === null || item.after === undefined) {
        at = 0;
      } else {
        const anchorIx = this.entries.findIndex((e) => e.id === item.after);
        if (anchorIx < 0) return { desync: `missing anchor ${item.after}` };
        at = anchorIx + 1;
      }
      this.entries.splice(at, 0, entry);
      const node = this.buildEntry(entry);
      this.entryNodes.set(entry.id, node);
      const next = this.entries[at + 1];
      const nextNode = next ? this.entryNodes.get(next.id) : null;
      this.inner.insertBefore(node, nextNode || null);
    }

    for (const item of append) {
      if (!item || typeof item.entry !== "string" || typeof item.part !== "string") {
        return { desync: "malformed append" };
      }
      const entry = this.entries.find((e) => e.id === item.entry);
      if (!entry) return { desync: `missing append entry ${item.entry}` };
      const part = (entry.parts || []).find(
        (p) => p && p.id === item.part && (p.kind === "text" || p.kind === "reasoning"),
      );
      if (!part) return { desync: `missing append part ${item.part}` };
      const added = typeof item.text === "string" ? item.text : "";
      part.text = (part.text || "") + added;
      const meta = this.partNodes.get(partKey(entry.id, part.id));
      if (meta) {
        meta.byteLen += byteLength(added);
        if (typeof item.len === "number" && meta.byteLen !== item.len) {
          return { desync: `append length mismatch on ${entry.id}#${part.id}` };
        }
        meta.update?.();
      } else if (typeof item.len === "number" && byteLength(part.text) !== item.len) {
        return { desync: `append length mismatch on ${entry.id}#${part.id}` };
      }
    }

    if (hasCount && this.entries.length !== update.count) {
      return { desync: `count mismatch: have ${this.entries.length}, expected ${update.count}` };
    }

    if (this.stick) this.schedulePin();
    else this.updateJump(this.distanceFromBottom());
    return { ok: true };
  }

  rebuild(entries) {
    this.entries = Array.isArray(entries) ? entries : [];
    for (const entry of this.entries) {
      if (entry && !Array.isArray(entry.parts)) entry.parts = [];
    }
    this.entryNodes.clear();
    this.partNodes.clear();
    clear(this.inner);
    const fragment = document.createDocumentFragment();
    for (const entry of this.entries) {
      if (!entry || typeof entry.id !== "string") continue;
      const node = this.buildEntry(entry);
      this.entryNodes.set(entry.id, node);
      fragment.append(node);
    }
    this.inner.append(fragment);
    this.stick = true;
    this.updateJump(0);
    this.schedulePin();
  }

  distanceFromBottom() {
    return this.scroller.scrollHeight - this.scroller.scrollTop - this.scroller.clientHeight;
  }

  updateJump(distance) {
    if (!this.jumpButton) return;
    const visible =
      distance > (this.showJumpButton ? AT_BOTTOM_PX : SCROLL_BUTTON_THRESHOLD) &&
      !this.stick &&
      this.entries.length > 0;
    this.showJumpButton = visible;
    this.jumpButton.hidden = !visible;
  }

  schedulePin() {
    if (this.scrollScheduled) return;
    this.scrollScheduled = true;
    requestAnimationFrame(() => {
      this.scrollScheduled = false;
      if (this.stick) {
        this.scroller.scrollTop = this.scroller.scrollHeight;
        this.updateJump(0);
      }
    });
  }

  buildEntry(entry) {
    const role = entry.role === "user" || entry.role === "system" ? entry.role : "assistant";
    const node = el("article", `msg msg-${role}`);
    node.dataset.entryId = entry.id;

    if (role === "user") {
      const bubble = el("div", "msg-bubble");
      for (const part of entry.parts || []) {
        if (!part || typeof part !== "object") continue;
        if (part.kind === "text") {
          bubble.append(el("div", "user-text", part.text || ""));
        } else if (part.kind === "image") {
          const image = this.buildImagePart(entry, part);
          if (image) bubble.append(image);
        } else if (part.kind === "visual") {
          const visual = this.buildPart(entry, part);
          if (visual) bubble.append(visual);
        }
      }
      node.append(bubble);
    } else if (role === "system") {
      const body = el("div", "system-text");
      for (const part of entry.parts || []) {
        if (part && part.kind === "text") body.append(el("div", "system-line", part.text || ""));
      }
      node.append(body);
    } else {
      const body = el("div", "msg-content");
      this.appendAssistantParts(body, entry);
      node.append(body);
    }

    const meta = this.buildMeta(entry, role);
    if (meta) node.append(meta);
    return node;
  }

  appendAssistantParts(body, entry) {
    let pending = [];
    let groupIx = 0;
    const flush = () => {
      if (!pending.length) return;
      const groupId = `${entry.id}#g${groupIx++}`;
      body.append(this.buildToolGroup(entry, pending, groupId));
      pending = [];
    };
    for (const part of entry.parts || []) {
      if (!part || typeof part !== "object") continue;
      if (part.kind === "tool" && !isAgentCall(part.call || {})) {
        pending.push(part);
      } else if (part.kind === "reasoning") {
        pending.push(part);
      } else {
        flush();
        const partNode = this.buildPart(entry, part);
        if (partNode) body.append(partNode);
      }
    }
    flush();
  }

  buildToolGroup(entry, parts, groupId) {
    const group = el("details", "tool-group");
    const saved = this.groupFolds.get(groupId);
    group.open = saved ?? entry.status === "streaming";
    group.addEventListener("toggle", () => {
      this.groupFolds.set(groupId, group.open);
    });
    const summary = el("summary", "tool-group-header");
    const disclosure = el("span", "tool-group-disclosure");
    disclosure.append(maskedIcon("chip-chevron"));
    summary.append(disclosure, el("span", "tool-group-title", toolGroupSummary(parts)));
    group.append(summary);

    const body = el("div", "tool-group-body");
    parts.forEach((part, ix) => {
      const row = el("div", "tool-row");
      if (ix === parts.length - 1) row.classList.add("tool-row-last");
      if (part.kind === "tool" && part.isError) row.classList.add("tool-row-failed");
      const rail = el("span", "tool-rail");
      rail.append(railBranchSvg());
      const iconPath =
        part.kind === "reasoning"
          ? "/icons/chat-round-line.svg"
          : toolIconPath(part.call || {});
      const railIcon = maskedIcon("tool-rail-icon");
      railIcon.style.webkitMaskImage = `url("${iconPath}")`;
      railIcon.style.maskImage = `url("${iconPath}")`;
      rail.append(railIcon);

      const content = el("div", "tool-row-content");
      const key = partKey(entry.id, part.id ?? `${part.kind}-${entry.parts.indexOf(part)}`);
      const partNode =
        part.kind === "reasoning"
          ? this.buildReasoningPart(entry, part, key)
          : this.buildToolPart(entry, part);
      if (partNode) {
        partNode.classList.add("chip-in-rail");
        content.append(partNode);
      }
      row.append(rail, content);
      body.append(row);
    });
    group.append(body);
    return group;
  }

  buildMeta(entry, role) {
    const bits = [];
    const clock = formatClock(entry.createdAt);
    if (clock) bits.push(clock);
    if (role === "assistant") {
      if (typeof entry.durationMs === "number" && entry.durationMs > 0) {
        bits.push(formatDuration(entry.durationMs));
      }
      if (entry.status === "aborted") bits.push("Stopped");
    }
    if (!bits.length) return null;
    return el("div", "msg-meta", bits.join(" \u00b7 "));
  }

  buildTextPart(entry, part, key) {
    const text = part.text || "";
    if (entry.role === "user" || entry.role === "system") {
      return el("div", "user-text", text);
    }
    const node = el("div", "md");
    renderMarkdown(node, text);
    const meta = {
      kind: "text",
      part,
      byteLen: byteLength(text),
      update: () => renderMarkdown(node, part.text || ""),
    };
    if (entry.role === "assistant") this.partNodes.set(key, meta);
    return node;
  }

  buildPart(entry, part) {
    const key = partKey(entry.id, part.id ?? `${part.kind}-${entry.parts.indexOf(part)}`);
    switch (part.kind) {
      case "text":
        return this.buildTextPart(entry, part, key);
      case "reasoning":
        return this.buildReasoningPart(entry, part, key);
      case "tool":
        return this.buildToolPart(entry, part);
      case "image":
        return this.buildImagePart(entry, part);
      case "visual": {
        const card = el("div", "visual-card");
        card.append(el("div", "visual-title", part.title || "Visual"));
        card.append(el("div", "visual-note", "Visual \u2014 view it on your computer"));
        return card;
      }
      case "input":
        return this.buildInputPart(part);
      case "error": {
        const box = el("div", "msg-error");
        box.append(el("span", "msg-error-label", "Error"));
        box.append(el("span", "msg-error-text", part.message || "Something went wrong"));
        return box;
      }
      case "fork": {
        const divider = el("div", "transcript-divider");
        divider.append(
          el("span", "transcript-divider-text", `Forked from \u201c${part.sourceTitle || "another chat"}\u201d`),
        );
        return divider;
      }
      case "switch": {
        const divider = el("div", "transcript-divider");
        const from = part.from || part.fromHarness || "previous agent";
        const to = part.to || part.toHarness || "new agent";
        divider.append(el("span", "transcript-divider-text", `Switched from ${from} to ${to}`));
        return divider;
      }
      default:
        return null;
    }
  }

  buildReasoningPart(entry, part, key) {
    const details = el("details", "reasoning");
    details.open = false;
    const summary = chipHeader("/icons/chat-round-line.svg", "Thought process");
    summary.append(chipTrail());
    const body = el("div", "reasoning-body");
    const text = el("div", "reasoning-text");
    renderMarkdown(text, part.text || "");
    body.append(text);
    details.append(summary, body);
    this.partNodes.set(key, {
      kind: "reasoning",
      part,
      byteLen: byteLength(part.text || ""),
      update: () => {
        clear(text);
        renderMarkdown(text, part.text || "");
      },
    });
    return details;
  }

  buildToolPart(entry, part) {
    const call = part.call || {};
    const [label, detail] = toolInfo(call);
    const details = el("details", "tool");
    if (part.isError) details.classList.add("tool-failed");
    const summary = chipHeader(toolIconPath(call), label);
    const filePath =
      call.kind === "readFile" ||
      call.kind === "writeFile" ||
      call.kind === "editFile" ||
      call.kind === "applyPatch"
        ? call.path
        : null;
    const detailNode = el("span", "chip-detail");
    if (filePath) detailNode.append(toolFileBadge(filePath));
    else if (detail) detailNode.append(el("span", "chip-detail-text", detail));
    summary.append(detailNode, chipTrail());
    details.append(summary);

    const body = el("div", "tool-body");
    if (part.output) {
      body.append(el("pre", "tool-output", part.output));
    }
    if (part.subagentTail) {
      body.append(el("div", "tool-tail", part.subagentTail));
    }
    for (const [labelText, text, extraClass] of toolBodyExtras(call)) {
      const block = el("div", "tool-extra");
      block.append(el("div", "tool-extra-label", labelText));
      block.append(el("pre", `tool-output ${extraClass || ""}`.trim(), text));
      body.append(block);
    }
    if (
      typeof part.outputBytes === "number" &&
      part.outputBytes > 0 &&
      (!part.output || part.outputBytes > byteLength(part.output))
    ) {
      body.append(
        el("div", "tool-output-note", `Full output (${Math.ceil(part.outputBytes / 1024)} KB) stays on your computer`),
      );
    }
    if (!body.childNodes.length) body.append(el("div", "tool-empty", "No output"));
    details.append(body);
    return details;
  }

  buildInputPart(part) {
    const card = el("div", "input-card");
    const header = el("div", "input-head");
    header.append(el("span", "input-label", "Question"));
    if (part.resolved) {
      header.append(el("span", "input-state", part.answers ? "Answered" : "Closed"));
    } else {
      header.append(el("span", "input-state waiting", "Waiting for an answer"));
    }
    card.append(header);

    const questions = Array.isArray(part.questions) ? part.questions : [];
    const answersByQuestion = new Map();
    if (Array.isArray(part.answers)) {
      for (const answer of part.answers) {
        if (answer && typeof answer.questionId === "string") {
          answersByQuestion.set(answer.questionId, Array.isArray(answer.labels) ? answer.labels : []);
        }
      }
    }
    for (const question of questions) {
      if (!question) continue;
      const block = el("div", "input-question");
      if (question.header) block.append(el("div", "input-title", question.header));
      if (question.question) block.append(el("div", "input-text", question.question));
      const options = Array.isArray(question.options) ? question.options : [];
      if (options.length) {
        const list = el("ul", "input-options");
        const picked = answersByQuestion.get(question.id);
        for (const option of options) {
          const item = el("li", "input-option", String(option));
          if (picked && picked.includes(option)) item.classList.add("picked");
          list.append(item);
        }
        block.append(list);
      }
      if (question.multiSelect) block.append(el("div", "input-hint", "Multiple choices allowed"));
      const answered = answersByQuestion.get(question.id);
      if (answered && answered.length) {
        block.append(el("div", "input-answer", `Answer: ${answered.join(", ")}`));
      } else if (answered) {
        block.append(el("div", "input-answer", "No answer given"));
      }
      card.append(block);
    }
    return card;
  }

  buildImagePart(entry, part) {
    const figure = el("figure", "msg-image");
    const img = el("img", "msg-image-img");
    img.alt = part.name || "Image";
    img.loading = "lazy";
    img.decoding = "async";
    const caption = el("figcaption", "msg-image-name", part.name || "Image");
    figure.append(img, caption);

    if (!this.loadImage || !this.chatId || !part.path) {
      img.hidden = true;
      return figure;
    }
    const generation = this.generation;
    const chatId = this.chatId;
    this.loadImage(chatId, part.path)
      .then((url) => {
        if (generation !== this.generation) return;
        img.src = url;
        figure.classList.add("loaded");
        img.addEventListener(
          "load",
          () => {
            if (this.stick && generation === this.generation) this.schedulePin();
          },
          { once: true },
        );
      })
      .catch(() => {
        if (generation !== this.generation) return;
        figure.classList.add("failed");
        caption.textContent = `${part.name || "Image"} \u2014 unavailable`;
      });
    return figure;
  }
}
