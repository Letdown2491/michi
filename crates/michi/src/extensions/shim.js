// Michi's extension API: `browser` and `chrome` for an extension's pages and
// content scripts. Calls go to Michi as script messages and come back as
// promises; events arrive through a call Michi answers when it has some.
(() => {
"use strict";
const C = __MICHI_CONFIG__;
if (C.kind === "page" && (location.protocol !== C.scheme + ":" || location.host !== C.host)) return;
const handlers = globalThis.webkit && globalThis.webkit.messageHandlers;
const handler = handlers && handlers[C.channel];
if (!handler) return;
const send = handler.postMessage.bind(handler);

// WebKit has no idle callbacks; a timer stands in.
if (typeof globalThis.requestIdleCallback !== "function") {
  globalThis.requestIdleCallback = (callback, options) => setTimeout(() => {
    const start = Date.now();
    callback({ didTimeout: false, timeRemaining: () => Math.max(0, 50 - (Date.now() - start)) });
  }, 1);
  globalThis.cancelIdleCallback = (id) => clearTimeout(id);
}
const random = () => Array.from(crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16).padStart(8, "0")).join("");
const context = random();
const content = C.kind === "content";

// The "message" listeners this world adds to the window, so messages from
// extension frames reach them without the page's own listeners.
const messageListeners = new Set();
if (content) {
  const add = EventTarget.prototype.addEventListener;
  const remove = EventTarget.prototype.removeEventListener;
  window.addEventListener = function (type, listener, options) {
    if (type === "message" && listener) messageListeners.add(listener);
    return add.call(this, type, listener, options);
  };
  window.removeEventListener = function (type, listener, options) {
    if (type === "message") messageListeners.delete(listener);
    return remove.call(this, type, listener, options);
  };
}

const post = (call, args) => send(JSON.stringify({ t: C.token, c: context, call, args }));
const call = async (name, ...args) => {
  const reply = JSON.parse(await post(name, args));
  if (reply && Object.prototype.hasOwnProperty.call(reply, "err")) throw new Error(reply.err);
  return reply ? reply.ok === null ? undefined : reply.ok : undefined;
};

let lastError;
// An API function: returns a promise, or calls a callback given last.
const api = (name, prepare) => (...args) => {
  const callback = typeof args[args.length - 1] === "function" ? args.pop() : null;
  let promise;
  try {
    promise = Promise.resolve(prepare ? prepare(args) : args).then(a => call(name, ...a));
  } catch (error) {
    promise = Promise.reject(error);
  }
  if (!callback) return promise;
  promise.then(
    value => callback(value),
    error => {
      lastError = { message: error.message };
      try { callback(); } finally { lastError = undefined; }
    });
};
const constant = value => () => Promise.resolve(value);

const events = new Map();
// Michi sends a context only the events it listens for.
const listening = new Set();
const listen = (name) => {
  const wanted = /^storage\.\w+\.onChanged$/.test(name) ? "storage.onChanged" : name;
  if (listening.has(wanted)) return;
  listening.add(wanted);
  // After the script that added it, once `hello` exists.
  Promise.resolve().then(() => hello).then(() => call("listen", wanted)).catch(() => {});
};
const event = (name) => {
  const listeners = new Set();
  const target = {
    addListener(f) { listeners.add(f); if (name) listen(name); },
    removeListener(f) { listeners.delete(f); },
    hasListener(f) { return listeners.has(f); },
    hasListeners() { return listeners.size > 0; },
    listeners,
  };
  if (name) events.set(name, target);
  return target;
};
const fire = (name, args) => {
  const target = events.get(name);
  if (!target) return;
  for (const f of [...target.listeners]) {
    try { f(...args); } catch (error) { console.error(error); }
  }
};
const stub = () => event(null);

// Messages from other parts of the extension, and their answers.
const respond = (id, answer) => call("respond", Object.assign({ id }, answer)).catch(() => {});
const message = ({ id, msg, sender }) => {
  const listeners = [...events.get("runtime.onMessage").listeners];
  let answered = false, waiting = false;
  const answer = (result) => { if (answered) return; answered = true; respond(id, result); };
  const sendResponse = value => answer({ handled: true, value: value === undefined ? null : value });
  for (const f of listeners) {
    let result;
    try { result = f(msg, sender, sendResponse); } catch (error) { console.error(error); continue; }
    if (result === true) waiting = true;
    else if (result && typeof result.then === "function") {
      waiting = true;
      result.then(
        value => sendResponse(value),
        error => answer({ handled: true, error: String(error && error.message || error) }));
    }
  }
  if (!waiting) answer({ handled: false, listeners: listeners.length });
};

// Ports, for runtime.connect and tabs.connect.
const ports = new Map();
let portCount = 0;
const makePort = (id, name, sender) => {
  const port = {
    name, sender,
    onMessage: event(null),
    onDisconnect: event(null),
    error: null,
    postMessage(msg) {
      if (!ports.has(id)) throw new Error("Attempt to postMessage on disconnected port");
      call("portPost", { port: id, msg: msg === undefined ? null : msg }).catch(() => {});
    },
    disconnect() {
      if (!ports.delete(id)) return;
      call("portClose", { port: id }).catch(() => {});
    },
  };
  ports.set(id, port);
  return port;
};
const connect = (target, info) => {
  const id = context + ":" + (++portCount);
  const port = makePort(id, (info && info.name) || "", undefined);
  call("connect", { port: id, name: port.name, target }).catch(() => {});
  return port;
};

const dispatch = (e) => {
  switch (e.e) {
    case "event": {
      fire(e.name, e.args);
      if (e.name === "storage.onChanged") fire("storage." + e.args[1] + ".onChanged", [e.args[0]]);
      break;
    }
    case "message": message(e); break;
    case "exec": {
      // A script for this frame, which Michi can't reach from outside.
      if (e.main) {
        const script = document.createElement("script");
        script.textContent = e.code;
        (document.head || document.documentElement).appendChild(script);
        script.remove();
      } else {
        (0, eval)(e.code);
      }
      break;
    }
    case "frameMessage": {
      // A message between a frame Michi shows over the page and the page.
      // The frame is the extension's own page, so all of it hears; in the
      // page, only this world's listeners do: the page mustn't see it.
      const event = new MessageEvent("message", { data: e.data, origin: e.origin });
      if (!content) { window.dispatchEvent(event); break; }
      for (const f of [...messageListeners]) {
        try { typeof f === "function" ? f.call(window, event) : f.handleEvent(event); } catch (error) { console.error(error); }
      }
      if (typeof window.onmessage === "function") {
        try { window.onmessage(event); } catch (error) { console.error(error); }
      }
      break;
    }
    case "connect": fire("runtime.onConnect", [makePort(e.port, e.name, e.sender)]); break;
    case "port": {
      const port = ports.get(e.port);
      if (!port) break;
      for (const f of [...port.onMessage.listeners]) {
        try { f(e.msg, port); } catch (error) { console.error(error); }
      }
      break;
    }
    case "disconnect": {
      const port = ports.get(e.port);
      if (!port) break;
      ports.delete(e.port);
      if (e.error) port.error = { message: e.error };
      lastError = e.error ? { message: e.error } : undefined;
      try {
        for (const f of [...port.onDisconnect.listeners]) {
          try { f(port); } catch (error) { console.error(error); }
        }
      } finally { lastError = undefined; }
      break;
    }
  }
};

let frameId = 0;
let overlay = null;
const start = () => call("hello", { url: location.href, top: window === window.top, title: document.title })
  .then(info => {
    frameId = info.frameId;
    overlay = !!info.overlay;
    (async () => {
      for (;;) {
        let list;
        try { list = await call("poll"); } catch (error) {
          // Michi has let this context go, such as when it fell far behind.
          console.warn("Michi: this extension context no longer gets events:", error.message);
          return;
        }
        for (const e of list || []) {
          try { dispatch(e); } catch (error) { console.error(error); }
        }
      }
    })();
  })
  .catch(error => { console.warn("Michi: the extension couldn't connect here:", error.message); throw error; });
let hello = start();
addEventListener("pagehide", () => { post("bye", []).catch(() => {}); });
addEventListener("pageshow", (e) => {
  if (!e.persisted) return;
  hello = start();
  for (const name of listening) hello.then(() => call("listen", name)).catch(() => {});
});
const plain = (data) => data === undefined ? null : JSON.parse(JSON.stringify(data));

// A frame an extension puts in a page shows over the page instead, so the
// site's content security policy can't block it. Its page talks to the page
// through `window.parent`, which Michi carries.
if (!content && window === window.top) {
  const early = [];
  const selfPost = window.postMessage.bind(window);
  const parent = {
    postMessage(data, origin) {
      if (overlay === null) early.push(plain(data));
      else if (overlay) hello.then(() => call("frameReply", plain(data))).catch(() => {});
      else selfPost(data, origin || "*");
    },
  };
  try {
    Object.defineProperty(window, "parent", { configurable: true, get: () => overlay === false ? window : parent });
  } catch (error) {}
  hello.then(() => { for (const data of early.splice(0)) parent.postMessage(data, "*"); }, () => {});
}
if (content && window === window.top) {
  const prefix = C.scheme + "://" + C.host + "/";
  const frames = new Map();
  const byElement = new WeakMap();
  const setAttribute = Element.prototype.setAttribute;
  const src = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, "src");
  const contentWindow = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, "contentWindow");
  const queue = (frame, name, details) => {
    frame.chain = frame.chain.then(() => hello).then(() => call(name, details));
    return frame.chain;
  };
  // Every frame while one shows, so it follows the page as it scrolls;
  // otherwise once a second, and at once when the reader does something
  // that may show one. Not at all while the page is hidden.
  let watching = false, mode = null, timer = 0;
  const next = (any, shownAny) => {
    watching = any;
    mode = null;
    if (!any || document.hidden) return;
    if (shownAny) { mode = "frame"; requestAnimationFrame(watch); }
    else { mode = "timer"; timer = setTimeout(watch, 1000); }
  };
  const kick = () => {
    if (!watching || mode === "frame" || document.hidden) return;
    if (mode === "timer") clearTimeout(timer);
    mode = "frame";
    requestAnimationFrame(watch);
  };
  for (const type of ["focusin", "pointerdown", "keydown", "input", "scroll", "resize", "transitionend", "animationend", "visibilitychange"]) {
    EventTarget.prototype.addEventListener.call(window, type, kick, { capture: true, passive: true });
  }
  const watch = () => {
    let any = false, shownAny = false;
    for (const frame of frames.values()) {
      const element = frame.element;
      if (!element.isConnected) {
        if (frame.connected) {
          frames.delete(frame.id);
          byElement.delete(element);
          queue(frame, "frameClose", { id: frame.id }).catch(() => {});
        } else any = true;
        continue;
      }
      frame.connected = true;
      any = true;
      const r = element.getBoundingClientRect();
      const shown = r.width >= 1 && r.height >= 1 && element.checkVisibility({ opacityProperty: true, visibilityProperty: true });
      const state = shown ? [r.left, r.top, r.width, r.height].map(Math.round).join() : "";
      if (shown) shownAny = true;
      if (state !== frame.state) {
        frame.state = state;
        queue(frame, "frameRect", { id: frame.id, x: r.left, y: r.top, width: r.width, height: r.height, shown }).catch(() => {});
      }
    }
    next(any, shownAny);
  };
  const adopt = (element, url) => {
    let frame = byElement.get(element);
    if (frame) {
      if (frame.url !== url) { frame.url = url; queue(frame, "frameOpen", { id: frame.id, url }).catch(() => {}); }
      return;
    }
    frame = { id: random(), element, url, state: null, connected: false, chain: Promise.resolve() };
    byElement.set(element, frame);
    frames.set(frame.id, frame);
    queue(frame, "frameOpen", { id: frame.id, url }).catch(() => {
      // Michi couldn't show it, so it loads in the page after all.
      frames.delete(frame.id);
      byElement.delete(element);
      setAttribute.call(element, "src", url);
    });
    if (!watching) { watching = true; mode = null; kick(); }
  };
  const ours = (element, value) => element instanceof HTMLIFrameElement && String(value).startsWith(prefix);
  Element.prototype.setAttribute = function (name, value) {
    if (String(name).toLowerCase() === "src" && ours(this, value)) return adopt(this, String(value));
    return setAttribute.call(this, name, value);
  };
  Object.defineProperty(HTMLIFrameElement.prototype, "src", {
    configurable: true,
    enumerable: true,
    get() { const frame = byElement.get(this); return frame ? frame.url : src.get.call(this); },
    set(value) { if (ours(this, value)) adopt(this, String(value)); else src.set.call(this, value); },
  });
  Object.defineProperty(HTMLIFrameElement.prototype, "contentWindow", {
    configurable: true,
    enumerable: true,
    get() {
      const frame = byElement.get(this);
      if (!frame) return contentWindow.get.call(this);
      return frame.window || (frame.window = {
        postMessage: (data) => { queue(frame, "framePost", { id: frame.id, data: plain(data) }).catch(() => {}); },
      });
    },
  });
}
if (!content) {
  addEventListener("load", () => {
    call("loaded").catch(() => {});
    if (window === window.top) {
      const report = () => {
        const d = document.documentElement, b = document.body || d;
        call("size", { width: Math.max(d.scrollWidth, b.scrollWidth), height: Math.max(d.scrollHeight, b.scrollHeight) }).catch(() => {});
      };
      report();
      new ResizeObserver(report).observe(document.documentElement);
    }
  });
  const close = window.close.bind(window);
  window.close = () => { call("closePage").catch(() => close()); };
}

// i18n reads the messages Michi embedded, as it must answer at once.
const getMessage = (name, substitutions) => {
  name = String(name);
  if (name === "@@extension_id") return C.host;
  if (name === "@@ui_locale") return C.lang.replace("-", "_");
  if (name === "@@bidi_dir") return "ltr";
  if (name === "@@bidi_reversed_dir") return "rtl";
  if (name === "@@bidi_start_edge") return "left";
  if (name === "@@bidi_end_edge") return "right";
  const entry = C.messages[name.toLowerCase()];
  if (!entry) return "";
  const subs = substitutions == null ? [] : Array.isArray(substitutions) ? substitutions.map(String) : [String(substitutions)];
  let text = String(entry.message || "").replace(/\$([a-zA-Z0-9_@]+)\$/g, (all, p) => {
    const placeholder = entry.placeholders && entry.placeholders[p.toLowerCase()];
    return placeholder ? String(placeholder.content) : all;
  });
  return text.replace(/\$(\$|\d)/g, (all, n) => n === "$" ? "$" : (subs[Number(n) - 1] ?? ""));
};

const storageArea = (area) => ({
  get: api("storage.get", a => [area, a[0] === undefined ? null : a[0]]),
  set: api("storage.set", a => [area, a[0]]),
  remove: api("storage.remove", a => [area, a[0]]),
  clear: api("storage.clear", () => [area]),
  getBytesInUse: api("storage.getBytesInUse", a => [area, a[0] === undefined ? null : a[0]]),
  getKeys: api("storage.getKeys", () => [area]),
  setAccessLevel: constant(undefined),
  onChanged: event("storage." + area + ".onChanged"),
  QUOTA_BYTES: 10485760,
});

// Icons drawn in a canvas come over as RGBA pixels.
const imageData = (data) => {
  if (!data) return data;
  const one = (image) => {
    let binary = "";
    const bytes = image.data;
    for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
    return { width: image.width, height: image.height, rgba: btoa(binary) };
  };
  if (typeof ImageData !== "undefined" && data instanceof ImageData) return one(data);
  const out = {};
  for (const key of Object.keys(data)) out[key] = one(data[key]);
  return out;
};

const tabTarget = (args) => {
  const [tabId, msg, options] = args;
  return [tabId, msg === undefined ? null : msg, options || {}];
};

const runtime = {
  get id() { return C.id; },
  get lastError() { return lastError; },
  getURL: (path) => {
    path = String(path || "").replace(/^\//, "");
    // Small images come inline, as sites' policies seldom allow other schemes.
    if (content && C.inline && C.inline[path]) return C.inline[path];
    return C.scheme + "://" + C.host + "/" + path;
  },
  getManifest: () => JSON.parse(JSON.stringify(C.manifest)),
  getPlatformInfo: constant({ os: "linux", arch: C.arch, nacl_arch: C.arch }),
  // Extensions compare the version with Firefox's to choose features.
  getBrowserInfo: constant({ name: "Michi", vendor: "Michi", version: "140.0", buildID: "20261204000000" }),
  getBackgroundPage: () => Promise.reject(new Error("The background page isn't reachable from here")),
  sendMessage: api("runtime.sendMessage", (a) => {
    if (a.length >= 2 && typeof a[0] === "string" && (a[0] === C.id || a.length === 3)) a = a.slice(1);
    return [a[0] === undefined ? null : a[0]];
  }),
  connect: (a, b) => connect({ extension: true }, typeof a === "string" ? b : a),
  connectNative: () => { throw new Error("Native messaging isn't available"); },
  sendNativeMessage: () => Promise.reject(new Error("Native messaging isn't available")),
  setUninstallURL: constant(undefined),
  openOptionsPage: api("runtime.openOptionsPage"),
  reload: () => { call("runtime.reload").catch(() => {}); },
  requestUpdateCheck: constant({ status: "no_update" }),
  getContexts: constant([]),
  onMessage: event("runtime.onMessage"),
  onConnect: event("runtime.onConnect"),
  onInstalled: event("runtime.onInstalled"),
  onStartup: event("runtime.onStartup"),
  onSuspend: stub(),
  onSuspendCanceled: stub(),
  onUpdateAvailable: stub(),
  onMessageExternal: stub(),
  onConnectExternal: stub(),
  PlatformOs: { LINUX: "linux", MAC: "mac", WIN: "win", ANDROID: "android", CROS: "cros", OPENBSD: "openbsd" },
};

const browser = {
  runtime,
  extension: {
    getURL: runtime.getURL,
    inIncognitoContext: false,
    isAllowedIncognitoAccess: constant(false),
    isAllowedFileSchemeAccess: constant(false),
  },
  i18n: {
    getMessage,
    getUILanguage: () => C.lang,
    getAcceptLanguages: api("i18n.getAcceptLanguages", () => []),
    detectLanguage: constant({ isReliable: false, languages: [] }),
  },
  storage: {
    local: storageArea("local"),
    session: storageArea("session"),
    sync: storageArea("sync"),
    managed: { get: constant({}), getBytesInUse: constant(0), onChanged: stub() },
    onChanged: event("storage.onChanged"),
  },
  tabs: {
    query: api("tabs.query", a => [a[0] || {}]),
    get: api("tabs.get"),
    getCurrent: api("tabs.getCurrent", () => []),
    create: api("tabs.create", a => [a[0] || {}]),
    update: api("tabs.update", a => typeof a[0] === "object" && a[0] !== null ? [null, a[0]] : [a[0], a[1] || {}]),
    remove: api("tabs.remove", a => [Array.isArray(a[0]) ? a[0] : [a[0]]]),
    reload: api("tabs.reload", a => [typeof a[0] === "number" ? a[0] : null]),
    duplicate: api("tabs.duplicate"),
    highlight: constant(undefined),
    sendMessage: api("tabs.sendMessage", tabTarget),
    connect: (tabId, info) => connect({ tabId, frameId: info && info.frameId }, info),
    getZoom: constant(1),
    setZoom: constant(undefined),
    detectLanguage: constant("und"),
    onActivated: event("tabs.onActivated"),
    onUpdated: event("tabs.onUpdated"),
    onRemoved: event("tabs.onRemoved"),
    onCreated: event("tabs.onCreated"),
    onReplaced: stub(),
    onMoved: stub(),
    onHighlighted: stub(),
    onAttached: stub(),
    onDetached: stub(),
    onZoomChange: stub(),
    TAB_ID_NONE: -1,
  },
  windows: {
    get: api("windows.get"),
    getCurrent: api("windows.get", () => [-2]),
    getLastFocused: api("windows.get", () => [-2]),
    getAll: api("windows.getAll"),
    create: api("windows.create", a => [a[0] || {}]),
    update: api("windows.update"),
    remove: api("windows.remove"),
    onFocusChanged: event("windows.onFocusChanged"),
    onCreated: stub(),
    onRemoved: event("windows.onRemoved"),
    onBoundsChanged: stub(),
    WINDOW_ID_NONE: -1,
    WINDOW_ID_CURRENT: -2,
  },
  alarms: {
    create: api("alarms.create", a => typeof a[0] === "string" ? [a[0], a[1] || {}] : ["", a[0] || {}]),
    get: api("alarms.get", a => [a[0] || ""]),
    getAll: api("alarms.getAll"),
    clear: api("alarms.clear", a => [a[0] || ""]),
    clearAll: api("alarms.clearAll"),
    onAlarm: event("alarms.onAlarm"),
  },
  permissions: {
    contains: api("permissions.contains", a => [a[0] || {}]),
    request: api("permissions.request", a => [a[0] || {}]),
    remove: constant(false),
    getAll: api("permissions.getAll"),
    onAdded: event("permissions.onAdded"),
    onRemoved: event("permissions.onRemoved"),
  },
  scripting: {
    executeScript: api("scripting.executeScript", a => {
      const details = Object.assign({}, a[0]);
      if (typeof details.func === "function") details.func = String(details.func);
      if (typeof details.function === "function") details.func = String(details.function);
      return [details];
    }),
    insertCSS: api("scripting.insertCSS", a => [a[0] || {}]),
    removeCSS: api("scripting.removeCSS", a => [a[0] || {}]),
    registerContentScripts: constant(undefined),
    unregisterContentScripts: constant(undefined),
    getRegisteredContentScripts: constant([]),
    updateContentScripts: constant(undefined),
    ExecutionWorld: { ISOLATED: "ISOLATED", MAIN: "MAIN" },
  },
  webNavigation: {
    getFrame: api("webNavigation.getFrame", a => [a[0] || {}]),
    getAllFrames: api("webNavigation.getAllFrames", a => [a[0] || {}]),
    onBeforeNavigate: event("webNavigation.onBeforeNavigate"),
    onCommitted: event("webNavigation.onCommitted"),
    onDOMContentLoaded: event("webNavigation.onDOMContentLoaded"),
    onCompleted: event("webNavigation.onCompleted"),
    onErrorOccurred: event("webNavigation.onErrorOccurred"),
    onHistoryStateUpdated: stub(),
    onReferenceFragmentUpdated: stub(),
    onCreatedNavigationTarget: stub(),
    onTabReplaced: stub(),
  },
  webRequest: {
    onBeforeRequest: stub(), onBeforeSendHeaders: stub(), onSendHeaders: stub(), onHeadersReceived: stub(),
    onAuthRequired: stub(), onResponseStarted: stub(), onBeforeRedirect: stub(), onCompleted: stub(),
    onErrorOccurred: stub(), handlerBehaviorChanged: constant(undefined),
  },
  commands: {
    getAll: api("commands.getAll"),
    onCommand: event("commands.onCommand"),
  },
  privacy: {
    services: {
      passwordSavingEnabled: {
        get: constant({ value: false, levelOfControl: "controllable_by_this_extension" }),
        set: constant(undefined),
        clear: constant(undefined),
        onChange: stub(),
      },
    },
    network: {},
    websites: {},
  },
};
const action = {
  setIcon: api("action.setIcon", a => { const d = Object.assign({}, a[0]); if (d.imageData) d.imageData = imageData(d.imageData); return [d]; }),
  setBadgeText: api("action.set", a => ["badge", a[0] || {}]),
  getBadgeText: api("action.get", a => ["badge", a[0] || {}]),
  setBadgeBackgroundColor: api("action.set", a => ["badgeColor", a[0] || {}]),
  getBadgeBackgroundColor: api("action.get", a => ["badgeColor", a[0] || {}]),
  setBadgeTextColor: api("action.set", a => ["badgeTextColor", a[0] || {}]),
  getBadgeTextColor: api("action.get", a => ["badgeTextColor", a[0] || {}]),
  setTitle: api("action.set", a => ["title", a[0] || {}]),
  getTitle: api("action.get", a => ["title", a[0] || {}]),
  setPopup: api("action.set", a => ["popup", a[0] || {}]),
  getPopup: api("action.get", a => ["popup", a[0] || {}]),
  enable: api("action.set", a => ["enabled", { tabId: a[0], enabled: true }]),
  disable: api("action.set", a => ["enabled", { tabId: a[0], enabled: false }]),
  isEnabled: constant(true),
  openPopup: api("action.openPopup"),
  getUserSettings: constant({ isOnToolbar: true }),
  onClicked: event("action.onClicked"),
};
// Firefox's side panel, for extensions that have one.
if (C.manifest.sidebar_action) {
  browser.sidebarAction = {
    open: api("sidebarAction.open"),
    close: api("sidebarAction.close"),
    toggle: api("sidebarAction.toggle"),
    isOpen: api("sidebarAction.isOpen"),
    setPanel: api("sidebarAction.setPanel", a => [a[0] || {}]),
    getPanel: api("sidebarAction.getPanel", a => [a[0] || {}]),
    setTitle: api("sidebarAction.setTitle", a => [a[0] || {}]),
    getTitle: api("sidebarAction.getTitle", a => [a[0] || {}]),
    setIcon: constant(undefined),
  };
}
if (C.manifest.manifest_version === 2) browser.browserAction = action;
else browser.action = action;

if (content) {
  // Content scripts get only part of the API.
  const allowed = { runtime: 1, extension: 1, i18n: 1, storage: 1 };
  for (const key of Object.keys(browser)) if (!allowed[key]) delete browser[key];
  for (const key of ["openOptionsPage", "reload", "setUninstallURL", "getBackgroundPage", "onInstalled", "onStartup", "connectNative"]) {
    delete runtime[key];
  }
}

Object.defineProperty(globalThis, "browser", { value: browser, writable: true, configurable: true });
Object.defineProperty(globalThis, "chrome", { value: browser, writable: true, configurable: true });
})();
