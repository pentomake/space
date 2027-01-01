import { RpcClient } from "./rpc.js";
import { TranscriptView } from "./transcript.js";
import {
  chatTitle,
  clear,
  el,
  formatElapsed,
  formatRelativeTime,
  reasoningLabel,
  spaceDisplayName,
} from "./util.js";

const $ = (id) => document.getElementById(id);
const SESSION_STALE_MS = 45_000;
const PING_INTERVAL_MS = 400;
const IMAGE_CHUNK_GUARD = 256;
const ACTIVE_CHAT_KEY = "space.chat.active";
const SIDEBAR_OPEN_KEY = "space.sidebar.open";

const app = $("app");
const home = $("home");
const pairButton = $("pair-btn");

const sidebar = $("sidebar");
const sidebarResize = $("sidebar-resize");
const newChatBtn = $("new-chat-btn");
const newChatTopBtn = $("new-chat-top-btn");
const sidebarMenuBtn = $("sidebar-menu-btn");
const sidebarMenu = $("sidebar-menu");
const sidebarSubmenu = $("sidebar-submenu");
const sidebarToggleBtn = $("sidebar-toggle-btn");
const navBackBtn = $("nav-back-btn");
const navForwardBtn = $("nav-forward-btn");
const spaceFilterBtn = $("space-filter-btn");
const spaceFilterLabel = $("space-filter-label");
const spaceFilterMenu = $("space-filter-menu");
const spaceFilterList = $("space-filter-list");
const spaceFilterSearch = $("space-filter-search-input");
const spacesFilterWrap = document.querySelector(".spaces-filter-wrap");
const sessionsToggle = $("sessions-toggle");
const sessionsCount = $("sessions-count");
const sessionsSection = document.querySelector(".sessions-section");
const heroSpaceBtn = $("hero-space-btn");
const heroSpaceLabel = $("hero-space-label");
const heroBranchBtn = $("hero-branch-btn");
const heroBranchLabel = $("hero-branch-label");
const contextRing = $("context-ring");
const contextProgress = $("context-progress");
const contextLabel = $("context-label");
const workingRow = $("working-row");
const workingSpinner = $("working-spinner");
const workingLabel = $("working-label");
const composerSpaceMenu = $("composer-space-menu");
const composerBranchMenu = $("composer-branch-menu");
const accountBtn = $("account-btn");
const accountMenu = $("account-menu");
const accountAvatar = $("account-avatar");
const accountName = $("account-name");
const accountStatus = $("account-status");
const chatList = $("chat-list");
const unpairBtn = $("unpair-btn");
const connBanner = $("conn-banner");
const transcriptEl = $("transcript");
const transcriptInner = $("transcript-inner");
const queueEl = $("queue");
const queueListEl = $("queue-list");
const queueCountEl = $("queue-count");
const composerEl = $("composer");
const composerPill = $("composer-pill");
const bottomEl = document.querySelector(".bottom");
const mainEl = document.querySelector(".main");
const composerInput = $("composer-input");
const composerCaret = $("composer-caret");
const composerError = $("composer-error");
const attachBtn = $("attach-btn");
const attachInput = $("attach-input");
const attachmentStrip = $("attachment-strip");
const modelChip = $("model-chip");
const accessLabel = $("access-label");
const modelChipIcon = $("model-chip-icon");
const modelChipLabel = $("model-chip-label");
const modelChipSuffix = $("model-chip-suffix");
const modelMenu = $("model-menu");
const stopBtn = $("stop-btn");
const sendBtn = $("send-btn");

function readSavedSidebarOpen() {
  try {
    const raw = localStorage.getItem(SIDEBAR_OPEN_KEY);
    if (raw === "true") return true;
    if (raw === "false") return false;
  } catch {

  }
  return null;
}

function writeSidebarOpen(open) {
  try {
    localStorage.setItem(SIDEBAR_OPEN_KEY, String(open));
  } catch {

  }
}

function readActiveChatId() {
  try {
    return localStorage.getItem(ACTIVE_CHAT_KEY) || null;
  } catch {
    return null;
  }
}

function writeActiveChatId(chatId) {
  try {
    if (chatId) localStorage.setItem(ACTIVE_CHAT_KEY, chatId);
    else localStorage.removeItem(ACTIVE_CHAT_KEY);
  } catch {

  }
}

const savedSidebarOpen = readSavedSidebarOpen();
if (savedSidebarOpen === false) {
  document.documentElement.classList.add("sidebar-hidden");
  home.classList.add("sidebar-hidden");
}

const state = {
  rpc: null,
  connected: false,
  deviceId: null,
  chats: [],
  chatsLoaded: false,
  chatsSignature: null,
  spaces: [],
  sessions: new Map(),
  sessionsSignature: null,
  spaceFilter: "all",
  spaceMenuQuery: "",
  spaceMenuActive: 0,
  selectedChatId: null,
  chatSeen: false,
  transcriptLoaded: false,
  provisionalChat: null,
  queue: [],
  harnesses: [],
  harnessesLoaded: false,
  models: new Map(),
  modelLoads: new Map(),
  modelFavorites: readModelFavorites(),
  modelMenuPage: "panel",
  modelQuery: "",
  modelMenuGroup: null,
  modelMenuScroll: 0,
  modelMenuLevels: [],
  modelMenuReasoning: null,
  effortDrag: null,
  picker: null,
  newChatConfig: null,
  newChatPicked: false,
  syncedChatConfigKey: null,
  configBusy: false,
  sending: false,
  pingTimer: null,
  pingInFlight: false,
  lastRtt: null,
  streams: {},
  view: null,
  composerExpanded: true,
  composerSpaceId: null,
  contextUsage: null,
  composerSpaceName: null,
  spacesLoaded: false,
  composerBranch: null,
  branches: new Map(),
  attachments: [],
  composerEpoch: 0,
  uploading: 0,

  history: [null],
  historyIndex: 0,
  sidebarPrefs: null,
};

const imageCache = new Map();
function parseMs(value) {
  if (value === null || value === undefined) return 0;
  if (typeof value === "number") return value;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

function clampMs(value) {
  return Math.max(1, Math.min(60_000, Math.round(value)));
}

function configKey(config) {
  if (!config) return "none";
  return `${config.harness ?? ""}\u0000${config.model ?? ""}\u0000${config.reasoning ?? ""}`;
}

function configToPicker(config) {
  return {
    harness: config?.harness ?? null,
    model: config?.model ?? null,
    reasoning: config?.reasoning ?? null,
    access: config?.access ?? null,
  };
}

const HARNESS_ICONS = {
  antigravity: "antigravity-mark.svg",
  "claude-code": "claude-mark.svg",
  codex: "openai-mark.svg",
  cursor: "cursor-mark.svg",
  devin: "devin-mark.svg",
  fx: "fx-mark.svg",
  grok: "grok-mark.svg",
  hermes: "hermes-mark.svg",
  muse: "muse-mark.svg",
  opencode: "opencode-mark.svg",
  pi: "pi-mark.svg",
};

const HARNESS_NAMES = {
  antigravity: "Antigravity",
  "claude-code": "Claude Code",
  codex: "Codex",
  cursor: "Cursor",
  devin: "Devin",
  fx: "fx",
  grok: "Grok",
  hermes: "Hermes",
  muse: "Muse Code",
  opencode: "OpenCode",
  pi: "Pi",
};

function harnessIconUrl(id) {
  return `/icons/${HARNESS_ICONS[id] || "terminal.svg"}`;
}

function harnessLabel(id) {
  const found = state.harnesses.find((h) => h && h.id === id);
  return found?.name || HARNESS_NAMES[id] || id || "";
}

function enabledHarnesses() {
  return state.harnesses.filter((h) => {
    if (!h || !h.id) return false;
    if (typeof h.enabled === "boolean") return h.enabled;
    return h.installed !== false && h.id !== "mock";
  });
}

function reasoningLadderFor(harnessId, modelId) {
  if (!harnessId) return [];
  const models = state.models.get(harnessId) || [];
  const model = models.find((m) => m && m.id === modelId);
  if (model && Array.isArray(model.reasoningLevels) && model.reasoningLevels.length) {
    return model.reasoningLevels;
  }
  const descriptor = state.harnesses.find((h) => h && h.id === harnessId);
  return Array.isArray(descriptor?.reasoningLevels) ? descriptor.reasoningLevels : [];
}

function defaultReasoning(ladder) {
  if (!Array.isArray(ladder) || ladder.length === 0) return null;
  if (ladder.includes("high")) return "high";
  if (ladder.includes("medium")) return "medium";
  return ladder[0] ?? null;
}

const SIDEBAR_PREFS_KEY = "space.sidebar.prefs";
const SIDEBAR_DEFAULTS = {
  organize: "none",
  sort: "updated",
  show: {
    branch: true,
    pullRequest: true,
    harness: true,
    projectIcon: true,
    location: true,
    projectFilter: true,
    archived: true,
  },
  compact: true,
};

const SHOW_ROWS = [
  ["branch", "Branch"],
  ["pullRequest", "Pull request"],
  ["harness", "Harness"],
  ["projectIcon", "Project icon"],
  ["location", "Location"],
  ["projectFilter", "Project filter"],
  ["archived", "Archived"],
];

function loadSidebarPrefs() {
  let saved = null;
  try {
    saved = JSON.parse(localStorage.getItem(SIDEBAR_PREFS_KEY) || "null");
  } catch {
    saved = null;
  }
  const defaults = SIDEBAR_DEFAULTS;
  if (!saved || typeof saved !== "object") {
    return { ...defaults, show: { ...defaults.show } };
  }
  return {
    ...defaults,
    ...saved,
    show: { ...defaults.show, ...(saved.show || {}) },
  };
}

function saveSidebarPrefs() {
  try {
    localStorage.setItem(SIDEBAR_PREFS_KEY, JSON.stringify(state.sidebarPrefs));
  } catch {

  }
}

function sidebarChanged() {
  saveSidebarPrefs();
  renderSidebarMenu();
  renderSpaceFilter();
  renderChatList();
}

function menuActionRow(label, value, onClick, chevron = false) {
  const row = el("button", "side-menu-row");
  row.type = "button";
  row.setAttribute("role", "menuitem");
  row.append(el("span", "side-menu-label", label));
  if (value) row.append(el("span", "side-menu-value", value));
  if (chevron) row.append(el("span", "side-menu-chevron"));
  row.addEventListener("click", onClick);
  return row;
}

function switchEl(on) {
  const track = el("span", `side-switch${on ? " on" : ""}`);
  track.append(el("span", "side-switch-knob"));
  return track;
}

function renderSidebarMenu() {
  clear(sidebarMenu);
  const prefs = state.sidebarPrefs;
  if (!prefs) return;
  sidebarMenu.append(
    menuActionRow("Organize", prefs.organize === "project" ? "Project" : "None", () => {
      prefs.organize = prefs.organize === "project" ? "none" : "project";
      sidebarChanged();
    }, true),
  );
  sidebarMenu.append(
    menuActionRow("Sort", prefs.sort === "alpha" ? "Alphabetical" : "Last updated", () => {
      prefs.sort = prefs.sort === "alpha" ? "updated" : "alpha";
      sidebarChanged();
    }, true),
  );
  const show = menuActionRow("Show", "", () => {
    if (sidebarSubmenu.hidden) openShowSubmenu();
    else closeShowSubmenu();
  }, true);

  show.addEventListener("mouseenter", () => {
    cancelSubmenuHide();
    openShowSubmenu();
  });
  show.addEventListener("mouseleave", scheduleSubmenuHide);
  sidebarMenu.append(show);
  const compact = menuActionRow("Compact", "", () => {
    prefs.compact = !prefs.compact;
    saveSidebarPrefs();

    compact.querySelector(".side-switch")?.classList.toggle("on", prefs.compact);
    renderChatList();
  });
  compact.append(switchEl(prefs.compact));
  sidebarMenu.append(compact);
}

let submenuHideTimer = null;

function cancelSubmenuHide() {
  clearTimeout(submenuHideTimer);
  submenuHideTimer = null;
}

function scheduleSubmenuHide() {
  cancelSubmenuHide();
  submenuHideTimer = setTimeout(closeShowSubmenu, 160);
}

function openShowSubmenu() {
  clear(sidebarSubmenu);
  const prefs = state.sidebarPrefs;
  if (!prefs) return;

  for (const [key, label] of SHOW_ROWS) {
    const row = menuActionRow(label, "", () => {
      prefs.show[key] = !prefs.show[key];
      saveSidebarPrefs();

      openShowSubmenu();
      renderSpaceFilter();
      renderChatList();
    });
    if (prefs.show[key]) row.append(el("span", "side-menu-check"));
    sidebarSubmenu.append(row);
  }
  sidebarSubmenu.hidden = false;
}

function closeShowSubmenu() {
  cancelSubmenuHide();
  sidebarSubmenu.hidden = true;
}

sidebarSubmenu.addEventListener("mouseenter", cancelSubmenuHide);
sidebarSubmenu.addEventListener("mouseleave", scheduleSubmenuHide);

function base64ToBytes(b64) {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

async function loadImage(chatId, path) {
  const key = `${chatId}\u0000${path}`;
  if (imageCache.has(key)) return imageCache.get(key);
  const load = (async () => {
    const chunks = [];
    let offset = 0;
    let mime = "application/octet-stream";
    for (let guard = 0; guard < IMAGE_CHUNK_GUARD; guard++) {
      const rpc = state.rpc;
      if (!rpc || !state.connected) throw new Error("not connected");
      const chunk = await rpc.call("ReadChatImageChunk", { chatId, path, offset });
      if (!chunk) throw new Error("empty image chunk");
      if (typeof chunk.mimeType === "string" && chunk.mimeType) mime = chunk.mimeType;
      if (typeof chunk.data === "string" && chunk.data) chunks.push(base64ToBytes(chunk.data));
      const next = typeof chunk.nextOffset === "number" ? chunk.nextOffset : offset;
      if (chunk.done || next <= offset) break;
      offset = next;
    }
    return URL.createObjectURL(new Blob(chunks, { type: mime }));
  })();
  imageCache.set(key, load);
  load.catch(() => {
    if (imageCache.get(key) === load) imageCache.delete(key);
  });
  return load;
}

state.view = new TranscriptView({
  scroller: transcriptEl,
  inner: transcriptInner,
  jumpButton: $("jump-to-bottom"),
  loadImage,
  onDesync: (reason) => {
    console.warn("transcript desync:", reason);
    const chatId = state.selectedChatId;
    if (chatId) resubscribeMessages(chatId);
  },
});

function setPairButton(kind, text) {
  pairButton.classList.remove("waiting", "denied", "problem");
  pairButton.disabled = kind === "waiting";
  if (kind) pairButton.classList.add(kind);
  pairButton.textContent = text;
}

function enterHome() {
  app.dataset.paired = "1";
  bootHome();
}

pairButton.addEventListener("click", () => {
  if (!pairButton.disabled) submitPair();
});

async function submitPair() {
  setPairButton("waiting", "Asking your computer\u2026");
  try {
    const res = await fetch("/pair", { method: "POST", credentials: "same-origin" });
    if (res.status === 202) {
      const body = await res.json().catch(() => ({}));
      setPairButton("waiting", "Waiting for approval on your computer\u2026");
      await waitForApproval(body.requestId);
      return;
    }
    if (res.status === 429) {
      const body = await res.json().catch(() => ({}));
      setPairButton("problem", `Too many attempts. Try again in ${body.retryAfter || 60}s`);
      return;
    }
    if (res.status === 503) {
      setPairButton("problem", "Too many waiting requests. Decide them first");
      return;
    }
    setPairButton("denied", "The computer refused this device");
  } catch {
    setPairButton("problem", "Couldn\u2019t reach this computer");
  }
}

async function waitForApproval(requestId) {
  if (!requestId) {
    setPairButton("problem", "Something went wrong. Try again");
    return;
  }
  for (let i = 0; i < 240; i++) {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    let res;
    try {
      res = await fetch(`/pair/status?id=${encodeURIComponent(requestId)}`, {
        credentials: "same-origin",
      });
    } catch {
      setPairButton("problem", "Lost the connection to the computer");
      return;
    }
    if (res.status === 200) {
      const body = await res.json().catch(() => ({}));
      if (body.status === "allowed") {
        enterHome();
        return;
      }
      continue;
    }
    if (res.status === 403) {
      setPairButton("denied", "The computer denied this device");
      return;
    }
    setPairButton("problem", "This request expired. Try again");
    return;
  }
  setPairButton("problem", "Still waiting for approval");
}

function resetHomeState() {
  state.deviceId = null;
  state.chats = [];
  state.chatsLoaded = false;
  state.chatsSignature = null;
  state.spaces = [];
  state.sessions = new Map();
  state.spaceFilter = "all";
  state.selectedChatId = null;
  state.chatSeen = false;
  state.transcriptLoaded = false;
  state.provisionalChat = null;
  state.queue = [];
  state.contextUsage = null;
  renderContextRing();

  if (!bootData) {
    state.harnesses = [];
    state.harnessesLoaded = false;
    state.models.clear();
  }
  state.modelLoads.clear();
  state.picker = null;
  state.newChatConfig = null;
  state.newChatPicked = false;
  state.syncedChatConfigKey = null;
  state.configBusy = false;
  state.sending = false;
  state.lastRtt = null;
}

function wsUrl() {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}/ws`;
}

function hydrateBootData() {
  if (!bootData) return;
  if (Array.isArray(bootData.harnesses) && bootData.harnesses.length) {
    state.harnesses = bootData.harnesses;
    state.harnessesLoaded = true;
  }
  if (bootData.config && !state.newChatConfig) {
    state.newChatConfig = bootData.config;
    if (!state.newChatPicked) state.picker = configToPicker(bootData.config);
  }
  if (bootData.config?.harness && Array.isArray(bootData.models)) {
    state.models.set(bootData.config.harness, bootData.models);
  }
  if (Array.isArray(bootData.chats)) {
    state.chats = bootData.chats;
    state.chatsLoaded = true;
  }
  if (Array.isArray(bootData.spaces)) {
    state.spaces = bootData.spaces;
    state.spacesLoaded = true;
  }
}

function hydrateSavedPicker() {
  try {
    const saved = JSON.parse(localStorage.getItem("space.composer.picker") || "null");
    if (saved && saved.harness && state.harnesses.some((h) => h?.id === saved.harness)) {
      state.newChatPicked = true;
      state.picker = {
        harness: saved.harness,
        model: saved.model ?? null,
        reasoning: saved.reasoning ?? null,
        label: saved.label ?? null,
      };
      state.newChatConfig = {
        ...(state.newChatConfig || {}),
        harness: saved.harness,
        model: saved.model ?? null,
        reasoning: saved.reasoning ?? null,
      };
    }
  } catch {}
}

function loadComposerLocation() {
  try {
    state.composerSpaceId = localStorage.getItem("space.composer.project") || null;
    state.composerSpaceName = localStorage.getItem("space.composer.projectName") || null;
    state.composerBranch = localStorage.getItem("space.composer.branch") || null;
  } catch {
    state.composerSpaceId = null;
    state.composerSpaceName = null;
    state.composerBranch = null;
  }
}

function hydrateBootState() {
  hydrateBootData();
  hydrateSavedPicker();
  loadComposerLocation();
  state.sidebarPrefs = loadSidebarPrefs();
  renderSidebarMenu();
}

function restoreSavedChat() {
  if (state.selectedChatId || !state.chatsLoaded) return false;
  const savedId = readActiveChatId();
  if (!savedId) return false;
  const chat = state.chats.find((c) => c && c.id === savedId);
  if (!chat) {
    writeActiveChatId(null);
    return false;
  }
  state.selectedChatId = chat.id;
  state.chatSeen = true;
  state.transcriptLoaded = false;
  state.syncedChatConfigKey = configKey(chat.config);
  if (chat.config) state.picker = configToPicker(chat.config);
  state.history = [null, chat.id];
  state.historyIndex = 1;
  renderNavHistory();
  state.view.reset(chat.id);
  return true;
}

function bootHome() {
  cancelAllStreams();
  if (state.rpc) {
    const previous = state.rpc;
    state.rpc = null;
    previous.close();
  }
  if (state.selectedChatId) state.view.reset(null);
  resetHomeState();
  hydrateBootState();
  const restoredChat = restoreSavedChat();
  renderSpaceFilter();
  renderChatList();
  renderQueue();
  showComposerError("");
  clearComposerDraft();
  if (!restoredChat) state.view.reset(null);
  renderHeader();
  renderPickers();

  const client = new RpcClient(wsUrl(), {
    onOpen: () => handleOpen(client),
    onClose: (wasOpen) => handleClose(client, wasOpen),
    onUnpaired: () => handleUnpaired(client),
  });
  state.rpc = client;
  setConnectionUi("connecting");
  client.connect();
  fetchInfo();
}

async function fetchInfo() {
  try {
    const res = await fetch("/api/info", { credentials: "same-origin", cache: "no-store" });
    if (!res.ok) return;
    const info = await res.json();
    const name =
      (typeof info.computerName === "string" && info.computerName.trim()) ||
      (typeof info.deviceName === "string" && info.deviceName.trim()) ||
      "";
    if (name) {

      if (accountName.textContent !== name) accountName.textContent = name;
      const initial = name.trim().charAt(0) || "S";
      if (accountAvatar.textContent !== initial) accountAvatar.textContent = initial;
      document.documentElement.dataset.computerName = name;
    }
  } catch {

  }
}

let connBannerTimer = null;

function setConnectionUi(mode) {
  const online = mode === "online";
  home.dataset.connection = mode;
  if (connBannerTimer !== null) {
    clearTimeout(connBannerTimer);
    connBannerTimer = null;
  }
  if (online) {
    connBanner.hidden = true;
  } else {

    const offline = mode === "offline";
    const text = offline
      ? "Connection lost \u2014 reconnecting\u2026"
      : "Connecting to your computer\u2026";
    connBannerTimer = setTimeout(() => {
      connBannerTimer = null;
      connBanner.textContent = text;
      connBanner.classList.toggle("offline", offline);
      connBanner.hidden = false;
    }, offline ? 0 : 400);
  }
  accountStatus.textContent = online
    ? "Connected"
    : mode === "connecting"
      ? "Connecting\u2026"
      : "Reconnecting\u2026";
  renderPickers();
  updateComposerState();
}

function handleOpen(client) {
  if (state.rpc !== client) return;
  state.connected = true;
  cancelAllStreams();

  if (!bootData) {
    state.harnesses = [];
    state.harnessesLoaded = false;
    state.models.clear();
  }
  state.modelLoads.clear();
  setConnectionUi("online");
  subscribeGlobal(client);
  loadBootstrap(client);

  prefetchBranches(state.composerSpaceId);

  if (state.selectedChatId) {
    const chat = currentChat();
    if (chat) {
      state.syncedChatConfigKey = configKey(chat.config);
      syncPickersFromChat(chat);
    }
    subscribeChat(state.selectedChatId);
    markSeen(state.selectedChatId);
  } else {
    renderHeader();
  }
  startPing();
  renderPickers();
  updateComposerState();
}

function handleClose(client, wasOpen) {
  if (state.rpc !== client) return;
  state.connected = false;
  stopPing();
  dropStreamHandles();
  setConnectionUi(wasOpen ? "offline" : "connecting");
}

function handleUnpaired(client) {
  if (state.rpc !== client) return;
  client.close();
  state.rpc = null;
  state.connected = false;
  stopPing();
  cancelAllStreams();
  resetHomeState();
  hydrateBootState();
  renderSpaceFilter();
  renderChatList();
  renderQueue();
  showComposerError("");
  clearComposerDraft();
  state.view.reset(null);
  renderHeader();
  renderPickers();
  document.title = "Space";
  app.removeAttribute("data-paired");
  setPairButton(null, "Connect this device");
}

async function unpair() {
  if (!window.confirm("Disconnect this browser from this computer?")) return;
  try {
    const res = await fetch("/unpair", { method: "POST", credentials: "same-origin" });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
  } catch {
    showComposerError("Could not disconnect this browser");
    return;
  }
  const client = state.rpc;
  if (client) handleUnpaired(client);
}

const streamKeys = ["chats", "spaces", "sessions", "messages", "queue"];

function dropStreamHandles() {
  for (const key of streamKeys) state.streams[key] = null;
}

function cancelAllStreams() {
  for (const key of streamKeys) {
    const handle = state.streams[key];
    if (handle) {
      try {
        handle.cancel();
      } catch {

      }
    }
    state.streams[key] = null;
  }
}

function cancelChatStreams() {
  for (const key of ["messages", "queue"]) {
    const handle = state.streams[key];
    if (handle) {
      try {
        handle.cancel();
      } catch {

      }
    }
    state.streams[key] = null;
  }
}

function subscribeGlobal(client) {
  state.streams.chats = client.stream("WatchChats", {}, {
    onItem: (items) => handleChats(items),
    onError: (message) => {
      console.warn("WatchChats:", message);
    },
  });
  state.streams.spaces = client.stream("WatchSpaces", {}, {
    onItem: (items) => handleSpaces(items),
    onError: (message) => {
      console.warn("WatchSpaces:", message);
    },
  });
  state.streams.sessions = client.stream("WatchSessions", {}, {
    onItem: (items) => handleSessions(items),
    onError: (message) => {
      console.warn("WatchSessions:", message);
    },
  });
}

function subscribeChat(chatId) {
  if (!state.connected || !state.rpc || !chatId) return;
  cancelChatStreams();
  subscribeMessages(chatId);
  state.streams.queue = state.rpc.stream("WatchQueue", { chatId }, {
    onItem: (payload) => {
      if (state.selectedChatId !== chatId) return;
      state.queue = Array.isArray(payload?.items) ? payload.items : [];
      renderQueue();
    },
    onError: (message) => {
      console.warn("WatchQueue:", message);
    },
  });
}

function subscribeMessages(chatId) {
  if (!state.connected || !state.rpc || !chatId) return;
  if (state.selectedChatId !== chatId) return;
  state.streams.messages = state.rpc.stream("WatchDocMessages", { chatId }, {
    onItem: (update) => {
      if (state.selectedChatId !== chatId) return;
      state.transcriptLoaded = true;
      if (update && update.contextUsage) {
        state.contextUsage = update.contextUsage;
        renderContextRing();
      }
      const result = state.view.applyUpdate(update);

      syncWorkingRow();
      if (result && result.desync) {
        console.warn("transcript desync:", result.desync);
        resubscribeMessages(chatId);
        return;
      }
    },
    onError: (message) => {
      console.warn("WatchDocMessages:", message);
    },
  });
}

function resubscribeMessages(chatId) {
  if (!state.connected || state.selectedChatId !== chatId) return;
  const previous = state.streams.messages;
  state.streams.messages = null;
  if (previous) {
    try {
      previous.cancel();
    } catch {

    }
  }
  subscribeMessages(chatId);
}

async function loadBootstrap(client) {
  const safeCall = (method, params) => client.call(method, params).catch(() => null);
  const [info, harnesses, defaults] = await Promise.all([
    safeCall("EngineInfo", {}),
    safeCall("ListHarnesses", {}),
    safeCall("ComposerDefaults", {}),
  ]);
  if (state.rpc !== client || !state.connected) return;

  if (info && typeof info.deviceId === "string") {
    state.deviceId = info.deviceId;
    renderChatList();
  }
  state.harnesses = Array.isArray(harnesses) ? harnesses : [];
  state.harnessesLoaded = true;
  if (defaults) state.newChatConfig = defaults;

  if (!state.selectedChatId) {
    if (!state.newChatPicked && state.newChatConfig) {
      state.picker = configToPicker(state.newChatConfig);
    }
    renderPickers();
    if (state.picker?.harness) ensureModels(state.picker.harness);
  } else {
    const chat = currentChat();
    if (chat && !chat.config && state.newChatConfig) {
      syncPickersFromChat(chat);
    } else {
      renderPickers();
      if (state.picker?.harness) ensureModels(state.picker.harness);
    }
  }
  renderHeader();
  updateComposerState();
}

function currentChat() {
  if (!state.selectedChatId) return null;
  return (
    state.chats.find((c) => c && c.id === state.selectedChatId) ||
    (state.provisionalChat && state.provisionalChat.id === state.selectedChatId
      ? state.provisionalChat
      : null)
  );
}

function sessionFresh(session) {
  if (!session) return false;
  return Date.now() - parseMs(session.updatedAt) <= SESSION_STALE_MS;
}

function chatUnseen(chat) {
  const last = parseMs(chat?.lastMessageAt);
  if (!last) return false;
  const seen = parseMs(chat?.lastSeenAt);
  return last > seen;
}

function computeIndicator(chat) {
  const session = state.sessions.get(chat.id);
  const fresh = sessionFresh(session);
  if (fresh) {
    if (session.status === "working") return "working";
    if (session.status === "awaitingInput") return "awaitingInput";
    if (session.status === "errored" && chatUnseen(chat)) return "errored";
  }
  if (chatUnseen(chat)) {
    const outcome = session?.lastTurnOutcome?.status;
    if (outcome !== "interrupted") return "completed";
  }
  return "idle";
}

function isChatRunning(chatId) {
  if (!chatId) return false;
  const session = state.sessions.get(chatId);
  return (
    sessionFresh(session) && (session.status === "working" || session.status === "awaitingInput")
  );
}

function visibleChats(includeArchived = false) {
  return state.chats.filter((chat) => {
    if (!chat || typeof chat.id !== "string") return false;
    if (chat.archived && !includeArchived) return false;
    if (chat.parentChatId) return false;
    if (state.deviceId && chat.deviceId && chat.deviceId !== state.deviceId) return false;
    return true;
  });
}

function chatTimestamp(chat) {
  return parseMs(chat.lastMessageAt) || parseMs(chat.createdAt);
}

function chatsSignature(items) {
  return items
    .map((chat) =>
      [
        chat?.id,
        chat?.title,
        chat?.archived,
        chat?.lastMessageAt,
        chat?.branch,
        chat?.deviceId,
        chat?.config?.harness,
        chat?.config?.model,
        chat?.config?.reasoning,
      ].join("\u0000"),
    )
    .join("\u0001");
}

function handleChats(items) {
  if (!Array.isArray(items)) return;

  const signature = chatsSignature(items);
  if (signature === state.chatsSignature) {
    state.chatsLoaded = true;
    return;
  }
  state.chatsSignature = signature;
  const hadChats = state.chats;
  state.chats = items;
  state.chatsLoaded = true;

  let restored = false;
  if (state.selectedChatId) {
    const found = items.find((c) => c && c.id === state.selectedChatId);
    if (found) {
      if (!state.chatSeen) state.chatSeen = true;
      if (state.provisionalChat && state.provisionalChat.id === found.id) state.provisionalChat = null;
      maybeSyncPickerFromChat(found);
    } else if (state.chatSeen || hadChats.some((c) => c.id === state.selectedChatId)) {
      if (state.provisionalChat && state.provisionalChat.id === state.selectedChatId) {

      } else {
        startNewChat();
        return;
      }
    }
  } else {
    restored = restoreSavedChat();
  }

  renderSpaceFilter();
  renderChatList();
  renderHeader();
  if (restored) renderPickers();
  updateComposerState();
  if (restored && state.connected) {
    subscribeChat(state.selectedChatId);
    markSeen(state.selectedChatId);
  }
}

function handleSpaces(items) {
  state.spaces = Array.isArray(items) ? items : [];
  state.spacesLoaded = true;
  renderSpaceFilter();
  renderChatList();
}

function handleSessions(items) {
  if (!Array.isArray(items)) return;
  const map = new Map();
  for (const session of items) {
    if (!session || typeof session.chatId !== "string") continue;
    const previous = map.get(session.chatId);
    if (!previous || parseMs(session.updatedAt) >= parseMs(previous.updatedAt)) {
      map.set(session.chatId, session);
    }
  }
  const signature = [...map.entries()]
    .map(([id, session]) => `${id}:${session?.status}:${session?.updatedAt}`)
    .sort()
    .join("\u0001");

  if (signature === state.sessionsSignature) return;
  state.sessionsSignature = signature;
  state.sessions = map;
  renderChatList();
  renderHeader();
  updateComposerState();
}

function filteredSpaceRows() {
  const spaces = state.spaces.filter((space) => space && typeof space.id === "string");
  const query = state.spaceMenuQuery.trim().toLowerCase();
  const rows = [];
  if (!query) rows.push({ id: "all", label: "All projects" });
  const ranked = [];
  spaces.forEach((space, index) => {
    const label = spaceDisplayName(space);
    const lower = label.toLowerCase();
    let rank = null;
    if (!query) rank = 1;
    else if (lower.startsWith(query)) rank = 0;
    else if (lower.includes(query)) rank = 1;
    if (rank !== null) ranked.push({ rank, index, label });
  });
  ranked.sort((a, b) => a.rank - b.rank || a.index - b.index);
  for (const item of ranked) rows.push({ id: spaces[item.index].id, label: item.label });
  return rows;
}

function renderSpaceMenuRows() {
  const rows = filteredSpaceRows();
  if (state.spaceMenuActive > rows.length) state.spaceMenuActive = rows.length;
  clear(spaceFilterList);
  for (const [index, row] of rows.entries()) {
    const button = el("button", "spaces-filter-row");
    button.type = "button";
    button.setAttribute("role", "menuitem");
    button.dataset.spaceId = row.id;
    if (row.id === state.spaceFilter) button.classList.add("selected");
    if (index === state.spaceMenuActive) button.classList.add("active");
    const slot = el("span", "spaces-filter-icon-slot");
    slot.setAttribute("aria-hidden", "true");
    slot.append(el("span", "spaces-filter-row-icon"));
    button.append(slot, el("span", "spaces-filter-label", row.label));
    spaceFilterList.append(button);
  }
}

function activateSpaceRow(id) {
  state.spaceFilter = id || "all";
  closeSideMenus();
  renderSpaceFilter();
  renderChatList();
  renderHeader();
}

function stepSpaceMenu(delta) {
  const count = filteredSpaceRows().length;
  if (count === 0) return;
  state.spaceMenuActive = (state.spaceMenuActive + delta + count) % count;
  renderSpaceMenuRows();
  const active = spaceFilterMenu.querySelector(".spaces-filter-row.active");
  if (active) active.scrollIntoView({ block: "nearest" });
}

function renderSpaceFilter() {
  const prefs = state.sidebarPrefs;
  spacesFilterWrap.hidden = prefs ? !prefs.show.projectFilter : false;
  const previous = state.spaceFilter;
  const spaces = state.spaces.filter((space) => space && typeof space.id === "string");
  if (previous !== "all" && !spaces.some((space) => space.id === previous)) {
    state.spaceFilter = "all";
  }
  const selected = spaces.find((space) => space.id === state.spaceFilter);
  spaceFilterLabel.textContent = selected ? spaceDisplayName(selected) : "All projects";

  renderSpaceMenuRows();
  for (const space of spaces) prefetchBranches(space.id);
  renderComposerSpace();
}

function renderComposerSpace() {
  const chat = state.selectedChatId ? currentChat() : null;
  if (chat) {
    const branch = typeof chat.branch === "string" ? chat.branch : "";
    heroBranchBtn.hidden = !branch;
    heroBranchLabel.textContent = branch;
    composerSpaceMenu.hidden = true;
    heroSpaceBtn.setAttribute("aria-expanded", "false");
    return;
  }

  let space = state.spaces.find((s) => s && s.id === state.composerSpaceId);

  if (!space && state.spacesLoaded && state.composerSpaceId) {
    state.composerSpaceId = null;
    state.composerSpaceName = null;
    state.composerBranch = null;
    try {
      localStorage.removeItem("space.composer.project");
      localStorage.removeItem("space.composer.projectName");
      localStorage.removeItem("space.composer.branch");
    } catch {

    }
    space = undefined;
  }

  const projectName = space ? spaceDisplayName(space) : state.composerSpaceName;
  if (space && projectName !== state.composerSpaceName) {
    state.composerSpaceName = projectName;
    try {
      localStorage.setItem("space.composer.projectName", projectName);
    } catch {

    }
  }
  heroSpaceLabel.textContent = projectName || "No project";
  heroBranchBtn.hidden = !(state.composerSpaceId && state.composerBranch);
  heroBranchLabel.textContent = state.composerBranch || "";
  clear(composerSpaceMenu);
  const rows = [{ id: null, label: "No project", none: true }].concat(
    state.spaces
      .filter((s) => s && typeof s.id === "string")
      .map((s) => ({ id: s.id, label: spaceDisplayName(s), none: false })),
  );
  for (const row of rows) {
    const button = el(
      "button",
      `composer-space-row${row.id === state.composerSpaceId ? " selected" : ""}`,
    );
    button.type = "button";
    button.setAttribute("role", "menuitem");
    button.dataset.spaceId = row.id || "";
    button.append(
      el("span", `composer-space-icon${row.none ? " none" : ""}`),
      el("span", "composer-space-label", row.label),
    );
    if (row.id === state.composerSpaceId) {
      button.append(el("span", "model-menu-check"));
    }
    composerSpaceMenu.append(button);
  }
}

function toggleComposerSpaceMenu() {
  const open = composerSpaceMenu.hidden;
  composerSpaceMenu.hidden = !open;
  heroSpaceBtn.setAttribute("aria-expanded", String(open));
}

function prefetchBranches(spaceId) {
  if (!spaceId || !state.rpc || state.branches.has(spaceId)) return;
  state.branches.set(spaceId, []);
  state.rpc
    .call("ListBranches", { spaceId })
    .then((list) => {
      state.branches.set(spaceId, Array.isArray(list) ? list : []);
      ensureDefaultBranch(spaceId);
      if (!composerBranchMenu.hidden) renderBranchMenu(spaceId);
    })
    .catch(() => {

      if (state.branches.get(spaceId)?.length === 0) state.branches.delete(spaceId);
    });
}

function defaultBranch(branches) {

  return branches[0] || null;
}

function ensureDefaultBranch(spaceId) {

  if (state.selectedChatId || spaceId !== state.composerSpaceId) return;
  const branches = state.branches.get(spaceId);
  if (!branches || !branches.length) return;

  if (state.composerBranch && branches.includes(state.composerBranch)) {
    renderComposerSpace();
    return;
  }
  state.composerBranch = defaultBranch(branches);
  try {
    localStorage.setItem("space.composer.branch", state.composerBranch || "");
  } catch {

  }
  renderComposerSpace();
}

function resolvedComposerBranch() {
  if (!state.composerSpaceId) return null;
  const branches = state.branches.get(state.composerSpaceId);
  if (!branches) return null;
  if (state.composerBranch && branches.includes(state.composerBranch)) {
    return state.composerBranch;
  }
  return defaultBranch(branches);
}

function renderBranchMenu(spaceId) {
  clear(composerBranchMenu);
  for (const name of state.branches.get(spaceId) || []) {
    const row = el(
      "button",
      `composer-space-row${name === state.composerBranch ? " selected" : ""}`,
    );
    row.type = "button";
    row.setAttribute("role", "menuitem");
    row.dataset.branch = name;
    row.append(el("span", "composer-space-label", name));
    if (name === state.composerBranch) {
      row.append(el("span", "model-menu-check"));
    }
    composerBranchMenu.append(row);
  }
}

async function openBranchMenu() {
  if (state.selectedChatId) return;
  const spaceId = state.composerSpaceId;
  if (!spaceId || !state.rpc) return;
  const open = composerBranchMenu.hidden;
  composerBranchMenu.hidden = !open;
  if (!open) return;
  renderBranchMenu(spaceId);

  if (!state.branches.has(spaceId)) {
    try {
      const list = await state.rpc.call("ListBranches", { spaceId });
      state.branches.set(spaceId, Array.isArray(list) ? list : []);
      ensureDefaultBranch(spaceId);
    } catch {

    }
    if (!composerBranchMenu.hidden) renderBranchMenu(spaceId);
  }
}

function visibleSessionChats() {
  const prefs = state.sidebarPrefs;
  return visibleChats(prefs?.show.archived ?? false).filter(
    (chat) => state.spaceFilter === "all" || chat.spaceId === state.spaceFilter,
  );
}

function updateSessionsCount(count) {
  if (!sessionsCount) return;
  const collapsed = sessionsSection?.dataset.open === "false";
  if (collapsed) {
    sessionsCount.textContent = String(count);
    sessionsCount.hidden = false;
  } else {
    sessionsCount.hidden = true;
  }
}

function refreshSessionsCount() {
  updateSessionsCount(state.chatsLoaded ? visibleSessionChats().length : 0);
}

function renderChatList() {
  const prefs = state.sidebarPrefs;
  clear(chatList);
  if (!state.chatsLoaded) {
    refreshSessionsCount();
    chatList.append(el("div", "side-empty", state.connected ? "Loading chats\u2026" : "Connecting\u2026"));
    return;
  }
  let chats = visibleSessionChats();
  refreshSessionsCount();
  if (prefs?.sort === "alpha") {
    chats = [...chats].sort((a, b) => chatTitle(a).localeCompare(chatTitle(b)));
  } else {
    chats = [...chats].sort((a, b) => chatTimestamp(b) - chatTimestamp(a));
  }
  if (!chats.length) {
    chatList.append(
      el(
        "div",
        "side-empty",
        state.spaceFilter === "all" ? "No conversations yet" : "No conversations in this project",
      ),
    );
    return;
  }
  if (prefs?.organize === "project") {
    const groups = new Map();
    for (const chat of chats) {
      const space = state.spaces.find((s) => s && s.id === chat.spaceId);

      const key = space ? spaceDisplayName(space) : "No project";
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(chat);
    }
    for (const [label, rows] of groups) {
      chatList.append(el("div", "chat-group-head", label));
      for (const chat of rows) chatList.append(buildChatRow(chat));
    }
    return;
  }
  for (const chat of chats) chatList.append(buildChatRow(chat));
}

function miniSpinner() {
  const ring = [0, 1, 5, 2, 4, 3];
  const wrap = el("span", "mini-spinner");
  for (let cell = 0; cell < ring.length; cell++) {
    const dot = el("span", "mini-dot");
    dot.style.animationDelay = `${(-(ring[cell] / 6) * 0.75).toFixed(3)}s`;
    wrap.append(dot);
  }
  return wrap;
}

function chatStatusLabel(indicator) {
  switch (indicator) {
    case "working":
      return "Working";
    case "awaitingInput":
      return "Input";
    case "errored":
      return "Failed";
    case "completed":
      return "Done";
    default:
      return "";
  }
}

function harnessMark(chat) {
  const mark = el("span", "chat-harness");
  const icon = harnessIconUrl(chat.config?.harness);
  mark.style.webkitMaskImage = `url("${icon}")`;
  mark.style.maskImage = `url("${icon}")`;
  return mark;
}

function buildChatRow(chat) {
  const prefs = state.sidebarPrefs || SIDEBAR_DEFAULTS;
  const show = prefs.show;
  const indicator = computeIndicator(chat);
  const active = chat.id === state.selectedChatId;
  const row = el(
    "button",
    `chat-row${active ? " active" : ""}${prefs.compact ? " compact" : " regular"}${chat.archived ? " archived" : ""}`,
  );
  row.type = "button";
  row.dataset.chatId = chat.id;
  row.dataset.indicator = indicator;
  if (active) row.setAttribute("aria-current", "true");

  const stamp = chatTimestamp(chat);
  const status = chatStatusLabel(indicator);
  const corner = status || (stamp ? formatRelativeTime(stamp) : "");

  if (prefs.compact) {
    const statusSlot = el(
    "span",
    `chat-status${indicator === "completed" ? " is-check" : indicator === "working" ? " is-working" : ""}`,
  );

  if (indicator === "working") statusSlot.append(miniSpinner());
  row.append(statusSlot);
    if (show.harness) row.append(harnessMark(chat));
    row.append(el("span", "chat-name", chatTitle(chat)));
    row.append(el("span", "chat-corner", corner));
    return row;
  }

  const space = state.spaces.find((s) => s && s.id === chat.spaceId);
  const top = el("div", "chat-row-top");
  if (show.location && space) {
    top.append(el("span", "chat-space", spaceDisplayName(space)));
  }
  top.append(el("span", "chat-corner", corner));
  row.append(top);

  const line = el("div", "chat-title-line");
  if (show.harness) line.append(harnessMark(chat));
  if (show.projectIcon) line.append(el("span", "chat-project"));
  line.append(el("span", "chat-name", chatTitle(chat)));
  row.append(line);

  const branch = chat.branch;
  if (show.branch && branch) {
    const meta = el("div", "chat-meta");
    meta.append(el("span", "chat-branch", branch));
    row.append(meta);
  }
  return row;
}

function renderHeader() {

  document.documentElement.dataset.chatActive = state.selectedChatId ? "1" : "0";

  renderComposerSpace();
  const chat = currentChat();
  document.title = chat ? `${chatTitle(chat)} - Space` : "Space";
  syncComposerClearance();
}

function renderContextRing() {
  const usage = state.contextUsage;
  const fraction =
    state.selectedChatId && usage && usage.window > 0 && typeof usage.tokens === "number"
      ? Math.min(1, usage.tokens / usage.window)
      : null;
  contextRing.hidden = fraction === null;
  if (fraction === null) return;
  const circumference = 2 * Math.PI * 6;
  contextProgress.style.strokeDasharray = `${circumference * fraction} ${circumference}`;
  contextLabel.textContent = `${Math.round(fraction * 100)}%`;
  contextRing.title = `${Math.round(fraction * 100)}% of the context window`;
  contextRing.setAttribute("aria-label", contextRing.title);
}

async function ensureModels(harnessId) {
  if (!harnessId || !state.rpc || !state.connected) return;
  if (state.models.has(harnessId)) return;
  if (state.modelLoads.has(harnessId)) return state.modelLoads.get(harnessId);
  const client = state.rpc;
  const load = (async () => {
    try {
      const result = await client.call("ListModels", { harness: harnessId });
      if (state.rpc !== client) return;
      state.models.set(harnessId, Array.isArray(result) ? result : []);
    } catch {
      if (state.rpc !== client) return;
      state.models.set(harnessId, []);
    } finally {
      state.modelLoads.delete(harnessId);
    }
    if (state.rpc === client) {
      renderPickers();
      if (state.picker?.harness === harnessId) renderHeader();
    }
  })();
  state.modelLoads.set(harnessId, load);
  renderPickers();
  return load;
}

function renderPickers() {
  const picker = state.picker || { harness: null, model: null, reasoning: null };
  const harnessId = picker.harness || null;
  const modelId = picker.model ?? null;
  const locked = state.configBusy || !state.connected;

  const models = harnessId ? state.models.get(harnessId) : undefined;
  const model = Array.isArray(models) ? models.find((m) => m && m.id === modelId) : null;
  const ladder = harnessId ? reasoningLadderFor(harnessId, modelId) : [];
  let reasoning = picker.reasoning;
  if (ladder.length && !ladder.includes(reasoning)) reasoning = defaultReasoning(ladder);
  picker.reasoning = reasoning ?? null;

  const modelLabel = model?.label || model?.id || picker.label || "";

  if (harnessId) {
    rememberPicker({
      harness: harnessId,
      model: modelId,
      reasoning: picker.reasoning ?? null,
      label: modelLabel || null,
    });
  }
  modelChip.hidden = !modelLabel;
  modelChipIcon.hidden = !harnessId;
  modelChipIcon.dataset.harness = harnessId || "";
  modelChipLabel.textContent = modelLabel || harnessLabel(harnessId) || "Agent";
  const suffix = ladder.length > 1 && reasoning ? reasoningLabel(reasoning) : "";
  modelChipSuffix.textContent = suffix;
  modelChipSuffix.hidden = !suffix;
  modelChip.disabled = locked;
  modelChip.classList.toggle("open", !modelMenu.hidden);
  const ACCESS_LABELS = {
    supervised: "Supervised",
    "auto-accept-edits": "Auto-accept edits",
    "full-access": "Full access",
  };
  accessLabel.textContent = ACCESS_LABELS[picker.access] || "";

  if (!modelMenu.hidden) {
    renderModelMenu({ harnessId, modelId, ladder, reasoning, locked });
  }
}

const PICKER_SVG = {
  back: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M14.75 17.5 9.25 12 14.75 6.5"/></svg>',
  chevron: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M9.25 6.5 14.75 12 9.25 17.5"/></svg>',
  search: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="11.5" cy="11.5" r="9.5"/><path stroke-linecap="round" d="M18.5 18.5L22 22"/></g></svg>',
  star: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" d="M12 3.2l2.66 5.39 5.95.86-4.3 4.2 1.01 5.92L12 16.77l-5.32 2.8 1.01-5.92-4.3-4.2 5.95-.86L12 3.2z"/></svg>',
  starBold: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" d="M12 3.2l2.66 5.39 5.95.86-4.3 4.2 1.01 5.92L12 16.77l-5.32 2.8 1.01-5.92-4.3-4.2 5.95-.86L12 3.2z"/></svg>',
  terminal: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="m4 17 6-6-6-6M12 19h8"/></svg>',
};

const MODEL_ROW_PITCH = 34;
let modelRowPitch = MODEL_ROW_PITCH;
const MODEL_FAVORITES_KEY = "space.model.favorites";

function readModelFavorites() {
  try {
    const raw = JSON.parse(localStorage.getItem(MODEL_FAVORITES_KEY) || "[]");
    return new Set(Array.isArray(raw) ? raw.filter((k) => typeof k === "string") : []);
  } catch {
    return new Set();
  }
}

function favoriteKey(harness, modelId) {
  return `${harness}\u0000${modelId}`;
}

function isModelFavorite(harness, modelId) {
  return state.modelFavorites.has(favoriteKey(harness, modelId));
}

function toggleModelFavorite(harness, modelId) {
  const key = favoriteKey(harness, modelId);
  if (state.modelFavorites.has(key)) state.modelFavorites.delete(key);
  else state.modelFavorites.add(key);
  try {
    localStorage.setItem(MODEL_FAVORITES_KEY, JSON.stringify([...state.modelFavorites]));
  } catch {

  }
}

function pickerIcon(name, className) {
  const span = el("span", className);
  span.setAttribute("aria-hidden", "true");
  span.innerHTML = PICKER_SVG[name];
  return span;
}

function setBrandMask(node, harnessId) {
  const url = harnessIconUrl(harnessId);
  node.dataset.harness = harnessId;
  node.style.webkitMaskImage = `url("${url}")`;
  node.style.maskImage = `url("${url}")`;
}

function ensureAllModels() {
  for (const harness of enabledHarnesses()) ensureModels(harness.id);
}

function compactModelRows() {
  const harnesses = enabledHarnesses();
  const counts = new Map();
  const byHarness = new Map();
  for (const harness of harnesses) {
    const models = (state.models.get(harness.id) || []).filter(
      (m) => m && typeof m.id === "string",
    );
    byHarness.set(harness.id, models);
    for (const model of models) {
      const label = model.label || model.id;
      counts.set(label, (counts.get(label) || 0) + 1);
    }
  }
  const rows = [];
  for (const harness of harnesses) {
    for (const model of byHarness.get(harness.id) || []) {
      const label = model.label || model.id;
      rows.push({
        harness: harness.id,
        harnessName: harnessLabel(harness.id),
        id: model.id,
        label,
        description: typeof model.description === "string" ? model.description.trim() : "",
        ambiguous: (counts.get(label) || 0) > 1,
      });
    }
  }

  const starred = rows.filter((r) => isModelFavorite(r.harness, r.id));
  const rest = rows.filter((r) => !isModelFavorite(r.harness, r.id));
  return [...starred, ...rest];
}

function compactGroupTabs(rows) {
  const groups = [];
  for (let i = 0; i < rows.length; i += 1) {
    const row = rows[i];
    const key = isModelFavorite(row.harness, row.id) ? null : row.harness;
    if (groups.length && groups[groups.length - 1].key === key) continue;
    groups.push({
      key,
      name: key === null ? "Starred" : row.harnessName,
      start: i,
    });
  }
  return groups;
}

function renderModelMenu({ harnessId, modelId, ladder, reasoning, locked }) {
  const search = modelMenu.querySelector(".model-menu-search-input");
  const hadFocus = document.activeElement === search;
  const caret = hadFocus ? [search.selectionStart, search.selectionEnd] : null;
  state.modelMenuLevels = ladder;
  state.modelMenuReasoning = reasoning;
  clear(modelMenu);
  if (!enabledHarnesses().length) {
    state.modelMenuPage = "panel";
    modelMenu.dataset.page = "panel";
    modelMenu.append(renderModelMenuEmpty());
    return;
  }
  modelMenu.dataset.page = state.modelMenuPage;
  if (state.modelMenuPage === "models") {
    modelMenu.append(renderCompactModelList());
    fillModelList();
  } else {
    modelMenu.append(renderCompactModelPanel({ harnessId, modelId, ladder, reasoning }));
  }
  const nextSearch = modelMenu.querySelector(".model-menu-search-input");
  if (nextSearch && hadFocus) {
    nextSearch.focus();
    if (caret) {
      try {
        nextSearch.setSelectionRange(caret[0], caret[1]);
      } catch {

      }
    }
  }
}

function renderModelMenuEmpty() {
  const wrap = el("div", "model-menu-empty");
  wrap.innerHTML = PICKER_SVG.terminal;
  wrap.append(el("div", "model-menu-empty-title", "No agents available"));
  wrap.append(
    el(
      "div",
      "model-menu-empty-note",
      "Enable an installed agent in Settings → Providers, or install an agent CLI.",
    ),
  );
  return wrap;
}

function renderCompactModelPanel({ harnessId, modelId, ladder, reasoning }) {
  const root = el("div", "model-menu-panel");
  const levels = ladder;
  const selected = Math.max(0, levels.indexOf(reasoning));
  const models = state.models.get(harnessId) || [];
  const model = models.find((m) => m && m.id === modelId);
  const name = model?.label || modelId || (state.connected ? "Select model" : "Loading models…");
  const effort = levels.length ? reasoningLabel(levels[selected]) : "";

  const header = el("div", "model-menu-header" + (levels.length ? "" : " single"));
  const title = el("button", "model-menu-title");
  title.type = "button";
  title.dataset.action = "models";
  title.setAttribute("aria-label", `${effort ? `${effort} · ` : ""}${name} · Change model`);
  if (levels.length) title.append(el("span", "model-menu-effort", effort));
  const nameRow = el("span", "model-menu-name-row");
  nameRow.append(el("span", "model-menu-name", name));
  nameRow.append(pickerIcon("chevron", "model-menu-title-chevron"));
  title.append(nameRow);
  header.append(title);
  root.append(header);
  if (levels.length) root.append(renderEffortSlider(levels, selected));
  return root;
}

function renderEffortSlider(levels, selected) {
  const wrap = el("div", "model-menu-effort-wrap");
  const slider = el("div", "model-menu-slider");
  const fraction = levels.length > 1 ? selected / (levels.length - 1) : 0;
  slider.dataset.action = "effort";
  slider.setAttribute("role", "slider");
  slider.setAttribute("aria-label", "Reasoning effort");
  slider.setAttribute("aria-valuemin", "0");
  slider.setAttribute("aria-valuemax", String(levels.length - 1));
  slider.setAttribute("aria-valuenow", String(selected));
  slider.setAttribute("aria-valuetext", reasoningLabel(levels[selected]));
  slider.tabIndex = state.configBusy || !state.connected ? -1 : 0;
  slider.style.setProperty("--effort-fraction", String(fraction));
  slider.append(el("div", "model-menu-rail"));
  slider.append(el("div", "model-menu-fill"));
  const stops = el("div", "model-menu-stops");
  for (let i = 0; i < levels.length; i += 1) {
    const stop = el("span", "model-menu-stop" + (i <= selected ? " filled" : ""));
    stop.style.setProperty(
      "--stop-fraction",
      String(levels.length > 1 ? i / (levels.length - 1) : 0),
    );
    stops.append(stop);
  }
  slider.append(stops);
  slider.append(el("div", "model-menu-thumb"));
  wrap.append(slider);
  return wrap;
}

function renderCompactModelList() {
  const root = el("div", "model-menu-list");

  const backRow = el("div", "model-menu-backrow");
  const back = el("button", "model-menu-back");
  back.type = "button";
  back.dataset.action = "panel";
  back.setAttribute("aria-label", "Back");
  back.title = "Back · Esc";
  back.append(pickerIcon("back", "model-menu-back-icon"));
  backRow.append(back);
  const strip = el("div", "model-menu-strip");
  strip.setAttribute("role", "tablist");
  strip.setAttribute("aria-label", "Providers");
  backRow.append(strip);
  root.append(backRow);

  const searchRow = el("div", "model-menu-search");
  searchRow.append(pickerIcon("search", "model-menu-search-icon"));
  const input = el("input", "model-menu-search-input");
  input.type = "search";
  input.placeholder = "Search models…";
  input.value = state.modelQuery;
  input.autocomplete = "off";
  input.spellcheck = false;
  input.setAttribute("aria-label", "Search models");
  searchRow.append(input);
  root.append(searchRow);

  const host = el("div", "model-menu-list-host");
  root.append(host);
  return root;
}

function fillModelList() {
  const strip = modelMenu.querySelector(".model-menu-strip");
  const host = modelMenu.querySelector(".model-menu-list-host");
  if (!strip || !host) return;
  clear(strip);
  clear(host);

  const allRows = compactModelRows();
  const query = state.modelQuery.trim().toLowerCase();
  const rows = query
    ? allRows.filter((r) =>
        `${r.label} ${r.harnessName} ${r.description}`.toLowerCase().includes(query),
      )
    : allRows;
  const groups = query ? [] : compactGroupTabs(rows);
  for (const group of groups) {
    const tab = el("button", "model-menu-group-tab");
    tab.type = "button";
    tab.dataset.action = "group";
    tab.dataset.group = group.key === null ? "starred" : group.key;
    tab.dataset.start = String(group.start);
    tab.title = group.name;
    tab.setAttribute("aria-label", `Jump to ${group.name}`);
    if (group.key === null) {
      tab.innerHTML = PICKER_SVG.starBold;
    } else {
      const brand = el("span", "model-menu-brand");
      setBrandMask(brand, group.key);
      tab.append(brand);
    }
    strip.append(tab);
  }
  if (!rows.length) {

    if (state.modelLoads.size > 0) {
      for (let i = 0; i < 5; i += 1) host.append(el("div", "model-menu-skeleton"));
    } else if (query || !state.connected) {
      host.append(el("div", "model-menu-empty-note", "No models found"));
    } else {
      for (let i = 0; i < 5; i += 1) host.append(el("div", "model-menu-skeleton"));
    }
    host.scrollTop = 0;
    updateStripFades(strip);
    return;
  }

  const list = el("div", "model-menu-rows");
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Models");
  for (let i = 0; i < rows.length; i += 1) {
    list.append(renderCompactModelRow(rows[i]));
  }
  host.append(list);
  const firstRow = list.querySelector(".model-menu-model-row");
  modelRowPitch = firstRow ? firstRow.offsetHeight + 2 : MODEL_ROW_PITCH;
  host.scrollTop = state.modelMenuScroll;
  syncGroupTabsFromScroll(host);
}

function renderCompactModelRow(row) {
  const selected = row.harness === state.picker?.harness && row.id === state.picker?.model;
  const fav = isModelFavorite(row.harness, row.id);
  const locked = pickerLocked();
  const item = el(
    "div",
    "model-menu-model-row" + (selected ? " selected" : "") + (locked ? " disabled" : ""),
  );
  item.dataset.action = "model";
  item.dataset.harness = row.harness;
  item.dataset.model = row.id;
  item.setAttribute("role", "option");
  item.setAttribute("aria-selected", selected ? "true" : "false");
  item.title = `${row.label} · ${row.harnessName}${row.description ? `\n${row.description}` : ""}`;

  const brand = el("span", "model-menu-brand");
  setBrandMask(brand, row.harness);
  item.append(brand);

  const body = el("span", "model-menu-model-body");
  body.append(el("span", "model-menu-model-label", row.label));
  if (row.ambiguous && row.description) {
    body.append(el("span", "model-menu-attribution", row.description));
  }
  item.append(body);

  const star = el("button", "model-menu-star" + (fav ? " starred" : ""));
  star.type = "button";
  star.dataset.action = "star";
  star.dataset.harness = row.harness;
  star.dataset.model = row.id;
  star.disabled = !!locked;
  star.setAttribute(
    "aria-label",
    `${fav ? "Remove" : "Add"} ${row.label} ${fav ? "from" : "to"} favorites`,
  );
  star.setAttribute("aria-pressed", fav ? "true" : "false");
  star.append(pickerIcon(fav ? "starBold" : "star", "model-menu-star-icon"));
  item.append(star);
  return item;
}

function updateStripFades(strip) {
  const max = strip.scrollWidth - strip.clientWidth;
  strip.classList.toggle("scrollable", max > 1);
  strip.classList.toggle("fade-left", strip.scrollLeft > 1);
  strip.classList.toggle("fade-right", strip.scrollLeft < max - 1);
}

function viewedGroupKey(rows, topRow) {
  const groups = state.modelQuery.trim() ? [] : compactGroupTabs(rows);
  let key = null;
  for (const group of groups) {
    if (group.start <= topRow) key = group.key;
    else break;
  }
  return { key, groups };
}

function syncGroupTabsFromScroll(host) {
  const strip = modelMenu.querySelector(".model-menu-strip");
  if (!strip) return;
  const topRow = Math.max(0, Math.round(host.scrollTop / modelRowPitch));
  const { key, groups } = viewedGroupKey(compactModelRows(), topRow);
  state.modelMenuGroup = groups.length ? key : null;
  const viewed = strip.querySelector(".model-menu-group-tab.viewed");
  const groupValue = state.modelMenuGroup === null ? "starred" : String(state.modelMenuGroup);
  const escaped = groupValue.replace(/["\\]/g, "\\$&");
  const next = groups.length ? strip.querySelector(`.model-menu-group-tab[data-group="${escaped}"]`) : null;
  if (viewed !== next) {
    if (viewed) viewed.classList.remove("viewed");
    if (next) {
      next.classList.add("viewed");

      const left = next.offsetLeft;
      const right = left + next.offsetWidth;
      if (left < strip.scrollLeft) strip.scrollLeft = left;
      else if (right > strip.scrollLeft + strip.clientWidth) {
        strip.scrollLeft = right - strip.clientWidth;
      }
    }
  }
  updateStripFades(strip);
}

function scrollModelListToGroup(start) {
  const host = modelMenu.querySelector(".model-menu-list-host");
  if (!host) return;

  host.scrollTop = Math.max(0, start * modelRowPitch - 4);
  state.modelMenuScroll = host.scrollTop;
  syncGroupTabsFromScroll(host);
}

function effortIndexAt(clientX, slider, count) {
  const rect = slider.getBoundingClientRect();
  const run = Math.max(1, rect.width - 44);
  const fraction = Math.min(1, Math.max(0, (clientX - rect.left - 22) / run));
  return Math.round(fraction * Math.max(0, count - 1));
}

function setEffortVisual(slider, levels, index) {
  const fraction = levels.length > 1 ? index / (levels.length - 1) : 0;
  slider.style.setProperty("--effort-fraction", String(fraction));
  slider.setAttribute("aria-valuenow", String(index));
  slider.setAttribute("aria-valuetext", reasoningLabel(levels[index]));
  const stops = slider.querySelectorAll(".model-menu-stop");
  stops.forEach((stop, i) => stop.classList.toggle("filled", i <= index));
  const title = modelMenu.querySelector(".model-menu-effort");
  if (title) title.textContent = reasoningLabel(levels[index]);
  modelChipSuffix.textContent = reasoningLabel(levels[index]);
  modelChipSuffix.hidden = false;
}

let lastRememberedPicker = null;

function rememberPicker(value) {
  const json = JSON.stringify(value);
  if (json === lastRememberedPicker) return;
  lastRememberedPicker = json;
  try {
    localStorage.setItem("space.composer.picker", json);
  } catch {

  }
}

function positionModelMenu() {
  if (modelMenu.hidden) return;
  const rect = composerEl.getBoundingClientRect();
  const hero = document.documentElement.dataset.chatActive !== "1";
  const room = hero ? window.innerHeight - rect.bottom - 12 : rect.top - 12;
  modelMenu.style.maxHeight = `${Math.min(
    640,
    Math.round(window.innerHeight * 0.75),
    Math.max(120, room),
  )}px`;
}

function openModelMenu() {
  if (modelChip.disabled) return;
  ensureAllModels();
  modelMenu.hidden = false;
  renderPickers();
  positionModelMenu();
  modelChip.setAttribute("aria-expanded", "true");
  modelChip.classList.add("open");
}

function closeModelMenu() {
  modelMenu.hidden = true;
  modelChip.setAttribute("aria-expanded", "false");
  modelChip.classList.remove("open");
  state.effortDrag = null;
  state.modelMenuPage = "panel";
  state.modelQuery = "";
  state.modelMenuScroll = 0;
}

function toggleModelMenu() {
  if (modelMenu.hidden) openModelMenu();
  else closeModelMenu();
}

function syncPickersFromChat(chat) {
  const config = chat?.config || state.newChatConfig || null;
  if (!config) return;
  state.picker = configToPicker(config);
  renderPickers();
  if (state.picker.harness) ensureModels(state.picker.harness);
  renderHeader();
}

function maybeSyncPickerFromChat(chat) {
  if (state.configBusy || !chat?.config) return;
  const key = configKey(chat.config);
  if (key === state.syncedChatConfigKey) return;
  state.syncedChatConfigKey = key;
  syncPickersFromChat(chat);
}

function updateLocalChatConfig(chatId, config) {
  const chat = state.chats.find((c) => c && c.id === chatId);
  if (chat) chat.config = config;
  if (state.provisionalChat && state.provisionalChat.id === chatId) {
    state.provisionalChat.config = config;
  }
}

async function applyChatConfig(target) {
  const chatId = state.selectedChatId;
  if (!chatId) return;
  if (!state.connected || !state.rpc) {
    showComposerError("Not connected to your computer");
    revertPickers();
    return;
  }
  const params = { chatId, harness: target.harness };
  if (target.model != null) params.model = target.model;
  if (target.reasoning != null) params.reasoning = target.reasoning;
  state.configBusy = true;
  renderPickers();
  try {
    const result = await state.rpc.call("SetChatModel", params);
    if (state.rpc && !state.connected) throw new Error("Connection lost");
    if (state.selectedChatId !== chatId) return;
    const config = result?.config || target;
    updateLocalChatConfig(chatId, config);
    state.syncedChatConfigKey = configKey(config);
    state.picker = configToPicker(config);
    showComposerError("");
  } catch (err) {
    if (state.selectedChatId === chatId) {
      showComposerError(err?.message || "Could not update the model");
    }
  } finally {
    state.configBusy = false;
    if (state.selectedChatId === chatId) {
      if (!state.picker || !currentChat()?.config) revertPickers();
      renderPickers();
      renderHeader();
      renderChatList();
      updateComposerState();
      if (state.picker?.harness) ensureModels(state.picker.harness);
    }
  }
}

function revertPickers() {
  const chat = currentChat();
  const config = chat?.config || state.newChatConfig || null;
  state.picker = configToPicker(config);
  renderPickers();
}

async function chooseModelFor(harnessId, model) {
  if (state.configBusy || !harnessId || !model) return;
  const reasoning = defaultReasoning(reasoningLadderFor(harnessId, model));
  const target = { harness: harnessId, model, reasoning };
  if (!state.selectedChatId) {
    state.newChatPicked = true;
    state.newChatConfig = { ...(state.newChatConfig || {}), ...target };
    state.picker = target;
    renderPickers();
    renderHeader();
    return;
  }
  await applyChatConfig(target);
}

async function chooseReasoning(reasoning) {
  if (state.configBusy) return;
  const harnessId = state.picker?.harness;
  if (!harnessId) return;
  if (reasoning === (state.picker?.reasoning ?? null)) return;
  const target = { harness: harnessId, model: state.picker?.model ?? null, reasoning };
  if (!state.selectedChatId) {
    state.newChatPicked = true;
    state.newChatConfig = { ...(state.newChatConfig || {}), ...target };
    state.picker = target;
    renderPickers();
    renderHeader();
    return;
  }
  await applyChatConfig(target);
}

function recordHistory(chatId) {
  if (state.history[state.historyIndex] === chatId) return;
  state.history = state.history.slice(0, state.historyIndex + 1);
  state.history.push(chatId);
  state.historyIndex = state.history.length - 1;
  renderNavHistory();
}

function renderNavHistory() {
  navBackBtn.disabled = state.historyIndex <= 0;
  navForwardBtn.disabled = state.historyIndex >= state.history.length - 1;
}

function navigateHistory(delta) {
  const next = state.historyIndex + delta;
  if (next < 0 || next >= state.history.length) return;
  state.historyIndex = next;
  const chatId = state.history[next];
  if (chatId) openChat(chatId, { record: false });
  else startNewChat({ record: false });
  renderNavHistory();
}

function openChat(chatId, options = {}) {
  if (typeof chatId !== "string" || !chatId) return;
  const chat =
    state.chats.find((c) => c && c.id === chatId) ||
    (state.provisionalChat && state.provisionalChat.id === chatId ? state.provisionalChat : null);
  if (!chat) return;
  if (state.selectedChatId === chatId) return;
  if (options.record !== false) recordHistory(chatId);

  cancelChatStreams();
  state.selectedChatId = chatId;
  writeActiveChatId(chatId);
  state.chatSeen = state.chats.some((c) => c && c.id === chatId);
  state.transcriptLoaded = false;
  state.queue = [];

  state.contextUsage = null;
  renderContextRing();
  state.syncedChatConfigKey = configKey(chat.config);
  showComposerError("");
  clearComposerDraft();
  renderQueue();
  state.view.reset(chatId);
  syncPickersFromChat(chat);
  renderHeader();
  renderChatList();
  updateComposerState();
  if (state.connected) {
    subscribeChat(chatId);
    markSeen(chatId);
  }
}

function startNewChat(options = {}) {
  if (options.record !== false) recordHistory(null);

  try {
    state.composerSpaceId = localStorage.getItem("space.composer.project") || null;
    state.composerBranch = localStorage.getItem("space.composer.branch") || null;
  } catch {

  }
  cancelChatStreams();
  state.selectedChatId = null;
  writeActiveChatId(null);
  state.chatSeen = false;
  state.transcriptLoaded = false;
  state.provisionalChat = null;
  state.queue = [];
  state.contextUsage = null;
  renderContextRing();
  state.syncedChatConfigKey = null;
  showComposerError("");
  clearComposerDraft();
  renderQueue();
  state.view.reset(null);
  if (!state.newChatPicked && state.newChatConfig) {
    state.picker = configToPicker(state.newChatConfig);
  }
  renderPickers();
  if (state.picker?.harness) ensureModels(state.picker.harness);
  renderHeader();
  renderChatList();
  updateComposerState();
}

function onChatCreated(chatId, config, location = {}) {
  cancelChatStreams();
  state.selectedChatId = chatId;
  writeActiveChatId(chatId);
  state.chatSeen = false;
  state.transcriptLoaded = true;
  state.queue = [];
  state.syncedChatConfigKey = configKey(config);
  state.provisionalChat = {
    id: chatId,
    title: null,
    archived: false,
    deviceId: state.deviceId,
    spaceId: location.spaceId ?? null,
    branch: location.branch ?? null,
    config: {
      harness: config.harness,
      model: config.model,
      reasoning: config.reasoning,
    },
  };
  showComposerError("");
  renderQueue();
  state.view.reset(chatId);
  state.picker = configToPicker(config);
  renderPickers();
  renderHeader();
  renderChatList();
  updateComposerState();
  if (state.connected) subscribeChat(chatId);
}

function markSeen(chatId) {
  if (!state.rpc || !state.connected || !chatId) return;
  state.rpc.call("MarkSeen", { chatId }).catch(() => {});
}

function renderQueue() {
  const items = Array.isArray(state.queue) ? state.queue : [];
  const show = items.length > 0 && !!state.selectedChatId;
  queueEl.hidden = !show;
  clear(queueListEl);
  queueCountEl.textContent = String(items.length);
  if (!show) return;
  items.forEach((item, index) => {
    if (!item || typeof item !== "object") return;
    const row = el("li", "queue-row");
    row.append(el("span", "queue-index", String(index + 1)));
    const body = el("div", "queue-body");
    body.append(el("div", "queue-text", item.text || ""));
    const badges = el("div", "queue-badges");
    if (item.holdForTurnEnd) {
      badges.append(el("span", "queue-badge", "Held for turn end"));
    }
    if (item.deliveryGate && typeof item.deliveryGate.kind === "string") {
      const kind = item.deliveryGate.kind;
      badges.append(
        el(
          "span",
          "queue-badge",
          kind === "editing" ? "Being edited on another device" : "Needs review",
        ),
      );
    }
    if (Array.isArray(item.attachments) && item.attachments.length) {
      badges.append(
        el(
          "span",
          "queue-badge",
          `${item.attachments.length} attachment${item.attachments.length === 1 ? "" : "s"}`,
        ),
      );
    }
    if (badges.childNodes.length) body.append(badges);
    row.append(body);
    queueListEl.append(row);
  });
}

function showComposerError(message) {
  composerError.textContent = message || "";
  composerError.hidden = !message;
}

const UPLOAD_CHUNK_B64 = 680000;

const MAX_ATTACHMENT_BYTES = 32 * 1024 * 1024;

function readBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result || "");
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : "");
    };
    reader.onerror = () => reject(reader.error || new Error("Could not read the file"));
    reader.readAsDataURL(file);
  });
}

async function stageAttachment(file, client) {
  const uploadId = (
    crypto.randomUUID?.() || `${Date.now()}-${Math.random().toString(16).slice(2)}`
  ).replace(/[^a-zA-Z0-9-]/g, "");
  const base64 = await readBase64(file);
  let seq = 0;
  for (let start = 0; ; start += UPLOAD_CHUNK_B64) {
    const data = base64.slice(start, start + UPLOAD_CHUNK_B64);
    await client.call("UploadChunk", { uploadId, seq, data });
    seq += 1;
    if (start + UPLOAD_CHUNK_B64 >= base64.length) break;
  }
  return { uploadId, fileName: file.name };
}

function clearComposerDraft() {
  state.composerEpoch += 1;
  state.attachments = [];
  composerInput.value = "";
  renderAttachments();
  autoGrow();
}

function renderAttachments() {
  clear(attachmentStrip);
  attachmentStrip.hidden = state.attachments.length === 0;
  state.attachments.forEach((attachment, index) => {
    const chip = el("span", "attachment-chip");
    chip.append(el("span", "attachment-name", attachment.fileName));
    const remove = el("button", "attachment-remove", "\u00d7");
    remove.type = "button";
    remove.setAttribute("aria-label", `Remove ${attachment.fileName}`);
    remove.addEventListener("click", () => {
      state.attachments.splice(index, 1);
      renderAttachments();
      updateComposerState();
    });
    chip.append(remove);
    attachmentStrip.append(chip);
  });
}

async function onFilesPicked(event) {
  const files = [...(event.target.files || [])];
  event.target.value = "";
  if (!files.length) return;
  if (!state.connected || !state.rpc) {
    showComposerError("Not connected to your computer");
    return;
  }
  const client = state.rpc;
  const epoch = state.composerEpoch;
  state.uploading += files.length;
  updateComposerState();
  for (const file of files) {
    if (file.size > MAX_ATTACHMENT_BYTES) {
      showComposerError(`${file.name} is larger than 32 MB`);
      state.uploading -= 1;
      updateComposerState();
      continue;
    }
    try {
      const staged = await stageAttachment(file, client);
      if (state.rpc !== client || state.composerEpoch !== epoch) return;
      state.attachments.push(staged);
      renderAttachments();
    } catch (err) {
      if (state.rpc === client) {
        showComposerError(err?.message || "Could not add the attachment");
      }
    } finally {
      state.uploading -= 1;
      updateComposerState();
    }
  }
}

const COMPOSER_MIN_HEIGHT = 56;
const COMPOSER_MAX_HEIGHT = 240;
const COMPOSER_COMPACT_VIEWPORT = 140;
const COLLAPSE_HYSTERESIS = 32;

const measureEl = el("span", "composer-measure");
document.body.append(measureEl);

function textWidth() {
  measureEl.style.font = getComputedStyle(composerInput).font;
  let widest = 0;
  for (const line of composerInput.value.split("\n")) {
    measureEl.textContent = line || " ";
    widest = Math.max(widest, measureEl.getBoundingClientRect().width);
  }
  return widest;
}

function compactCapacity() {
  const pill = composerPill.clientWidth || 0;
  const chip = modelChip.offsetWidth || 0;

  return Math.max(60, pill - chip - 28 - 28 - 40 - 16);
}

function updateComposerMode() {
  const hasNewline = composerInput.value.includes("\n");
  const width = textWidth();
  const capacity = compactCapacity();
  let expanded = state.composerExpanded;
  const shortViewport =
    window.innerHeight > 0 &&
    window.innerHeight < COMPOSER_COMPACT_VIEWPORT;
  if (shortViewport) {
    expanded = false;
  } else if (!state.selectedChatId || hasNewline) {
    expanded = true;
  } else if (expanded) {
    expanded = !(width < capacity - COLLAPSE_HYSTERESIS);
  } else {
    expanded = width > capacity;
  }
  state.composerExpanded = expanded;
  composerPill.classList.toggle("compact", !expanded);
}

function contentHeight() {
  const style = getComputedStyle(composerInput);
  for (const prop of [
    "fontFamily",
    "fontSize",
    "fontWeight",
    "lineHeight",
    "letterSpacing",
    "wordSpacing",
    "textTransform",
    "textAlign",
    "textIndent",
    "wordBreak",
    "overflowWrap",
    "tabSize",
    "paddingLeft",
    "paddingRight",
    "borderLeftWidth",
    "borderRightWidth",
    "boxSizing",
  ]) {
    caretMirror.style[prop] = style[prop];
  }
  caretMirror.style.width = `${composerInput.clientWidth}px`;

  caretMirror.textContent = `${composerInput.value}\u200b`;
  const height = caretMirror.offsetHeight;
  caretMirror.textContent = "";
  return height;
}

function composerMaxHeight() {
  const ratio = document.documentElement.dataset.chatActive !== "1" ? 0.7 : 0.65;
  const viewport = window.innerHeight || document.documentElement.clientHeight || 0;
  return Math.max(
    COMPOSER_MIN_HEIGHT,
    Math.min(COMPOSER_MAX_HEIGHT, Math.round(viewport * ratio) - 72),
  );
}

function autoGrow() {
  updateComposerMode();
  if (composerPill.classList.contains("compact")) {
    composerInput.style.height = "";
    composerInput.style.overflowY = "hidden";
  } else {
    const maxHeight = composerMaxHeight();
    const height = Math.min(
      Math.max(contentHeight(), COMPOSER_MIN_HEIGHT),
      maxHeight,
    );
    composerInput.style.height = `${height}px`;
    composerInput.style.overflowY = height >= maxHeight ? "auto" : "hidden";

    if (height < maxHeight) composerInput.scrollTop = 0;
  }
  placeCaret();
}

const caretMirror = el("div", "composer-mirror");
document.body.append(caretMirror);

let caretTypingTimer = null;

function markCaretTyping() {
  composerCaret.classList.add("typing");
  if (caretTypingTimer !== null) clearTimeout(caretTypingTimer);
  caretTypingTimer = setTimeout(() => {
    caretTypingTimer = null;
    composerCaret.classList.remove("typing");
  }, 600);
}

function placeCaret() {
  const focused = document.activeElement === composerInput;
  const pos = composerInput.selectionStart;
  if (!focused || pos !== composerInput.selectionEnd) {
    composerCaret.hidden = true;
    return;
  }
  const style = getComputedStyle(composerInput);
  for (const prop of [
    "fontFamily",
    "fontSize",
    "fontWeight",
    "lineHeight",
    "letterSpacing",
    "wordSpacing",
    "textTransform",
    "textAlign",
    "textIndent",
    "wordBreak",
    "overflowWrap",
    "tabSize",
    "paddingLeft",
    "paddingRight",
    "borderLeftWidth",
    "borderRightWidth",
    "boxSizing",
  ]) {
    caretMirror.style[prop] = style[prop];
  }
  caretMirror.style.width = `${composerInput.clientWidth}px`;
  caretMirror.textContent = composerInput.value.slice(0, pos);
  const anchor = el("span", null, "\u200b");
  caretMirror.append(anchor);
  const x = anchor.offsetLeft - composerInput.scrollLeft;
  const y = anchor.offsetTop - composerInput.scrollTop;
  const glyphHeight = anchor.getBoundingClientRect().height;
  caretMirror.textContent = "";
  const lineHeight = parseFloat(style.lineHeight) || 22.75;
  const caretHeight = glyphHeight > 0 ? Math.min(lineHeight, glyphHeight) : lineHeight * 0.75;
  composerCaret.style.left = `${composerInput.offsetLeft + x}px`;
  composerCaret.style.top = `${composerInput.offsetTop + y}px`;
  composerCaret.style.height = `${caretHeight}px`;
  composerCaret.hidden = false;
}

function updateComposerState() {
  updateComposerMode();
  const hasText = composerInput.value.trim().length > 0;
  sendBtn.disabled = state.sending || state.uploading > 0 || !state.connected || !hasText;
  const running = !!state.selectedChatId && isChatRunning(state.selectedChatId);
  syncWorkingRow();
  stopBtn.hidden = !(running && state.connected);
  stopBtn.disabled = state.sending;

  sendBtn.hidden = !stopBtn.hidden;
}

let workingTimer = null;

function syncWorkingRow() {
  const running = !!state.selectedChatId && isChatRunning(state.selectedChatId);
  const show = running && state.connected;
  workingRow.hidden = !show;
  if (show) {
    if (
      workingRow.parentElement !== transcriptInner ||
      transcriptInner.lastElementChild !== workingRow
    ) {
      transcriptInner.append(workingRow);
    }
    const session = state.sessions.get(state.selectedChatId);
    const started = parseMs(session?.startedAt);
    const elapsed = started ? Math.max(0, Math.floor((Date.now() - started) / 1000)) : 0;
    const base = session?.status === "awaitingInput" ? "Waiting for input" : "Working";
    workingLabel.textContent = elapsed > 0 ? `${base}\u2026 ${formatElapsed(elapsed)}` : `${base}\u2026`;
    if (!workingTimer) workingTimer = setInterval(syncWorkingRow, 1000);
  } else if (workingTimer) {
    clearInterval(workingTimer);
    workingTimer = null;
  }
}

function effectiveNewChatConfig() {
  const picker = state.picker || {};
  const fallback = state.newChatConfig || {};
  return {
    harness: picker.harness ?? fallback.harness ?? null,
    model: picker.model ?? fallback.model ?? null,
    reasoning: picker.reasoning ?? fallback.reasoning ?? null,
  };
}

async function submitMessage() {
  if (state.sending) return;
  const text = composerInput.value.trim();
  if (!text) return;
  if (!state.connected || !state.rpc) {
    showComposerError("Not connected to your computer");
    return;
  }
  showComposerError("");
  state.sending = true;
  updateComposerState();
  const client = state.rpc;
  try {
    let chatId = state.selectedChatId;
    if (!chatId) {
      const target = effectiveNewChatConfig();
      const params = {};
      if (target.harness) params.harness = target.harness;
      if (target.model) params.model = target.model;
      if (target.reasoning) params.reasoning = target.reasoning;
      const spaceId = state.composerSpaceId;
      const branch = resolvedComposerBranch();
      if (spaceId) params.spaceId = spaceId;
      if (branch) params.branch = branch;
      const created = await client.call("CreateChat", params);
      if (state.rpc !== client) return;
      chatId = created?.chatId;
      if (!chatId) throw new Error("Could not start a new chat");
      onChatCreated(chatId, target, { spaceId, branch });
    }
    const params = { chatId, text };
    if (state.attachments.length) {
      params.attachments = state.attachments.map(({ uploadId, fileName }) => ({
        uploadId,
        fileName,
      }));
    }
    await client.call("SendMessage", params);
    if (state.rpc !== client) return;
    clearComposerDraft();
  } catch (err) {
    if (state.rpc === client) {
      showComposerError(err?.message || "Could not send the message");
    }
  } finally {
    state.sending = false;
    updateComposerState();
  }
}

async function interruptRun() {
  const chatId = state.selectedChatId;
  if (!chatId || !state.connected || !state.rpc) return;
  showComposerError("");
  stopBtn.disabled = true;
  try {
    await state.rpc.call("Interrupt", { chatId });
  } catch (err) {
    showComposerError(err?.message || "Could not stop the run");
  } finally {
    updateComposerState();
  }
}

function sidebarIsOpen() {
  return !home.classList.contains("sidebar-hidden");
}

function openSidebar() {
  syncSidebarTweenDuration();
  document.documentElement.classList.remove("sidebar-hidden");
  home.classList.remove("sidebar-hidden");
  writeSidebarOpen(true);
  syncSidebarToggle();
}

function closeSidebar() {
  syncSidebarTweenDuration();
  document.documentElement.classList.add("sidebar-hidden");
  home.classList.add("sidebar-hidden");
  closeSideMenus();
  writeSidebarOpen(false);
  syncSidebarToggle();
}

async function pingOnce() {
  const rpc = state.rpc;
  if (!rpc || !state.connected || state.pingInFlight) return;
  state.pingInFlight = true;
  try {
    if (state.lastRtt == null) {
      const t0 = performance.now();
      await rpc.call("EngineInfo", {});
      state.lastRtt = clampMs(performance.now() - t0);
      if (state.rpc === rpc && state.connected) {
        await rpc.call("ReportLatency", { ms: state.lastRtt });
      }
    } else {
      const t0 = performance.now();
      await rpc.call("ReportLatency", { ms: clampMs(state.lastRtt) });
      state.lastRtt = clampMs(performance.now() - t0);
    }
  } catch {

  } finally {
    state.pingInFlight = false;
  }
}

function startPing() {
  stopPing();
  state.lastRtt = null;
  pingOnce();
  state.pingTimer = setInterval(() => {
    if (!document.hidden) pingOnce();
  }, PING_INTERVAL_MS);
}

function stopPing() {
  if (state.pingTimer !== null) {
    clearInterval(state.pingTimer);
    state.pingTimer = null;
  }
}

function closeSideMenus() {
  closeShowSubmenu();
  sidebarMenu.hidden = true;
  sidebarMenuBtn.setAttribute("aria-expanded", "false");
  spaceFilterMenu.hidden = true;
  spaceFilterBtn.setAttribute("aria-expanded", "false");
  accountMenu.hidden = true;
  accountBtn.setAttribute("aria-expanded", "false");
}

newChatBtn.addEventListener("click", () => {
  closeSideMenus();
  startNewChat();
});
newChatTopBtn.addEventListener("click", () => {
  startNewChat();
});
unpairBtn.addEventListener("click", () => {
  closeSideMenus();
  unpair();
});

sidebarMenuBtn.addEventListener("click", (event) => {
  event.stopPropagation();
  const open = sidebarMenu.hidden;
  closeSideMenus();
  sidebarMenu.hidden = !open;
  sidebarMenuBtn.setAttribute("aria-expanded", String(open));
});

function toggleSpaceFilterMenu() {
  const open = spaceFilterMenu.hidden;
  closeSideMenus();
  if (open) {
    state.spaceMenuQuery = "";
    state.spaceMenuActive = 0;
    spaceFilterSearch.value = "";
    renderSpaceMenuRows();
    spaceFilterMenu.hidden = false;
    spaceFilterBtn.setAttribute("aria-expanded", "true");
    spaceFilterSearch.focus();
  }
}

spaceFilterBtn.addEventListener("click", (event) => {
  event.stopPropagation();
  toggleSpaceFilterMenu();
});
heroSpaceBtn.addEventListener("click", () => toggleComposerSpaceMenu());
heroBranchBtn.addEventListener("click", () => {

  if (!state.selectedChatId) openBranchMenu();
});

spaceFilterSearch.addEventListener("input", () => {
  state.spaceMenuQuery = spaceFilterSearch.value;
  state.spaceMenuActive = 0;
  renderSpaceMenuRows();
});

spaceFilterMenu.addEventListener("keydown", (event) => {
  if (event.key === "Escape") {
    event.preventDefault();
    closeSideMenus();
    spaceFilterBtn.focus();
  } else if (event.key === "ArrowDown" || (event.ctrlKey && event.key.toLowerCase() === "n")) {
    event.preventDefault();
    stepSpaceMenu(1);
  } else if (event.key === "ArrowUp" || (event.ctrlKey && event.key.toLowerCase() === "p")) {
    event.preventDefault();
    stepSpaceMenu(-1);
  } else if (event.key === "Enter") {
    event.preventDefault();
    const rows = filteredSpaceRows();
    if (state.spaceMenuActive >= 0 && state.spaceMenuActive < rows.length) {
      activateSpaceRow(rows[state.spaceMenuActive].id);
    } else {
      closeSideMenus();
    }
  }
});

spaceFilterMenu.addEventListener("click", (event) => {
  const target = event.target instanceof Element ? event.target : null;
  if (!target) return;
  const row = target.closest("#space-filter-list .spaces-filter-row");
  if (row) {
    activateSpaceRow(row.dataset.spaceId || "all");
  }
});

composerSpaceMenu.addEventListener("click", (event) => {
  if (state.selectedChatId) return;
  const row = event.target instanceof Element ? event.target.closest(".composer-space-row") : null;
  if (!row) return;
  state.composerSpaceId = row.dataset.spaceId || null;
  const picked = state.spaces.find((s) => s && s.id === state.composerSpaceId);
  state.composerSpaceName = picked ? spaceDisplayName(picked) : null;
  try { localStorage.setItem("space.composer.projectName", state.composerSpaceName || ""); } catch {   }
  state.composerBranch = null;
  prefetchBranches(state.composerSpaceId);
  ensureDefaultBranch(state.composerSpaceId);
  try { localStorage.setItem("space.composer.project", state.composerSpaceId || ""); } catch {   }
  composerSpaceMenu.hidden = true;
  heroSpaceBtn.setAttribute("aria-expanded", "false");
  renderComposerSpace();
});

composerBranchMenu.addEventListener("click", (event) => {
  if (state.selectedChatId) return;
  const row = event.target instanceof Element ? event.target.closest(".composer-space-row") : null;
  if (!row) return;
  state.composerBranch = row.dataset.branch || null;
  try { localStorage.setItem("space.composer.branch", state.composerBranch || ""); } catch {   }
  composerBranchMenu.hidden = true;
  renderBranchMenu(state.composerSpaceId);
  renderComposerSpace();
});

document.addEventListener("mousedown", (event) => {
  const target = event.target;
  if (!(target instanceof Node)) return;
  if (
    !composerSpaceMenu.hidden &&
    !composerSpaceMenu.contains(target) &&
    !heroSpaceBtn.contains(target)
  ) {
    composerSpaceMenu.hidden = true;
    heroSpaceBtn.setAttribute("aria-expanded", "false");
  }
  if (
    !composerBranchMenu.hidden &&
    !composerBranchMenu.contains(target) &&
    !heroBranchBtn.contains(target)
  ) {
    composerBranchMenu.hidden = true;
  }
});

accountBtn.addEventListener("click", (event) => {
  event.stopPropagation();
  const open = accountMenu.hidden;
  closeSideMenus();
  accountMenu.hidden = !open;
  accountBtn.setAttribute("aria-expanded", String(open));
});

sessionsToggle.addEventListener("click", () => {
  const open = sessionsSection.dataset.open !== "false";
  sessionsSection.dataset.open = String(!open);
  sessionsToggle.setAttribute("aria-expanded", String(!open));
  refreshSessionsCount();
});

navBackBtn.addEventListener("click", () => navigateHistory(-1));
navForwardBtn.addEventListener("click", () => navigateHistory(1));

function syncSidebarToggle() {
  const open = sidebarIsOpen();
  sidebarToggleBtn.setAttribute("aria-label", open ? "Hide sidebar" : "Show sidebar");
  sidebarToggleBtn.setAttribute("aria-expanded", String(open));
}

sidebarToggleBtn.addEventListener("click", () => {
  if (sidebarIsOpen()) closeSidebar();
  else openSidebar();
});
syncSidebarToggle();

const SIDEBAR_MIN = 242;
const SIDEBAR_MAX = 400;
const SIDEBAR_DEFAULT = 256;
const SIDEBAR_WIDTH_KEY = "space.sidebar.width";

function savedSidebarWidth() {

  let value = NaN;
  try {
    const cookie = document.cookie
      .split("; ")
      .find((part) => part.startsWith("space_sidebar_width="));
    const raw = cookie ? cookie.split("=")[1] : localStorage.getItem(SIDEBAR_WIDTH_KEY);
    value = Number(raw);
  } catch {
    value = NaN;
  }
  if (Number.isFinite(value) && value > 0) {
    return Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, value));
  }
  return SIDEBAR_DEFAULT;
}

function setSidebarWidth(width) {
  home.style.setProperty("--sidebar-width", `${width}px`);
}

setSidebarWidth(savedSidebarWidth());

function syncSidebarTweenDuration() {
  const scale = Math.min(4 / 3, Math.max(1, Math.sqrt(savedSidebarWidth() / SIDEBAR_DEFAULT)));
  sidebar.style.setProperty("--sidebar-tween-duration", `${Math.round(180 * scale)}ms`);
}
syncSidebarTweenDuration();

requestAnimationFrame(() => {
  sidebar.classList.add("sidebar-ready");
});

const RESIZE_EDGE_NUDGE = 5;
const RESIZE_EDGE_BOUNCE_MS = 220;
const RESIZE_EDGE_BOUNCE_OUT_FRACTION = 0.32;

function smoothstep(t) {
  t = Math.max(0, Math.min(1, t));
  return t * t * (3 - 2 * t);
}

function resizeBounceOffset(edge, raw) {
  raw = Math.max(0, Math.min(1, raw));
  const out = RESIZE_EDGE_BOUNCE_OUT_FRACTION;
  const magnitude =
    (raw < out ? smoothstep(raw / out) : 1 - smoothstep((raw - out) / (1 - out))) *
    RESIZE_EDGE_NUDGE;
  return edge === "min" ? -magnitude : magnitude;
}

let sidebarBaseWidth = savedSidebarWidth();
let sidebarDrag = null;
let sidebarLatchedEdge = null;
let sidebarEdgeBounce = null;
let sidebarBounceFrame = null;

function paintSidebarWidth() {
  let width = sidebarBaseWidth;
  if (sidebarEdgeBounce) {
    const progress = (performance.now() - sidebarEdgeBounce.started) / RESIZE_EDGE_BOUNCE_MS;
    if (progress >= 1) {
      sidebarEdgeBounce = null;
    } else {
      width += resizeBounceOffset(sidebarEdgeBounce.edge, progress);
    }
  }
  setSidebarWidth(width);
  sidebarBounceFrame = sidebarEdgeBounce ? requestAnimationFrame(paintSidebarWidth) : null;
}

function scheduleSidebarPaint() {
  if (sidebarBounceFrame === null) paintSidebarWidth();
}

sidebarResize.addEventListener("pointerdown", (event) => {
  if (event.button !== 0 || home.classList.contains("sidebar-hidden")) return;
  sidebarDrag = {
    startX: event.clientX,
    startWidth: sidebar.getBoundingClientRect().width,
  };
  sidebarBaseWidth = sidebarDrag.startWidth;
  sidebarLatchedEdge = null;
  sidebarEdgeBounce = null;
  sidebarResize.setPointerCapture(event.pointerId);
  home.classList.add("sidebar-resizing");
  event.preventDefault();
});
sidebarResize.addEventListener("pointermove", (event) => {
  if (!sidebarDrag) return;
  const requested = sidebarDrag.startWidth + (event.clientX - sidebarDrag.startX);
  const edge = requested <= SIDEBAR_MIN ? "min" : requested >= SIDEBAR_MAX ? "max" : null;
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (edge && edge !== sidebarLatchedEdge && !reducedMotion) {
    sidebarEdgeBounce = { edge, started: performance.now() };
  }
  sidebarLatchedEdge = edge;
  sidebarBaseWidth = Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, requested));
  scheduleSidebarPaint();
});
const endSidebarDrag = () => {
  if (!sidebarDrag) return;
  sidebarDrag = null;
  sidebarLatchedEdge = null;
  sidebarEdgeBounce = null;
  setSidebarWidth(sidebarBaseWidth);
  home.classList.remove("sidebar-resizing");
  const rounded = Math.round(sidebarBaseWidth);
  try {
    localStorage.setItem(SIDEBAR_WIDTH_KEY, String(rounded));
  } catch {

  }

  document.cookie = `space_sidebar_width=${rounded}; path=/; max-age=31536000; SameSite=Lax`;
};
sidebarResize.addEventListener("pointerup", endSidebarDrag);
sidebarResize.addEventListener("pointercancel", endSidebarDrag);

document.addEventListener("mousedown", (event) => {
  const target = event.target;
  if (!(target instanceof Node)) return;
  if (
    !sidebarMenu.contains(target) &&
    !sidebarSubmenu.contains(target) &&
    !sidebarMenuBtn.contains(target) &&
    !spaceFilterMenu.contains(target) &&
    !spaceFilterBtn.contains(target) &&
    !accountMenu.contains(target) &&
    !accountBtn.contains(target)
  ) {
    closeSideMenus();
  }
});

chatList.addEventListener("click", (event) => {
  const target = event.target instanceof Element ? event.target.closest(".chat-row") : null;
  if (!target) return;
  openChat(target.dataset.chatId);
});

modelChip.addEventListener("click", () => toggleModelMenu());

const pickerLocked = () => state.configBusy || !state.connected;

modelMenu.addEventListener("click", (event) => {
  const target = event.target instanceof Element ? event.target : null;
  if (!target) return;
  const star = target.closest(".model-menu-star");
  if (star) {
    if (!pickerLocked()) {
      toggleModelFavorite(star.dataset.harness, star.dataset.model);
      fillModelList();
    }
    return;
  }
  const control = target.closest("[data-action]");
  if (!control || pickerLocked()) return;
  const action = control.dataset.action;
  if (action === "models") {
    state.modelMenuPage = "models";
    state.modelMenuScroll = 0;
    renderPickers();
    ensureAllModels();
  } else if (action === "panel") {
    state.modelMenuPage = "panel";
    renderPickers();
  } else if (action === "group") {
    state.modelMenuGroup = control.dataset.group;
    scrollModelListToGroup(Number(control.dataset.start) || 0);
  } else if (action === "model") {
    closeModelMenu();
    chooseModelFor(control.dataset.harness, control.dataset.model).catch((err) =>
      console.error(err),
    );
  }
});

modelMenu.addEventListener("input", (event) => {
  const target = event.target;
  if (
    !(target instanceof HTMLInputElement) ||
    !target.classList.contains("model-menu-search-input")
  ) {
    return;
  }
  state.modelQuery = target.value;
  state.modelMenuScroll = 0;
  fillModelList();
});

modelMenu.addEventListener(
  "scroll",
  (event) => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    if (target.classList.contains("model-menu-list-host")) {
      state.modelMenuScroll = target.scrollTop;
      syncGroupTabsFromScroll(target);
    } else if (target.classList.contains("model-menu-strip")) {
      updateStripFades(target);
    }
  },
  true,
);

modelMenu.addEventListener("pointerdown", (event) => {
  const slider =
    event.target instanceof Element ? event.target.closest(".model-menu-slider") : null;
  if (!slider || pickerLocked() || state.modelMenuLevels.length === 0) return;
  event.preventDefault();
  const index = effortIndexAt(event.clientX, slider, state.modelMenuLevels.length);
  state.effortDrag = {
    pointerId: event.pointerId,
    slider,
    levels: state.modelMenuLevels,
    index,
  };
  try {
    slider.setPointerCapture(event.pointerId);
  } catch {

  }
  setEffortVisual(slider, state.modelMenuLevels, index);
});

modelMenu.addEventListener("pointermove", (event) => {
  const drag = state.effortDrag;
  if (!drag || drag.pointerId !== event.pointerId || !drag.slider.isConnected) return;
  const index = effortIndexAt(event.clientX, drag.slider, drag.levels.length);
  if (index === drag.index) return;
  drag.index = index;
  setEffortVisual(drag.slider, drag.levels, index);
});

function finishEffortDrag(event, commit) {
  const drag = state.effortDrag;
  if (!drag || drag.pointerId !== event.pointerId) return;
  state.effortDrag = null;
  try {
    drag.slider.releasePointerCapture(event.pointerId);
  } catch {

  }
  const level = drag.levels[drag.index];
  if (commit && level && level !== state.modelMenuReasoning) {
    chooseReasoning(level).catch((err) => console.error(err));
  } else if (!commit) {
    renderPickers();
  }
}
modelMenu.addEventListener("pointerup", (event) => finishEffortDrag(event, true));
modelMenu.addEventListener("pointercancel", (event) => finishEffortDrag(event, false));

modelMenu.addEventListener("keydown", (event) => {
  const target = event.target instanceof Element ? event.target : null;
  if (!target || pickerLocked()) return;
  if (target.closest(".model-menu-slider") && state.modelMenuLevels.length) {
    const levels = state.modelMenuLevels;
    let next = Math.max(0, levels.indexOf(state.modelMenuReasoning));
    if (event.key === "ArrowLeft" || event.key === "ArrowDown") next = Math.max(0, next - 1);
    else if (event.key === "ArrowRight" || event.key === "ArrowUp") {
      next = Math.min(levels.length - 1, next + 1);
    } else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = levels.length - 1;
    else return;
    event.preventDefault();
    event.stopPropagation();
    chooseReasoning(levels[next]).catch((err) => console.error(err));
    return;
  }
  const row = target.closest(".model-menu-model-row");
  if (row && (event.key === "Enter" || event.key === " ")) {
    event.preventDefault();
    closeModelMenu();
    chooseModelFor(row.dataset.harness, row.dataset.model).catch((err) =>
      console.error(err),
    );
  }
});

document.addEventListener("mousedown", (event) => {
  if (modelMenu.hidden) return;
  const target = event.target;
  if (target instanceof Node && (modelMenu.contains(target) || modelChip.contains(target))) {
    return;
  }
  closeModelMenu();
});

attachBtn.addEventListener("click", () => attachInput.click());
attachInput.addEventListener("change", (event) => {
  onFilesPicked(event).catch((err) => console.error(err));
});

composerPill.addEventListener("click", (event) => {
  const target = event.target instanceof Element ? event.target : null;
  if (!target || target.closest("button, input")) return;
  composerInput.focus();
  placeCaret();
});

composerEl.addEventListener("submit", (event) => {
  event.preventDefault();
  submitMessage();
});

composerInput.addEventListener("input", () => {
  markCaretTyping();
  autoGrow();
  updateComposerState();
});

composerInput.addEventListener("keydown", (event) => {
  if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
  event.preventDefault();
  submitMessage();
});

for (const event of ["keyup", "click", "select", "scroll", "focus"]) {
  composerInput.addEventListener(event, () => placeCaret());
}

composerInput.addEventListener("blur", () => {
  composerCaret.hidden = true;
  composerCaret.classList.remove("typing");
  if (caretTypingTimer !== null) {
    clearTimeout(caretTypingTimer);
    caretTypingTimer = null;
  }
});
document.addEventListener("selectionchange", () => {
  if (document.activeElement === composerInput) placeCaret();
});

stopBtn.addEventListener("click", () => {
  interruptRun();
});

document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  if (!modelMenu.hidden) {
    if (state.modelMenuPage === "models") {
      state.modelMenuPage = "panel";
      renderPickers();
      return;
    }
    closeModelMenu();
  }
  closeSideMenus();
});

document.addEventListener("visibilitychange", () => {
  if (!document.hidden && state.connected) pingOnce();
});

window.addEventListener("resize", () => {
  positionModelMenu();
  autoGrow();
});

function syncComposerClearance() {
  if (!bottomEl) return;
  const height = bottomEl.offsetHeight;
  document.documentElement.style.setProperty(
    "--composer-clearance",
    `${Math.max(120, height - 20)}px`,
  );
  if (!mainEl) return;
  mainEl.style.setProperty("--composer-dock-height", `${height}px`);
}
if (bottomEl && "ResizeObserver" in window) {
  const composerObserver = new ResizeObserver(syncComposerClearance);
  composerObserver.observe(bottomEl);
}

const bootNode = document.getElementById("boot-data");
let bootData = null;
try {
  bootData = JSON.parse(bootNode?.content?.textContent?.trim() || "null");
} catch {
  bootData = null;
}

(function buildWorkingSpinner() {
  const tints = ["#B6D3EF", "#EDB185", "#F888A0"];
  const side = 3;
  const center = (side - 1) / 2;
  const max = side - 1 + center;
  for (let row = 0; row < side; row++) {
    const line = el("span", "working-spinner-row");
    for (let col = 0; col < side; col++) {
      const cell = el("span", "working-cell");
      const distance = side - 1 - row + Math.abs(col - center);
      cell.style.background = tints[row];
      cell.style.animationDelay = `${(-(distance / (max + 1)) * 0.75).toFixed(3)}s`;
      line.append(cell);
    }
    workingSpinner.append(line);
  }
})();
const pairTitle = $("pair-title");
if (pairTitle && pairTitle.textContent) {
  accountName.textContent = pairTitle.textContent;
  accountAvatar.textContent = pairTitle.textContent.trim().charAt(0) || "S";
}

if (app.dataset.paired === "1") {
  bootHome();
}

window.addEventListener("focus", () => fetchInfo());
setInterval(() => fetchInfo(), 15000);

