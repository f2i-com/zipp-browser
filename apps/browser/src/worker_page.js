// `Worker`, as a page sees it: each runs on a thread of its own, in a VM of
// its own (worker.rs). Messages cross as clones (clone.js); the event bridge
// hands the page what its workers sent (`__zippWorkerDeliver`) when the window
// next wakes.
(function () {
  "use strict";
  if (globalThis.__zippWorkerPageInstalled) return;
  globalThis.__zippWorkerPageInstalled = true;
  var workers = {};
  function Worker(url, options) {
    if (!(this instanceof Worker)) throw new TypeError("Worker constructor: 'new' is required");
    var href = __zippAbsoluteUrl(url && url.href ? url.href : String(url));
    var type = options && options.type === "module" ? "module" : "classic";
    this._id = Number(__zippHostCall("worker_start", href, type, String((options && options.name) || "")));
    this._listeners = {};
    this.onmessage = null;
    this.onerror = null;
    this.onmessageerror = null;
    workers[this._id] = this;
  }
  Worker.prototype.postMessage = function (data) {
    if (this._id) __zippHostCall("worker_post", String(this._id), __zippClone.encode(data));
  };
  Worker.prototype.terminate = function () {
    if (!this._id) return;
    __zippHostCall("worker_terminate", String(this._id));
    delete workers[this._id];
    this._id = 0;
  };
  Worker.prototype.addEventListener = function (type, fn, opts) {
    if (!fn) return;
    if (typeof __listenerId === "function") __listenerId(fn);
    var list = (this._listeners[type] = this._listeners[type] || []);
    for (var i = 0; i < list.length; i++) {
      if (typeof __sameListener === "function" ? __sameListener(list[i], fn) : list[i] === fn) return;
    }
    list.push(fn);
    if (opts && opts.signal) {
      var self_ = this;
      if (opts.signal.aborted) { this.removeEventListener(type, fn); return; }
      opts.signal.addEventListener("abort", function () { self_.removeEventListener(type, fn); }, { once: true });
    }
  };
  Worker.prototype.removeEventListener = function (type, fn) {
    if (!fn) return;
    var list = this._listeners[type];
    if (list) this._listeners[type] = list.filter(function (f) {
      return typeof __sameListener === "function" ? !__sameListener(f, fn) : f !== fn;
    });
  };
  Worker.prototype.dispatchEvent = function (event) {
    var handler = this["on" + event.type];
    var list = (this._listeners[event.type] || []).slice();
    if (typeof handler === "function") list.unshift(handler);
    for (var i = 0; i < list.length; i++) {
      try {
        if (typeof list[i] === "function") list[i].call(this, event);
        else if (list[i] && typeof list[i].handleEvent === "function") list[i].handleEvent(event);
      } catch (e) {
        env.log("error", "worker " + event.type + " listener threw: " + ((e && (e.stack || e.message)) || e));
      }
    }
    return true;
  };
  globalThis.__zippWorkerDeliverImpl = function (id, kind, payload) {
    var worker = workers[id];
    if (!worker) return;
    var event = { type: kind, target: worker, currentTarget: worker, preventDefault: function () {}, stopPropagation: function () {} };
    if (kind === "message") {
      try { event.data = __zippClone.decode(payload); }
      catch (e) { event.type = "messageerror"; event.data = null; }
    } else {
      event.message = payload;
      event.filename = "";
      event.lineno = 0;
      event.colno = 0;
      event.error = new Error(payload);
    }
    worker.dispatchEvent(event);
  };
  globalThis.Worker = Worker;
  if (typeof window !== "undefined" && window !== globalThis) window.Worker = Worker;
})();
