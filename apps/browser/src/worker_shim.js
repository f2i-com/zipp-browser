// A Web Worker's global scope (worker.rs): what its script sees in place of a
// page's. There is no document; there are its own timers, `postMessage` and
// `onmessage` to and from the page that started it, `fetch`, `URL`,
// `importScripts`, and a console that lands in the page's console.
//
// `self` is the global object, so `self.onmessage = ...` and a bare
// `onmessage = ...` both work, and so does `self.postMessage(...)`. What the
// engine has natively (WebAssembly, TextEncoder/TextDecoder, Promise) is left
// to it; the rest is defined here and put on `self` too.
var env = {
  log: function (level, message) { __zippHostCall("log", String(level), String(message)); }
};
var __zippHostBytes = new Uint8Array(0);
var self = globalThis;
var onmessage = null, onmessageerror = null, onerror = null;
var __zippProxies = new WeakSet();
var __origHasOwn = Object.prototype.hasOwnProperty;
var __origGetProto = Object.getPrototypeOf;
if (typeof Proxy === "function") {
  var __OrigProxy = Proxy;
  var __origRevocable = __OrigProxy.revocable;
  var __WrappedProxy = function Proxy(target, handler) {
    if (!new.target) throw new TypeError("Constructor Proxy requires 'new'");
    var p = new __OrigProxy(target, handler);
    __zippProxies.add(p);
    return p;
  };
  if (typeof __origRevocable === "function") {
    __WrappedProxy.revocable = function revocable(target, handler) {
      var r = __origRevocable.call(__OrigProxy, target, handler);
      if (r && r.proxy) __zippProxies.add(r.proxy);
      return r;
    };
  }
  Proxy = __WrappedProxy;
}
function __zippIn(k, o) {
  if (o === null || (typeof o !== "object" && typeof o !== "function")) {
    throw new TypeError("Cannot use 'in' operator to search for '" + String(k) + "' in " + String(o));
  }
  var key = (typeof k === "string" || typeof k === "symbol")
    ? k
    : (typeof k === "number" ? String(k) : (function (v) {
      var tmp = {};
      tmp[v] = 1;
      var syms = Object.getOwnPropertySymbols ? Object.getOwnPropertySymbols(tmp) : [];
      return syms.length ? syms[0] : Object.keys(tmp)[0];
    })(k));
  var cur = o;
  while (cur !== null) {
    if (__zippProxies.has(cur)) return key in cur;
    if (__origHasOwn.call(cur, key)) return true;
    cur = __origGetProto(cur);
  }
  return false;
}
if (typeof Reflect === "object" && Reflect && typeof Reflect.has === "function") {
  Reflect.has = function has(target, key) {
    if (target === null || (typeof target !== "object" && typeof target !== "function")) {
      throw new TypeError("Reflect.has called on non-object");
    }
    return __zippIn(key, target);
  };
}
var __origSetProto = Object.setPrototypeOf;
var __reProtoProps = ["source", "flags", "global", "ignoreCase", "multiline", "dotAll", "unicode", "sticky"];
var __objToStrFn = Object.prototype.toString;
function __preserveRegExpSetProto(obj, proto) {
  if (
    obj &&
    proto &&
    proto !== RegExp.prototype &&
    __objToStrFn.call(obj) === "[object RegExp]" &&
    __objToStrFn.call(proto) === "[object RegExp]"
  ) {
    var saved = [];
    for (var i = 0; i < __reProtoProps.length; i++) saved[i] = obj[__reProtoProps[i]];
    var res = __origSetProto.call(Object, obj, proto);
    for (var j = 0; j < __reProtoProps.length; j++) {
      if (saved[j] !== undefined && obj[__reProtoProps[j]] === undefined) {
        try {
          Object.defineProperty(obj, __reProtoProps[j], {
            value: saved[j],
            configurable: true,
            enumerable: false,
            writable: false
          });
        } catch (e) {}
      }
    }
    return res;
  }
  return __origSetProto.call(Object, obj, proto);
}
if (typeof __origSetProto === "function") {
  Object.setPrototypeOf = function setPrototypeOf(obj, proto) {
    return __preserveRegExpSetProto(obj, proto);
  };
}
function __zippSetProto(obj, proto) {
  if (obj === null || obj === undefined) {
    throw new TypeError("Cannot set properties of " + obj + " (setting '__proto__')");
  }
  if (
    (typeof obj === "object" || typeof obj === "function") &&
    proto &&
    proto !== RegExp.prototype &&
    __objToStrFn.call(obj) === "[object RegExp]" &&
    __objToStrFn.call(proto) === "[object RegExp]"
  ) {
    __preserveRegExpSetProto(obj, proto);
    return proto;
  }
  obj.__proto__ = proto;
  return proto;
}

// Unique listener identity (works around zipp-vm closure `===` collision).
var __nextLid = 1;
function __listenerId(fn) {
  if (typeof fn !== "function" && (typeof fn !== "object" || fn === null)) return 0;
  if (!fn.__zippLid) {
    try { fn.__zippLid = __nextLid++; } catch (e) {}
  }
  return fn.__zippLid || 0;
}
function __sameListener(a, b) {
  if (!a || !b || a !== b) return false;
  var ia = a.__zippLid || 0, ib = b.__zippLid || 0;
  return (ia || ib) ? ia === ib : true;
}

// ---- DOMException, Event, EventTarget -------------------------------------
var DOMException = globalThis.DOMException || (function () {
  var CODES = {
    IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5,
    NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InUseAttributeError: 10,
    InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14,
    InvalidAccessError: 15, TypeMismatchError: 17, SecurityError: 18, NetworkError: 19,
    AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22, TimeoutError: 23,
    InvalidNodeTypeError: 24, DataCloneError: 25
  };
  function DOMException(message, name) {
    this.name = name === undefined ? "Error" : String(name);
    this.message = message === undefined ? "" : String(message);
    this.code = CODES[this.name] || 0;
    try { this.stack = new Error(this.message).stack; } catch (e) {}
  }
  DOMException.prototype = Object.create(Error.prototype);
  DOMException.prototype.constructor = DOMException;
  return DOMException;
})();

var Event = function (type, init) {
  init = init || {};
  this.type = String(type);
  this.bubbles = !!init.bubbles;
  this.cancelable = !!init.cancelable;
  this.composed = !!init.composed;
  this.defaultPrevented = false;
  this.target = null;
  this.currentTarget = null;
  this.eventPhase = 0;
  this.isTrusted = false;
  this.timeStamp = Date.now();
  this._stopped = false;
  this._immediateStopped = false;
};
Event.prototype.preventDefault = function () { if (this.cancelable) this.defaultPrevented = true; };
Event.prototype.stopPropagation = function () { this._stopped = true; };
Event.prototype.stopImmediatePropagation = function () { this._stopped = true; this._immediateStopped = true; };

var MessageEvent = function (type, init) {
  Event.call(this, type, init);
  init = init || {};
  this.data = init.data !== undefined ? init.data : null;
  this.origin = init.origin !== undefined ? String(init.origin) : "";
  this.lastEventId = init.lastEventId !== undefined ? String(init.lastEventId) : "";
  this.source = init.source !== undefined ? init.source : null;
  this.ports = Array.isArray(init.ports) ? init.ports : [];
};
MessageEvent.prototype = Object.create(Event.prototype);
MessageEvent.prototype.constructor = MessageEvent;

var ErrorEvent = function (type, init) {
  Event.call(this, type, init);
  init = init || {};
  this.message = init.message !== undefined ? String(init.message) : "";
  this.filename = init.filename !== undefined ? String(init.filename) : "";
  this.lineno = init.lineno || 0;
  this.colno = init.colno || 0;
  this.error = init.error !== undefined ? init.error : null;
};
ErrorEvent.prototype = Object.create(Event.prototype);
ErrorEvent.prototype.constructor = ErrorEvent;

var EventTarget = function () { this._evListeners = Object.create(null); };
EventTarget.prototype.addEventListener = function (type, fn, opts) {
  if (!fn || (typeof fn !== "function" && typeof fn !== "object")) return;
  type = String(type);
  var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
  var once = !!(opts && typeof opts === "object" && opts.once);
  var sig = opts && typeof opts === "object" ? opts.signal : null;
  if (sig && sig.aborted) return;
  __listenerId(fn);
  if (!this._evListeners) this._evListeners = Object.create(null);
  var list = this._evListeners[type] || (this._evListeners[type] = []);
  for (var i = 0; i < list.length; i++) {
    if (__sameListener(list[i].fn, fn) && list[i].cap === cap) return;
  }
  var entry = { fn: fn, cap: cap, once: once };
  list.push(entry);
  if (sig && typeof sig.addEventListener === "function") {
    var tgt = this;
    sig.addEventListener("abort", function () { tgt.removeEventListener(type, fn, cap); }, { once: true });
  }
};
EventTarget.prototype.removeEventListener = function (type, fn, opts) {
  if (!fn || !this._evListeners) return;
  var list = this._evListeners[String(type)];
  if (!list) return;
  var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
  this._evListeners[String(type)] = list.filter(function (e) {
    return !(__sameListener(e.fn, fn) && e.cap === cap);
  });
};
EventTarget.prototype.dispatchEvent = function (ev) {
  if (!ev || !ev.type) return true;
  ev.target = ev.target || this;
  ev.currentTarget = this;
  ev.eventPhase = 2;
  var type = String(ev.type);
  var prop = this["on" + type];
  var list = (this._evListeners && this._evListeners[type]) ? this._evListeners[type].slice() : [];
  if (typeof prop === "function") {
    try { prop.call(this, ev); } catch (e) { __zippWorkerReportError(e); }
  }
  for (var i = 0; i < list.length; i++) {
    if (ev._immediateStopped) break;
    var entry = list[i];
    if (entry.once) this.removeEventListener(type, entry.fn, entry.cap);
    try {
      if (typeof entry.fn === "function") entry.fn.call(this, ev);
      else if (typeof entry.fn.handleEvent === "function") entry.fn.handleEvent(ev);
    } catch (e) {
      __zippWorkerReportError(e);
    }
  }
  return !ev.defaultPrevented;
};

// ---- TextDecoder fallback for non-UTF-8 encodings -------------------------
(function () {
  var NativeTD = globalThis.TextDecoder;
  var CP1252 = {
    0x80: 0x20AC, 0x82: 0x201A, 0x83: 0x0192, 0x84: 0x201E, 0x85: 0x2026, 0x86: 0x2020, 0x87: 0x2021,
    0x88: 0x02C6, 0x89: 0x2030, 0x8A: 0x0160, 0x8B: 0x2039, 0x8C: 0x0152, 0x8E: 0x017D, 0x91: 0x2018,
    0x92: 0x2019, 0x93: 0x201C, 0x94: 0x201D, 0x95: 0x2022, 0x96: 0x2013, 0x97: 0x2014, 0x98: 0x02DC,
    0x99: 0x2122, 0x9A: 0x0161, 0x9B: 0x203A, 0x9C: 0x0153, 0x9E: 0x017E, 0x9F: 0x0178
  };
  function normEnc(label) {
    var l = (label == null ? "utf-8" : String(label)).trim().toLowerCase();
    if (l === "utf8" || l === "utf-8" || l === "unicode-1-1-utf-8") return "utf-8";
    if (l === "windows-1252" || l === "cp1252" || l === "x-cp1252" || l === "latin1" || l === "iso-8859-1" || l === "iso8859-1" || l === "iso88591" || l === "ascii" || l === "us-ascii") return "windows-1252";
    if (l === "utf-16le" || l === "utf-16" || l === "ucs-2" || l === "utf16le") return "utf-16le";
    if (l === "utf-16be" || l === "utf16be") return "utf-16be";
    return l;
  }
  function ZippTextDecoder(label, opts) {
    opts = opts || {};
    var enc = normEnc(label);
    this.encoding = enc;
    this.fatal = !!opts.fatal;
    this.ignoreBOM = !!opts.ignoreBOM;
    this._native = null;
    if (NativeTD && enc === "utf-8") {
      try { this._native = new NativeTD("utf-8", opts); } catch (e) {}
    }
  }
  ZippTextDecoder.prototype.decode = function (input, options) {
    if (input === undefined || input === null) return "";
    var u8 = input instanceof Uint8Array ? input :
      (input instanceof ArrayBuffer ? new Uint8Array(input) :
      (ArrayBuffer.isView(input) ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength) : new Uint8Array(0)));
    if (this._native) return this._native.decode(u8, options);
    var out = "";
    if (this.encoding === "windows-1252") {
      for (var i = 0; i < u8.length; i++) {
        var b = u8[i];
        out += String.fromCharCode(CP1252[b] || b);
      }
      return out;
    }
    if (this.encoding === "utf-16le" || this.encoding === "utf-16be") {
      var le = this.encoding === "utf-16le";
      var start = 0;
      if (!this.ignoreBOM && u8.length >= 2) {
        if ((le && u8[0] === 0xFF && u8[1] === 0xFE) || (!le && u8[0] === 0xFE && u8[1] === 0xFF)) start = 2;
      }
      for (var j = start; j + 1 < u8.length; j += 2) {
        out += String.fromCharCode(le ? (u8[j] | (u8[j + 1] << 8)) : ((u8[j] << 8) | u8[j + 1]));
      }
      return out;
    }
    if (NativeTD) {
      try { return new NativeTD("utf-8", { fatal: this.fatal, ignoreBOM: this.ignoreBOM }).decode(u8, options); } catch (e) {}
    }
    for (var k = 0; k < u8.length; k++) out += String.fromCharCode(u8[k]);
    return out;
  };
  globalThis.TextDecoder = ZippTextDecoder;
})();

// ---- URL ------------------------------------------------------------------
// Parsed by the browser (`url` host call), so relative URLs resolve exactly.
var URLSearchParams = function (init) {
  this._list = [];
  this._onChange = null;
  var self_ = this;
  function safeDecode(s) {
    var plus = String(s).replace(/\+/g, " ");
    try { return decodeURIComponent(plus); } catch (e) { return plus; }
  }
  if (init == null) return;
  if (typeof init === "string") {
    var s = init.charAt(0) === "?" ? init.slice(1) : init;
    if (s) {
      s.split("&").forEach(function (pair) {
        if (!pair) return;
        var eq = pair.indexOf("=");
        var k = eq < 0 ? pair : pair.slice(0, eq), v = eq < 0 ? "" : pair.slice(eq + 1);
        self_._list.push([safeDecode(k), safeDecode(v)]);
      });
    }
  } else if (init instanceof URLSearchParams) {
    for (var i = 0; i < init._list.length; i++) this._list.push([init._list[i][0], init._list[i][1]]);
  } else if (Array.isArray(init)) {
    for (var a = 0; a < init.length; a++) {
      if (!init[a] || init[a].length < 2) throw new TypeError("URLSearchParams tuple must have 2 items");
      this._list.push([String(init[a][0]), String(init[a][1])]);
    }
  } else if (typeof init === "object") {
    if (typeof Symbol === "function" && typeof init[Symbol.iterator] === "function") {
      var it = init[Symbol.iterator](), step;
      while (!(step = it.next()).done) {
        var pair = step.value;
        if (!pair || pair.length < 2) throw new TypeError("URLSearchParams entry must have 2 items");
        this._list.push([String(pair[0]), String(pair[1])]);
      }
    } else {
      var keys = Object.keys(init);
      for (var k = 0; k < keys.length; k++) this._list.push([String(keys[k]), String(init[keys[k]])]);
    }
  }
};
URLSearchParams.prototype._notify = function () { if (this._onChange) this._onChange(); };
URLSearchParams.prototype.get = function (k) { k = String(k); for (var i = 0; i < this._list.length; i++) if (this._list[i][0] === k) return this._list[i][1]; return null; };
URLSearchParams.prototype.getAll = function (k) { k = String(k); return this._list.filter(function (p) { return p[0] === k; }).map(function (p) { return p[1]; }); };
URLSearchParams.prototype.has = function (k, v) {
  k = String(k);
  for (var i = 0; i < this._list.length; i++) {
    if (this._list[i][0] === k && (v === undefined || this._list[i][1] === String(v))) return true;
  }
  return false;
};
URLSearchParams.prototype.append = function (k, v) { this._list.push([String(k), String(v)]); this._notify(); };
URLSearchParams.prototype.set = function (k, v) {
  k = String(k); v = String(v);
  var found = false, out = [];
  for (var i = 0; i < this._list.length; i++) {
    if (this._list[i][0] === k) {
      if (!found) { out.push([k, v]); found = true; }
    } else out.push(this._list[i]);
  }
  if (!found) out.push([k, v]);
  this._list = out;
  this._notify();
};
URLSearchParams.prototype.delete = function (k, v) {
  k = String(k);
  this._list = this._list.filter(function (p) {
    return !(p[0] === k && (v === undefined || p[1] === String(v)));
  });
  this._notify();
};
URLSearchParams.prototype.sort = function () {
  this._list.sort(function (a, b) { return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0; });
  this._notify();
};
URLSearchParams.prototype.forEach = function (fn, that) { var s = this; this._list.forEach(function (p) { fn.call(that, p[1], p[0], s); }); };
URLSearchParams.prototype.entries = function () {
  var list = this._list.slice(), idx = 0;
  var iter = { next: function () { return idx < list.length ? { value: [list[idx][0], list[idx++][1]], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
URLSearchParams.prototype.keys = function () {
  var list = this._list.slice(), idx = 0;
  var iter = { next: function () { return idx < list.length ? { value: list[idx++][0], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
URLSearchParams.prototype.values = function () {
  var list = this._list.slice(), idx = 0;
  var iter = { next: function () { return idx < list.length ? { value: list[idx++][1], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
if (typeof Symbol === "function" && Symbol.iterator) {
  URLSearchParams.prototype[Symbol.iterator] = URLSearchParams.prototype.entries;
}
Object.defineProperty(URLSearchParams.prototype, "size", {
  get: function () { return this._list.length; }, configurable: true
});
URLSearchParams.prototype.toString = function () {
  function enc(s) {
    return encodeURIComponent(s).replace(/%20/g, "+").replace(/[!'()~]/g, function (c) {
      return "%" + c.charCodeAt(0).toString(16).toUpperCase();
    });
  }
  return this._list.map(function (p) { return enc(p[0]) + "=" + enc(p[1]); }).join("&");
};

var URL = function (url, base) {
  var uStr = String(url && url.href !== undefined ? url.href : url);
  var bStr = "";
  if (base !== undefined) {
    bStr = String(base && base.href !== undefined ? base.href : base);
    if (!bStr) throw new TypeError("Failed to construct 'URL': Invalid base URL");
  }
  var parts;
  try {
    parts = JSON.parse(__zippHostCall("url", uStr, bStr));
  } catch (e) {
    throw new TypeError("Failed to construct 'URL': Invalid URL '" + url + "'");
  }
  this._p = parts;
  var self_ = this;
  var sp = new URLSearchParams(parts.search);
  var syncing = false;
  sp._onChange = function () {
    if (syncing) return;
    syncing = true;
    try {
      var q = sp.toString();
      self_._p = JSON.parse(__zippHostCall("url_set", self_._p.href, "search", q ? "?" + q : ""));
    } catch (e) {}
    syncing = false;
  };
  this._sp = sp;
  this._syncSp = function () {
    if (syncing) return;
    syncing = true;
    var fresh = new URLSearchParams(self_._p.search);
    sp._list = fresh._list;
    syncing = false;
  };
};
["protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"].forEach(function (part) {
  Object.defineProperty(URL.prototype, part, {
    get: function () { return this._p[part]; },
    set: function (v) {
      try {
        this._p = JSON.parse(__zippHostCall("url_set", this._p.href, part, String(v)));
        if (part === "search") this._syncSp();
      } catch (e) {}
    },
    enumerable: true, configurable: true
  });
});
Object.defineProperty(URL.prototype, "href", {
  get: function () { return this._p.href; },
  set: function (v) {
    var parts;
    try { parts = JSON.parse(__zippHostCall("url", String(v), "")); }
    catch (e) { throw new TypeError("Failed to set 'href' on 'URL': Invalid URL '" + v + "'"); }
    this._p = parts;
    this._syncSp();
  },
  enumerable: true, configurable: true
});
Object.defineProperty(URL.prototype, "origin", {
  get: function () { return this._p.origin; },
  enumerable: true, configurable: true
});
Object.defineProperty(URL.prototype, "searchParams", {
  get: function () { return this._sp; },
  enumerable: true, configurable: true
});
URL.prototype.toString = function () { return this.href; };
URL.prototype.toJSON = function () { return this.href; };
URL.canParse = function (url, base) {
  try { new URL(url, base); return true; } catch (e) { return false; }
};
URL.parse = function (url, base) {
  try { return new URL(url, base); } catch (e) { return null; }
};
URL.createObjectURL = function (blob) {
  var bytes = blob && blob._bytes ? blob._bytes : new Uint8Array(0);
  if (bytes.length > 0) {
    if (__zippHostBytes.length < bytes.length) __zippHostBytes = new Uint8Array(Math.max(bytes.length, __zippHostBytes.length * 2));
    __zippHostBytes.set(bytes, 0);
  }
  return __zippHostCall("blob_create", String(bytes.length), String((blob && blob.type) || ""), String((location && location.origin) || "null"));
};
URL.revokeObjectURL = function (url) {
  if (typeof url === "string" && url.indexOf("blob:") === 0) {
    try { __zippHostCall("blob_revoke", url); } catch (e) {}
  }
};

// ---- Streams (ReadableStream, WritableStream, TransformStream) ------------
var ReadableStream = function (underlyingSource) {
  this._chunks = [];
  this._closed = false;
  this._errored = false;
  this._error = null;
  this._waiters = [];
  this._locked = false;
  this._source = underlyingSource || null;
  var self_ = this;
  var ctrl = {
    get desiredSize() { return self_._closed ? 0 : (self_._errored ? null : 1); },
    enqueue: function (chunk) {
      if (self_._closed || self_._errored) return;
      if (self_._waiters.length > 0) {
        self_._waiters.shift().resolve({ value: chunk, done: false });
      } else {
        self_._chunks.push(chunk);
      }
    },
    close: function () {
      if (self_._closed || self_._errored) return;
      self_._closed = true;
      while (self_._waiters.length > 0) {
        self_._waiters.shift().resolve({ value: undefined, done: true });
      }
    },
    error: function (e) {
      if (self_._closed || self_._errored) return;
      self_._errored = true;
      self_._error = e;
      while (self_._waiters.length > 0) {
        self_._waiters.shift().reject(e);
      }
    }
  };
  this._ctrl = ctrl;
  if (this._source && typeof this._source.start === "function") {
    try {
      var res = this._source.start(ctrl);
      if (res && typeof res.then === "function") res.then(null, function (e) { ctrl.error(e); });
    } catch (e) {
      ctrl.error(e);
    }
  }
};
Object.defineProperty(ReadableStream.prototype, "locked", { get: function () { return this._locked; }, configurable: true });
ReadableStream.prototype._readNext = function () {
  var self_ = this;
  if (this._chunks.length > 0) return Promise.resolve({ value: this._chunks.shift(), done: false });
  if (this._errored) return Promise.reject(this._error);
  if (this._closed) return Promise.resolve({ value: undefined, done: true });
  if (this._source && typeof this._source.pull === "function") {
    try {
      var pr = this._source.pull(this._ctrl);
      if (pr && typeof pr.then === "function") pr.then(null, function (e) { self_._ctrl.error(e); });
    } catch (e) {
      this._ctrl.error(e);
    }
    if (this._chunks.length > 0) return Promise.resolve({ value: this._chunks.shift(), done: false });
    if (this._errored) return Promise.reject(this._error);
    if (this._closed) return Promise.resolve({ value: undefined, done: true });
  }
  return new Promise(function (resolve, reject) { self_._waiters.push({ resolve: resolve, reject: reject }); });
};
ReadableStream.prototype.getReader = function () {
  if (this._locked) throw new TypeError("ReadableStream is locked");
  this._locked = true;
  var s = this, released = false;
  var closedRes, closedRej;
  var closedP = new Promise(function (res, rej) { closedRes = res; closedRej = rej; });
  return {
    closed: closedP,
    read: function () {
      if (released) return Promise.reject(new TypeError("Reader has been released"));
      return s._readNext().then(function (r) { if (r.done) closedRes(); return r; }, function (e) { closedRej(e); throw e; });
    },
    releaseLock: function () { if (!released) { released = true; s._locked = false; } },
    cancel: function (reason) {
      if (!released) { released = true; s._locked = false; }
      return s.cancel(reason).then(function () { closedRes(); });
    }
  };
};
ReadableStream.prototype.cancel = function (reason) {
  this._closed = true;
  this._chunks = [];
  while (this._waiters.length > 0) this._waiters.shift().resolve({ value: undefined, done: true });
  if (this._source && typeof this._source.cancel === "function") {
    try { return Promise.resolve(this._source.cancel(reason)); } catch (e) { return Promise.reject(e); }
  }
  return Promise.resolve();
};
ReadableStream.prototype.pipeTo = function (dest, opts) {
  opts = opts || {};
  var reader = this.getReader();
  var writer = dest.getWriter();
  function pump() {
    return reader.read().then(function (r) {
      if (r.done) {
        reader.releaseLock();
        return opts.preventClose ? (writer.releaseLock(), undefined) : writer.close().then(function () { writer.releaseLock(); });
      }
      return writer.write(r.value).then(pump);
    }, function (err) {
      reader.releaseLock();
      if (!opts.preventAbort && typeof writer.abort === "function") return writer.abort(err).then(function () { writer.releaseLock(); throw err; });
      writer.releaseLock();
      throw err;
    });
  }
  return pump();
};
ReadableStream.prototype.pipeThrough = function (pair, opts) {
  this.pipeTo(pair.writable, opts).then(null, function () {});
  return pair.readable;
};
ReadableStream.prototype.tee = function () {
  var reader = this.getReader();
  var c1, c2;
  var r1 = new ReadableStream({ start: function (c) { c1 = c; } });
  var r2 = new ReadableStream({ start: function (c) { c2 = c; } });
  function pump() {
    reader.read().then(function (r) {
      if (r.done) { c1.close(); c2.close(); reader.releaseLock(); return; }
      c1.enqueue(r.value); c2.enqueue(r.value); pump();
    }, function (e) { c1.error(e); c2.error(e); reader.releaseLock(); });
  }
  pump();
  return [r1, r2];
};
if (typeof Symbol === "function" && Symbol.asyncIterator) {
  ReadableStream.prototype[Symbol.asyncIterator] = function () {
    var reader = this.getReader();
    return {
      next: function () { return reader.read().then(function (r) { if (r.done) reader.releaseLock(); return r; }); },
      return: function () { return reader.cancel().then(function () { return { value: undefined, done: true }; }); }
    };
  };
}

var WritableStream = function (underlyingSink) {
  this._sink = underlyingSink || {};
  this._locked = false;
  this._closed = false;
  var self_ = this;
  this._ctrl = { error: function (e) { self_._error = e; } };
  if (typeof this._sink.start === "function") this._sink.start(this._ctrl);
};
Object.defineProperty(WritableStream.prototype, "locked", { get: function () { return this._locked; }, configurable: true });
WritableStream.prototype.getWriter = function () {
  if (this._locked) throw new TypeError("WritableStream is locked");
  this._locked = true;
  var s = this, released = false;
  return {
    ready: Promise.resolve(),
    write: function (chunk) {
      if (released) return Promise.reject(new TypeError("Writer released"));
      try { return Promise.resolve(typeof s._sink.write === "function" ? s._sink.write(chunk, s._ctrl) : undefined); }
      catch (e) { return Promise.reject(e); }
    },
    close: function () {
      s._closed = true;
      try { return Promise.resolve(typeof s._sink.close === "function" ? s._sink.close() : undefined); }
      catch (e) { return Promise.reject(e); }
    },
    abort: function (reason) {
      s._closed = true;
      try { return Promise.resolve(typeof s._sink.abort === "function" ? s._sink.abort(reason) : undefined); }
      catch (e) { return Promise.reject(e); }
    },
    releaseLock: function () { if (!released) { released = true; s._locked = false; } }
  };
};
WritableStream.prototype.abort = function (r) { var w = this.getWriter(); return w.abort(r).then(function () { w.releaseLock(); }); };
WritableStream.prototype.close = function () { var w = this.getWriter(); return w.close().then(function () { w.releaseLock(); }); };

var TransformStream = function (transformer) {
  transformer = transformer || {};
  var rCtrl;
  this.readable = new ReadableStream({ start: function (c) { rCtrl = c; } });
  var tCtrl = {
    enqueue: function (chunk) { rCtrl.enqueue(chunk); },
    error: function (e) { rCtrl.error(e); },
    terminate: function () { rCtrl.close(); }
  };
  if (typeof transformer.start === "function") transformer.start(tCtrl);
  this.writable = new WritableStream({
    write: function (chunk) {
      if (typeof transformer.transform === "function") return transformer.transform(chunk, tCtrl);
      rCtrl.enqueue(chunk);
    },
    close: function () {
      var res = typeof transformer.flush === "function" ? transformer.flush(tCtrl) : undefined;
      return Promise.resolve(res).then(function () { rCtrl.close(); });
    },
    abort: function (reason) { rCtrl.error(reason); }
  });
};

var TextDecoderStream = function (label, opts) {
  var dec = new TextDecoder(label, opts);
  this.encoding = dec.encoding;
  this.fatal = dec.fatal;
  this.ignoreBOM = dec.ignoreBOM;
  var ts = new TransformStream({
    transform: function (chunk, ctrl) {
      var s = dec.decode(chunk, { stream: true });
      if (s) ctrl.enqueue(s);
    },
    flush: function (ctrl) {
      var s = dec.decode();
      if (s) ctrl.enqueue(s);
    }
  });
  this.readable = ts.readable;
  this.writable = ts.writable;
};

var TextEncoderStream = function () {
  var enc = new TextEncoder();
  this.encoding = "utf-8";
  var ts = new TransformStream({
    transform: function (chunk, ctrl) {
      if (chunk != null && String(chunk).length > 0) ctrl.enqueue(enc.encode(String(chunk)));
    }
  });
  this.readable = ts.readable;
  this.writable = ts.writable;
};

// ---- Blob, File, FormData -------------------------------------------------
function __blobPartToBytes(p) {
  if (p == null) return new Uint8Array(0);
  if (p instanceof Blob) return p._bytes || new Uint8Array(0);
  if (p instanceof ArrayBuffer) return new Uint8Array(p);
  if (ArrayBuffer.isView(p)) return new Uint8Array(p.buffer, p.byteOffset, p.byteLength);
  var enc = new TextEncoder().encode(String(p));
  return enc instanceof Uint8Array ? enc : new Uint8Array(enc);
}
var Blob = function (parts, options) {
  this._parts = parts || [];
  this.type = (options && options.type) ? String(options.type).toLowerCase() : "";
  var chunks = [], total = 0;
  for (var i = 0; i < this._parts.length; i++) { var b = __blobPartToBytes(this._parts[i]); chunks.push(b); total += b.byteLength; }
  var out = new Uint8Array(total), off = 0;
  for (var j = 0; j < chunks.length; j++) { out.set(chunks[j], off); off += chunks[j].byteLength; }
  this._bytes = out;
  this.size = total;
};
Blob.prototype.arrayBuffer = function () { return Promise.resolve(this._bytes.slice(0).buffer); };
Blob.prototype.bytes = function () { return Promise.resolve(this._bytes.slice(0)); };
Blob.prototype.text = function () { return Promise.resolve(new TextDecoder().decode(this._bytes)); };
Blob.prototype.stream = function () {
  var bytes = this._bytes;
  return new ReadableStream({
    start: function (c) {
      if (bytes && bytes.byteLength > 0) c.enqueue(bytes.slice(0));
      c.close();
    }
  });
};
Blob.prototype.slice = function (start, end, type) {
  var len = this._bytes.byteLength;
  var s = start === undefined ? 0 : (start < 0 ? Math.max(len + start, 0) : Math.min(start, len));
  var e = end === undefined ? len : (end < 0 ? Math.max(len + end, 0) : Math.min(end, len));
  return new Blob([e > s ? this._bytes.slice(s, e) : new Uint8Array(0)], { type: type === undefined ? "" : String(type) });
};

var File = function (bits, name, opts) {
  opts = opts || {};
  Blob.call(this, bits, opts);
  this.name = String(name);
  this.lastModified = opts.lastModified !== undefined ? Number(opts.lastModified) : Date.now();
  this.webkitRelativePath = "";
};
File.prototype = Object.create(Blob.prototype);
File.prototype.constructor = File;

var FormData = function () { this._entries = []; };
FormData.prototype.append = function (name, value, filename) {
  if (value instanceof Blob && !(value instanceof File)) {
    value = new File([value], filename !== undefined ? String(filename) : "blob", { type: value.type });
  } else if (!(value instanceof Blob)) {
    value = String(value);
  }
  this._entries.push([String(name), value]);
};
FormData.prototype.set = function (name, value, filename) {
  name = String(name);
  if (value instanceof Blob && !(value instanceof File)) {
    value = new File([value], filename !== undefined ? String(filename) : "blob", { type: value.type });
  } else if (!(value instanceof Blob)) {
    value = String(value);
  }
  var found = false, out = [];
  for (var i = 0; i < this._entries.length; i++) {
    if (this._entries[i][0] === name) {
      if (!found) { out.push([name, value]); found = true; }
    } else out.push(this._entries[i]);
  }
  if (!found) out.push([name, value]);
  this._entries = out;
};
FormData.prototype.delete = function (name) { name = String(name); this._entries = this._entries.filter(function (e) { return e[0] !== name; }); };
FormData.prototype.get = function (name) { name = String(name); for (var i = 0; i < this._entries.length; i++) if (this._entries[i][0] === name) return this._entries[i][1]; return null; };
FormData.prototype.getAll = function (name) { name = String(name); return this._entries.filter(function (e) { return e[0] === name; }).map(function (e) { return e[1]; }); };
FormData.prototype.has = function (name) { return this.get(name) !== null; };
FormData.prototype.forEach = function (fn, that) { var s = this; this._entries.forEach(function (e) { fn.call(that, e[1], e[0], s); }); };
FormData.prototype.entries = function () {
  var list = this._entries.slice(), idx = 0;
  var iter = { next: function () { return idx < list.length ? { value: [list[idx][0], list[idx++][1]], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
FormData.prototype.keys = function () {
  var list = this._entries.slice(), idx = 0;
  var iter = { next: function () { return idx < list.length ? { value: list[idx++][0], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
FormData.prototype.values = function () {
  var list = this._entries.slice(), idx = 0;
  var iter = { next: function () { return idx < list.length ? { value: list[idx++][1], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
if (typeof Symbol === "function" && Symbol.iterator) {
  FormData.prototype[Symbol.iterator] = FormData.prototype.entries;
}

var __workerBootUrl = (typeof __zippHostCall === "function" && (function () { try { return __zippHostCall("worker_url"); } catch (e) { return ""; } })()) || '__WORKER_URL__';
var location = new URL(__workerBootUrl);
location.toString = function () { return this.href; };
var navigator = {
  userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Zipp",
  language: "en-US", languages: ["en-US"], hardwareConcurrency: 8, onLine: true, platform: "Win32",
};
// As its page is: WebGPU and the like are offered only to secure contexts.
var isSecureContext = true;
// A URL from script, resolved against the worker's (WebGPU copies an image by it).
function __zippAbsoluteUrl(u) {
  u = String(u);
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(u)) return u;
  try { return new URL(u, location.href).href; } catch (e) { return u; }
}

// ---- Odds and ends ---------------------------------------------------------
var performance = globalThis.performance || (function () { var t0 = Date.now(); return { now: function () { return Date.now() - t0; } }; })();
var __wToU8 = function (data) {
  if (data instanceof Uint8Array) return data;
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  throw new TypeError("WebCrypto: expected ArrayBuffer or ArrayBufferView");
};
var __wToHex = function (u8) {
  var out = "";
  for (var i = 0; i < u8.length; i++) out += (u8[i] < 16 ? "0" : "") + u8[i].toString(16);
  return out;
};
var __wFromHex = function (hex) {
  var out = new Uint8Array(hex.length >> 1);
  for (var i = 0; i < out.length; i++) out[i] = parseInt(hex.substr(i * 2, 2), 16);
  return out;
};
var __wAlgName = function (a) { return typeof a === "string" ? a : (a && typeof a.name === "string" ? a.name : ""); };
var __wHashName = function (h) {
  var n = __wAlgName(h).toUpperCase();
  return n === "SHA1" ? "SHA-1" : n === "SHA256" ? "SHA-256" : n === "SHA384" ? "SHA-384" : n === "SHA512" ? "SHA-512" : (n || "SHA-256");
};
var CryptoKey = function CryptoKey(type, extractable, algorithm, usages, raw) {
  this.type = type || "secret";
  this.extractable = !!extractable;
  this.algorithm = algorithm || {};
  this.usages = Array.isArray(usages) ? usages.slice() : [];
  this._raw = raw instanceof Uint8Array ? new Uint8Array(raw) : new Uint8Array(0);
};
var crypto = globalThis.crypto || {
  // The machine's randomness, as the page's crypto has it (dom_shim.js).
  getRandomValues: function (a) {
    var n = a && a.byteLength !== undefined ? a.byteLength : (a ? a.length : 0);
    if (n > 65536) throw new DOMException("getRandomValues: more than 65536 bytes asked for", "QuotaExceededError");
    var hex = __zippHostCall("random", String(n));
    var view = ArrayBuffer.isView(a) ? new Uint8Array(a.buffer, a.byteOffset, a.byteLength) : a;
    for (var i = 0; i < n; i++) view[i] = parseInt(hex.substr(i * 2, 2), 16);
    return a;
  },
  randomUUID: function () {
    var b = this.getRandomValues(new Uint8Array(16)), s = "";
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    for (var i = 0; i < 16; i++) {
      s += (b[i] < 16 ? "0" : "") + b[i].toString(16);
      if (i === 3 || i === 5 || i === 7 || i === 9) s += "-";
    }
    return s;
  },
  subtle: {
    digest: function (algorithm, data) {
      return new Promise(function (resolve, reject) {
        try {
          var alg = __wAlgName(algorithm);
          if (!alg) { reject(new DOMException("digest: missing algorithm", "NotSupportedError")); return; }
          var u8 = __wToU8(data);
          if (u8.byteLength > 0) {
            if (typeof __zippHostBytes === "undefined" || __zippHostBytes.length < u8.byteLength) {
              __zippHostBytes = new Uint8Array(Math.max(u8.byteLength, (typeof __zippHostBytes !== "undefined" ? __zippHostBytes.length : 0) * 2));
            }
            __zippHostBytes.set(u8, 0);
          }
          resolve(__wFromHex(__zippHostCall("crypto_digest", alg, String(u8.byteLength))).buffer);
        } catch (e) {
          reject(e);
        }
      });
    },
    generateKey: function (algorithm, extractable, usages) {
      return new Promise(function (resolve, reject) {
        try {
          var name = __wAlgName(algorithm).toUpperCase();
          if (name === "AES-GCM" || name === "AES-CBC" || name === "AES-CTR") {
            var bits = (algorithm && Number(algorithm.length)) || 256;
            resolve(new CryptoKey("secret", extractable, { name: name, length: bits }, usages, crypto.getRandomValues(new Uint8Array(bits >> 3))));
            return;
          }
          if (name === "HMAC") {
            var h = __wHashName(algorithm && algorithm.hash);
            var hBits = (algorithm && Number(algorithm.length)) || ((h === "SHA-384" || h === "SHA-512") ? 1024 : 512);
            resolve(new CryptoKey("secret", extractable, { name: "HMAC", hash: { name: h }, length: hBits }, usages, crypto.getRandomValues(new Uint8Array(Math.ceil(hBits / 8)))));
            return;
          }
          reject(new DOMException("generateKey: unsupported " + name, "NotSupportedError"));
        } catch (e) { reject(e); }
      });
    },
    importKey: function (format, keyData, algorithm, extractable, usages) {
      return new Promise(function (resolve, reject) {
        try {
          var fmt = String(format || "").toLowerCase();
          var name = __wAlgName(algorithm).toUpperCase();
          var raw;
          if (fmt === "raw") raw = new Uint8Array(__wToU8(keyData));
          else if (fmt === "jwk" && keyData && keyData.kty === "oct" && typeof keyData.k === "string") {
            var s = keyData.k.replace(/-/g, "+").replace(/_/g, "/");
            while (s.length % 4) s += "=";
            var bin = atob(s);
            raw = new Uint8Array(bin.length);
            for (var i = 0; i < bin.length; i++) raw[i] = bin.charCodeAt(i);
          } else { reject(new DOMException("importKey: unsupported format " + fmt, "NotSupportedError")); return; }
          if (name === "AES-GCM" || name === "AES-CBC" || name === "AES-CTR") {
            resolve(new CryptoKey("secret", extractable, { name: name, length: raw.byteLength * 8 }, usages, raw));
          } else if (name === "HKDF" || name === "PBKDF2") {
            resolve(new CryptoKey("secret", false, { name: name }, usages, raw));
          } else if (name === "HMAC") {
            var h = __wHashName(algorithm && algorithm.hash);
            resolve(new CryptoKey("secret", extractable, { name: "HMAC", hash: { name: h }, length: raw.byteLength * 8 }, usages, raw));
          } else reject(new DOMException("importKey: unsupported " + name, "NotSupportedError"));
        } catch (e) { reject(e); }
      });
    },
    exportKey: function (format, key) {
      return new Promise(function (resolve, reject) {
        try {
          if (!key || !key.extractable) { reject(new DOMException("exportKey: not extractable", "InvalidAccessError")); return; }
          var fmt = String(format || "").toLowerCase();
          if (fmt === "raw") { resolve(new Uint8Array(key._raw).buffer); return; }
          if (fmt === "jwk") {
            var bin = "";
            for (var i = 0; i < key._raw.length; i++) bin += String.fromCharCode(key._raw[i]);
            var k = btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
            resolve({ kty: "oct", k: k, ext: true, key_ops: key.usages.slice() });
            return;
          }
          reject(new DOMException("exportKey: unsupported format " + fmt, "NotSupportedError"));
        } catch (e) { reject(e); }
      });
    },
    deriveBits: function (algorithm, baseKey, length) {
      return new Promise(function (resolve, reject) {
        try {
          var name = __wAlgName(algorithm).toUpperCase();
          var outBytes = Number(length) >> 3;
          var h = __wHashName(algorithm.hash);
          var salt = algorithm.salt ? __wToU8(algorithm.salt) : new Uint8Array(0);
          if (name === "HKDF") {
            var info = algorithm.info ? __wToU8(algorithm.info) : new Uint8Array(0);
            resolve(__wFromHex(__zippHostCall("crypto_hkdf", h, __wToHex(baseKey._raw), __wToHex(salt), __wToHex(info), String(outBytes))).buffer);
            return;
          }
          if (name === "PBKDF2") {
            resolve(__wFromHex(__zippHostCall("crypto_pbkdf2", h, __wToHex(baseKey._raw), __wToHex(salt), String(Number(algorithm.iterations) || 1), String(outBytes))).buffer);
            return;
          }
          reject(new DOMException("deriveBits: unsupported " + name, "NotSupportedError"));
        } catch (e) { reject(e); }
      });
    },
    deriveKey: function (algorithm, baseKey, derivedType, extractable, usages) {
      var bits = (derivedType && Number(derivedType.length)) || 256;
      return crypto.subtle.deriveBits(algorithm, baseKey, bits).then(function (buf) {
        return crypto.subtle.importKey("raw", buf, derivedType, extractable, usages);
      });
    },
    encrypt: function (algorithm, key, data) {
      return new Promise(function (resolve, reject) {
        try {
          var aad = algorithm.additionalData ? __wToU8(algorithm.additionalData) : new Uint8Array(0);
          var tagBits = algorithm.tagLength !== undefined ? Number(algorithm.tagLength) : 128;
          resolve(__wFromHex(__zippHostCall("crypto_aes_gcm", "encrypt", __wToHex(key._raw), __wToHex(__wToU8(algorithm.iv)), __wToHex(aad), __wToHex(__wToU8(data)), String(tagBits))).buffer);
        } catch (e) { reject(e); }
      });
    },
    decrypt: function (algorithm, key, data) {
      return new Promise(function (resolve, reject) {
        try {
          var aad = algorithm.additionalData ? __wToU8(algorithm.additionalData) : new Uint8Array(0);
          var tagBits = algorithm.tagLength !== undefined ? Number(algorithm.tagLength) : 128;
          resolve(__wFromHex(__zippHostCall("crypto_aes_gcm", "decrypt", __wToHex(key._raw), __wToHex(__wToU8(algorithm.iv)), __wToHex(aad), __wToHex(__wToU8(data)), String(tagBits))).buffer);
        } catch (e) { reject(e); }
      });
    },
    sign: function (algorithm, key, data) {
      return new Promise(function (resolve, reject) {
        try {
          var h = __wHashName((algorithm && algorithm.hash) || (key.algorithm && key.algorithm.hash));
          resolve(__wFromHex(__zippHostCall("crypto_hmac", h, __wToHex(key._raw), __wToHex(__wToU8(data)))).buffer);
        } catch (e) { reject(e); }
      });
    },
    verify: function (algorithm, key, sig, data) {
      return crypto.subtle.sign(algorithm, key, data).then(function (buf) {
        var a = new Uint8Array(buf), b = __wToU8(sig);
        if (a.length !== b.length) return false;
        var d = 0;
        for (var i = 0; i < a.length; i++) d |= a[i] ^ b[i];
        return d === 0;
      });
    }
  }
};
var B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
var btoa = function (s) {
  s = String(s); var out = "";
  for (var i = 0; i < s.length; i += 3) {
    var a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
    if (a > 255 || (!isNaN(b) && b > 255) || (!isNaN(c) && c > 255)) {
      throw new DOMException("The string to be encoded contains characters outside of the Latin1 range.", "InvalidCharacterError");
    }
    out += B64.charAt(a >> 2) + B64.charAt(((a & 3) << 4) | (b >> 4)) +
      (isNaN(b) ? "=" : B64.charAt(((b & 15) << 2) | (c >> 6))) + (isNaN(c) ? "=" : B64.charAt(c & 63));
  }
  return out;
};
var atob = function (s) {
  s = String(s).replace(/[\t\n\f\r ]+/g, "").replace(/=+$/, "");
  if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) {
    throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
  }
  var out = "";
  for (var i = 0; i < s.length; i += 4) {
    var n = (B64.indexOf(s.charAt(i)) << 18) | (B64.indexOf(s.charAt(i + 1)) << 12) |
      ((B64.indexOf(s.charAt(i + 2)) & 63) << 6) | (B64.indexOf(s.charAt(i + 3)) & 63);
    out += String.fromCharCode(n >> 16);
    if (i + 2 < s.length) out += String.fromCharCode((n >> 8) & 255);
    if (i + 3 < s.length) out += String.fromCharCode(n & 255);
  }
  return out;
};
function __u8ToBase64(u8) {
  var out = "", len = u8.byteLength;
  for (var i = 0; i < len; i += 3) {
    var a = u8[i], hasB = i + 1 < len, hasC = i + 2 < len;
    var b = hasB ? u8[i + 1] : 0, c = hasC ? u8[i + 2] : 0;
    out += B64.charAt(a >> 2) + B64.charAt(((a & 3) << 4) | (b >> 4)) +
      (hasB ? B64.charAt(((b & 15) << 2) | (c >> 6)) : "=") + (hasC ? B64.charAt(c & 63) : "=");
  }
  return out;
}
var structuredClone = function (v) { return __zippClone.decode(__zippClone.encode(v)); };
var queueMicrotask = function (fn) { Promise.resolve().then(fn); };

// ---- AbortSignal / AbortController ----------------------------------------
var AbortSignal = function () {
  EventTarget.call(this);
  this.aborted = false;
  this.reason = undefined;
  this.onabort = null;
};
AbortSignal.prototype = Object.create(EventTarget.prototype);
AbortSignal.prototype.constructor = AbortSignal;
AbortSignal.prototype._triggerAbort = function (reason) {
  if (this.aborted) return;
  this.aborted = true;
  this.reason = reason !== undefined ? reason : new DOMException("signal is aborted without reason", "AbortError");
  this.dispatchEvent(new Event("abort"));
};
AbortSignal.prototype.throwIfAborted = function () {
  if (this.aborted) throw this.reason;
};
AbortSignal.abort = function (reason) {
  var s = new AbortSignal();
  s.aborted = true;
  s.reason = reason !== undefined ? reason : new DOMException("signal is aborted without reason", "AbortError");
  return s;
};
AbortSignal.timeout = function (ms) {
  var s = new AbortSignal();
  setTimeout(function () { s._triggerAbort(new DOMException("signal timed out", "TimeoutError")); }, Math.max(0, +ms || 0));
  return s;
};
AbortSignal.any = function (signals) {
  var out = new AbortSignal();
  var list = Array.prototype.slice.call(signals || []);
  for (var i = 0; i < list.length; i++) {
    if (list[i] && list[i].aborted) { out.aborted = true; out.reason = list[i].reason; return out; }
  }
  for (var j = 0; j < list.length; j++) {
    (function (src) {
      if (src && typeof src.addEventListener === "function") {
        src.addEventListener("abort", function () { out._triggerAbort(src.reason); }, { once: true });
      }
    })(list[j]);
  }
  return out;
};
var AbortController = function () { this.signal = new AbortSignal(); };
AbortController.prototype.abort = function (reason) { this.signal._triggerAbort(reason); };

// ---- MessagePort / MessageChannel -----------------------------------------
var MessagePort = function () {
  EventTarget.call(this);
  this._peer = null;
  this._closed = false;
  this._started = false;
  this._queue = [];
  this._onmessage = null;
};
MessagePort.prototype = Object.create(EventTarget.prototype);
MessagePort.prototype.constructor = MessagePort;
Object.defineProperty(MessagePort.prototype, "onmessage", {
  get: function () { return this._onmessage; },
  set: function (fn) { this._onmessage = typeof fn === "function" ? fn : null; if (this._onmessage) this.start(); },
  configurable: true
});
MessagePort.prototype.start = function () {
  if (this._started) return;
  this._started = true;
  this._flush();
};
MessagePort.prototype._flush = function () {
  if (!this._started || this._closed) return;
  var self_ = this;
  while (this._queue.length > 0) {
    (function (ev) {
      queueMicrotask(function () { if (!self_._closed) self_.dispatchEvent(ev); });
    })(this._queue.shift());
  }
};
MessagePort.prototype.postMessage = function (data) {
  if (this._closed || !this._peer || this._peer._closed) return;
  var cloned = __zippClone.decode(__zippClone.encode(data));
  var ev = new MessageEvent("message", { data: cloned, ports: [] });
  this._peer._queue.push(ev);
  if (this._peer._started) this._peer._flush();
};
MessagePort.prototype.close = function () { this._closed = true; this._queue = []; };
var MessageChannel = function () {
  this.port1 = new MessagePort();
  this.port2 = new MessagePort();
  this.port1._peer = this.port2;
  this.port2._peer = this.port1;
};

// ---- Timers -----------------------------------------------------------------
// Due when their time comes; the worker's thread sleeps until the next.
var __timers = {}, __timerId = 0, __timerOrder = 0;
function __setTimer(fn, ms, args, repeat) {
  var id = ++__timerId;
  if (typeof fn !== "function") return id;
  ms = Math.max(0, +ms || 0);
  __timers[id] = [Date.now() + ms, fn, args, repeat ? Math.max(ms, 4) : 0, __timerOrder++];
  return id;
}
var setTimeout = function (fn, ms) { return __setTimer(fn, ms, Array.prototype.slice.call(arguments, 2), false); };
var setInterval = function (fn, ms) { return __setTimer(fn, ms, Array.prototype.slice.call(arguments, 2), true); };
var clearTimeout = function (id) { delete __timers[id]; };
var clearInterval = clearTimeout;
// Milliseconds until the next timer; -1 when there is none.
function __zippWorkerNextTimer() {
  var next = -1, now = Date.now();
  for (var id in __timers) {
    var wait = Math.max(0, __timers[id][0] - now);
    if (next < 0 || wait < next) next = wait;
  }
  return next;
}
// Run at most one due timer (earliest first) so `worker.rs::settle` can flush
// microtasks between callbacks and check `inbox` / `Terminate` without starvation.
function __zippWorkerRunTimers() {
  var now = Date.now(), bestId = null, best = null;
  for (var id in __timers) {
    var t = __timers[id];
    if (t[0] <= now && (!best || t[0] < best[0] || (t[0] === best[0] && t[4] < best[4]))) {
      bestId = id;
      best = t;
    }
  }
  if (!best) return 0;
  if (!best[3]) delete __timers[bestId];
  else best[0] = now + best[3];
  try { best[1].apply(self, best[2]); }
  catch (e) { __zippWorkerReportError(e); }
  // Re-anchor repeating intervals after the callback returns so slow callbacks
  // do not queue catch-up bursts that starve messages or Terminate.
  if (best[3] && __timers[bestId] === best) {
    best[0] = Date.now() + best[3];
  }
  return 1;
}

// ---- fetch --------------------------------------------------------------------
// The body is fetched once, as bytes; `text()` and `json()` decode them.
var Headers = function (init) {
  this._h = Object.create(null);
  if (init) {
    if (init instanceof Headers) {
      for (var k in init._h) this._h[k] = init._h[k];
    } else if (Array.isArray(init)) {
      for (var i = 0; i < init.length; i++) {
        if (init[i] && init[i].length >= 2) this.append(init[i][0], init[i][1]);
      }
    } else if (typeof init === "object") {
      for (var ok in init) this.set(ok, init[ok]);
    }
  }
};
Headers.prototype.get = function (k) { k = String(k).toLowerCase(); return k in this._h ? this._h[k] : null; };
Headers.prototype.has = function (k) { return String(k).toLowerCase() in this._h; };
Headers.prototype.set = function (k, v) { this._h[String(k).toLowerCase()] = String(v); };
Headers.prototype.append = function (k, v) {
  k = String(k).toLowerCase(); v = String(v);
  this._h[k] = k in this._h ? this._h[k] + ", " + v : v;
};
Headers.prototype.delete = function (k) { delete this._h[String(k).toLowerCase()]; };
Headers.prototype.forEach = function (fn, that) { for (var k in this._h) fn.call(that, this._h[k], k, this); };
Headers.prototype.entries = function () {
  var keys = Object.keys(this._h).sort(), h = this._h, idx = 0;
  var iter = { next: function () { return idx < keys.length ? { value: [keys[idx], h[keys[idx++]]], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
Headers.prototype.keys = function () {
  var keys = Object.keys(this._h).sort(), idx = 0;
  var iter = { next: function () { return idx < keys.length ? { value: keys[idx++], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
Headers.prototype.values = function () {
  var keys = Object.keys(this._h).sort(), h = this._h, idx = 0;
  var iter = { next: function () { return idx < keys.length ? { value: h[keys[idx++]], done: false } : { value: undefined, done: true }; } };
  if (typeof Symbol === "function" && Symbol.iterator) iter[Symbol.iterator] = function () { return iter; };
  return iter;
};
if (typeof Symbol === "function" && Symbol.iterator) {
  Headers.prototype[Symbol.iterator] = Headers.prototype.entries;
}

function __readStreamBytes(stream) {
  var reader = stream.getReader();
  var chunks = [], total = 0;
  function pump() {
    return reader.read().then(function (r) {
      if (r.done) {
        reader.releaseLock();
        var out = new Uint8Array(total), off = 0;
        for (var i = 0; i < chunks.length; i++) { out.set(chunks[i], off); off += chunks[i].byteLength; }
        return out;
      }
      var b = __blobPartToBytes(r.value);
      chunks.push(b); total += b.byteLength;
      return pump();
    });
  }
  return pump();
}

function Response(body, init) {
  init = init || {};
  this.status = init.status !== undefined ? Number(init.status) : 200;
  this.ok = this.status >= 200 && this.status < 300;
  this.statusText = init.statusText !== undefined ? String(init.statusText) : (this.ok ? "OK" : "");
  this.url = init.url || "";
  this.redirected = !!init.redirected;
  this.type = init.type || "default";
  this.bodyUsed = false;
  this.headers = new Headers(init.headers);
  this._stream = null;
  if (body instanceof ReadableStream) {
    this._bytes = null;
    this._stream = body;
  } else if (body === undefined || body === null) {
    this._bytes = new Uint8Array(0);
  } else if (body instanceof URLSearchParams) {
    this._bytes = new TextEncoder().encode(body.toString());
    if (!this.headers.has("content-type")) this.headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
  } else if (body instanceof Blob) {
    this._bytes = body._bytes.slice(0);
    if (body.type && !this.headers.has("content-type")) this.headers.set("content-type", body.type);
  } else if (body instanceof ArrayBuffer || ArrayBuffer.isView(body)) {
    this._bytes = __blobPartToBytes(body).slice(0);
  } else {
    this._bytes = new TextEncoder().encode(String(body));
    if (!this.headers.has("content-type")) this.headers.set("content-type", "text/plain;charset=UTF-8");
  }
}
Response._fromFetch = function (bytes, status, url, contentType, extraHeaders, redirected, respType, statusText) {
  var type = contentType || (/\.wasm(\?|#|$)/.test(url) ? "application/wasm" : /\.m?js(\?|#|$)/.test(url) ? "text/javascript" : /\.json(\?|#|$)/.test(url) ? "application/json" : "");
  var initHdrs = {};
  if (extraHeaders && typeof extraHeaders === "object") {
    for (var k in extraHeaders) initHdrs[k] = extraHeaders[k];
  }
  if (type && !initHdrs["content-type"]) initHdrs["content-type"] = type;
  var r = new Response(null, {
    status: status,
    statusText: statusText !== undefined ? statusText : (status >= 200 && status < 300 ? "OK" : "Error"),
    headers: initHdrs,
    url: url,
    redirected: redirected,
    type: respType || "basic"
  });
  r._bytes = bytes || new Uint8Array(0);
  return r;
};
Response.json = function (data, init) {
  init = init || {};
  var hdrs = new Headers(init.headers);
  if (!hdrs.has("content-type")) hdrs.set("content-type", "application/json");
  return new Response(JSON.stringify(data), { status: init.status !== undefined ? init.status : 200, statusText: init.statusText, headers: hdrs });
};
Response.redirect = function (url, status) {
  var st = status === undefined ? 302 : Number(status);
  return new Response(null, { status: st, headers: { location: new URL(url, location.href).href } });
};
Response.error = function () {
  var r = new Response(null, { status: 0, statusText: "", type: "error" });
  r.status = 0; r.ok = false; return r;
};
Object.defineProperty(Response.prototype, "body", {
  get: function () {
    if (this._stream) return this._stream;
    var self_ = this, bytes = this._bytes;
    this._stream = new ReadableStream({
      start: function (c) {
        if (bytes && bytes.byteLength > 0) c.enqueue(bytes.slice(0));
        c.close();
      }
    });
    var origGetReader = this._stream.getReader.bind(this._stream);
    this._stream.getReader = function () { self_.bodyUsed = true; return origGetReader(); };
    return this._stream;
  },
  configurable: true
});
Response.prototype._consumeBytes = function () {
  if (this.bodyUsed) return Promise.reject(new TypeError("Body has already been consumed."));
  this.bodyUsed = true;
  if (this._stream && this._bytes === null) return __readStreamBytes(this._stream);
  return Promise.resolve(this._bytes ? this._bytes.slice(0) : new Uint8Array(0));
};
Response.prototype.arrayBuffer = function () { return this._consumeBytes().then(function (b) { return b.buffer; }); };
Response.prototype.bytes = function () { return this._consumeBytes(); };
Response.prototype.text = function () { return this._consumeBytes().then(function (b) { return new TextDecoder().decode(b); }); };
Response.prototype.json = function () { return this.text().then(JSON.parse); };
Response.prototype.blob = function () {
  var ct = this.headers.get("content-type") || "";
  return this._consumeBytes().then(function (b) { return new Blob([b], { type: ct }); });
};
Response.prototype.clone = function () {
  if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
  if (this._stream && this._bytes === null) {
    var pair = this._stream.tee();
    this._stream = pair[0];
    return new Response(pair[1], { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, redirected: this.redirected, type: this.type });
  }
  return Response._fromFetch(this._bytes ? this._bytes.slice(0) : new Uint8Array(0), this.status, this.url, this.headers.get("content-type") || "", this.headers._h, this.redirected, this.type, this.statusText);
};
var Request = function (input, init) {
  init = init || {};
  var raw = input && input.url ? input.url : (input && input.href ? input.href : String(input));
  this.url = __zippAbsoluteUrl(raw);
  this.method = String(init.method || (input && input.method) || "GET").toUpperCase();
  this.headers = new Headers(init.headers || (input && input.headers && input.headers._h) || {});
  this.body = init.body !== undefined ? init.body : (input && input.body !== undefined ? input.body : null);
  this.credentials = init.credentials || (input && input.credentials) || "same-origin";
  this.redirect = init.redirect || (input && input.redirect) || "follow";
  this.mode = init.mode || (input && input.mode) || "cors";
  this.cache = init.cache || (input && input.cache) || "default";
  this.signal = init.signal || (input && input.signal) || null;
};
Request.prototype.clone = function () { return new Request(this); };
var fetch = function (input, init) {
  init = init || {};
  var signal = init.signal || (input && input.signal) || null;
  if (signal && signal.aborted) {
    return Promise.reject(signal.reason !== undefined ? signal.reason : new DOMException("The operation was aborted.", "AbortError"));
  }
  var rawUrl = input && input.url ? input.url : String(input && input.href ? input.href : input);
  var url = (rawUrl.indexOf("blob:") === 0 || rawUrl.indexOf("data:") === 0) ? rawUrl : new URL(rawUrl, location.href).href;
  var method = String(init.method || (input && input.method) || "GET").toUpperCase();
  var creds = init.credentials || (input && input.credentials) || "same-origin";
  var credentials = creds === "omit" ? "omit" : (creds === "include" ? "include" : "same-origin");
  var optsJson = JSON.stringify({
    redirect: init.redirect || (input && input.redirect) || "follow",
    mode: init.mode || (input && input.mode) || "cors",
    cache: init.cache || (input && input.cache) || "default"
  });
  var rawHdrs = init.headers || (input && input.headers) || {};
  var hdrObj = {};
  if (typeof rawHdrs.forEach === "function") rawHdrs.forEach(function (v, k) { hdrObj[String(k)] = String(v); });
  else if (Array.isArray(rawHdrs)) { for (var hi = 0; hi < rawHdrs.length; hi++) if (rawHdrs[hi] && rawHdrs[hi].length >= 2) hdrObj[String(rawHdrs[hi][0])] = String(rawHdrs[hi][1]); }
  else if (rawHdrs && rawHdrs._h) { for (var hk in rawHdrs._h) hdrObj[hk] = String(rawHdrs._h[hk]); }
  else if (rawHdrs && typeof rawHdrs === "object") { for (var ok in rawHdrs) hdrObj[ok] = String(rawHdrs[ok]); }
  var rawBody = init.body !== undefined ? init.body : (input && input.body !== undefined ? input.body : null);
  return new Promise(function (resolve, reject) {
    if (signal && signal.aborted) {
      reject(signal.reason !== undefined ? signal.reason : new DOMException("The operation was aborted.", "AbortError"));
      return;
    }
    try {
      if (method === "GET" && (url.indexOf("blob:") === 0 || url.indexOf("data:") === 0)) {
        var info = JSON.parse(__zippHostCall("http_bytes", url, credentials));
        if (__zippHostBytes.length < info.len) __zippHostBytes = new Uint8Array(Math.max(info.len, __zippHostBytes.length * 2));
        __zippHostCall("take_bytes");
        resolve(Response._fromFetch(__zippHostBytes.slice(0, info.len), info.status, url, info.contentType || ""));
        return;
      }
      var ct = "";
      for (var ck in hdrObj) { if (ck.toLowerCase() === "content-type") { ct = hdrObj[ck]; break; } }
      var body = "";
      if (rawBody != null) {
        if (rawBody instanceof URLSearchParams) {
          body = rawBody.toString();
          if (!ct) ct = "application/x-www-form-urlencoded;charset=UTF-8";
        } else if (rawBody instanceof FormData) {
          var boundary = "----ZippFormBoundary" + Math.random().toString(36).slice(2);
          var parts = [], enc = new TextEncoder();
          for (var fi = 0; fi < rawBody._entries.length; fi++) {
            var fn = rawBody._entries[fi][0], fv = rawBody._entries[fi][1];
            if (fv instanceof Blob) {
              var fname = (fv instanceof File && fv.name) ? fv.name : "blob";
              parts.push(enc.encode("--" + boundary + "\r\nContent-Disposition: form-data; name=\"" + fn.replace(/"/g, "%22") + "\"; filename=\"" + fname.replace(/"/g, "%22") + "\"\r\nContent-Type: " + (fv.type || "application/octet-stream") + "\r\n\r\n"));
              parts.push(fv._bytes || new Uint8Array(0));
              parts.push(enc.encode("\r\n"));
            } else {
              parts.push(enc.encode("--" + boundary + "\r\nContent-Disposition: form-data; name=\"" + fn.replace(/"/g, "%22") + "\"\r\n\r\n" + String(fv) + "\r\n"));
            }
          }
          parts.push(enc.encode("--" + boundary + "--\r\n"));
          var tot = 0; for (var pi = 0; pi < parts.length; pi++) tot += parts[pi].byteLength;
          var joined = new Uint8Array(tot), pos = 0;
          for (var pj = 0; pj < parts.length; pj++) { joined.set(parts[pj], pos); pos += parts[pj].byteLength; }
          body = "B64:" + __u8ToBase64(joined);
          ct = "multipart/form-data; boundary=" + boundary;
        } else if (rawBody instanceof Blob) {
          body = "B64:" + __u8ToBase64(rawBody._bytes || new Uint8Array(0));
          if (!ct && rawBody.type) ct = rawBody.type;
        } else if (rawBody instanceof ArrayBuffer || ArrayBuffer.isView(rawBody)) {
          body = "B64:" + __u8ToBase64(__blobPartToBytes(rawBody));
          if (!ct) ct = "application/octet-stream";
        } else {
          body = String(rawBody);
          if (!ct && body.length > 0) ct = "text/plain;charset=UTF-8";
        }
      }
      var r = JSON.parse(__zippHostCall("http", method, url, body, ct, credentials, JSON.stringify(hdrObj), optsJson));
      var bytes;
      if (r.bodyId) {
        var len = Number(__zippHostCall("take_fetch_body", String(r.bodyId)));
        if (len > 0) {
          if (__zippHostBytes.length < len) __zippHostBytes = new Uint8Array(Math.max(len, __zippHostBytes.length * 2));
          __zippHostCall("take_bytes");
          bytes = __zippHostBytes.slice(0, len);
        } else if (len === 0) {
          bytes = new Uint8Array(0);
        } else {
          bytes = new TextEncoder().encode(r.body || "");
        }
      } else {
        bytes = new TextEncoder().encode(r.body || "");
      }
      resolve(Response._fromFetch(bytes, r.status, r.url || url, r.contentType || "", r.headers, r.redirected, r.type, r.statusText));
    } catch (e) {
      reject(new TypeError("Failed to fetch " + url + ": " + ((e && e.message) || e)));
    }
  });
};
var importScripts = function () {
  for (var i = 0; i < arguments.length; i++) {
    var url = new URL(String(arguments[i]), location.href).href;
    var r = JSON.parse(__zippHostCall("http", "GET", url, "", ""));
    if (!r.ok) throw new Error("importScripts: " + url + " answered " + r.status);
    var code = "";
    if (r.bodyId) {
      var len = Number(__zippHostCall("take_fetch_body", String(r.bodyId)));
      if (len > 0) {
        if (__zippHostBytes.length < len) __zippHostBytes = new Uint8Array(Math.max(len, __zippHostBytes.length * 2));
        __zippHostCall("take_bytes");
        code = new TextDecoder().decode(__zippHostBytes.slice(0, len));
      } else if (len < 0) {
        code = r.body || "";
      }
    } else {
      code = r.body || "";
    }
    var prepared = __zippHostCall("prepare_script", code);
    (0, eval)(prepared);
  }
};

// ---- Messages -------------------------------------------------------------------
var __zippListeners = Object.create(null);
var addEventListener = function (type, fn, opts) {
  if (!fn) return;
  type = String(type);
  var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
  var once = !!(opts && typeof opts === "object" && opts.once);
  var sig = opts && typeof opts === "object" ? opts.signal : null;
  if (sig && sig.aborted) return;
  __listenerId(fn);
  var list = __zippListeners[type] || (__zippListeners[type] = []);
  for (var i = 0; i < list.length; i++) {
    if (__sameListener(list[i].fn, fn) && list[i].cap === cap) return;
  }
  list.push({ fn: fn, cap: cap, once: once });
  if (sig && typeof sig.addEventListener === "function") {
    sig.addEventListener("abort", function () { removeEventListener(type, fn, cap); }, { once: true });
  }
};
var removeEventListener = function (type, fn, opts) {
  if (!fn) return;
  var list = __zippListeners[String(type)];
  if (!list) return;
  var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
  __zippListeners[String(type)] = list.filter(function (e) { return !(__sameListener(e.fn, fn) && e.cap === cap); });
};
var dispatchEvent = function (ev) {
  if (!ev || !ev.type) return true;
  __zippWorkerDispatch(ev.type, ev);
  return !ev.defaultPrevented;
};
var postMessage = function (data) { __zippHostCall("worker_reply", __zippClone.encode(data)); };
var close = function () { __zippHostCall("worker_close"); };
function __zippWorkerDispatch(type, event) {
  var handler = self["on" + type];
  if (typeof handler !== "function") handler = type === "message" ? onmessage : type === "error" ? onerror : type === "messageerror" ? onmessageerror : null;
  var list = (__zippListeners[type] || []).slice();
  if (typeof handler === "function") {
    try {
      var hr = handler.call(self, event);
      if (hr && typeof hr.then === "function") hr.then(null, __zippWorkerReportError);
    } catch (e) {
      __zippWorkerReportError(e);
    }
  }
  for (var i = 0; i < list.length; i++) {
    if (event._immediateStopped) break;
    var entry = list[i];
    if (entry.once) removeEventListener(type, entry.fn, entry.cap);
    try {
      var result = typeof entry.fn === "function" ? entry.fn.call(self, event) : entry.fn.handleEvent(event);
      if (result && typeof result.then === "function") result.then(null, __zippWorkerReportError);
    } catch (e) {
      __zippWorkerReportError(e);
    }
  }
}
// A message from the page.
function __zippWorkerReceive(payload) {
  var data = null, evType = "message";
  try { data = __zippClone.decode(payload); }
  catch (e) { evType = "messageerror"; data = null; }
  var event = new MessageEvent(evType, { data: data, origin: "", ports: [], source: null });
  event.target = self;
  event.currentTarget = self;
  __zippWorkerDispatch(event.type, event);
}
// An uncaught error: the page's Worker hears it as an `error` event.
function __zippWorkerReportError(e) {
  var text = (e && (e.stack || e.message)) || String(e);
  env.log("error", "Uncaught " + text);
  __zippHostCall("worker_error", (e && e.message) || String(e));
}

[["DOMException", DOMException], ["Event", Event], ["MessageEvent", MessageEvent], ["ErrorEvent", ErrorEvent], ["EventTarget", EventTarget],
 ["URL", URL], ["URLSearchParams", URLSearchParams], ["location", location], ["navigator", navigator],
 ["ReadableStream", ReadableStream], ["WritableStream", WritableStream], ["TransformStream", TransformStream],
 ["TextDecoderStream", TextDecoderStream], ["TextEncoderStream", TextEncoderStream],
 ["File", File], ["FormData", FormData], ["MessagePort", MessagePort], ["MessageChannel", MessageChannel],
 ["performance", performance], ["crypto", crypto], ["btoa", btoa], ["atob", atob],
 ["structuredClone", structuredClone], ["queueMicrotask", queueMicrotask], ["AbortSignal", AbortSignal], ["AbortController", AbortController],
 ["setTimeout", setTimeout], ["setInterval", setInterval], ["clearTimeout", clearTimeout],
 ["clearInterval", clearInterval], ["Headers", Headers], ["Response", Response], ["Request", Request], ["Blob", Blob], ["fetch", fetch],
 ["importScripts", importScripts], ["addEventListener", addEventListener],
 ["removeEventListener", removeEventListener], ["dispatchEvent", dispatchEvent], ["postMessage", postMessage], ["close", close],
 ["console", console], ["self", self]].forEach(function (pair) {
  try { globalThis[pair[0]] = pair[1]; } catch (e) {}
});
