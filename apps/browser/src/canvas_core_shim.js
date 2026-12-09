// Core <canvas>, <img>, ImageBitmap, animation-frame, and lightweight bridge
// hooks kept in the base shim so pages without WebGL, Canvas2D, WebAudio,
// WebGPU, WebUSB, or Web Workers avoid parsing ~190 KB of unused JS.
var __zippAnimationFrame, __zippHasAnimationFrame, __zippWebGLContexts, __zippPresentCanvases, createImageBitmap, Image, ImageBitmap;
var __zippCanvasContexts = [];
var __zippCanvasCount = 0;
var __zippWorkerDeliver = function (id, kind, payload) {
  if (typeof globalThis.__zippWorkerDeliverImpl === "function") {
    return globalThis.__zippWorkerDeliverImpl(id, kind, payload);
  }
};
var __zippVideoSync = function (json) {
  if (typeof globalThis.__zippVideoSyncImpl === "function") {
    return globalThis.__zippVideoSyncImpl(json);
  }
};
(function () {
  "use strict";

  function ensureShim(name) {
    if (typeof globalThis.__zippLoadShim === "function") {
      globalThis.__zippLoadShim(name);
    }
  }

  // ---- <canvas> -----------------------------------------------------------
  ["width", "height"].forEach(function (dim) {
    var fallback = dim === "width" ? 300 : 150;
    var store = "__" + dim;
    Object.defineProperty(Element.prototype, dim, {
      configurable: true,
      get: function () {
        if (this.tagName === "IMG") {
          var given = this.getAttribute(dim);
          if (given !== null) return parseInt(given, 10) || 0;
          if (this.complete === false || !this.getAttribute("src")) return 0;
          return imageSize(this)[dim === "width" ? 0 : 1];
        }
        if (this.tagName !== "CANVAS") return this[store];
        var v = this.getAttribute(dim);
        return v === null ? fallback : (parseInt(v, 10) || 0);
      },
      set: function (v) {
        if (this.tagName === "IMG") { this.setAttribute(dim, String(Math.max(0, Math.floor(Number(v)) || 0))); return; }
        if (this.tagName !== "CANVAS") { this[store] = v; return; }
        this.setAttribute(dim, String(Math.max(0, Math.floor(Number(v)) || 0)));
        var ctx = this._zippCanvasContext;
        if (ctx) {
          ctx._cmd(["resize", this.width, this.height]);
          if (ctx._onResize) ctx._onResize();
        }
      },
    });
  });

  // One context per canvas: asking for another kind than it has gives null.
  Element.prototype.getContext = function (type, attributes) {
    if (this.tagName !== "CANVAS") return undefined;
    type = String(type);
    var gl = type === "webgl" || type === "experimental-webgl" ? 1 : type === "webgl2" ? 2 : 0;
    if (type === "2d") {
      var current = this._zippCanvasContext;
      if (current) return current._isCanvas2D ? current : null;
      if (this._zippGPUContext) return null;
      ensureShim("canvas2d");
      var C2D = globalThis.CanvasRenderingContext2D;
      if (typeof C2D !== "function") return null;
      this._zippCanvasContext = new C2D(this, attributes);
      return this._zippCanvasContext;
    }
    if (gl) {
      var existing = this._zippCanvasContext;
      if (existing) return existing._version === gl ? existing : null;
      if (this._zippGPUContext) return null;
      ensureShim("webgl");
      var GL = gl === 2 ? globalThis.WebGL2RenderingContext : globalThis.WebGLRenderingContext;
      if (typeof GL !== "function") return null;
      this._zippCanvasContext = new GL(this, attributes);
      return this._zippCanvasContext;
    }
    if (type === "webgpu") {
      if (this._zippCanvasContext) return null;
      ensureShim("webgpu");
      if (typeof globalThis.__zippWebGPUContext !== "function") return null;
      if (!this._zippGPUContext) this._zippGPUContext = globalThis.__zippWebGPUContext(this);
      return this._zippGPUContext;
    }
    return null;
  };
  Element.prototype.toDataURL = function () {
    var ctx = this._zippCanvasContext;
    if (ctx && typeof ctx._toDataURL === "function") return ctx._toDataURL();
    return "data:,";
  };
  Element.prototype.toBlob = function (callback, type) {
    var mime = type ? String(type) : "image/png";
    var url = this.toDataURL();
    var comma = url.indexOf(",");
    var bytes = new Uint8Array(0);
    if (comma >= 0 && url.slice(0, comma).indexOf(";base64") >= 0) {
      try {
        var bin = atob(url.slice(comma + 1));
        bytes = new Uint8Array(bin.length);
        for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      } catch (e) {}
    }
    var blob = new Blob([bytes], { type: mime });
    blob._url = url;
    setTimeout(function () { callback(blob); }, 0);
  };
  if (typeof Element.prototype.setPointerCapture !== "function") {
    Element.prototype.setPointerCapture = function () {};
    Element.prototype.releasePointerCapture = function () {};
    Element.prototype.hasPointerCapture = function () { return false; };
  }

  // ---- <img>: `src` loads, then `onload` ------------------------------------
  function imageSize(img) {
    var src = img.getAttribute("src");
    if (img.__sizeOf !== src) {
      var info = null;
      try { info = JSON.parse(__zippHostCall("image_info", __zippAbsoluteUrl(src || ""))); } catch (e) {}
      img.__sizeOf = src;
      img.__size = info && info.width > 0 ? [info.width, info.height] : [0, 0];
    }
    return img.__size;
  }
  Object.defineProperty(Element.prototype, "naturalWidth", {
    configurable: true,
    get: function () { return this.tagName === "IMG" && this.getAttribute("src") ? imageSize(this)[0] : 0; },
  });
  Object.defineProperty(Element.prototype, "naturalHeight", {
    configurable: true,
    get: function () { return this.tagName === "IMG" && this.getAttribute("src") ? imageSize(this)[1] : 0; },
  });
  Object.defineProperty(Element.prototype, "src", {
    configurable: true,
    get: function () { var v = this.getAttribute("src"); return v === null ? "" : v; },
    set: function (v) {
      var next = String(v);
      this.setAttribute("src", next);
      if (this.tagName !== "IMG") return;
      var img = this;
      var token = (img.__srcToken = (img.__srcToken || 0) + 1);
      img.complete = false;
      img.__sizeOf = undefined;
      if (!next) {
        img.complete = true;
        return;
      }
      setTimeout(function () {
        if (img.__srcToken !== token) return;
        var sz = imageSize(img);
        var ok = sz && sz[0] > 0 && sz[1] > 0;
        img.complete = true;
        var evName = ok ? "load" : "error";
        if (img.dispatchEvent) {
          try {
            img.dispatchEvent(typeof Event === "function" ? new Event(evName) : { type: evName, target: img });
          } catch (e) {}
        }
      }, 0);
    },
  });
  Image = function Image(width, height) {
    var img = document.createElement("img");
    if (width !== undefined) img.setAttribute("width", String(width));
    if (height !== undefined) img.setAttribute("height", String(height));
    img.complete = false;
    return img;
  };
  window.Image = Image;
  Element.prototype.decode = function () { return Promise.resolve(); };

  ImageBitmap = function ImageBitmap(src, size, ownedBlob) {
    this.src = src;
    this.width = size[0];
    this.height = size[1];
    this._ownedBlob = !!ownedBlob;
  };
  ImageBitmap.prototype.close = function () {
    if (this._ownedBlob && this.src) {
      var u = this.src;
      this._ownedBlob = false;
      setTimeout(function () { try { URL.revokeObjectURL(u); } catch (e) {} }, 10000);
    }
  };
  window.ImageBitmap = ImageBitmap;

  createImageBitmap = function (source) {
    if (source instanceof ImageBitmap) return Promise.resolve(source);
    if (source && source.tagName === "IMG") {
      return Promise.resolve(new ImageBitmap(__zippAbsoluteUrl(source.getAttribute("src") || ""), imageSize(source), false));
    }
    if (source && (source._url || (typeof Blob === "function" && source instanceof Blob) || source._bytes)) {
      var url = source._url;
      var owned = false;
      if (!url) {
        url = URL.createObjectURL(source instanceof Blob ? source : new Blob([source._bytes || new Uint8Array(0)]));
        owned = true;
      }
      var info = null;
      try { info = JSON.parse(__zippHostCall("image_info", url)); } catch (e) {}
      return Promise.resolve(new ImageBitmap(url, info && info.width > 0 ? [info.width, info.height] : [0, 0], owned));
    }
    return Promise.reject(new TypeError("createImageBitmap: unsupported source"));
  };
  window.createImageBitmap = createImageBitmap;

  // ---- Frames ---------------------------------------------------------------
  // Bit 1: another frame is wanted. Bit 2: the DOM changed, so relayout/repaint.
  // Bit 4: script called focus() on an element.
  __zippAnimationFrame = function (now, layoutEpoch) {
    if (layoutEpoch !== undefined && typeof __zippSetLayoutEpoch === "function") {
      __zippSetLayoutEpoch(layoutEpoch);
    }
    var mutations = __domMutations;
    var ts = typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : now;
    var t0 = Date.now();
    __zippRunAnimationFrame(ts);
    var rafMs = Date.now() - t0;
    // Skip draining timers inside the same rAF slice if the frame callback
    // itself already used a full frame budget; timers will run on the next
    // `run_tasks` tick instead of stacking on top of a heavy hydration pass.
    if (rafMs < 16) {
      __zippDrainQueues(8);
    }
    for (var i = 0; i < __zippCanvasContexts.length; i++) {
      var ctx = __zippCanvasContexts[i];
      if (!ctx._dirty && (!ctx._cmds || ctx._cmds.length === 0)) continue;
      try { ctx._present(); } catch (e) { if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e; console.error("canvas: " + e); }
    }
    return (__rafQueue.length > 0 ? 1 : 0)
      | (__domMutations !== mutations ? 2 : 0)
      | (typeof __zippFocusDirty !== "undefined" && __zippFocusDirty ? 4 : 0);
  };
  __zippHasAnimationFrame = function () { return __rafQueue.length; };
  __zippWebGLContexts = function () { return __zippCanvasContexts.length; };
  __zippPresentCanvases = function () {
    for (var i = 0; i < __zippCanvasContexts.length; i++) {
      var ctx = __zippCanvasContexts[i];
      if (!ctx._dirty && (!ctx._cmds || ctx._cmds.length === 0)) continue;
      try { ctx._present(); } catch (e) { if (typeof __isHostLimitErr === "function" && __isHostLimitErr(e)) throw e; console.error("canvas: " + e); }
    }
  };
})();
