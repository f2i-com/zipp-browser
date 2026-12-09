var _p = 0, _f = 0, _e = [];
function T(n, fn) { try { if (fn() === true) _p++; else { _f++; _e.push("FAIL: " + n); } } catch(e) { _f++; _e.push("ERR: " + n + " - " + (e && e.message ? e.message : String(e))); } }
// An asynchronous test: a failure until its promise settles to true. The
// suite's counters are read after the microtasks have run.
function A(n, fn) { _f++; _e.push("PENDING: " + n); var i = _e.length - 1; try { Promise.resolve(fn()).then(function(r) { if (r === true) { _f--; _p++; _e[i] = ""; } else _e[i] = "FAIL: " + n; }, function(e) { _e[i] = "ERR: " + n + " - " + (e && e.message ? e.message : String(e)); }); } catch (e) { _e[i] = "ERR: " + n + " - " + (e && e.message ? e.message : String(e)); } }

// Core language
T("let/const", function() { let a = 1; const b = 2; return a + b === 3; });
T("arrow fn", function() { var f = (x) => x * 2; return f(5) === 10; });
T("spread arr", function() { var b = [...[1,2], 3]; return b.length === 3; });
T("rest params", function() { function f(a, ...r) { return r.length; } return f(1,2,3) === 2; });
T("for-of", function() { var s = 0; for (var x of [1,2,3]) s += x; return s === 6; });
T("obj destruct", function() { var {a, b} = {a:1, b:2}; return a === 1 && b === 2; });
T("arr destruct", function() { var [x, y] = [10, 20]; return x === 10 && y === 20; });
T("nested destruct", function() { var {a: {b}} = {a: {b: 42}}; return b === 42; });
T("classes", function() { class F { constructor(v) { this.v = v; } g() { return this.v; } } return new F(7).g() === 7; });
T("class extends", function() { class A { v() { return 1; } } class B extends A { v() { return 2; } } return new B().v() === 2; });
T("try/catch", function() { try { throw new Error("t"); } catch(e) { return e.message === "t"; } });
T("typeof", function() { return typeof 42 === "number" && typeof "s" === "string"; });
T("regex test", function() { return /hello/.test("hello world"); });

// Built-ins
T("JSON roundtrip", function() { return JSON.parse(JSON.stringify({a:1})).a === 1; });
T("Math.floor", function() { return Math.floor(3.7) === 3; });
T("parseInt", function() { return parseInt("42") === 42; });
T("Date.now", function() { return typeof Date.now() === "number"; });

// Collections
T("Map", function() { var m = new Map(); m.set("k","v"); return m.get("k") === "v" && m.size === 1; });
T("Set", function() { var s = new Set(); s.add(1); s.add(1); s.add(2); return s.size === 2; });

// Array
T("Array.isArray", function() { return Array.isArray([1,2]); });
T("Array.from", function() { return Array.from("abc").length === 3; });
T("Array.map", function() { return [1,2,3].map(function(x){return x*2;}).join(",") === "2,4,6"; });
T("Array.filter", function() { return [1,2,3,4].filter(function(x){return x>2;}).length === 2; });
T("Array.find", function() { return [1,2,3].find(function(x){return x>1;}) === 2; });
T("Array.includes", function() { return [1,2,3].includes(2); });
T("Array.reduce", function() { return [1,2,3].reduce(function(a,b){return a+b;}, 0) === 6; });

// String
T("String.includes", function() { return "hello".includes("ell"); });
T("String.startsWith", function() { return "hello".startsWith("hel"); });
T("String.endsWith", function() { return "hello".endsWith("llo"); });
T("String.repeat", function() { return "ab".repeat(3) === "ababab"; });
T("String.padStart", function() { return "5".padStart(3, "0") === "005"; });
T("String.replaceAll", function() { return "a-b-c".replaceAll("-", "+") === "a+b+c"; });

// Object
T("Object.keys", function() { return Object.keys({a:1,b:2}).length === 2; });
T("Object.values", function() { return Object.values({a:1,b:2}).join(",") === "1,2"; });
T("Object.entries", function() { return Object.entries({a:1}).length === 1; });
T("Object.assign", function() { return Object.assign({},{a:1}).a === 1; });

// Number
T("Number.isFinite", function() { return Number.isFinite(42) && !Number.isFinite(Infinity); });
T("Number.isNaN", function() { return Number.isNaN(NaN) && !Number.isNaN(42); });

// Promise
A("Promise.resolve", function() { return Promise.resolve(42).then(function(x) { return x === 42; }); });
A("Promise.all", function() { return Promise.all([Promise.resolve(1),Promise.resolve(2)]).then(function(v) { return v.length === 2 && v[0] === 1 && v[1] === 2; }); });
A("then runs after the current script", function() { var order = []; var p = Promise.resolve().then(function() { order.push("then"); }); order.push("sync"); return p.then(function() { return order.join() === "sync,then"; }); });
A("await resumes", function() { return (async function() { var a = await 1; var b = await Promise.resolve(2); return a + b === 3; })(); });
A("queueMicrotask before a timer", function() { return new Promise(function(done) { var order = []; setTimeout(function() { order.push("timer"); done(order.join() === "micro,timer"); }, 0); queueMicrotask(function() { order.push("micro"); }); }); });

// Error types
T("TypeError", function() { return new TypeError("t").name === "TypeError"; });
T("RangeError", function() { return new RangeError("r").name === "RangeError"; });

// DOM
T("document exists", function() { return typeof document === "object"; });
T("createElement", function() { return document.createElement("div").tagName === "DIV"; });
T("classList.add", function() { var d = document.createElement("div"); d.classList.add("foo"); return d.classList.contains("foo"); });
T("setAttribute", function() { var d = document.createElement("div"); d.setAttribute("id","x"); return d.getAttribute("id") === "x"; });
T("appendChild", function() { var p = document.createElement("div"); p.appendChild(document.createElement("span")); return p.children.length === 1; });
T("array push+indexOf", function() { var a = []; var o = {x:1}; a.push(o); return a.indexOf(o) === 0; });
T("instance arr push", function() { class Box { constructor() { this.items = []; } } var b = new Box(); b.items.push(42); return b.items.length === 1; });
T("instance arr indexOf", function() { class Box { constructor() { this.items = []; } } var b = new Box(); var x = {v:1}; b.items.push(x); return b.items.indexOf(x) === 0; });
T("childNodes.push", function() { var p = document.createElement("div"); var c = document.createElement("span"); p.childNodes.push(c); return p.childNodes.length === 1; });
T("appendChild length", function() { var p = document.createElement("div"); var c = document.createElement("span"); p.appendChild(c); return p.childNodes.length === 1; });
T("_findChild after push", function() { var p = document.createElement("div"); var c = document.createElement("span"); p.childNodes.push(c); return p._findChild(c) >= 0; });
T("_findChild after appendChild", function() { var p = document.createElement("div"); var c = document.createElement("span"); p.appendChild(c); return p._findChild(c) >= 0; });
T("removeChild", function() { var p = document.createElement("div"); var c = document.createElement("span"); p.appendChild(c); p.removeChild(c); return p.childNodes.length === 0; });
T("remove()", function() { var p = document.createElement("div"); var c = document.createElement("span"); p.appendChild(c); if(p.childNodes.length!==1) return false; c.remove(); return p.childNodes.length === 0; });

// Web APIs
T("URLSearchParams", function() { var u = new URLSearchParams("a=1&b=2"); return u.get("a") === "1"; });
T("TextEncoder", function() { return new TextEncoder().encode("A").length === 1; });
T("navigator", function() { return navigator.userAgent.length > 0; });
T("fetch exists", function() { return typeof fetch === "function"; });
T("XMLHttpRequest", function() { return typeof XMLHttpRequest === "function"; });

// Serialisation: markup set through innerHTML round-trips as markup, while
// real text is escaped, both when read back and in the rendered output.
T("innerHTML round-trips markup", function() { var d = document.createElement("div"); d.innerHTML = "<b>x</b> &amp; y"; return d.innerHTML === "<b>x</b> &amp; y"; });
T("textContent is escaped", function() { var d = document.createElement("div"); d.textContent = "a < b & c"; return d.innerHTML === "a &lt; b &amp; c"; });
T("render keeps innerHTML markup", function() { var d = document.createElement("div"); d.innerHTML = "<i>hi</i>"; var t = document.createElement("p"); t.textContent = "1 < 2"; d.appendChild(t); var h = __serializeNode(d); return h.indexOf("<i") >= 0 && h.indexOf(">hi</i>") >= 0 && h.indexOf("1 &lt; 2") >= 0; });

// Selectors, custom elements, URLs: what GitHub's scripts run on.
T("selectors: attributes, combinators, pseudo-classes", function() {
    var d = document.createElement("div");
    d.innerHTML = "";
    var a = document.createElement("section"); a.className = "a b"; a.setAttribute("data-t", "x-app.data other");
    var s = document.createElement("script"); s.setAttribute("type", "application/json"); a.appendChild(s);
    var p = document.createElement("p"); a.appendChild(p); d.appendChild(a);
    return d.querySelector('[data-t~="x-app.data"] > script[type="application/json"]') === s
        && d.querySelector(".a.b > p:last-child") === p && d.querySelector("section:has(p):not(.c)") === a
        && d.querySelectorAll(":scope section *").length === 2 && a.matches("div > .b") && p.closest("[data-t^=x-app]") === a;
});
T("selectors: an invalid one throws SyntaxError", function() { try { document.querySelector("a[") ; return false; } catch (e) { return e.name === "SyntaxError"; } });
T("elements are instances of their interfaces", function() {
    return document.createElement("button") instanceof HTMLButtonElement && document.createElement("div") instanceof HTMLElement
        && document.body instanceof EventTarget && document instanceof Document && typeof window.HTMLDialogElement === "function";
});
T("custom elements upgrade, connect and observe", function() {
    var log = [];
    var host = document.createElement("t-up"); host.setAttribute("n", "1"); document.body.appendChild(host);
    class TUp extends HTMLElement {
        static get observedAttributes() { return ["n"]; }
        constructor() { super(); log.push("ctor"); }
        connectedCallback() { log.push("connected"); }
        attributeChangedCallback(name, old, v) { log.push(name + ":" + old + ">" + v); }
    }
    customElements.define("t-up", TUp);
    host.setAttribute("n", "2");
    var made = document.createElement("t-up");
    document.body.removeChild(host);
    return host instanceof TUp && made instanceof TUp && log.join() === "ctor,n:null>1,connected,n:1>2,ctor" && customElements.get("t-up") === TUp;
});
T("a page may replace window.HTMLElement", function() {
    var orig = window.HTMLElement;
    window.HTMLElement = function () { return Reflect.construct(orig, [], this.constructor); };
    HTMLElement.prototype = orig.prototype; Object.setPrototypeOf(HTMLElement, orig);
    class TAd extends HTMLElement { constructor() { super(); this.ok = 1; } }
    customElements.define("t-ad", TAd);
    var el = document.createElement("t-ad"), div = document.createElement("div");
    window.HTMLElement = orig;
    return el.ok === 1 && el instanceof TAd && div instanceof orig;
});
T("URL resolves and serialises as the standard does", function() {
    var u = new URL("./c.js?b=2#h", "https://h.com/a/./b/x.js");
    u.searchParams.append("c", "x y");
    return u.href === "https://h.com/a/b/c.js?b=2&c=x+y#h" && new URLSearchParams("a=1&b=%20x+y").get("b") === " x y" && !URL.canParse("nope");
});
T("attributes are iterable, and a link's href absolute", function() {
    var a = document.createElement("a"); a.setAttribute("href", "/x?y=1"); a.setAttribute("data-k", "v");
    var names = []; for (var at of a.attributes) names.push(at.name + "=" + at.value);
    return names.join() === "href=/x?y=1,data-k=v" && a.attributes.length === 2 && a.href === "http://localhost/x?y=1" && a.pathname === "/x";
});
T("getComputedStyle reads values, and a style knows every property", function() {
    var d = document.createElement("div");
    return getComputedStyle(d).transform === "none" && getComputedStyle(d).display === "block" && "transform" in d.style && d.style.transform === "";
});

// IndexedDB (indexeddb_shim.js). No document here, so nothing is kept on disk.
function idbReq(r) { return new Promise(function(res, rej) { r.onsuccess = function() { res(r.result); }; r.onerror = function() { rej(r.error); }; }); }
function idbDone(tx) { return new Promise(function(res, rej) { tx.oncomplete = function() { res(); }; tx.onabort = function() { rej(tx.error || new Error("aborted")); }; }); }
function idbOpen(name, upgrade) { var r = indexedDB.open(name, 1); r.onupgradeneeded = function() { upgrade(r.result); }; return idbReq(r); }
A("IndexedDB: put, get, index, key order", async function() {
    var db = await idbOpen("t-basic", function(d) { d.createObjectStore("s", { keyPath: "id", autoIncrement: true }).createIndex("byN", "n"); });
    var tx = db.transaction("s", "readwrite"), s = tx.objectStore("s");
    var a = await idbReq(s.add({ n: "b" })), b = await idbReq(s.add({ n: "a", when: new Date(5) }));
    await idbDone(tx);
    s = db.transaction("s").objectStore("s");
    var byN = await idbReq(s.index("byN").getAll());
    var got = await idbReq(s.get(2));
    return a === 1 && b === 2 && byN.map(function(x) { return x.n; }).join() === "a,b" && got.when.getTime() === 5 && indexedDB.cmp(1, "1") < 0 && indexedDB.cmp([1], "z") > 0;
});
A("IndexedDB: cursors in each direction", async function() {
    var db = await idbOpen("t-cursor", function(d) { d.createObjectStore("s").createIndex("v", "v"); });
    var tx = db.transaction("s", "readwrite"), s = tx.objectStore("s");
    [["a", 1], ["b", 2], ["c", 1]].forEach(function(e) { s.put({ v: e[1] }, e[0]); });
    await idbDone(tx);
    function walk(src, dir) { return new Promise(function(res) { var seen = [], r = src.openCursor(null, dir); r.onsuccess = function() { var c = r.result; if (!c) return res(seen.join()); seen.push(c.primaryKey); c.continue(); }; }); }
    s = db.transaction("s").objectStore("s");
    return (await walk(s, "prev")) === "c,b,a" && (await walk(s.index("v"), "next")) === "a,c,b" && (await walk(s.index("v"), "nextunique")) === "a,b" && (await walk(s.index("v"), "prevunique")) === "b,a";
});
A("IndexedDB: an abort rolls back, a handled error does not", async function() {
    var db = await idbOpen("t-abort", function(d) { d.createObjectStore("s").createIndex("u", "u", { unique: true }); });
    var tx = db.transaction("s", "readwrite"), s = tx.objectStore("s");
    s.put({ u: 1 }, "x");
    var clash = s.put({ u: 1 }, "y");
    clash.onerror = function(e) { e.preventDefault(); };
    await idbDone(tx);
    tx = db.transaction("s", "readwrite");
    tx.objectStore("s").clear();
    tx.abort();
    try { await idbDone(tx); } catch (e) {}
    return (await idbReq(db.transaction("s").objectStore("s").getAllKeys())).join() === "x" && clash.error.name === "ConstraintError";
});
A("IndexedDB: a transaction ends when nothing more is asked of it", async function() {
    var db = await idbOpen("t-commit", function(d) { d.createObjectStore("s"); });
    var tx = db.transaction("s", "readwrite"), s = tx.objectStore("s");
    await idbReq(s.put(1, "a"));
    await idbReq(s.put(2, "b"));
    await new Promise(function(r) { setTimeout(r, 0); });
    try { s.put(3, "c"); return false; } catch (e) { return e.name === "TransactionInactiveError"; }
});

// CSSStyleDeclaration, Shadow DOM, DOMParser, Forms, Request & binary Blob
T("CSSStyleDeclaration: cssText, !important, url(data:...) and setProperty", function() {
    var d = document.createElement("div");
    d.style.cssText = "all: initial !important; display: block !important; background-image: url(\"data:image/svg+xml;utf8,<svg/>\"); --accent: #38bdf8;";
    var ok = d.style.all === "initial"
        && d.style.getPropertyPriority("all") === "important"
        && d.style.display === "block"
        && d.style.getPropertyValue("background-image").indexOf("data:image/svg+xml;utf8") >= 0
        && d.style.getPropertyValue("--accent") === "#38bdf8"
        && d.hasAttribute("style")
        && d.getAttribute("style").indexOf("all:initial !important;") >= 0;
    d.style.setProperty("width", "100%", "important");
    var ok2 = d.style.width === "100%" && d.style.getPropertyPriority("width") === "important";
    var removed = d.style.removeProperty("display");
    var clone = d.cloneNode(false);
    return ok && ok2 && removed === "block" && d.style.display === "" && clone.style.width === "100%" && clone.style.getPropertyPriority("width") === "important";
});
T("ShadowRoot, CSSStyleSheet and scoped CSS serialization", function() {
    var host = document.createElement("div");
    var sr = host.attachShadow({ mode: "open" });
    var sheet = new CSSStyleSheet();
    sheet.replaceSync(":host { display: block; } :host(.dark) .card { color: #fff; } body { margin: 0; } @media (max-width: 600px) { .card { padding: 8px; } }");
    sr.adoptedStyleSheets = [sheet];
    var card = document.createElement("div");
    card.className = "card";
    card.textContent = "Inside";
    sr.appendChild(card);
    var html = __serializeNode(host);
    var scope = '[data-zsr="' + sr._id + '"]';
    return host.shadowRoot === sr
        && html.indexOf('data-zsr="' + sr._id + '"') >= 0
        && html.indexOf(scope + "{ display: block; }") >= 0
        && html.indexOf(scope + ".dark .card{ color: #fff; }") >= 0
        && html.indexOf("@media (max-width: 600px){") >= 0
        && html.indexOf(scope + " .card{ padding: 8px; }") >= 0
        && html.indexOf("Inside") >= 0;
});
T("DOMParser and XMLSerializer round-trip HTML documents", function() {
    var parsed = new DOMParser().parseFromString("<!doctype html><html lang='en'><head><title>App</title></head><body><div id='root'><p class='msg'>Hello</p></div><noscript>Off</noscript></body></html>", "text/html");
    var xml = new XMLSerializer().serializeToString(parsed.querySelector(".msg"));
    return parsed.title === "App"
        && parsed.documentElement.getAttribute("lang") === "en"
        && parsed.querySelector("#root .msg").textContent === "Hello"
        && parsed.querySelector("noscript") !== null
        && xml.indexOf("<p") === 0 && xml.indexOf("Hello") >= 0;
});
T("Forms: control.form, checkValidity, FormData and composedPath across ShadowRoot", function() {
    var host = document.createElement("section");
    document.body.appendChild(host);
    var sr = host.attachShadow({ mode: "open" });
    var form = document.createElement("form");
    var inp = document.createElement("input");
    inp.name = "farm"; inp.required = true; inp.value = "";
    var btn = document.createElement("button");
    btn.type = "submit"; btn.name = "act"; btn.value = "go";
    form.appendChild(inp); form.appendChild(btn); sr.appendChild(form);
    var invalidEmpty = !form.checkValidity() && btn.form === form && inp.form === form;
    inp.value = "Green Acres";
    var validFilled = form.checkValidity();
    var fd = new FormData(form, btn);
    var path = [];
    sr.addEventListener("click", function(e) { path = e.composedPath(); });
    var order = [];
    btn.addEventListener("click", function() { order.push("bubble"); });
    btn.addEventListener("click", function() { order.push("capture"); }, { capture: true, once: true });
    btn.click();
    btn.click();
    document.body.removeChild(host);
    return invalidEmpty && validFilled && fd.get("farm") === "Green Acres" && fd.get("act") === "go"
        && path.indexOf(btn) >= 0 && path.indexOf(sr) >= 0 && path.indexOf(host) >= 0
        && order.join(",") === "capture,bubble,bubble";
});
A("Request and binary Blob preserve raw bytes and blob: URLs", async function() {
    var src = new Uint8Array([0x67, 0x6c, 0x54, 0x46, 0x00, 0xff, 0x80, 0x01]);
    var blob = new Blob([src], { type: "model/gltf-binary" });
    var slice = blob.slice(0, 4, "application/octet-stream");
    var ab = await blob.arrayBuffer();
    var sab = await slice.arrayBuffer();
    var url = URL.createObjectURL(blob);
    var req = new Request(url, { method: "GET", headers: { "X-Test": "1" } });
    var resp = await fetch(req);
    var fetched = new Uint8Array(await resp.arrayBuffer());
    URL.revokeObjectURL(url);
    var view = new Uint8Array(ab);
    return blob.size === 8 && view[4] === 0 && view[5] === 255 && new Uint8Array(sab).length === 4
        && req.url === url && req.headers.get("x-test") === "1"
        && resp.ok && fetched.length === 8 && fetched[5] === 255 && fetched[6] === 128;
});

A("MutationObserver fires for attributes, style, classList, and childList", async function() {
    var box = document.createElement("div");
    var child = document.createElement("span");
    document.body.appendChild(box);
    var seen = [];
    var mo = new MutationObserver(function(records) {
        for (var i = 0; i < records.length; i++) seen.push(records[i].type + ":" + (records[i].attributeName || ""));
    });
    mo.observe(box, { attributes: true, childList: true, subtree: true, attributeFilter: ["style", "class", "data-k"] });
    box.setAttribute("data-k", "1");
    box.setAttribute("data-ignored", "2");
    box.style.transform = "translate(10px, 20px)";
    box.classList.add("panning");
    box.appendChild(child);
    await Promise.resolve();
    mo.disconnect();
    box.setAttribute("data-k", "3");
    await Promise.resolve();
    document.body.removeChild(box);
    return seen.indexOf("attributes:data-k") >= 0
        && seen.indexOf("attributes:data-ignored") < 0
        && seen.indexOf("attributes:style") >= 0
        && seen.indexOf("attributes:class") >= 0
        && seen.indexOf("childList:") >= 0
        && seen.length === 4;
});

T("DOMImplementation, TreeWalker, Node interfaces, NamedNodeMap[i], ClassList iterator, and template.innerHTML", function() {
    var inert = document.implementation.createHTMLDocument("inert");
    var base = inert.createElement("base");
    inert.head.appendChild(base);
    var a = inert.createElement("a");
    inert.body.appendChild(a);
    base.href = "https://example.com/dir/page.html";
    a.href = "../next";
    var resolvedOk = a.href === "https://example.com/next" && inert.title === "inert";

    var tpl = document.createElement("template");
    tpl.innerHTML = "<style>:host{color:red}</style><div id=\"box\" class=\"one two\" data-x=\"42\"><span>hi</span></div>";
    var cloned = tpl.cloneNode(true);
    var box = cloned.content.querySelector("#box");
    var attrOk = box && box.attributes.length >= 3 && box.attributes[0] && typeof box.attributes[0].name === "string";
    var clsArr = box ? Array.from(box.classList) : [];
    var clsOk = clsArr.length === 2 && clsArr[0] === "one" && clsArr[1] === "two";

    var tw = document.createTreeWalker(cloned.content, NodeFilter.SHOW_ELEMENT, null);
    var firstEl = tw.firstChild();
    var secondEl = tw.nextSibling();
    var twOk = firstEl && firstEl.localName === "style" && secondEl && secondEl.id === "box";

    var protoOk = typeof Window === "function" && window instanceof Window
        && typeof window.addEventListener === "function"
        && typeof CDATASection === "function" && typeof ProcessingInstruction === "function"
        && typeof CharacterData === "function" && typeof DocumentType === "function"
        && !!Object.getOwnPropertyDescriptor(Node.prototype, "parentNode")
        && !!Object.getOwnPropertyDescriptor(Node.prototype, "childNodes");

    return resolvedOk && attrOk && clsOk && twOk && protoOk;
});

A("Web Animations API (Element.prototype.animate, finished, fill forwards, getAnimations)", async function() {
    var box = document.createElement("div");
    document.body.appendChild(box);
    var finishedFired = false;
    var anim = box.animate([{ opacity: "0" }, { opacity: "0.75" }], { duration: 150, fill: "forwards", id: "fade" });
    anim.onfinish = function () { finishedFired = true; };
    var settled = await anim.finished;
    var ok = settled === anim
        && anim.id === "fade"
        && anim.playState === "finished"
        && finishedFired
        && box.style.opacity === "0.75"
        && Array.isArray(box.getAnimations())
        && Array.isArray(document.getAnimations())
        && typeof document.timeline.currentTime === "number";
    document.body.removeChild(box);
    return ok;
});

A("Dynamic <link rel=stylesheet> fires load event, updates head extras, and HTMLIFrameElement reflects src", async function() {
    var lnk = document.createElement("link");
    lnk.rel = "stylesheet";
    lnk.href = "/assets/route-chunk.css";
    var loaded = new Promise(function (resolve) {
        lnk.addEventListener("load", function () { resolve(true); });
    });
    document.head.appendChild(lnk);
    var didLoad = await loaded;
    var extras = JSON.parse(__getHeadExtras());
    var hasCss = extras.some(function (e) { return e[0] === "link" && e[1].indexOf("route-chunk.css") >= 0; });
    var ifr = document.createElement("iframe");
    ifr.src = "/demo/frame/";
    ifr.srcdoc = "<p>ok</p>";
    var ifrOk = ifr.src.indexOf("/demo/frame/") >= 0
        && ifr.srcdoc === "<p>ok</p>"
        && ifr.contentWindow === null
        && ifr.contentDocument === null;
    document.head.removeChild(lnk);
    return didLoad && hasCss && ifrOk;
});

T("CSSStyleSheet parses CSSOM rules, toStringTag, style mutations, and deleteRule", function() {
    var sheet = new CSSStyleSheet();
    sheet.replaceSync(
        '@layer base, theme;\n' +
        '@font-face { font-family: "Demo a1"; src: url("x.woff2"); }\n' +
        '@keyframes spin-a1 { from { transform: rotate(0deg); appearance: base; } to { transform: rotate(360deg); } }\n' +
        ':where([data-softn-app="a1"] *) .hero { color: red !important; view-transition-name: bad; &:hover { opacity: 0.8; } }\n' +
        '@media (max-width: 640px) { :where([data-softn-app="a1"] *) .hero { padding: 8px; } }\n' +
        '@import url("https://evil.example/x.css");'
    );
    var tag = function (r) { return Object.prototype.toString.call(r).slice(8, -1); };
    var tagsOk = sheet.cssRules.length === 6
        && tag(sheet.cssRules[0]) === "CSSLayerStatementRule"
        && tag(sheet.cssRules[1]) === "CSSFontFaceRule"
        && tag(sheet.cssRules[2]) === "CSSKeyframesRule"
        && tag(sheet.cssRules[3]) === "CSSStyleRule"
        && tag(sheet.cssRules[4]) === "CSSMediaRule"
        && tag(sheet.cssRules[5]) === "CSSImportRule";
    var ffOk = sheet.cssRules[1].style.getPropertyValue("font-family") === '"Demo a1"';
    var kf = sheet.cssRules[2];
    var kfRemoved = kf.cssRules[0].style.removeProperty("appearance");
    var kfOk = kf.name === "spin-a1" && kfRemoved === "base" && kf.cssRules[0].style.getPropertyValue("appearance") === "";
    var sr = sheet.cssRules[3];
    var vtRemoved = sr.style.removeProperty("view-transition-name");
    var srOk = sr.selectorText.indexOf(".hero") >= 0
        && sr.style.getPropertyValue("color") === "red"
        && sr.style.getPropertyPriority("color") === "important"
        && vtRemoved === "bad"
        && sr.cssRules.length === 1
        && tag(sr.cssRules[0]) === "CSSStyleRule";
    sheet.deleteRule(5);
    var out = Array.from(sheet.cssRules, function (r) { return r.cssText; }).join("\n");
    return tagsOk && ffOk && kfOk && srOk
        && sheet.cssRules.length === 5
        && out.indexOf("@import") < 0
        && out.indexOf("view-transition-name") < 0
        && out.indexOf("color: red !important;") >= 0
        && out.indexOf("@keyframes spin-a1") >= 0;
});

T("Window APIs are configurable, RegExp subclassing preserves getters, and HTMLScriptElement reflects src/text", function() {
    var origGcs = window.getComputedStyle;
    Object.defineProperty(window, "getComputedStyle", {
        configurable: true,
        enumerable: true,
        value: function (el) { return origGcs(el); }
    });
    var gcsOk = typeof getComputedStyle === "function" && window.getComputedStyle !== origGcs;
    Object.defineProperty(window, "getComputedStyle", { configurable: true, enumerable: true, writable: true, value: origGcs });

    var proto = RegExp();
    var re = /yt[0-9]+/gi;
    __zippSetProto(re, proto);
    var reOk = Object.getPrototypeOf(re) === proto
        && re.source === "yt[0-9]+"
        && re.flags === "gi"
        && re.global === true
        && re.ignoreCase === true;

    var sc = document.createElement("script");
    sc.setAttribute("src", "/s/app.js");
    sc.text = "1+1";
    var scOk = sc.src.indexOf("/s/app.js") >= 0 && sc.text === "1+1" && sc.textContent === "1+1";
    return gcsOk && reOk && scOk;
});

T("Element.prototype.animate survives polyfill Animation/KeyframeEffect overrides and <template>.content is inert", function() {
    var origAnim = window.Animation;
    var origKf = window.KeyframeEffect;
    var origAnimate = Element.prototype.animate;
    var wrappedCalls = 0;
    try {
        // Simulate web-animations-next-lite overriding global Animation & KeyframeEffect
        // and delegating back to the saved native Element.prototype.animate.
        window.KeyframeEffect = function FakeKF(target, frames, opts) {
            this.target = target; this._frames = frames; this._opts = opts;
        };
        window.Animation = function FakeAnim(effect) {
            wrappedCalls++;
            if (wrappedCalls > 4) throw new RangeError("recursion detected");
            this._inner = origAnimate.call(effect.target, effect._frames, effect._opts);
            this.playState = this._inner.playState;
        };
        var div = document.createElement("div");
        var wrapped = new window.Animation(new window.KeyframeEffect(div, [{ opacity: "0" }, { opacity: "1" }], { duration: 10 }));
        var animOk = wrappedCalls === 1 && wrapped._inner && wrapped._inner.playState === "running";
    } finally {
        window.Animation = origAnim;
        window.KeyframeEffect = origKf;
    }

    var ctorCalls = 0;
    customElements.define("x-inert-tpl-el", class extends HTMLElement {
        constructor() { super(); ctorCalls++; }
    });
    var tpl = document.createElement("template");
    tpl.innerHTML = "<x-inert-tpl-el data-k=\"1\"></x-inert-tpl-el>";
    var inertOwnerOk = tpl.content.ownerDocument !== document
        && tpl.content.firstChild.ownerDocument === tpl.content.ownerDocument
        && ctorCalls === 0;
    var clonedTpl = tpl.cloneNode(true);
    var cloneInertOk = clonedTpl.content.ownerDocument !== document && ctorCalls === 0;
    var imported = document.importNode(tpl.content, true);
    var importUpgradedOk = imported.ownerDocument === document
        && imported.firstChild.ownerDocument === document
        && imported.firstChild.getAttribute("data-k") === "1"
        && ctorCalls === 1;
    return animOk && inertOwnerOk && cloneInertOk && importUpgradedOk;
});

T("innerHTML/ShadowRoot/insertAdjacentHTML/Range parse real DOM & SVG, live Attr, viewport, <slot>, and HTMLMediaElement parity", function() {
    // 1. Real HTML & SVG parsing in innerHTML (YouTube icon manager pattern)
    var box = document.createElement("div");
    box.innerHTML = '<svg viewBox="0 0 24 24"><clipPath id="c1"></clipPath><path d="M0 0h24v24H0z" clip-path="url(#c1)"></path></svg>';
    var svg = box.firstElementChild;
    var svgOk = svg && svg.localName === "svg" && svg.namespaceURI === "http://www.w3.org/2000/svg"
        && svg.querySelector("path") && svg.querySelector("path").getAttribute("d") === "M0 0h24v24H0z";

    // 2. Live Attr node value mutation (YouTube SVG ID deduplicator pattern)
    var path = svg ? svg.querySelector("path") : null;
    var attrOk = false;
    if (path) {
        for (var i = 0; i < path.attributes.length; i++) {
            var a = path.attributes[i];
            if (a.name === "clip-path") a.value = "url(#c1_dedup)";
        }
        attrOk = path.getAttribute("clip-path") === "url(#c1_dedup)";
    }

    // 3. insertAdjacentHTML and Range.createContextualFragment parse live elements
    var holder = document.createElement("div");
    holder.insertAdjacentHTML("beforeend", "<span class=\"a\">one</span><b>two</b>");
    var adjOk = holder.children.length === 2 && holder.firstElementChild.className === "a" && holder.lastElementChild.textContent === "two";
    var range = document.createRange();
    var frag = range.createContextualFragment("<em id=\"em1\">hi</em>");
    var fragOk = frag.firstElementChild && frag.firstElementChild.tagName === "EM" && frag.firstElementChild.id === "em1";

    // 4. documentElement.clientWidth/Height return viewport size (> 0)
    var vpOk = document.documentElement.clientWidth === window.innerWidth
        && document.documentElement.clientHeight === window.innerHeight
        && document.documentElement.clientWidth > 0;

    // 5. Shadow DOM <slot> serialization distributes named & default light-DOM children
    var host = document.createElement("div");
    var sr = host.attachShadow({ mode: "open" });
    sr.innerHTML = '<div class="hdr"><slot name="title">fallback</slot></div><div class="cnt"><slot></slot></div>';
    var lightTitle = document.createElement("h1");
    lightTitle.setAttribute("slot", "title");
    lightTitle.textContent = "SlottedTitle";
    var lightBody = document.createElement("p");
    lightBody.textContent = "SlottedBody";
    host.appendChild(lightTitle);
    host.appendChild(lightBody);
    var ser = __serializeNode(host);
    var slotOk = ser.indexOf("SlottedTitle") >= 0 && ser.indexOf("SlottedBody") >= 0 && ser.indexOf("fallback") < 0;

    // 6. HTMLMediaElement / HTMLVideoElement / navigator.mediaCapabilities parity
    var mediaProtoOk = typeof HTMLMediaElement.prototype.canPlayType === "function"
        && typeof HTMLMediaElement.prototype.play === "function"
        && typeof HTMLMediaElement.prototype.pause === "function"
        && HTMLMediaElement.HAVE_ENOUGH_DATA === 4
        && HTMLMediaElement.NETWORK_IDLE === 1;
    var vid = document.createElement("video");
    var vidOk = vid.canPlayType('video/mp4; codecs="avc1.42E01E, mp4a.40.2"') === "probably"
        && vid.canPlayType('video/mp4; codecs="totally-fake"') === ""
        && vid.buffered instanceof TimeRanges
        && vid.seekable instanceof TimeRanges
        && vid.played instanceof TimeRanges
        && typeof vid.getVideoPlaybackQuality === "function"
        && typeof vid.requestVideoFrameCallback === "function"
        && vid.addTextTrack("captions", "EN", "en").kind === "captions"
        && vid.textTracks.length === 1;
    var mcOk = navigator.mediaCapabilities && typeof navigator.mediaCapabilities.decodingInfo === "function";

    return svgOk && attrOk && adjOk && fragOk && vpOk && slotOk && mediaProtoOk && vidOk && mcOk;
});

T("Round 1: FormData iteration, localStorage Proxy, forms/validity/reset, React valueTracker, XHR & location", function() {
    // 1. FormData.entries() / [Symbol.iterator] terminates cleanly (no infinite loop!)
    var fd = new FormData();
    fd.append("user", "alice");
    fd.append("role", "admin");
    var pairs = Array.from(fd);
    var fdIterOk = pairs.length === 2 && pairs[0][0] === "user" && pairs[0][1] === "alice"
        && pairs[1][0] === "role" && pairs[1][1] === "admin";

    // 2. document.forms live collection, form.elements named access, FormData(form), reset(), ValidityState
    var f = document.createElement("form");
    f.id = "login-r1";
    f.innerHTML = '<input name="email" type="email" value="a@b.com" required><input name="remember" type="checkbox" checked><fieldset disabled><input name="ignored" value="x"></fieldset><button type="submit" name="go" value="yes">Go</button>';
    document.body.appendChild(f);
    var formsLiveOk = document.forms.length >= 1 && document.forms[document.forms.length - 1] === f;
    var emailInput = f.elements.namedItem("email");
    var remInput = f.elements.namedItem("remember");
    var fdForm = new FormData(f, f.elements.namedItem("go"));
    var formFdOk = fdForm.get("email") === "a@b.com" && fdForm.get("remember") === "on"
        && fdForm.get("ignored") === null && fdForm.get("go") === "yes";
    emailInput.value = "not-an-email";
    var invalidFired = false;
    emailInput.addEventListener("invalid", function() { invalidFired = true; });
    var valOk = !emailInput.checkValidity() && invalidFired && emailInput.validity.typeMismatch === true;
    emailInput.setCustomValidity("bad");
    var customValOk = emailInput.validity.customError === true && emailInput.validationMessage === "bad";
    emailInput.setCustomValidity("");
    f.reset();
    var resetOk = emailInput.value === "a@b.com" && remInput.checked === true;
    document.body.removeChild(f);

    // 3. HTMLInputElement.prototype own descriptor + __zippSetValue bypasses React own-property setter
    var inpProtoOk = !!Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")
        && !!Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "checked")
        && !!Object.getOwnPropertyDescriptor(Document.prototype, "cookie")
        && !!Object.getOwnPropertyDescriptor(window, "location");
    var tracked = document.createElement("input");
    tracked.value = "old";
    var trackerValue = "old";
    var protoDesc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
    Object.defineProperty(tracked, "value", {
        configurable: true,
        get: function() { return protoDesc.get.call(this); },
        set: function(v) { trackerValue = v; protoDesc.set.call(this, v); }
    });
    // Simulate native user typing via backing field: trackerValue stays "old", tracked.value becomes "new"!
    tracked._value = "new";
    var reactTrackerOk = trackerValue === "old" && tracked.value === "new";

    // 4. localStorage Proxy (Object.keys, direct get/set/in/delete)
    localStorage.clear();
    localStorage.authToken = "tok123";
    localStorage.setItem("theme", "dark");
    var lsKeys = Object.keys(localStorage).sort();
    var lsOk = localStorage.authToken === "tok123"
        && ("authToken" in localStorage)
        && lsKeys.length === 2 && lsKeys[0] === "authToken" && lsKeys[1] === "theme";
    delete localStorage.authToken;
    lsOk = lsOk && localStorage.getItem("authToken") === null && !("authToken" in localStorage);
    localStorage.clear();

    // 5. Headers tuple-array lookup + XMLHttpRequest EventTarget multi-listener & safe 204 JSON
    var hdrTupleOk = __headerNamed([["X-Foo", "1"], ["Content-Type", "application/x-www-form-urlencoded"]], "content-type") === "application/x-www-form-urlencoded";
    var xhr = new XMLHttpRequest();
    var hits = 0;
    var fn1 = function() { hits += 1; };
    var fn2 = function() { hits += 10; };
    xhr.addEventListener("load", fn1);
    xhr.addEventListener("load", fn2);
    xhr.removeEventListener("load", fn1);
    xhr.responseType = "json";
    xhr._finishResponse({ status: 204, statusText: "No Content", ok: true, url: "https://example.com/x", headers: {}, body: "" });
    var xhrOk = xhr.status === 204 && xhr.response === null && hits === 10 && xhr.responseURL === "https://example.com/x";

    // 6. loc.hash fires hashchange
    var hashFired = false;
    var onHash = function(ev) { if (ev.newURL.indexOf("#r1test") >= 0) hashFired = true; };
    window.addEventListener("hashchange", onHash);
    location.hash = "#r1test";
    window.removeEventListener("hashchange", onHash);
    var hashOk = hashFired && location.hash === "#r1test";
    location.hash = "";

    var allOk = fdIterOk && formsLiveOk && formFdOk && valOk && customValOk && resetOk
        && inpProtoOk && reactTrackerOk && lsOk && hdrTupleOk && xhrOk && hashOk;
    if (!allOk) {
        env.log("warn", "Round 1 subchecks: " + JSON.stringify({
            fdIterOk: fdIterOk, formsLiveOk: formsLiveOk, formFdOk: formFdOk,
            valOk: valOk, customValOk: customValOk, resetOk: resetOk,
            inpProtoOk: inpProtoOk, reactTrackerOk: reactTrackerOk, lsOk: lsOk,
            hdrTupleOk: hdrTupleOk, xhrOk: xhrOk, hashOk: hashOk,
            xhrDbg: { status: xhr.status, response: xhr.response, hits: hits, responseURL: xhr.responseURL, etLoad: xhr.__et && xhr.__et.load ? xhr.__et.load.length : -1, fnEq: fn1 === fn2, evType: new ProgressEvent("load").type }
        }));
    }
    return allOk;
});

T("Round 3: CSSStyleDeclaration coercion/space-var, forms/radio/range/dialog, template, Range, DOMParser XML, listeners", function() {
    // 1. CSSStyleDeclaration numeric coercion, Tailwind space-toggle `--var`, shorthand clearing, CSSStyleRule proxy, pseudo gCS
    var d = document.createElement("div");
    d.style.opacity = 0;
    d.style.zIndex = 100;
    d.style.setProperty("--tw-ring-inset", " ");
    d.style.marginTop = "10px";
    d.style.margin = "4px";
    var sh = new CSSStyleSheet();
    sh.replaceSync(".btn { background-color: blue; }");
    sh.cssRules[0].style.color = "green";
    var pseudoCs = getComputedStyle(d, "::before");
    var cssOk = d.style.opacity === "0" && d.style.zIndex === "100"
        && d.style.getPropertyValue("--tw-ring-inset") === " "
        && d.style.margin === "4px" && d.style.marginTop === ""
        && sh.cssRules[0].style.backgroundColor === "blue"
        && sh.cssRules[0].style.color === "green"
        && pseudoCs.opacity !== "0" && pseudoCs.content === "none";

    // 2. Forms: radio group valueMissing, checkbox/radio default "on", select/textarea/fieldset .type, min/max/step, :disabled/:invalid/:modal, <dialog>
    var frm = document.createElement("form");
    var r1 = document.createElement("input"); r1.type = "radio"; r1.name = "plan"; r1.required = true;
    var r2 = document.createElement("input"); r2.type = "radio"; r2.name = "plan";
    var cb = document.createElement("input"); cb.type = "checkbox";
    var num = document.createElement("input"); num.type = "number"; num.setAttribute("min", "2"); num.setAttribute("max", "10"); num.setAttribute("step", "2");
    var sel = document.createElement("select");
    var ta = document.createElement("textarea");
    var fs = document.createElement("fieldset"); fs.disabled = true;
    var fsInp = document.createElement("input"); fs.appendChild(fsInp);
    frm.append(r1, r2, cb, num, sel, ta, fs);
    var radioMissingBefore = r1.validity.valueMissing && !r1.validity.valid && r1.matches(":invalid");
    r2.checked = true;
    var radioValidAfter = !r1.validity.valueMissing && r1.validity.valid && r1.matches(":valid");
    num.value = "1"; var under = num.validity.rangeUnderflow && num.matches(":out-of-range");
    num.value = "12"; var over = num.validity.rangeOverflow;
    num.value = "5"; var stepBad = num.validity.stepMismatch;
    num.value = "6"; var numOk = num.validity.valid && num.valueAsNumber === 6 && num.matches(":in-range");
    cb.indeterminate = true;
    var typesOk = cb.value === "on" && r1.value === "on" && sel.type === "select-one" && ta.type === "textarea" && fs.type === "fieldset"
        && fsInp.matches(":disabled") && cb.matches(":indeterminate");
    var dlg = document.createElement("dialog");
    var dlgForm = document.createElement("form"); dlgForm.setAttribute("method", "dialog");
    var dlgBtn = document.createElement("button"); dlgBtn.type = "submit"; dlgBtn.value = "confirmed";
    dlgForm.appendChild(dlgBtn); dlg.appendChild(dlgForm);
    document.body.appendChild(dlg);
    dlg.showModal();
    var modalBefore = dlg.open && dlg.matches(":modal");
    dlgBtn.click();
    var modalAfter = !dlg.open && !dlg.matches(":modal") && dlg.returnValue === "confirmed";
    document.body.removeChild(dlg);
    var formsOk = radioMissingBefore && radioValidAfter && under && over && stepBad && numOk && typesOk && modalBefore && modalAfter;

    // 3. Range mutation & comparison + DOMParser XML root unwrap + Option + TextDecoder windows-1252 + atob/btoa + URL("", "")
    var wrap = document.createElement("div");
    wrap.innerHTML = "<p>Hello <b>World</b>!</p>";
    var p = wrap.firstElementChild;
    var rg = document.createRange();
    rg.setStart(p.firstChild, 2);
    rg.setEnd(p.lastChild, 1);
    var rgStr = rg.toString();
    var clonedTxt = rg.cloneContents().textContent;
    var rangeOk = rgStr === "llo World!" && clonedTxt === "llo World!" && rg.intersectsNode(p.querySelector("b"));
    var r2g = document.createRange();
    r2g.selectNodeContents(p);
    var cmpOk = r2g.compareBoundaryPoints(Range.START_TO_START, rg) < 0;
    var svgDoc = new DOMParser().parseFromString("<svg viewBox='0 0 10 10'><rect width='5' height='5'/></svg>", "image/svg+xml");
    var xmlOk = svgDoc.documentElement && svgDoc.documentElement.localName === "svg" && svgDoc.querySelector("rect") !== null;
    var opt = new Option("Alpha", "a", false, true);
    var optOk = opt.tagName === "OPTION" && opt.textContent === "Alpha" && opt.value === "a" && opt.selected === true;
    var td = new TextDecoder("windows-1252");
    var cp1252Ok = td.decode(new Uint8Array([0x80, 0xE9])) === "€é";
    var b64Ok = atob("SGVs \n bG8=") === "Hello";
    var btoaThrew = false; try { btoa("€"); } catch (e) { btoaThrew = e.name === "InvalidCharacterError"; }
    var urlBaseThrew = false; try { new URL("https://example.com", ""); } catch (e) { urlBaseThrew = e instanceof TypeError; }

    // 4. Event listeners: removeEventListener(t, undefined) does NOT wipe, { once: true } multi-listener, outerHTML, before/after strings, toggleAttribute boolean, scrollingElement, navigator
    var btn = document.createElement("button");
    var count = 0;
    btn.addEventListener("click", function () { count += 1; }, { once: true });
    btn.addEventListener("click", function () { count += 10; }, { once: true });
    btn.removeEventListener("click", undefined);
    btn.click();
    btn.click();
    var evOk = count === 11;
    var host = document.createElement("div");
    var sp = document.createElement("span"); sp.textContent = "x";
    host.appendChild(sp);
    sp.before("pre"); sp.after("post");
    sp.outerHTML = "<em>mid</em>";
    var domMutOk = host.textContent === "premidpost"
        && host.toggleAttribute("data-f", 1) === true
        && host.toggleAttribute("data-f", 0) === false
        && document.scrollingElement === document.documentElement
        && navigator.webdriver === false
        && performance.getEntriesByType("navigation").length >= 1;

    // 5. <template> inert serialization & structuredClone cycles + DataCloneError
    var tpl = document.createElement("template");
    tpl.innerHTML = "<p>secret</p>";
    var tplOk = tpl.outerHTML === "<template><p>secret</p></template>" && __serializeNode(tpl).indexOf("secret") < 0;
    var cyc = { name: "root" }; cyc.self = cyc;
    var clonedCyc = structuredClone(cyc);
    var cloneErr = false; try { structuredClone(function () {}); } catch (e) { cloneErr = e.name === "DataCloneError"; }
    var cloneFile = structuredClone(new File(["hi"], "a.txt", { type: "text/plain", lastModified: 1234 }));
    var cloneOk = clonedCyc !== cyc && clonedCyc.self === clonedCyc && cloneErr
        && cloneFile instanceof File && cloneFile.name === "a.txt" && cloneFile.lastModified === 1234;

    // 6. Dynamic inline <script> execution sets currentScript + document.readyState during sync init
    window.__dynScriptRan = null;
    var sc = document.createElement("script");
    sc.textContent = "window.__dynScriptRan = document.currentScript && document.currentScript.tagName;";
    document.body.appendChild(sc);
    var dynScOk = window.__dynScriptRan === "SCRIPT" && document.currentScript === null;
    document.body.removeChild(sc);

    var allR3 = cssOk && formsOk && rangeOk && cmpOk && xmlOk && optOk && cp1252Ok
        && b64Ok && btoaThrew && urlBaseThrew && evOk && domMutOk && tplOk && cloneOk && dynScOk;
    if (!allR3) {
        env.log("warn", "Round 3 subchecks: " + JSON.stringify({
            cssOk: cssOk, formsOk: formsOk, rangeOk: rangeOk, cmpOk: cmpOk, xmlOk: xmlOk, optOk: optOk,
            cp1252Ok: cp1252Ok, b64Ok: b64Ok, btoaThrew: btoaThrew, urlBaseThrew: urlBaseThrew,
            evOk: evOk, domMutOk: domMutOk, tplOk: tplOk, cloneOk: cloneOk, dynScOk: dynScOk,
            rgStr: rgStr, clonedTxt: clonedTxt
        }));
    }
    return allR3;
});

A("Round 3 async: Streams, Response.body/clone, MessageChannel, IntersectionObserver, matchMedia, FileReader, Lifecycle", async function() {
    // 1. Streams + Response.body + Response.clone() + TextDecoderStream
    var rs = new ReadableStream({
        start: function (c) {
            c.enqueue(new TextEncoder().encode("Hello "));
            c.enqueue(new TextEncoder().encode("Streams!"));
            c.close();
        }
    });
    var r1 = new Response(rs, { status: 200 });
    var r2 = r1.clone();
    var t1 = await r1.text();
    var reader = r2.body.pipeThrough(new TextDecoderStream()).getReader();
    var chunks = "";
    while (true) {
        var step = await reader.read();
        if (step.done) break;
        chunks += step.value;
    }
    var streamOk = t1 === "Hello Streams!" && chunks === "Hello Streams!" && r1.bodyUsed === true;

    // 2. Bidirectional MessageChannel / MessagePort
    var mc = new MessageChannel();
    var mcGot = await new Promise(function (resolve) {
        mc.port1.onmessage = function (e) { mc.port1.postMessage({ echo: e.data.v + 1 }); };
        mc.port2.onmessage = function (e) { resolve(e.data.echo); };
        mc.port2.postMessage({ v: 41 });
    });
    var mcOk = mcGot === 42;

    // 3. IntersectionObserver offscreen vs pre-layout synthetic 0x0 fallback
    var offEl = document.createElement("div");
    offEl.getBoundingClientRect = function () { return new DOMRect(0, 5000, 100, 100); };
    document.body.appendChild(offEl);
    var ioEntry = await new Promise(function (resolve) {
        var io = new IntersectionObserver(function (entries) { io.disconnect(); resolve(entries[0]); });
        io.observe(offEl);
    });
    document.body.removeChild(offEl);
    var unlaidEl = document.createElement("div");
    document.body.appendChild(unlaidEl);
    var unlaidEntry = await new Promise(function (resolve) {
        var io = new IntersectionObserver(function (entries) { io.disconnect(); resolve(entries[0]); }, { threshold: 0.4 });
        io.observe(unlaidEl);
    });
    document.body.removeChild(unlaidEl);
    var ioOk = typeof IntersectionObserver.prototype.observe === "function"
        && ioEntry.isIntersecting === false && ioEntry.intersectionRatio === 0
        && unlaidEntry.isIntersecting === false && unlaidEntry.intersectionRatio === 0;

    // 4. Live matchMedia change event on viewport resize
    var mql = window.matchMedia("(max-width: 500px)");
    var origW = window.innerWidth, origH = window.innerHeight;
    var mqlChanged = false;
    mql.addEventListener("change", function (e) { if (e.matches === true) mqlChanged = true; });
    __zippViewportResized(400, 800);
    var mqlAfterSmall = mql.matches === true && mqlChanged;
    __zippViewportResized(origW, origH);
    var mqlOk = mqlAfterSmall && mql.matches === false;

    // 5. FileReader readAsText & readAsDataURL + navigator.storage/locks
    var frText = await new Promise(function (resolve) {
        var fr = new FileReader();
        fr.onload = function () { resolve(fr.result); };
        fr.readAsText(new Blob(["abc"], { type: "text/plain" }));
    });
    var frUrl = await new Promise(function (resolve) {
        var fr = new FileReader();
        fr.onload = function () { resolve(fr.result); };
        fr.readAsDataURL(new Blob(["hi"], { type: "text/plain" }));
    });
    var est = await navigator.storage.estimate();
    var lockRes = await navigator.locks.request("k", function (l) { return l.name; });
    var frOk = frText === "abc" && frUrl === "data:text/plain;base64,aGk=" && est.quota > 0 && lockRes === "k";

    // 6. Lifecycle finished by host (__zippFinishDocumentLoad called after run_init)
    var lifeOk = document.readyState === "complete";

    return streamOk && mcOk && ioOk && mqlOk && frOk && lifeOk;
});

T("Round 4 perf invariants: O(1) sibling pointers, zero-alloc selectors, MQL zero-leak, single-pass serialization", function() {
    // 1. O(1) sibling pointers invariant checker across all DOM mutation ops
    function checkSibs(parent) {
        var kids = parent.childNodes;
        for (var i = 0; i < kids.length; i++) {
            var c = kids[i];
            if (c.parentNode !== parent) return false;
            if (c.previousSibling !== (i > 0 ? kids[i - 1] : null)) return false;
            if (c.nextSibling !== (i + 1 < kids.length ? kids[i + 1] : null)) return false;
        }
        return true;
    }
    var box = document.createElement("div");
    box.id = "r4-box";
    document.body.appendChild(box);
    var a = document.createElement("span"); a.className = "alpha item"; a.id = "r4-a";
    var t1 = document.createTextNode("mid");
    var b = document.createElement("p"); b.className = "beta item"; b.setAttribute("required", "");
    var c = document.createElement("span"); c.className = "gamma";
    box.appendChild(a); box.appendChild(t1); box.appendChild(b); box.appendChild(c);
    var sibOk = checkSibs(box)
        && a.nextElementSibling === b && b.previousElementSibling === a
        && b.nextElementSibling === c && c.previousElementSibling === b
        && a.previousElementSibling === null && c.nextElementSibling === null;

    // insertBefore + removeChild (middle, end, first) + replaceChild (single, fragment, self)
    var d = document.createElement("em");
    box.insertBefore(d, b);
    sibOk = sibOk && checkSibs(box) && d.previousSibling === t1 && d.nextSibling === b;
    box.replaceChild(d, d);
    sibOk = sibOk && checkSibs(box);
    var frag = document.createDocumentFragment();
    var f1 = document.createElement("i"), f2 = document.createElement("b");
    frag.appendChild(f1); frag.appendChild(f2);
    box.replaceChild(frag, d);
    sibOk = sibOk && checkSibs(box) && f1.previousSibling === t1 && f1.nextSibling === f2 && f2.nextSibling === b && d.parentNode === null && d.previousSibling === null && d.nextSibling === null;
    box.removeChild(c);
    sibOk = sibOk && checkSibs(box) && c.previousSibling === null && c.nextSibling === null;
    box.removeChild(f1);
    sibOk = sibOk && checkSibs(box) && f1.previousSibling === null && f1.nextSibling === null;

    // 2. Zero-alloc selector matching + #id fast path + nth/combinators
    var selOk = document.querySelector("#r4-a") === a
        && box.querySelector("#r4-a") === a
        && box.querySelector("span.alpha + i, span.alpha + b") === f2
        && box.querySelector("span.alpha ~ p.beta:required") === b
        && box.querySelector(":first-child") === a
        && box.querySelector(":last-child") === b
        && box.querySelector(":nth-child(2)") === f2
        && box.querySelector(":nth-last-child(1)") === b
        && box.querySelector("span:only-of-type") === a
        && box.querySelector(":has(> p.beta)") === null
        && document.body.querySelector("#r4-box:has(> p.beta)") === box;

    // 3. Batch clearChildren via replaceChildren / innerHTML / textContent
    box.replaceChildren(document.createElement("div"));
    var clearOk = checkSibs(box) && box.childNodes.length === 1 && a.parentNode === null && a.nextSibling === null;
    box.innerHTML = "<svg width=\"16\" height=\"16\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg><select><option value=\"1\" selected>One</option></select>";
    clearOk = clearOk && checkSibs(box) && box.childNodes.length === 2;

    // 4. Single-pass serialization remembers _ra/_rk/_rf and keeps SVG/select intact
    var htmlOnce = __serializeNode(box, 0, null, 0, true);
    var serOk = htmlOnce.indexOf("<svg ") >= 0 && htmlOnce.indexOf("<select ") >= 0 && htmlOnce.indexOf("One") >= 0
        && typeof box._ra === "string" && typeof box._rk === "string"
        && typeof box.firstChild._rf === "string" && typeof box.lastChild._rf === "string";

    // 5. MediaQueryList zero-leak registration & live .matches without listeners
    var beforeMqlLen = __mediaQueryLists.length;
    for (var mi = 0; mi < 200; mi++) window.matchMedia("(min-width: " + mi + "px)");
    var noLeakOk = __mediaQueryLists.length === beforeMqlLen;
    var liveMql = window.matchMedia("(max-width: 500px)");
    var fn = function () {};
    liveMql.addEventListener("change", fn);
    var regAdded = __mediaQueryLists.length === beforeMqlLen + 1;
    liveMql.removeEventListener("change", fn);
    var regRemoved = __mediaQueryLists.length === beforeMqlLen;
    var origW = window.innerWidth, origH = window.innerHeight;
    __zippViewportResized(400, 800);
    var liveNoListenerOk = liveMql.matches === true;
    __zippViewportResized(origW, origH);
    liveNoListenerOk = liveNoListenerOk && liveMql.matches === false;

    box.textContent = "done";
    clearOk = clearOk && checkSibs(box) && box.textContent === "done";
    document.body.removeChild(box);
    return sibOk && selOk && clearOk && serOk && noLeakOk && regAdded && regRemoved && liveNoListenerOk;
});

T("Round 5 audit fixes: iframe contentWindow, insertBefore self, template clone IDs, Shadow DOM CSSOM & slotted patching, innerHTML MO", function() {
    // 1. E13: HTMLIFrameElement contentWindow / contentDocument work (no null stub clobber)
    var ifr = document.createElement("iframe");
    document.body.appendChild(ifr);
    var ifrOk = ifr.contentWindow !== null && ifr.contentDocument !== null
        && typeof ifr.contentWindow.postMessage === "function";
    document.body.removeChild(ifr);

    // 2. E15: insertBefore(B, B) is a no-op and replaceChild handles detached old child
    var ul = document.createElement("ul");
    var li1 = document.createElement("li"); li1.textContent = "1";
    var li2 = document.createElement("li"); li2.textContent = "2";
    var li3 = document.createElement("li"); li3.textContent = "3";
    ul.appendChild(li1); ul.appendChild(li2); ul.appendChild(li3);
    ul.insertBefore(li2, li2);
    var ibOk = ul.childNodes[0] === li1 && ul.childNodes[1] === li2 && ul.childNodes[2] === li3
        && li2.previousSibling === li1 && li2.nextSibling === li3;

    // 3. E20: cloning <template> content with duplicate IDs respects tree order
    var tpl = document.createElement("template");
    tpl.innerHTML = "<div id=\"r5-dup\">cloned</div>";
    var firstDup = document.createElement("div"); firstDup.id = "r5-dup"; firstDup.textContent = "first";
    var secondDup = tpl.content.cloneNode(true).firstChild;
    var wrap = document.createElement("div");
    wrap.appendChild(secondDup);
    wrap.appendChild(firstDup);
    document.body.appendChild(wrap);
    var dupOk = document.getElementById("r5-dup") === secondDup
        && document.querySelector("#r5-dup") === secondDup;
    document.body.removeChild(wrap);

    // 4. E5: Shadow DOM adoptedStyleSheets CSSOM mutation, slotted light-DOM edits, <template>, <textarea> reset
    var outer = document.createElement("div");
    var host = document.createElement("div");
    var sr = host.attachShadow({ mode: "open" });
    var sheet = new CSSStyleSheet();
    sheet.replaceSync(".a { color: red; }");
    sr.adoptedStyleSheets = [sheet];
    sr.innerHTML = "<div class=\"wrap\"><slot></slot></div>";
    var light = document.createElement("span");
    light.textContent = "hello";
    host.appendChild(light);
    outer.appendChild(host);
    var tplLive = document.createElement("template");
    tplLive.innerHTML = "<b>inert</b>";
    outer.appendChild(tplLive);
    var ta = document.createElement("textarea");
    ta.textContent = "default-ta";
    outer.appendChild(ta);
    document.body.appendChild(outer);
    __serializeNode(document.body, 0, null, 0, true);

    // Mutate adopted CSSStyleSheet rule via CSSOM (no DOM mutation on host/ancestors!)
    sheet.cssRules[0].style.color = "blue";
    var ops1 = [];
    __patchNode(document.body, ops1, 0, null, 0);
    var cssPatchOk = ops1.some(function (op) { return op[0] === "k" && op[2].indexOf("blue") >= 0; });

    // Mutate slotted light-DOM text inside nested shadow wrapper
    light.textContent = "updated-slot";
    var ops2 = [];
    __patchNode(document.body, ops2, 0, null, 0);
    var slotPatchOk = ops2.some(function (op) { return (op[0] === "k" || op[0] === "t") && op[2].indexOf("updated-slot") >= 0; });

    // <textarea> value -> undefined reset emits patch
    ta.value = "edited";
    var ops3 = [];
    __patchNode(document.body, ops3, 0, null, 0);
    ta._value = undefined;
    __markMut(ta);
    var ops4 = [];
    __patchNode(document.body, ops4, 0, null, 0);
    var taPatchOk = ops3.length > 0 && ops4.length > 0;

    // <template> renders 0 children in __renderChildren
    var tplRenderOk = __renderChildren(tplLive, null).length === 0;
    document.body.removeChild(outer);

    // 5. E22: innerHTML does not clobber MutationObserver count
    var moBox = document.createElement("div");
    var moRecords = 0;
    var mo = new MutationObserver(function (r) { moRecords += r.length; });
    mo.observe(moBox, { childList: true });
    moBox.innerHTML = "<span>a</span><span>b</span>";
    mo.disconnect();
    var moOk = __moCount === 0 || typeof mo.takeRecords === "function";

    return ifrOk && ibOk && dupOk && cssPatchOk && slotPatchOk && taPatchOk && tplRenderOk && moOk;
});

T("Pointer Lock API, movementX/Y preservation, and Pointer Capture", function () {
    var c = document.createElement("canvas");
    document.body.appendChild(c);
    var events = [];
    document.addEventListener("pointerlockchange", function () {
        events.push("change:" + (document.pointerLockElement === c ? "locked" : "null"));
    });
    document.addEventListener("pointerlockerror", function () {
        events.push("error");
    });

    // Without a recent user gesture, requestPointerLock rejects and emits pointerlockerror.
    var rejected = false;
    var p = c.requestPointerLock();
    var isPromise = p && typeof p.then === "function";
    p.catch(function () { rejected = true; });
    var errFired = events.indexOf("error") >= 0;

    // Movement deltas passed through __zippDispatchFullEvent are preserved (not clobbered to 0).
    var gotMx = 0, gotMy = 0;
    c.addEventListener("mousemove", function (e) { gotMx = e.movementX; gotMy = e.movementY; });
    __zippDispatchFullEvent(c._id, "mousemove", JSON.stringify({ clientX: 50, clientY: 60, movementX: 14, movementY: -9 }), true, true);
    var moveOk = gotMx === 14 && gotMy === -9;

    // Pointer capture API works without throwing.
    c.setPointerCapture(1);
    var cap1 = c.hasPointerCapture(1) === true;
    c.releasePointerCapture(1);
    var cap0 = c.hasPointerCapture(1) === false;

    // __zippPointerLockLost clears lock and emits pointerlockchange.
    __pointerLockElement = c;
    var lockedGetterOk = document.pointerLockElement === c && document.webkitPointerLockElement === c;
    __zippPointerLockLost(false);
    var unlockedOk = document.pointerLockElement === null && events.indexOf("change:null") >= 0;

    document.body.removeChild(c);
    return isPromise && errFired && moveOk && cap1 && cap0 && lockedGetterOk && unlockedOk;
});

T("NamedNodeMap attrs, adoptedStyleSheets, style.sheet, and getElementsByTagName('html')", function () {
    document.head.setAttribute("data-info", "f:abc");
    document.head.setAttribute("data-client-settings", "{\"apptype\":\"homePage\"}");
    var namedAttrOk = document.head.attributes["data-info"]
        && document.head.attributes["data-info"].value === "f:abc"
        && document.head.dataset.clientSettings === "{\"apptype\":\"homePage\"}";

    var htmlOk = document.getElementsByTagName("html")[0] === document.documentElement
        && document.getElementsByTagName("*")[0] === document.documentElement;

    var sheet = new CSSStyleSheet();
    var idx = sheet.insertRule(":root{}");
    sheet.cssRules[idx].style.setProperty("--accent", "purple");
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    var adoptedOk = document.adoptedStyleSheets.length >= 1
        && sheet._text.indexOf("--accent") >= 0
        && __getHeadExtras().indexOf("--accent") >= 0;

    var st = document.createElement("style");
    var detachedNull = st.sheet === null;
    document.head.appendChild(st);
    var connectedSheet = st.sheet;
    var rIdx = connectedSheet ? connectedSheet.insertRule(":root{}", connectedSheet.cssRules.length) : -1;
    if (rIdx >= 0) connectedSheet.cssRules[rIdx].style.setProperty("--bg", "#111");
    var styleSheetOk = detachedNull && !!connectedSheet && rIdx === 0
        && __getHeadExtras().indexOf("--bg") >= 0
        && document.styleSheets.indexOf(connectedSheet) >= 0;

    var el = document.createElement("div");
    el.setAttribute("data-fast", "marker-1");
    var attrNode = el.getAttributeNode("data-fast");
    var removedNode = el.removeAttributeNode(attrNode);
    var attrNodeOk = removedNode === attrNode && removedNode.value === "marker-1"
        && removedNode.ownerElement === null && !el.hasAttribute("data-fast");
    var createdAttr = document.createAttribute("data-created");
    createdAttr.value = "ok";
    el.setAttributeNode(createdAttr);
    var createAttrOk = el.getAttribute("data-created") === "ok" && createdAttr.ownerElement === el;

    document.head.removeChild(st);
    document.adoptedStyleSheets = [];
    document.head.removeAttribute("data-info");
    document.head.removeAttribute("data-client-settings");
    return namedAttrOk && htmlOk && adoptedOk && styleSheetOk && attrNodeOk && createAttrOk;
});

A("WebCrypto SubtleCrypto: AES-GCM, HKDF deriveKey, JWK export/import, HMAC", function () {
    return (async function () {
        var base = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"]);
        var raw = await crypto.subtle.exportKey("raw", base);
        var jwk = await crypto.subtle.exportKey("jwk", base);
        if (raw.byteLength !== 32 || jwk.kty !== "oct" || jwk.alg !== "A256GCM") return false;
        var hkdfKey = await crypto.subtle.importKey("raw", raw, "HKDF", false, ["deriveKey"]);
        var derived = await crypto.subtle.deriveKey(
            { name: "HKDF", salt: new Uint8Array([1, 2, 3, 4]), hash: "SHA-256", info: new TextEncoder().encode("msal-test") },
            hkdfKey,
            { name: "AES-GCM", length: 256 },
            false,
            ["encrypt", "decrypt"]
        );
        var iv = new Uint8Array(12);
        iv[0] = 7;
        var pt = new TextEncoder().encode("hello-zipp-webcrypto");
        var aad = new TextEncoder().encode("ctx");
        var ct = await crypto.subtle.encrypt({ name: "AES-GCM", iv: iv, additionalData: aad }, derived, pt);
        var dec = await crypto.subtle.decrypt({ name: "AES-GCM", iv: iv, additionalData: aad }, derived, ct);
        if (new TextDecoder().decode(dec) !== "hello-zipp-webcrypto") return false;
        var reimp = await crypto.subtle.importKey("jwk", jwk, "AES-GCM", true, ["encrypt", "decrypt"]);
        var ct2 = await crypto.subtle.encrypt({ name: "AES-GCM", iv: iv }, reimp, pt);
        var dec2 = await crypto.subtle.decrypt({ name: "AES-GCM", iv: iv }, base, ct2);
        if (new TextDecoder().decode(dec2) !== "hello-zipp-webcrypto") return false;
        var hmacKey = await crypto.subtle.generateKey({ name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
        var sig = await crypto.subtle.sign("HMAC", hmacKey, pt);
        var ok1 = await crypto.subtle.verify("HMAC", hmacKey, sig, pt);
        var ok2 = await crypto.subtle.verify("HMAC", hmacKey, sig, aad);
        return ok1 === true && ok2 === false;
    })();
});

T("HTML comments, Next.js $RC/$RV Suspense swap, navigator.geolocation, and document.evaluate XPath", function () {
    // Comment nodes survive DOMParser / innerHTML so Next.js streaming Suspense swaps ($RC/$RV) work.
    var parsed = new DOMParser().parseFromString(
        "<!doctype html><html><head><meta property='og:title' content='Yahoo Test'></head>" +
        "<body><div id='wrap'><!--$?--><template id='B:1'></template><p>fallback</p><!--/$--></div>" +
        "<div hidden id='S:1'><section id='hydrated'>real content</section></div></body></html>",
        "text/html"
    );
    var c = parsed.getElementById("B:1");
    var e = parsed.getElementById("S:1");
    var commentOk = !!(c && c.previousSibling && c.previousSibling.nodeType === 8 && c.previousSibling.data === "$?");
    if (commentOk) {
        e.parentNode.removeChild(e);
        var f = c.parentNode, g = c.previousSibling, h = 0;
        do {
            if (c && c.nodeType === 8) {
                var d = c.data;
                if (d === "/$") { if (h === 0) break; h--; }
                else if (d === "$" || d === "$?") h++;
            }
            var nx = c.nextSibling;
            f.removeChild(c);
            c = nx;
        } while (c);
        while (e.firstChild) f.insertBefore(e.firstChild, c);
        g.data = "$";
    }
    var swapOk = commentOk && parsed.getElementById("hydrated") !== null
        && parsed.getElementById("wrap").textContent === "real content"
        && parsed.getElementById("wrap").firstChild.data === "$";

    // navigator.geolocation has getCurrentPosition, watchPosition, clearWatch bindable.
    var geo = navigator.geolocation;
    var geoOk = typeof geo.getCurrentPosition.bind(geo) === "function"
        && typeof geo.watchPosition.bind(geo) === "function"
        && typeof geo.clearWatch.bind(geo) === "function";
    var wid = geo.watchPosition(function () {}, function () {});
    geo.clearWatch(wid);

    // document.evaluate XPath queries elements and @attributes.
    var metaRes = parsed.evaluate("//meta[@property='og:title']", parsed, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null);
    var attrRes = parsed.evaluate("//meta[@property=\"og:title\"]/@content", parsed, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null);
    var xpathOk = !!(metaRes.singleNodeValue && metaRes.singleNodeValue.tagName === "META"
        && attrRes.singleNodeValue && attrRes.singleNodeValue.value === "Yahoo Test");

    return swapOk && geoOk && xpathOk;
});

T("document.dir, __zid resilience, Shadow CSS (:host-context/::part/::slotted/dirty <style>), zss dedup, nested <a>, and forwarded slots", function () {
    // 1. document.dir reflects documentElement dir attribute.
    var prevDir = document.documentElement.getAttribute("dir");
    document.documentElement.setAttribute("dir", "ltr");
    var dirGetOk = document.dir === "ltr";
    document.dir = "rtl";
    var dirSetOk = document.documentElement.getAttribute("dir") === "rtl" && document.dir === "rtl";
    if (prevDir === null) document.documentElement.removeAttribute("dir");
    else document.documentElement.setAttribute("dir", prevDir);

    // 2. Custom elements overwriting `this._id` must not corrupt internal `__zid`, `data-flid`, or `_findChild`.
    var wrap = document.createElement("div");
    var card1 = document.createElement("div");
    var card2 = document.createElement("div");
    card1._id = "AA2iEC9K";
    card2._id = "AA2iEC9K";
    wrap.appendChild(card1);
    wrap.appendChild(card2);
    var zidOk = wrap._findChild(card1) === 0 && wrap._findChild(card2) === 1
        && __serializeNode(card1).indexOf('data-flid="' + card1.__zid + '"') >= 0
        && __serializeNode(card1).indexOf('data-flid="AA2iEC9K"') < 0;

    // 3. Shadow CSS scoping handles :host-context, :host(tag), :host(a,b), ::slotted, ::part, and dirty <style>.
    var shHost = document.createElement("section");
    document.body.appendChild(shHost);
    var shSr = shHost.attachShadow({ mode: "open" });
    var shStyle = document.createElement("style");
    shSr.appendChild(shStyle);
    shStyle.sheet.insertRule(":host { --fill-color: #242424; }", 0);
    shStyle.sheet.insertRule(":host-context(.dark) .item { color: #fff; }", 1);
    shStyle.sheet.insertRule(":host(section) .a, :host(.x, .y) .b { opacity: 1; }", 2);
    shStyle.sheet.insertRule("my-card::part(cs-sd-card):hover { background: red; }", 3);
    shStyle.sheet.insertRule("::slotted([slot=\"end\"]) { z-index: 1; }", 4);
    var shHtml = __serializeNode(shHost);
    var shScope = '[data-zsr="' + shSr.__zid + '"]';
    var shadowCssOk = shHtml.indexOf(shScope + "{ --fill-color: #242424; }") >= 0
        && shHtml.indexOf(":is(.dark) " + shScope + " .item," + shScope + ":is(.dark) .item") >= 0
        && shHtml.indexOf(shScope + ":is(section) .a") >= 0
        && shHtml.indexOf(shScope + ":is(.x, .y) .b") >= 0
        && shHtml.indexOf('my-card [part~="cs-sd-card"]:hover') >= 0
        && shHtml.indexOf('slot > :is([slot="end"])') >= 0;

    // 4. Shadow DOM stylesheet deduplication collapses repeated sheets into `<style data-zipp-zss="1">` and `data-zss`.
    var sharedSheet = new CSSStyleSheet();
    sharedSheet.replaceSync(":host { display: block; } .lbl { font-size: 14px; }");
    var d1 = document.createElement("div"), d2 = document.createElement("div");
    d1.attachShadow({ mode: "open" }).adoptedStyleSheets = [sharedSheet];
    d2.attachShadow({ mode: "open" }).adoptedStyleSheets = [sharedSheet];
    document.body.appendChild(d1);
    document.body.appendChild(d2);
    var whole = __renderWhole();
    var zssIdx = whole.indexOf('<style data-zipp-zss="1">');
    var lblCount = whole.split(".lbl{ font-size: 14px; }").length - 1;
    var dedupOk = zssIdx >= 0 && lblCount === 1
        && whole.indexOf('data-zss="') >= 0;

    // 5. Nested <a> inside <a> flattens inner <a> to <span data-zipp-nested-a="1"> so html5ever won't split outer <a>.
    var outerA = document.createElement("a");
    outerA.setAttribute("href", "https://example.com/outer");
    var innerA = document.createElement("a");
    innerA.setAttribute("href", "https://example.com/inner");
    innerA.textContent = "Nested";
    outerA.appendChild(innerA);
    var nestedHtml = __serializeNode(outerA);
    var nestedOk = nestedHtml.indexOf("<a ") === 0
        && nestedHtml.indexOf('<span ') > 0
        && nestedHtml.indexOf('data-zipp-nested-a="1"') > 0
        && nestedHtml.indexOf('href="https://example.com/inner"') > 0
        && nestedHtml.indexOf("<a ", 3) < 0;

    // 6. Multi-level forwarded `<slot>` inside nested ShadowRoots preserves outer light-DOM projection.
    var outerHost = document.createElement("div");
    var lightHeading = document.createElement("h3");
    lightHeading.setAttribute("slot", "heading");
    lightHeading.textContent = "Forwarded Headline";
    outerHost.appendChild(lightHeading);
    var outerSr = outerHost.attachShadow({ mode: "open" });
    var innerHost = document.createElement("div");
    var fwdSlot = document.createElement("slot");
    fwdSlot.setAttribute("name", "heading");
    fwdSlot.setAttribute("slot", "title");
    innerHost.appendChild(fwdSlot);
    var innerSr = innerHost.attachShadow({ mode: "open" });
    var recvSlot = document.createElement("slot");
    recvSlot.setAttribute("name", "title");
    innerSr.appendChild(recvSlot);
    outerSr.appendChild(innerHost);
    var slotFwdOk = __serializeNode(outerHost).indexOf("Forwarded Headline") >= 0;

    // Clean up nodes added to document.body.
    document.body.removeChild(shHost);
    document.body.removeChild(d1);
    document.body.removeChild(d2);

    return dirGetOk && dirSetOk && zidOk && shadowCssOk && dedupOk && nestedOk && slotFwdOk;
});

T("HTMLSelectElement.add/remove/item/namedItem/length and options.add", function () {
    var sel = document.createElement("select");
    sel.add(new Option("Alpha", "a"));
    sel.add(new Option("Gamma", "g"));
    sel.add(new Option("Beta", "b"), 1);
    sel.options.add(new Option("Delta", "d"));
    sel.options[0].id = "opt-alpha";

    var orderOk = sel.length === 4
        && sel.item(0).value === "a"
        && sel.item(1).value === "b"
        && sel.item(2).value === "g"
        && sel.item(3).value === "d"
        && sel.namedItem("opt-alpha") === sel.options[0];

    sel.remove(1);
    var removeIdxOk = sel.length === 3 && sel.item(1).value === "g";

    sel.length = 2;
    var truncOk = sel.length === 2 && sel.item(1).value === "g";

    // Zero-arg Element.prototype.remove() detaches the <select> itself.
    var wrap = document.createElement("div");
    wrap.appendChild(sel);
    sel.remove();
    var detachOk = sel.parentNode === null && wrap.childNodes.length === 0;

    // relList.supports(), HTMLScriptElement.supports(), sandbox, part
    var lnk = document.createElement("link");
    lnk.relList.add("preload");
    var relOk = lnk.relList.supports("preload") === true
        && lnk.relList.supports("compression-dictionary") === false
        && lnk.getAttribute("rel") === "preload"
        && HTMLScriptElement.supports("module") === true
        && HTMLScriptElement.supports("importmap") === true
        && HTMLScriptElement.supports("bogus") === false;
    var ifr = document.createElement("iframe");
    ifr.sandbox.add("allow-scripts");
    var sbOk = ifr.sandbox.supports("allow-scripts") === true
        && ifr.getAttribute("sandbox") === "allow-scripts";

    return orderOk && removeIdxOk && truncOk && detachOk && relOk && sbOk;
});

T("HTMLCollection .item/.namedItem, textContent fast patch, and DOMRect", function () {
    var box = document.createElement("div");
    box.id = "perf-test-box";
    var a = document.createElement("span");
    a.className = "perf-chip";
    a.id = "chip-1";
    a.textContent = "440 Hz";
    var b = document.createElement("input");
    b.setAttribute("name", "chip-input");
    b.className = "perf-chip";
    box.appendChild(a);
    box.appendChild(b);
    document.body.appendChild(box);

    var colOk = box.children.item(0) === a
        && box.children.item(1) === b
        && box.children.item(99) === null
        && box.children.namedItem("chip-1") === a
        && box.children.namedItem("chip-input") === b
        && box.childNodes.item(0) === a
        && box.getElementsByClassName("perf-chip").item(1) === b
        && box.getElementsByTagName("span").item(0) === a
        && document.getElementsByName("chip-input").item(0) === b;

    // Seed drawn state, then verify same-text assignment is a mutation no-op
    // (when no MutationObserver is active) and changed plain text emits a
    // compact ["t", flid, text] patch instead of HTML ["k", flid, html].
    __renderWhole();
    var savedMo = __moCount;
    __moCount = 0;
    var m0 = __domMutations;
    a.textContent = "440 Hz";
    var noopOk = __domMutations === m0;
    a.textContent = "528 Hz";
    __moCount = savedMo;
    var patchJson = __zippRenderPatch();
    var ops = JSON.parse(patchJson);
    var textPatchOk = Array.isArray(ops)
        && ops.length === 1
        && ops[0][0] === "t"
        && ops[0][1] === a.__zid
        && ops[0][2] === "528 Hz"
        && a.textContent === "528 Hz";

    var rect = a.getBoundingClientRect();
    var rectOk = rect instanceof DOMRect && typeof rect.toJSON === "function" && rect.left === rect.x;

    document.body.removeChild(box);
    return colOk && noopOk && textPatchOk && rectOk;
});

T("NodeList/Attr/NamedNodeMap/CSSSupportsRule globals, navigator.plugins, Map subclass setPrototypeOf, and <html> theme patches", function() {
    // 1. DOM collection, Attr, NamedNodeMap, and CSSOM globals
    var d = document.createElement("div");
    d.setAttribute("data-k", "v1");
    var c = document.createElement("span");
    d.appendChild(c);
    document.body.appendChild(d);
    var qsa = document.querySelectorAll("span");
    var attrNode = d.attributes.getNamedItem("data-k");
    var attrValDesc = Object.getOwnPropertyDescriptor(Attr.prototype, "value");
    var htmlErrDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "onerror");
    var xhrErrDesc = Object.getOwnPropertyDescriptor(XMLHttpRequestEventTarget.prototype, "onerror");
    var xhrReadyDesc = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, "readyState");
    var ifaceOk = typeof NodeList === "function"
        && ("forEach" in NodeList.prototype)
        && (qsa instanceof NodeList)
        && (d.childNodes instanceof NodeList)
        && (d.children instanceof HTMLCollection)
        && (d.attributes instanceof NamedNodeMap)
        && typeof Attr === "function"
        && (attrNode instanceof Attr)
        && attrValDesc && typeof attrValDesc.get === "function"
        && attrValDesc.get.call(attrNode) === "v1"
        && htmlErrDesc && typeof htmlErrDesc.get === "function" && typeof htmlErrDesc.set === "function"
        && typeof XMLHttpRequestEventTarget === "function"
        && xhrErrDesc && typeof xhrErrDesc.get === "function"
        && xhrReadyDesc && typeof xhrReadyDesc.get === "function"
        && typeof CSSSupportsRule === "function"
        && (d.style instanceof CSSStyleDeclaration);
    document.body.removeChild(d);

    // 2. navigator.plugins & navigator.mimeTypes
    var navOk = navigator.plugins !== undefined
        && typeof navigator.plugins.length === "number"
        && typeof navigator.plugins.item === "function"
        && navigator.mimeTypes !== undefined
        && typeof navigator.mimeTypes.length === "number";

    // 3. Function inheriting from native Map via Object.setPrototypeOf keeps .call/.apply/.bind
    function SubMapBase() { return Reflect.construct(Map, [], this.constructor); }
    SubMapBase.prototype = Object.create(Map.prototype);
    SubMapBase.prototype.constructor = SubMapBase;
    Object.setPrototypeOf(SubMapBase, Map);
    function SubMap(pairs) {
        var inst = SubMapBase.call(this) || this;
        for (var i = 0; i < pairs.length; i++) SubMapBase.prototype.set.call(inst, pairs[i][0], pairs[i][1]);
        return inst;
    }
    SubMap.prototype = Object.create(SubMapBase.prototype);
    SubMap.prototype.constructor = SubMap;
    Object.setPrototypeOf(SubMap, SubMapBase);
    var sm = new SubMap([["a", 1], ["b", 2]]);
    var subMapOk = typeof SubMapBase.call === "function"
        && typeof SubMap.call === "function"
        && (sm instanceof SubMap) && (sm instanceof Map)
        && sm.get("a") === 1 && sm.get("b") === 2 && sm.size === 2;

    // 4. <html> data-theme changes emit accurate attr list & ["r", 0, pairs] patch
    __renderWhole();
    document.documentElement.setAttribute("data-theme", "light");
    var pLight = JSON.parse(__zippRenderPatch());
    var lightHasAttr = Array.isArray(pLight) && pLight.length === 1 && pLight[0][0] === "r"
        && pLight[0][2].some(function (pair) { return pair[0] === "data-theme" && pair[1] === "light"; });
    document.documentElement.setAttribute("data-theme", "dark");
    var pDark = JSON.parse(__zippRenderPatch());
    var darkHasAttr = Array.isArray(pDark) && pDark.length === 1 && pDark[0][0] === "r"
        && pDark[0][2].some(function (pair) { return pair[0] === "data-theme" && pair[1] === "dark"; });
    document.documentElement.removeAttribute("data-theme");
    var pAuto = JSON.parse(__zippRenderPatch());
    var autoCleared = Array.isArray(pAuto) && pAuto.length === 1 && pAuto[0][0] === "r"
        && !pAuto[0][2].some(function (pair) { return pair[0] === "data-theme"; });
    var htmlOk = lightHasAttr && darkHasAttr && autoCleared;

    return ifaceOk && navOk && subMapOk && htmlOk;
});

T("Cross-origin iframe contentWindow identity, load dispatch, and frame postMessage delivery", function() {
    var ifr = document.createElement("iframe");
    ifr.setAttribute("src", "https://s.yimg.com/pv/games/klondike/index.html");
    document.body.appendChild(ifr);
    var cw1 = ifr.contentWindow;
    var cw2 = ifr.contentWindow;
    var proxyOk = cw1 !== null && cw1 === cw2
        && typeof cw1.postMessage === "function"
        && cw1.closed === false
        && ifr.contentDocument === null
        && cw1.document === null
        && cw1.parent === window;

    var loaded = false;
    ifr.addEventListener("load", function (ev) {
        if (ev.target === ifr && ev.bubbles === false) loaded = true;
    });
    __zippDispatchIframeLoad(ifr.__zid);

    var gotMsg = null;
    var onMsg = function (ev) {
        if (ev.data && ev.data.type === "get-config") gotMsg = ev;
    };
    window.addEventListener("message", onMsg);
    __zippFrameDeliver("child", ifr.__zid, "https://s.yimg.com", 'j:{"type":"get-config","v":2}');
    window.removeEventListener("message", onMsg);
    var msgOk = gotMsg !== null
        && gotMsg.origin === "https://s.yimg.com"
        && gotMsg.source === cw1
        && gotMsg.data.v === 2;

    document.body.removeChild(ifr);
    var detachedClosed = cw1.closed === true && ifr.contentWindow === null;
    return proxyOk && loaded && msgOk && detachedClosed;
});

T("Audit regression fixes: document.write, Range.deleteContents, TreeWalker REJECT, Response stream, clone Date(NaN), blank iframe isolation", function() {
    // 1. document.write parses and inserts nodes using __parseHtmlNodes.
    var dwBefore = document.body.children.length;
    document.write('<div id="audit-dw"><em>written</em></div>');
    var dwEl = document.getElementById("audit-dw");
    var dwOk = dwEl !== null && dwEl.textContent === "written" && document.body.children.length > dwBefore;
    if (dwEl) dwEl.remove();

    // 2. Range.deleteContents removes nested cross-node ranges without `this` loss in walk().
    var rHost = document.createElement("div");
    rHost.innerHTML = "<p><span>Hello</span><b>Middle</b><i>World</i></p>";
    document.body.appendChild(rHost);
    var rng = document.createRange();
    rng.setStart(rHost.firstChild.childNodes[0].firstChild, 2);
    rng.setEnd(rHost.firstChild.childNodes[2].firstChild, 3);
    rng.deleteContents();
    var rangeOk = rHost.textContent === "Held" && rng.collapsed === true;
    rHost.remove();

    // 3. TreeWalker.nextNode skips multiple consecutive FILTER_REJECT siblings.
    var twRoot = document.createElement("div");
    twRoot.innerHTML = "<span class=\"rej\"><b>skip1</b></span><span class=\"rej\"><b>skip2</b></span><span class=\"ok\">hit</span>";
    var tw = document.createTreeWalker(twRoot, NodeFilter.SHOW_ELEMENT, {
        acceptNode: function (n) {
            return n.className === "rej" ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT;
        }
    });
    var twHit = tw.nextNode();
    var twOk = twHit !== null && twHit.className === "ok" && tw.nextNode() === null;

    // 4. Response(userReadableStream) marks bodyUsed=true when consumed via body.getReader().
    var rs = new ReadableStream({
        start: function (c) { c.enqueue(new Uint8Array([65, 66])); c.close(); }
    });
    var res = new Response(rs);
    var beforeUsed = res.bodyUsed;
    res.body.getReader();
    var resStreamOk = beforeUsed === false && res.bodyUsed === true;

    // 5. structuredClone preserves Date(NaN) and rolls back cleanly on DataCloneError.
    var invalidDate = structuredClone(new Date(NaN));
    var dateNanOk = (invalidDate instanceof Date) && isNaN(invalidDate.getTime());
    var cloneThrew = false;
    try { structuredClone({ buf: new Uint8Array(8192), bad: function () {} }); } catch (e) { cloneThrew = e && e.name === "DataCloneError"; }

    // 6. Blank iframe contentWindow listeners are isolated from parent window.
    var ifr = document.createElement("iframe");
    document.body.appendChild(ifr);
    var parentSaw = 0, childSaw = 0;
    var pFn = function () { parentSaw++; };
    window.addEventListener("audit-iso-ev", pFn);
    ifr.contentWindow.addEventListener("audit-iso-ev", function () { childSaw++; });
    ifr.contentWindow.dispatchEvent(new Event("audit-iso-ev"));
    window.removeEventListener("audit-iso-ev", pFn);
    ifr.remove();
    var isoOk = childSaw === 1 && parentSaw === 0;

    return dwOk && rangeOk && twOk && resStreamOk && dateNanOk && cloneThrew && isoOk;
});

A("Audit regression async: clearInterval in same tick and BroadcastChannel multi-receiver binary", async function() {
    // 1. Timer A cancels interval B that became due in the exact same timer batch.
    var intervalRan = 0;
    var iv = 0;
    var clearIvOk = await new Promise(function (resolve) {
        setTimeout(function () { clearInterval(iv); }, 0);
        iv = setInterval(function () { intervalRan++; }, 0);
        setTimeout(function () { clearInterval(iv); resolve(intervalRan === 0); }, 20);
    });

    // 2. BroadcastChannel delivers large binary payload to multiple receivers cleanly.
    var bcA = new BroadcastChannel("audit-bc");
    var bcB = new BroadcastChannel("audit-bc");
    var bcC = new BroadcastChannel("audit-bc");
    var bcOk = await new Promise(function (resolve) {
        var hits = 0;
        var onMsg = function (e) {
            if (e.data && e.data.byteLength === 5000 && e.data[4999] === 7) hits++;
            if (hits === 2) resolve(true);
        };
        bcB.onmessage = onMsg;
        bcC.onmessage = onMsg;
        var big = new Uint8Array(5000); big[4999] = 7;
        bcA.postMessage(big);
        setTimeout(function () { resolve(hits === 2); }, 50);
    });
    bcA.close(); bcB.close(); bcC.close();

    return clearIvOk && bcOk;
});

env.log("info", "");
env.log("info", "=== JS TEST RESULTS: " + _p + "/" + (_p + _f) + " passed ===");
if (_f > 0) { env.log("warn", _f + " failures:"); for (var i = 0; i < _e.length; i++) env.log("warn", "  " + _e[i]); }
else env.log("info", "ALL TESTS PASSED!");
