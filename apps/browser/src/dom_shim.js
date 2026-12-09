// Zipp Browser DOM Shim - Class-based (ES6)

// Queue a microtask with the VM's own promises, taken now: a page may replace
// the global `Promise` (Dexie does, inside its transactions), and the
// browser's microtasks -- `queueMicrotask`, IndexedDB's -- must not run
// through the page's.
var __zippMicrotask = (function (resolved, then) {
    return function (fn) { then.call(resolved, fn); };
})(Promise.resolve(), Promise.prototype.then);
var __zippBoot = null;
if (typeof __zippHostCall === "function") {
    try {
        var __zbRaw = __zippHostCall("page_init");
        if (__zbRaw) __zippBoot = JSON.parse(__zbRaw);
    } catch (e) {}
}
// Detect sticky host sandbox resource-limit throws so shim dispatch loops
// unwind immediately instead of catching and spamming errors on every item.
function __isHostLimitErr(e) {
    if (!e) return false;
    var m = typeof e === "string" ? e : (typeof e === "object" ? (e.message || e.stack || "") : "");
    return typeof m === "string" && (
        m.indexOf("aborted by the host") !== -1 ||
        m.indexOf("instruction budget") !== -1 ||
        m.indexOf("memory budget") !== -1 ||
        m.indexOf("output budget") !== -1
    );
}
// Polyfill Object methods that Zipp doesn't have natively
if (typeof Object.defineProperty === "undefined") {
    Object.defineProperty = function(obj, prop, desc) {
        if (desc && typeof desc.value !== "undefined") {
            obj[prop] = desc.value;
        } else if (desc && typeof desc.get === "function") {
            // Simulate getter by setting the current value
            // (can't do real lazy getters without engine support)
            try { obj[prop] = desc.get(); } catch(e) { obj[prop] = undefined; }
        }
        if (desc && typeof desc.set === "function") {
            // Store setter for potential use
        }
        return obj;
    };
}
if (typeof Object.getPrototypeOf === "undefined") {
    Object.getPrototypeOf = function(obj) { return obj.__proto__ || null; };
}
if (typeof Object.getOwnPropertyDescriptor === "undefined") {
    Object.getOwnPropertyDescriptor = function(obj, prop) {
        if (obj && prop in obj) return {value: obj[prop], writable: true, enumerable: true, configurable: true};
        return undefined;
    };
}
if (typeof Object.getOwnPropertyNames === "undefined") {
    Object.getOwnPropertyNames = function(obj) { return Object.keys(obj); };
}
if (typeof Object.freeze === "undefined") {
    Object.freeze = function(obj) { return obj; };
}
if (typeof Object.isFrozen === "undefined") {
    Object.isFrozen = function() { return false; };
}
if (typeof Object.prototype.hasOwnProperty === "undefined") {
    Object.prototype.hasOwnProperty = function(prop) { return prop in this; };
}
if (typeof Object.defineProperties === "undefined") {
    Object.defineProperties = function(obj, props) {
        for (var key in props) {
            if (Object.prototype.hasOwnProperty.call(props, key)) {
                Object.defineProperty(obj, key, props[key]);
            }
        }
        return obj;
    };
}
// Work around zipp-vm stopping property lookup on a function's `[[Prototype]]`
// at native constructors (e.g. `Object.setPrototypeOf(Sub, Map)` hiding
// `Function.prototype.call/apply/bind`, which Closure Compiler / GPT rely on).
// Becomes a no-op automatically once the VM walks past native functions.
(function () {
    function __patchFnProtoChain(target, proto) {
        if (
            typeof target === "function"
            && typeof proto === "function"
            && typeof target.call !== "function"
            && (typeof Object.isExtensible !== "function" || Object.isExtensible(target))
        ) {
            var fp = Function.prototype;
            var fns = ["call", "apply", "bind", "toString"];
            for (var i = 0; i < fns.length; i++) {
                var k = fns[i];
                if (typeof target[k] !== "function" && typeof fp[k] === "function") {
                    try {
                        Object.defineProperty(target, k, {
                            value: fp[k], writable: true, enumerable: false, configurable: true
                        });
                    } catch (e) {}
                }
            }
        }
    }
    if (typeof Object.setPrototypeOf === "function") {
        var __origSetProto = Object.setPrototypeOf;
        Object.setPrototypeOf = function (target, proto) {
            var res = __origSetProto.call(Object, target, proto);
            __patchFnProtoChain(target, proto);
            return res;
        };
    }
    if (typeof Reflect !== "undefined" && typeof Reflect.setPrototypeOf === "function") {
        var __origReflectSetProto = Reflect.setPrototypeOf;
        Reflect.setPrototypeOf = function (target, proto) {
            var ok = __origReflectSetProto.call(Reflect, target, proto);
            if (ok) __patchFnProtoChain(target, proto);
            return ok;
        };
    }
})();
if (typeof Object.assign === "undefined") {
    Object.assign = function(target) {
        for (var i = 1; i < arguments.length; i++) {
            var src = arguments[i];
            if (src != null) {
                for (var key in src) {
                    if (Object.prototype.hasOwnProperty.call(src, key)) {
                        target[key] = src[key];
                    }
                }
            }
        }
        return target;
    };
}
if (typeof Object.getOwnPropertyDescriptors === "undefined") {
    Object.getOwnPropertyDescriptors = function(obj) {
        var result = {};
        for (var key in obj) {
            if (Object.prototype.hasOwnProperty.call(obj, key)) {
                result[key] = { value: obj[key], writable: true, enumerable: true, configurable: true };
            }
        }
        return result;
    };
}

// The VM's own `Symbol`, error types, `Proxy`, `Reflect`, `WeakRef` and
// `FinalizationRegistry` are used. Stand-ins for an older engine used to
// replace them: `Symbol()` returned numbers, so a class's `[Symbol.iterator]`
// was never found by `for...of` and `Symbol.asyncIterator` did not exist; a
// TypeError the engine threw was not `instanceof TypeError`; `Proxy` copied
// its target's own properties once and never called a trap, so a library
// wrapping an object (idb wraps IndexedDB's) found its methods undefined.

// `console` and `__zippInspect` are in console_shim.js, which comes first.

// All definitions at top level (no IIFE) so they become globals in Zipp
var __fl_strict = true;

if (typeof WeakMap === "undefined") {
    var _wid = 0;
    class WeakMap { constructor() { this._id = "_wm_" + (_wid++); this._s = {}; } set(k,v) { if(k&&typeof k==="object") k[this._id]=v; else this._s[""+k]=v; return this; } get(k) { if(k&&typeof k==="object") return k[this._id]; return this._s[""+k]; } has(k) { if(k&&typeof k==="object") return this._id in k; return (""+k) in this._s; } delete(k) { if(k&&typeof k==="object") delete k[this._id]; else delete this._s[""+k]; return true; } }
    self.WeakMap = WeakMap;
}
if (typeof WeakSet === "undefined") {
    class WeakSet { constructor() { this._m = new WeakMap(); } add(v) { this._m.set(v,true); return this; } has(v) { return this._m.has(v); } delete(v) { return this._m.delete(v); } }
    self.WeakSet = WeakSet;
}
// Work around `zipp-vm v0.0.44`'s `keyed_memo_slot` panic when `k in classInstance`
// caches `KSM_CLASS_PRESENT`/`KSM_CLASS_ABSENT` into `keyed_slot_memo` and a later
// `o[k] = v` indexes `o.vals` with `version_of(cidx)`. `js_opt` rewrites binary `in`
// to `__zippIn(k, o)` and we also wrap `Reflect.has`; Proxies are tracked in a
// WeakSet so Proxy `has` traps still execute natively.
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
if (typeof Symbol === "undefined") {
    var _sc = 0, _sr = {};
    function Symbol(d) { return "@@sym_" + (_sc++) + "_" + (d||""); }
    Symbol.for = function(k) { if(!_sr[k]) _sr[k] = Symbol(k); return _sr[k]; };
    Symbol.iterator = Symbol("iterator");
    Symbol.hasInstance = Symbol("hasInstance");
    Symbol.toPrimitive = Symbol("toPrimitive");
    Symbol.toStringTag = Symbol("toStringTag");
    self.Symbol = Symbol;
}

var _nid = 1;

// Event handler registry for the Live DOM Bridge (Phase 1).
// Maps JS node _id -> { eventType -> [handlerFn, ...] }
// A `style` object with the CSSStyleDeclaration methods on it.
//
// It used to be a bare `{}`, so `style.setProperty` / `removeProperty` /
// `getPropertyValue` were undefined. React calls `setProperty` for every CSS
// CUSTOM PROPERTY (`--x`) and `removeProperty` when a style prop goes away, so
// any component using either took down the render with "undefined is not a
// function".
//
// The methods are non-enumerable: the serialiser walks this object to build the
// style attribute, and enumerable functions would be walked as if they were
// declarations.
// Every CSS property, in both spellings, as an inline style has them: `""`
// until set. GSAP asks `"transform" in el.style` to learn the browser's
// spelling of transform; with no properties to find it took there to be
// none, and failed on its first animation. Not enumerable, so that a
// `for...in` over a style -- the serialiser's -- sees only what is set.
var __styleProto = (function () {
    var p = {};
    "-servo-overflow-clip-box -servo-top-layer -webkit-line-clamp -webkit-perspective -webkit-text-fill-color -webkit-text-security -webkit-text-stroke -webkit-text-stroke-color -webkit-text-stroke-width -webkit-transform -x-lang -x-span -x-text-scale ServoOverflowClipBox ServoTopLayer WebkitLineClamp WebkitPerspective WebkitTextFillColor WebkitTextSecurity WebkitTextStroke WebkitTextStrokeColor WebkitTextStrokeWidth WebkitTransform XLang XSpan XTextScale accent-color accentColor align-content align-items align-self alignContent alignItems alignSelf alignment-baseline alignmentBaseline all anchor-name anchor-scope anchorName anchorScope animation animation-composition animation-delay animation-direction animation-duration animation-fill-mode animation-iteration-count animation-name animation-play-state animation-range animation-range-end animation-range-start animation-timeline animation-timing-function animationComposition animationDelay animationDirection animationDuration animationFillMode animationIterationCount animationName animationPlayState animationRange animationRangeEnd animationRangeStart animationTimeline animationTimingFunction appearance aspect-ratio aspectRatio backdrop-filter backdropFilter backface-visibility backfaceVisibility background background-attachment background-blend-mode background-clip background-color background-image background-origin background-position background-position-x background-position-y background-repeat background-size backgroundAttachment backgroundBlendMode backgroundClip backgroundColor backgroundImage backgroundOrigin backgroundPosition backgroundPositionX backgroundPositionY backgroundRepeat backgroundSize baseline-shift baseline-source baselineShift baselineSource block-size blockSize border border-block border-block-color border-block-end border-block-end-color border-block-end-style border-block-end-width border-block-start border-block-start-color border-block-start-style border-block-start-width border-block-style border-block-width border-bottom border-bottom-color border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width border-collapse border-color border-end-end-radius border-end-start-radius border-image border-image-outset border-image-repeat border-image-slice border-image-source border-image-width border-inline border-inline-color border-inline-end border-inline-end-color border-inline-end-style border-inline-end-width border-inline-start border-inline-start-color border-inline-start-style border-inline-start-width border-inline-style border-inline-width border-left border-left-color border-left-style border-left-width border-radius border-right border-right-color border-right-style border-right-width border-spacing border-start-end-radius border-start-start-radius border-style border-top border-top-color border-top-left-radius border-top-right-radius border-top-style border-top-width border-width borderBlock borderBlockColor borderBlockEnd borderBlockEndColor borderBlockEndStyle borderBlockEndWidth borderBlockStart borderBlockStartColor borderBlockStartStyle borderBlockStartWidth borderBlockStyle borderBlockWidth borderBottom borderBottomColor borderBottomLeftRadius borderBottomRightRadius borderBottomStyle borderBottomWidth borderCollapse borderColor borderEndEndRadius borderEndStartRadius borderImage borderImageOutset borderImageRepeat borderImageSlice borderImageSource borderImageWidth borderInline borderInlineColor borderInlineEnd borderInlineEndColor borderInlineEndStyle borderInlineEndWidth borderInlineStart borderInlineStartColor borderInlineStartStyle borderInlineStartWidth borderInlineStyle borderInlineWidth borderLeft borderLeftColor borderLeftStyle borderLeftWidth borderRadius borderRight borderRightColor borderRightStyle borderRightWidth borderSpacing borderStartEndRadius borderStartStartRadius borderStyle borderTop borderTopColor borderTopLeftRadius borderTopRightRadius borderTopStyle borderTopWidth borderWidth bottom box-decoration-break box-shadow box-sizing boxDecorationBreak boxShadow boxSizing break-after break-before break-inside breakAfter breakBefore breakInside caption-side captionSide caret-color caretColor clear clip clip-path clip-rule clipPath clipRule color color-interpolation color-interpolation-filters color-scheme colorInterpolation colorInterpolationFilters colorScheme column-count column-fill column-gap column-rule column-rule-color column-rule-style column-rule-width column-span column-width columnCount columnFill columnGap columnRule columnRuleColor columnRuleStyle columnRuleWidth columnSpan columnWidth columns contain contain-intrinsic-block-size contain-intrinsic-height contain-intrinsic-inline-size contain-intrinsic-size contain-intrinsic-width containIntrinsicBlockSize containIntrinsicHeight containIntrinsicInlineSize containIntrinsicSize containIntrinsicWidth container container-name container-type containerName containerType content content-visibility contentVisibility counter-increment counter-reset counter-set counterIncrement counterReset counterSet cssFloat cursor cx cy d direction display dominant-baseline dominantBaseline empty-cells emptyCells field-sizing fieldSizing fill fill-opacity fill-rule fillOpacity fillRule filter flex flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap flexBasis flexDirection flexFlow flexGrow flexShrink flexWrap float flood-color flood-opacity floodColor floodOpacity font font-family font-feature-settings font-kerning font-language-override font-optical-sizing font-palette font-size font-size-adjust font-stretch font-style font-synthesis font-synthesis-position font-synthesis-small-caps font-synthesis-style font-synthesis-weight font-variant font-variant-alternates font-variant-caps font-variant-east-asian font-variant-emoji font-variant-ligatures font-variant-numeric font-variant-position font-variation-settings font-weight fontFamily fontFeatureSettings fontKerning fontLanguageOverride fontOpticalSizing fontPalette fontSize fontSizeAdjust fontStretch fontStyle fontSynthesis fontSynthesisPosition fontSynthesisSmallCaps fontSynthesisStyle fontSynthesisWeight fontVariant fontVariantAlternates fontVariantCaps fontVariantEastAsian fontVariantEmoji fontVariantLigatures fontVariantNumeric fontVariantPosition fontVariationSettings fontWeight forced-color-adjust forcedColorAdjust gap grid grid-area grid-auto-columns grid-auto-flow grid-auto-rows grid-column grid-column-end grid-column-start grid-row grid-row-end grid-row-start grid-template grid-template-areas grid-template-columns grid-template-rows gridArea gridAutoColumns gridAutoFlow gridAutoRows gridColumn gridColumnEnd gridColumnStart gridRow gridRowEnd gridRowStart gridTemplate gridTemplateAreas gridTemplateColumns gridTemplateRows height hyphenate-character hyphenate-limit-chars hyphenateCharacter hyphenateLimitChars hyphens image-orientation image-rendering imageOrientation imageRendering ime-mode imeMode initial-letter initialLetter inline-size inlineSize inset inset-block inset-block-end inset-block-start inset-inline inset-inline-end inset-inline-start insetBlock insetBlockEnd insetBlockStart insetInline insetInlineEnd insetInlineStart isolation justify-content justify-items justify-self justifyContent justifyItems justifySelf left letter-spacing letterSpacing lighting-color lightingColor line-break line-height lineBreak lineHeight list-style list-style-image list-style-position list-style-type listStyle listStyleImage listStylePosition listStyleType margin margin-block margin-block-end margin-block-start margin-bottom margin-inline margin-inline-end margin-inline-start margin-left margin-right margin-top marginBlock marginBlockEnd marginBlockStart marginBottom marginInline marginInlineEnd marginInlineStart marginLeft marginRight marginTop marker marker-end marker-mid marker-start markerEnd markerMid markerStart mask mask-clip mask-composite mask-image mask-mode mask-origin mask-position mask-position-x mask-position-y mask-repeat mask-size mask-type maskClip maskComposite maskImage maskMode maskOrigin maskPosition maskPositionX maskPositionY maskRepeat maskSize maskType masonry-auto-flow masonryAutoFlow math-depth math-shift math-style mathDepth mathShift mathStyle max-block-size max-height max-inline-size max-width maxBlockSize maxHeight maxInlineSize maxWidth min-block-size min-height min-inline-size min-width minBlockSize minHeight minInlineSize minWidth mix-blend-mode mixBlendMode object-fit object-position objectFit objectPosition offset offset-anchor offset-distance offset-path offset-position offset-rotate offsetAnchor offsetDistance offsetPath offsetPosition offsetRotate opacity order outline outline-color outline-offset outline-style outline-width outlineColor outlineOffset outlineStyle outlineWidth overflow overflow-anchor overflow-block overflow-clip-margin overflow-inline overflow-wrap overflow-x overflow-y overflowAnchor overflowBlock overflowClipMargin overflowInline overflowWrap overflowX overflowY overscroll-behavior overscroll-behavior-block overscroll-behavior-inline overscroll-behavior-x overscroll-behavior-y overscrollBehavior overscrollBehaviorBlock overscrollBehaviorInline overscrollBehaviorX overscrollBehaviorY padding padding-block padding-block-end padding-block-start padding-bottom padding-inline padding-inline-end padding-inline-start padding-left padding-right padding-top paddingBlock paddingBlockEnd paddingBlockStart paddingBottom paddingInline paddingInlineEnd paddingInlineStart paddingLeft paddingRight paddingTop page page-break-after page-break-before page-break-inside page-orientation pageBreakAfter pageBreakBefore pageBreakInside pageOrientation paint-order paintOrder perspective perspective-origin perspectiveOrigin place-content place-items place-self placeContent placeItems placeSelf pointer-events pointerEvents position position-anchor position-area position-try position-try-fallbacks position-try-order position-visibility positionAnchor positionArea positionTry positionTryFallbacks positionTryOrder positionVisibility print-color-adjust printColorAdjust quotes r resize right rotate row-gap rowGap ruby-align ruby-position rubyAlign rubyPosition rx ry scale scroll-behavior scroll-margin scroll-margin-block scroll-margin-block-end scroll-margin-block-start scroll-margin-bottom scroll-margin-inline scroll-margin-inline-end scroll-margin-inline-start scroll-margin-left scroll-margin-right scroll-margin-top scroll-padding scroll-padding-block scroll-padding-block-end scroll-padding-block-start scroll-padding-bottom scroll-padding-inline scroll-padding-inline-end scroll-padding-inline-start scroll-padding-left scroll-padding-right scroll-padding-top scroll-snap-align scroll-snap-stop scroll-snap-type scroll-timeline scroll-timeline-axis scroll-timeline-name scrollBehavior scrollMargin scrollMarginBlock scrollMarginBlockEnd scrollMarginBlockStart scrollMarginBottom scrollMarginInline scrollMarginInlineEnd scrollMarginInlineStart scrollMarginLeft scrollMarginRight scrollMarginTop scrollPadding scrollPaddingBlock scrollPaddingBlockEnd scrollPaddingBlockStart scrollPaddingBottom scrollPaddingInline scrollPaddingInlineEnd scrollPaddingInlineStart scrollPaddingLeft scrollPaddingRight scrollPaddingTop scrollSnapAlign scrollSnapStop scrollSnapType scrollTimeline scrollTimelineAxis scrollTimelineName scrollbar-color scrollbar-gutter scrollbar-width scrollbarColor scrollbarGutter scrollbarWidth servoOverflowClipBox servoTopLayer shape-image-threshold shape-margin shape-outside shape-rendering shapeImageThreshold shapeMargin shapeOutside shapeRendering size stop-color stop-opacity stopColor stopOpacity stroke stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity stroke-width strokeDasharray strokeDashoffset strokeLinecap strokeLinejoin strokeMiterlimit strokeOpacity strokeWidth tab-size tabSize table-layout tableLayout text-align text-align-last text-anchor text-autospace text-box text-box-edge text-box-trim text-combine-upright text-decoration text-decoration-color text-decoration-inset text-decoration-line text-decoration-skip-ink text-decoration-style text-decoration-thickness text-emphasis text-emphasis-color text-emphasis-position text-emphasis-style text-indent text-justify text-orientation text-overflow text-rendering text-shadow text-transform text-underline-offset text-underline-position text-wrap text-wrap-mode text-wrap-style textAlign textAlignLast textAnchor textAutospace textBox textBoxEdge textBoxTrim textCombineUpright textDecoration textDecorationColor textDecorationInset textDecorationLine textDecorationSkipInk textDecorationStyle textDecorationThickness textEmphasis textEmphasisColor textEmphasisPosition textEmphasisStyle textIndent textJustify textOrientation textOverflow textRendering textShadow textTransform textUnderlineOffset textUnderlinePosition textWrap textWrapMode textWrapStyle timeline-scope timelineScope top touch-action touchAction transform transform-box transform-origin transform-style transformBox transformOrigin transformStyle transition transition-behavior transition-delay transition-duration transition-property transition-timing-function transitionBehavior transitionDelay transitionDuration transitionProperty transitionTimingFunction translate unicode-bidi unicodeBidi user-select userSelect vector-effect vectorEffect vertical-align verticalAlign view-timeline view-timeline-axis view-timeline-inset view-timeline-name view-transition-class view-transition-name viewTimeline viewTimelineAxis viewTimelineInset viewTimelineName viewTransitionClass viewTransitionName visibility webkitLineClamp webkitPerspective webkitTextFillColor webkitTextSecurity webkitTextStroke webkitTextStrokeColor webkitTextStrokeWidth webkitTransform white-space white-space-collapse whiteSpace whiteSpaceCollapse width will-change willChange word-break word-spacing wordBreak wordSpacing writing-mode writingMode x xLang xSpan xTextScale y z-index zIndex zoom".split(" ").forEach(function (n) {
        Object.defineProperty(p, n, { value: "", writable: true, enumerable: false, configurable: true });
    });
    return p;
})();
// Every declaration an element's style object holds: they all go when its
// style attribute is set or removed, as in the DOM. Only what the new text
// said was added, so `display:none` taken out of the attribute stayed in the
// object, and an element hidden that way -- a minimized window -- never showed
// again.
function __clearStyle(style) {
    for (var k in style) {
        if (Object.prototype.hasOwnProperty.call(style, k) && typeof style[k] === "string" && k !== "cssText") delete style[k];
    }
    if (style._imp) style._imp = {};
}
function __camelProp(n) { return n.indexOf("--") === 0 ? n : n.replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); }); }
function __parseCssDecls(style, text) {
    if (!text) return;
    var s = String(text), n = s.length, i = 0;
    while (i < n) {
        var start = i, q = "", paren = 0;
        while (i < n) {
            var c = s.charAt(i);
            if (q) {
                if (c === "\\" && i + 1 < n) i++;
                else if (c === q) q = "";
                i++;
                continue;
            }
            if (c === "/" && s.charAt(i + 1) === "*") {
                var ce = s.indexOf("*/", i + 2);
                i = ce < 0 ? n : ce + 2;
                continue;
            }
            if (c === '"' || c === "'") { q = c; i++; continue; }
            if (c === "(") paren++;
            else if (c === ")" && paren > 0) paren--;
            else if (c === ";" && paren === 0) break;
            i++;
        }
        var decl = s.slice(start, i).trim();
        if (i < n && s.charAt(i) === ";") i++;
        if (!decl) continue;
        decl = decl.replace(/^\/\*[\s\S]*?\*\/\s*/, "");
        var colon = decl.indexOf(":");
        if (colon <= 0) continue;
        var rawName = decl.slice(0, colon).trim();
        var isCustom = rawName.indexOf("--") === 0;
        var rawSlice = decl.slice(colon + 1);
        var rawVal = rawSlice.trim();
        if (!rawName) continue;
        var imp = false;
        if (/\s*!\s*important\s*$/i.test(rawVal)) {
            imp = true;
            rawVal = rawVal.replace(/\s*!\s*important\s*$/i, "").trim();
            rawSlice = rawSlice.replace(/\s*!\s*important\s*$/i, "");
        }
        if (isCustom && rawVal === "" && rawSlice.length > 0) rawVal = " ";
        var name = isCustom ? rawName : rawName.toLowerCase();
        var key = __camelProp(name);
        if (rawVal === "") {
            delete style[key];
            if (name !== key) delete style[name];
            if (style._imp) { delete style._imp[key]; delete style._imp[name]; }
            continue;
        }
        if (name !== key) delete style[name];
        style[key] = rawVal;
        if (style._imp) {
            if (imp) style._imp[key] = true;
            else delete style._imp[key];
        }
    }
}
var __styleShorthandLonghands = {
    margin: ["marginTop", "marginRight", "marginBottom", "marginLeft"],
    padding: ["paddingTop", "paddingRight", "paddingBottom", "paddingLeft"],
    inset: ["top", "right", "bottom", "left"],
    overflow: ["overflowX", "overflowY"],
    gap: ["rowGap", "columnGap"],
    borderWidth: ["borderTopWidth", "borderRightWidth", "borderBottomWidth", "borderLeftWidth"],
    borderStyle: ["borderTopStyle", "borderRightStyle", "borderBottomStyle", "borderLeftStyle"],
    borderColor: ["borderTopColor", "borderRightColor", "borderBottomColor", "borderLeftColor"],
    borderRadius: ["borderTopLeftRadius", "borderTopRightRadius", "borderBottomRightRadius", "borderBottomLeftRadius"],
    border: ["borderTop", "borderRight", "borderBottom", "borderLeft", "borderWidth", "borderStyle", "borderColor",
             "borderTopWidth", "borderRightWidth", "borderBottomWidth", "borderLeftWidth",
             "borderTopStyle", "borderRightStyle", "borderBottomStyle", "borderLeftStyle",
             "borderTopColor", "borderRightColor", "borderBottomColor", "borderLeftColor"],
    background: ["backgroundColor", "backgroundImage", "backgroundPosition", "backgroundSize", "backgroundRepeat", "backgroundAttachment", "backgroundOrigin", "backgroundClip"],
    flex: ["flexGrow", "flexShrink", "flexBasis"]
};
function __clearShorthandLonghands(style, key) {
    var lh = __styleShorthandLonghands[key];
    if (!lh) return;
    for (var i = 0; i < lh.length; i++) {
        delete style[lh[i]];
        if (style._imp) delete style._imp[lh[i]];
    }
}
(function () {
    function def(name, fn) {
        Object.defineProperty(__styleProto, name, { value: fn, enumerable: false, writable: true, configurable: true });
    }
    Object.defineProperty(__styleProto, 'cssText', {
        enumerable: false,
        configurable: true,
        get: function () { return __styleText(this); },
        set: function (v) {
            var old = __moAttrOldCount && this._el ? __styleText(this) : null;
            __clearStyle(this);
            __parseCssDecls(this, v);
            if (this._el && this._el._attributes) delete this._el._attributes.style;
            if (this._el) __markMut(this._el); else __domMutations++;
            if (__moCount && this._el) __moNotify(this._el, "attributes", "style", old, null, null);
        }
    });
    Object.defineProperty(__styleProto, 'length', {
        enumerable: false,
        configurable: true,
        get: function () {
            var count = 0;
            for (var k in this) { if (typeof this[k] === 'string' && this[k] !== '' && k !== 'cssText' && k.indexOf('_') !== 0) count++; }
            return count;
        }
    });
    // Names are stored normalized (camelCase for standard props, raw for `--*`),
    // with `!important` tracked in `_imp` so `setProperty`, `cssText`, and
    // direct property assignments stay consistent and round-trip cleanly.
    def('setProperty', function (name, value, priority) {
        if (name == null) return;
        var rawName = String(name).trim();
        if (!rawName) return;
        var old = __moAttrOldCount && this._el ? __styleText(this) : null;
        var isCustom = rawName.indexOf("--") === 0;
        var n = isCustom ? rawName : rawName.toLowerCase();
        var k = __camelProp(n);
        var rawStr = value == null ? '' : String(value);
        var val = rawStr.trim();
        var imp = typeof priority === 'string' && priority.trim().toLowerCase() === 'important';
        if (!imp && /\s*!\s*important\s*$/i.test(val)) {
            imp = true;
            val = val.replace(/\s*!\s*important\s*$/i, '').trim();
            rawStr = rawStr.replace(/\s*!\s*important\s*$/i, '');
        }
        if (isCustom && val === '' && rawStr.length > 0) val = ' ';
        __clearShorthandLonghands(this, k);
        if (val === '') {
            delete this[k];
            if (n !== k) delete this[n];
            delete this._imp[k];
            delete this._imp[n];
        } else {
            if (n !== k) delete this[n];
            this[k] = val;
            if (imp) this._imp[k] = true;
            else delete this._imp[k];
        }
        if (this._el && this._el._attributes) delete this._el._attributes.style;
        if (this._el) __markMut(this._el); else __domMutations++;
        if (__moCount && this._el) __moNotify(this._el, "attributes", "style", old, null, null);
    });
    // Either spelling: `style.backgroundColor = x` then
    // `getPropertyValue("background-color")` finds it.
    def('getPropertyValue', function (name) {
        if (name == null) return '';
        var rawName = String(name).trim();
        var n = rawName.indexOf("--") === 0 ? rawName : rawName.toLowerCase();
        var k = __camelProp(n);
        var v = Object.prototype.hasOwnProperty.call(this, k) ? this[k]
              : (Object.prototype.hasOwnProperty.call(this, n) ? this[n] : '');
        return typeof v === 'string' ? v : '';
    });
    def('removeProperty', function (name) {
        if (name == null) return '';
        var rawName = String(name).trim();
        var old = __moAttrOldCount && this._el ? __styleText(this) : null;
        var n = rawName.indexOf("--") === 0 ? rawName : rawName.toLowerCase();
        var k = __camelProp(n);
        var v = Object.prototype.hasOwnProperty.call(this, k) && typeof this[k] === 'string' ? this[k]
              : (Object.prototype.hasOwnProperty.call(this, n) && typeof this[n] === 'string' ? this[n] : '');
        __clearShorthandLonghands(this, k);
        delete this[k];
        if (n !== k) delete this[n];
        delete this._imp[k];
        delete this._imp[n];
        if (this._el && this._el._attributes) delete this._el._attributes.style;
        if (this._el) __markMut(this._el); else __domMutations++;
        if (__moCount && this._el) __moNotify(this._el, "attributes", "style", old, null, null);
        return v;
    });
    def('getPropertyPriority', function (name) {
        if (name == null) return '';
        var rawName = String(name).trim();
        var n = rawName.indexOf("--") === 0 ? rawName : rawName.toLowerCase();
        var k = __camelProp(n);
        return (this._imp[k] || this._imp[n]) ? 'important' : '';
    });
    def('item', function (i) {
        var keys = [];
        for (var k in this) { if (typeof this[k] === 'string' && this[k] !== '' && k !== 'cssText' && k.indexOf('_') !== 0) keys.push(k); }
        var p = keys[i] || '';
        return p === 'cssFloat' ? 'float' : (p.indexOf('--') === 0 ? p : p.replace(/[A-Z]/g, function (m) { return '-' + m.toLowerCase(); }));
    });
})();
function __normStyleKey(k) {
    if (k === "float") return "cssFloat";
    if (k.indexOf("--") === 0) return k;
    if (k.indexOf("-") >= 0) return __camelProp(k.toLowerCase());
    return k;
}
var __styleProxyHandler = {
    get: function (t, k) {
        if (k === "__moProxy") return true;
        if (typeof k === "string" && k !== "cssText" && k !== "length" && k.charAt(0) !== "_") {
            if (typeof t[k] === "function") return t[k].bind(t);
            if (k in Object.prototype) return t[k];
            var nk = __normStyleKey(k);
            var nv = t[nk];
            if (typeof nv === "function") return nv.bind(t);
            return nv !== undefined ? nv : "";
        }
        var v = t[k];
        return typeof v === "function" ? v.bind(t) : v;
    },
    set: function (t, k, v) {
        if (k === "cssText" || k === "_el" || k === "_imp") {
            t[k] = v;
            return true;
        }
        if (typeof k !== "string") { t[k] = v; return true; }
        var isCustom = k.indexOf("--") === 0;
        var nk = __normStyleKey(k);
        var rawStr = (v === null || v === undefined) ? "" : String(v);
        var strVal = rawStr.trim();
        if (isCustom && strVal === "" && rawStr.length > 0) strVal = " ";
        if (t[nk] === strVal || (strVal === "" && !Object.prototype.hasOwnProperty.call(t, nk))) return true;
        var old = __moAttrOldCount && t._el ? __styleText(t) : null;
        __clearShorthandLonghands(t, nk);
        if (strVal === "") {
            delete t[nk];
            if (k !== nk) delete t[k];
            if (t._imp) { delete t._imp[nk]; delete t._imp[k]; }
        } else {
            if (k !== nk) delete t[k];
            t[nk] = strVal;
            if (t._imp) delete t._imp[nk];
        }
        if (t._el && t._el._attributes) delete t._el._attributes.style;
        if (t._el) __markMut(t._el); else __domMutations++;
        if (__moCount && t._el) __moNotify(t._el, "attributes", "style", old, null, null);
        return true;
    },
    deleteProperty: function (t, k) {
        var nk = typeof k === "string" ? __normStyleKey(k) : k;
        if (nk !== "_el" && nk !== "_imp" && Object.prototype.hasOwnProperty.call(t, nk)) {
            var old = __moAttrOldCount && t._el ? __styleText(t) : null;
            delete t[nk];
            if (t._imp) delete t._imp[nk];
            if (t._el && t._el._attributes) delete t._el._attributes.style;
            if (t._el) __markMut(t._el); else __domMutations++;
            if (__moCount && t._el) __moNotify(t._el, "attributes", "style", old, null, null);
            return true;
        }
        return delete t[k];
    }
};
function __makeStyle(el, initialCss) {
    var s = Object.create(__styleProto);
    Object.defineProperty(s, '_el', { value: el || null, enumerable: false, writable: true, configurable: true });
    Object.defineProperty(s, '_imp', { value: {}, enumerable: false, writable: true, configurable: true });
    if (initialCss) __parseCssDecls(s, initialCss);
    return new Proxy(s, __styleProxyHandler);
}

// Populated by addEventListener, read by Rust after SSR to wire up event dispatch.
var __eventHandlers = {};
// Counts listeners added and removed, so the host reads __eventHandlers again
// when they change on elements already drawn (a re-render no longer comes
// with every change to tell it).
var __listenerVersion = 0;
function __zippListenerVersion() { return __listenerVersion; }

var ClassList = class ClassList {
    constructor(el, attr, supported) {
        this._el = el;
        this._attr = attr || null;
        this._supported = supported || null;
    }
    _raw() { return this._attr ? (this._el.getAttribute(this._attr) || "") : (this._el.className || ""); }
    _list() { return this._raw().split(/\s+/).filter(function(x){return x;}); }
    _commit(next) {
        if (this._attr) {
            var oldA = this._el.getAttribute(this._attr);
            if (oldA === next) return;
            this._el.setAttribute(this._attr, next);
            return;
        }
        var old = this._el.className || "";
        if (old === next) return;
        this._el.className = next;
    }
    get length() { return this._list().length; }
    item(index) { var l=this._list(); return index>=0&&index<l.length?l[index]:null; }
    add() { var c=this._list(); for(var i=0;i<arguments.length;i++) if(c.indexOf(arguments[i])<0) c.push(arguments[i]); this._commit(c.join(" ")); }
    remove() { var c=this._list(); for(var i=0;i<arguments.length;i++){var j=c.indexOf(arguments[i]);if(j>=0)c.splice(j,1);} this._commit(c.join(" ")); }
    contains(v) {
        var s = this._raw();
        if (!s) return false;
        v = String(v);
        if (!v || /\s/.test(v)) return false;
        if (s === v) return true;
        if (s.indexOf(v) < 0) return false;
        return this._list().indexOf(v) >= 0;
    }
    toggle(v,f) { if(f!==undefined){f?this.add(v):this.remove(v);return !!f;} if(this.contains(v)){this.remove(v);return false;} this.add(v);return true; }
    replace(oldCls,newCls) { var c=this._list(); var i=c.indexOf(oldCls); if(i<0) return false; c[i]=newCls; this._commit(c.join(" ")); return true; }
    supports(token) {
        if (!this._supported) throw new TypeError("DOMTokenList has no supported tokens");
        return !!this._supported[String(token).toLowerCase()];
    }
    get value() { return this._raw(); }
    set value(v) { this._commit(String(v == null ? "" : v)); }
    toString() { return this._raw(); }
    forEach(fn, thisArg) { this._list().forEach(fn, thisArg); }
    keys() { return this._list().keys(); }
    values() { return this._list().values(); }
    entries() { return this._list().entries(); }
    [Symbol.iterator]() { return this._list()[Symbol.iterator](); }
};

// Live nodes by _id. The Rust event bridge identifies the clicked element by
// its `data-flid`, and React (which delegates ALL events to the root container)
// needs `event.target` to be the actual node its fibers hang off — an id alone
// is not enough. Only ELEMENTS are registered: they are the only nodes that
// carry data-flid, and registering text nodes would double the retention for
// nothing.
var __nodesById = {};
// Kept here for ever, every element ever made would stay, with its listeners
// and all they hold, for the life of the page: a desktop open for days builds
// a good many. So once enough have been made those no longer in a document go
// from here and from __eventHandlers (__sweepNodes), to live as long as script
// holds them. One put back is registered again when it is next drawn, or given
// a listener (__keepNode), with the listeners it has always had.
var __nodeCount = 0, __sweepAt = 20000;
function __keepNode(node) {
    if (__nodesById[node.__zid]) return;
    __nodesById[node.__zid] = node;
    __nodeCount++;
    var kept = null;
    if (node._listeners) {
        for (var t in node._listeners) {
            if (node._listeners[t].length) {
                kept = kept || {};
                kept[t] = node._listeners[t].slice();
            }
        }
    }
    if (kept) { __eventHandlers[node.__zid] = kept; __listenerVersion++; }
}
function __inDocument(node) {
    for (var n = node; n; n = n._parentNode || n.host) if (n.nodeType === 9) return true;
    return false;
}
function __sweepNodes() {
    var kept = 0, dropped = false;
    for (var id in __nodesById) {
        if (__inDocument(__nodesById[id])) { kept++; continue; }
        delete __nodesById[id];
        if (__eventHandlers[id]) { delete __eventHandlers[id]; dropped = true; }
    }
    for (var sid in __shadowRootsById) {
        var sr = __shadowRootsById[sid];
        if (sr && sr.host && __inDocument(sr.host)) continue;
        delete __shadowRootsById[sid];
        if (__eventHandlers[sid]) { delete __eventHandlers[sid]; dropped = true; }
    }
    __nodeCount = kept;
    __sweepAt = Math.max(20000, kept * 2);
    if (dropped) __listenerVersion++;
}

// What every node is, and what a script extends for its own event emitters
// (`class Store extends EventTarget`): listeners in the order added, each once,
// with `once`, `signal` and `handleEvent` objects. A node overrides these with
// the browser's own (which `__zippDispatchEvent` drives); this is for the rest.
// The DOM's interfaces are declared `var X = class X`, not `class X`: a class
// declaration at the top level is a lexical global, which `window.X = ...`
// does not reach, while in a browser they are the window's properties. GitHub
// swaps `window.HTMLElement` for an adapter and then sets the adapter's
// prototype; against a lexical HTMLElement that pointed the class at itself.
var __zippLidSeq = 0;
function __listenerId(fn) {
    if (!fn || (typeof fn !== "function" && typeof fn !== "object")) return 0;
    if (Object.prototype.hasOwnProperty.call(fn, "__zippLid")) return fn.__zippLid;
    var id = ++__zippLidSeq;
    try {
        Object.defineProperty(fn, "__zippLid", { value: id, configurable: true, writable: false, enumerable: false });
    } catch (e) {}
    if (!Object.prototype.hasOwnProperty.call(fn, "__zippLid")) {
        try { fn.__zippLid = id; } catch (e) {}
    }
    return Object.prototype.hasOwnProperty.call(fn, "__zippLid") ? fn.__zippLid : 0;
}
function __sameListener(a, b) {
    if (!a || !b || a !== b) return false;
    var ia = Object.prototype.hasOwnProperty.call(a, "__zippLid") ? a.__zippLid : 0;
    var ib = Object.prototype.hasOwnProperty.call(b, "__zippLid") ? b.__zippLid : 0;
    if (ia || ib) return ia === ib;
    return true;
}
var EventTarget = class EventTarget {
    constructor() { this.__et = null; }
    addEventListener(type, fn, opts) {
        if (!fn) return;
        __listenerId(fn);
        var capture = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
        var signal = opts && typeof opts === "object" ? opts.signal : null;
        if (signal && signal.aborted) return;
        var m = this.__et || (this.__et = {}), list = m[type] || (m[type] = []);
        for (var i = 0; i < list.length; i++) if (__sameListener(list[i].fn, fn) && list[i].capture === capture) return;
        list.push({ fn: fn, capture: capture, once: !!(opts && typeof opts === "object" && opts.once) });
        var self = this;
        if (signal && typeof signal.addEventListener === "function") signal.addEventListener("abort", function () { self.removeEventListener(type, fn, opts); }, { once: true });
    }
    removeEventListener(type, fn, opts) {
        if (!fn) return;
        var list = this.__et && this.__et[type];
        if (!list) return;
        var capture = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
        for (var i = 0; i < list.length; i++) if (__sameListener(list[i].fn, fn) && list[i].capture === capture) { list.splice(i, 1); return; }
    }
    dispatchEvent(ev) {
        ev.target = this; ev.currentTarget = this;
        var list = ((this.__et && this.__et[ev.type]) || []).slice();
        var h = this["on" + ev.type];
        if (typeof h === "function") list.unshift({ fn: h });
        for (var i = 0; i < list.length; i++) {
            if (ev._immStopped) break;
            if (list[i].once) this.removeEventListener(ev.type, list[i].fn, { capture: list[i].capture });
            try {
                if (typeof list[i].fn === "function") list[i].fn.call(this, ev); else list[i].fn.handleEvent(ev);
            } catch (e) {
                if (__isHostLimitErr(e)) throw e;
                console.error("Uncaught " + ((e && (e.stack || e.message)) || e));
            }
        }
        return !ev.defaultPrevented;
    }
};

// Low-level native tree mutations. Keeping these free of dynamic calls back
// into `this.appendChild`/`this.insertBefore`/`parent.removeChild` prevents
// infinite recursion when polyfills like ShadyDOM monkey-patch Node.prototype
// and invoke `__shady_native_insertBefore(frag, null)` from `appendChild`.
function __rawRemoveChild(parent, child) {
    if (!parent || !child || !parent._childNodes) return child;
    var kids = parent._childNodes;
    var len = kids.length;
    if (len === 0) return child;
    var was = __ceCount > 0 && child.isConnected;
    var removed = false;
    if (kids[len - 1] === child) {
        kids.pop();
        removed = true;
    } else {
        var idx = kids.indexOf(child);
        if (idx >= 0) {
            kids.splice(idx, 1);
            removed = true;
        }
    }
    if (removed) {
        var prev = child._prevSibling;
        var next = child._nextSibling;
        if (prev) prev._nextSibling = next;
        if (next) next._prevSibling = prev;
        child._prevSibling = null;
        child._nextSibling = null;
        child._parentNode = null;
        __markMut(parent);
        if (__moCount) __moNotify(parent, "childList", null, null, [], [child]);
        if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(parent);
    }
    if (was && removed) __ceDisconnected(child);
    return child;
}
function __clearChildren(parent) {
    var kids = parent && parent._childNodes;
    if (!kids || kids.length === 0) return [];
    var removed = kids.slice();
    var wasConn = __ceCount > 0 && parent.isConnected;
    for (var i = 0; i < removed.length; i++) {
        var c = removed[i];
        c._parentNode = null;
        c._prevSibling = null;
        c._nextSibling = null;
    }
    kids.length = 0;
    __markMut(parent);
    if (__moCount) __moNotify(parent, "childList", null, null, [], removed);
    if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(parent);
    if (wasConn) {
        for (var j = 0; j < removed.length; j++) __ceDisconnected(removed[j]);
    }
    return removed;
}
var __headVersion = 0;
function __inHead(node) {
    for (var p = node; p; p = p._parentNode) {
        if (p.nodeType === 1 && p.tagName === "HEAD") return true;
    }
    return false;
}
function __maybeFireLinkLoad(node) {
    if (!node || node.nodeType !== 1 || node.tagName !== "LINK") return;
    if (!node.isConnected) return;
    var rel = (node.getAttribute("rel") || "").toLowerCase();
    var tokens = rel.split(/\s+/);
    var isStyleOrPreload = tokens.indexOf("stylesheet") >= 0 || tokens.indexOf("preload") >= 0 || tokens.indexOf("modulepreload") >= 0;
    if (!isStyleOrPreload) return;
    var href = node.getAttribute("href") || "";
    if (!href) return;
    var key = rel + "|" + href;
    if (node._zippLinkLoadedKey === key) return;
    node._zippLinkLoadedKey = key;
    if (tokens.indexOf("stylesheet") >= 0) __headVersion++;
    __zippMicrotask(function () {
        var ev = new Event("load");
        try { node.dispatchEvent(ev); } catch (e) {}
    });
}
function __isClassicJsMime(t) {
    var mime = String(t || "").split(";")[0].trim().toLowerCase();
    if (!mime) return true;
    return mime === "text/javascript" || mime === "application/javascript" ||
        mime === "application/ecmascript" || mime === "text/ecmascript" ||
        mime === "application/x-javascript" || mime === "text/x-javascript" ||
        mime === "text/jscript" || mime === "text/livescript" ||
        mime.indexOf("text/javascript1.") === 0;
}
function __maybeRunDynamicScript(node) {
    if (!__zippSeeded || !node || node.nodeType !== 1 || node.tagName !== "SCRIPT") return;
    if (!node.isConnected || node._zippExecuted) return;
    var typeAttr = node.getAttribute("type");
    var isModule = String(typeAttr || "").trim().toLowerCase() === "module";
    if (!isModule && !__isClassicJsMime(typeAttr)) return;
    node._zippExecuted = true;
    var src = node.getAttribute("src");
    if (isModule) {
        if (!src) return;
        var modUrl = __zippAbsoluteUrl(src);
        __zippMicrotask(function () {
            if (typeof __zippImportModule !== "function") {
                try { node.dispatchEvent(new Event("error")); } catch (e) {}
                return;
            }
            __zippImportModule(modUrl).then(function () {
                try { node.dispatchEvent(new Event("load")); } catch (e) {}
            }).catch(function (e) {
                if (__isHostLimitErr(e)) throw e;
                console.error("Uncaught (in dynamic module " + modUrl + ") " + ((e && (e.stack || e.message)) || e));
                try { node.dispatchEvent(new Event("error")); } catch (e2) {}
            });
        });
        return;
    }
    if (src) {
        var url = __zippAbsoluteUrl(src);
        __zippMicrotask(function () {
            if (typeof fetch !== "function") return;
            fetch(url).then(function (resp) {
                if (!resp.ok) throw new Error("HTTP " + resp.status);
                return resp.text();
            }).then(function (code) {
                var prev = doc.currentScript;
                doc.currentScript = node;
                try {
                    if (code) {
                        var prepared = code;
                        try { prepared = __zippHostCall("prepare_script", code) || code; } catch (_pe) {}
                        (0, eval)(prepared);
                    }
                } catch (e) {
                    if (__isHostLimitErr(e)) throw e;
                    console.error("Uncaught (in dynamic script " + url + ") " + ((e && (e.stack || e.message)) || e));
                } finally {
                    doc.currentScript = prev;
                }
                try { node.dispatchEvent(new Event("load")); } catch (e) {}
            }).catch(function () {
                try { node.dispatchEvent(new Event("error")); } catch (e) {}
            });
        });
    } else {
        var inlineCode = node.textContent || "";
        if (inlineCode.trim()) {
            var prev = doc.currentScript;
            doc.currentScript = node;
            try {
                var preparedInline = inlineCode;
                try { preparedInline = __zippHostCall("prepare_script", inlineCode) || inlineCode; } catch (_pe2) {}
                (0, eval)(preparedInline);
            } catch (e) {
                if (__isHostLimitErr(e)) throw e;
                console.error("Uncaught (in dynamic script) " + ((e && (e.stack || e.message)) || e));
            } finally {
                doc.currentScript = prev;
            }
        }
    }
}
// Fast child append used exclusively while constructing brand-new detached
// subtrees (e.g. `__rawCloneNode`), where the parent cannot be connected,
// cannot be in `<head>`, and cannot have MutationObservers or ShadowRoot slots.
function __attachDetachedChild(parent, child) {
    var kids = parent._childNodes;
    var prev = kids.length ? kids[kids.length - 1] : null;
    if (prev) { prev._nextSibling = child; child._prevSibling = prev; }
    else { child._prevSibling = null; }
    child._nextSibling = null;
    child._parentNode = parent;
    kids.push(child);
    return child;
}
function __rawAppendChild(parent, child) {
    if (!child) return child;
    if (child.nodeType === 11) {
        var src = child._childNodes;
        if (src.length === 0) return child;
        var moved = src.slice();
        src.length = 0;
        if (__moCount) __moNotify(child, "childList", null, null, [], moved);
        var kids = parent._childNodes;
        var owner = parent.ownerDocument || parent;
        var prev = kids.length ? kids[kids.length - 1] : null;
        for (var i = 0; i < moved.length; i++) {
            var c = moved[i];
            if (prev) { prev._nextSibling = c; c._prevSibling = prev; }
            else { c._prevSibling = null; }
            c._parentNode = parent;
            c.ownerDocument = owner;
            kids.push(c);
            prev = c;
        }
        if (prev) prev._nextSibling = null;
        __markMut(parent);
        if (__inHead(parent)) __headVersion++;
        if (__moCount) __moNotify(parent, "childList", null, null, moved, []);
        if (parent.isConnected) {
            for (var j = 0; j < moved.length; j++) {
                var m = moved[j];
                __ceConnected(m);
                if (m.nodeType === 1) {
                    __maybeFireLinkLoad(m);
                    __maybeRunDynamicScript(m);
                }
            }
        }
        if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(parent);
        return child;
    }
    if (child._parentNode) __rawRemoveChild(child._parentNode, child);
    var kids = parent._childNodes;
    var prev = kids.length ? kids[kids.length - 1] : null;
    if (prev) { prev._nextSibling = child; child._prevSibling = prev; }
    else { child._prevSibling = null; }
    child._nextSibling = null;
    child._parentNode = parent;
    child.ownerDocument = parent.ownerDocument || parent;
    kids.push(child);
    __markMut(parent);
    if (__inHead(parent)) __headVersion++;
    if (__moCount) __moNotify(parent, "childList", null, null, [child], []);
    __ceConnected(child);
    __maybeFireLinkLoad(child);
    __maybeRunDynamicScript(child);
    if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(parent);
    return child;
}
function __rawInsertBefore(parent, n, ref) {
    if (!n) return n;
    __markMut(parent);
    if (!ref) return __rawAppendChild(parent, n);
    if (n === ref) return n;
    if (n.nodeType === 11) {
        var src = n._childNodes;
        if (src.length === 0) return n;
        var moved = src.slice();
        src.length = 0;
        if (__moCount) __moNotify(n, "childList", null, null, [], moved);
        var kids = parent._childNodes;
        var owner = parent.ownerDocument || parent;
        var idx = parent._findChild ? parent._findChild(ref) : kids.indexOf(ref);
        var prev, next;
        if (idx >= 0) {
            prev = idx > 0 ? kids[idx - 1] : null;
            next = kids[idx] || null;
            if (moved.length <= 256) {
                var sp = [idx, 0];
                for (var si = 0; si < moved.length; si++) sp.push(moved[si]);
                Array.prototype.splice.apply(kids, sp);
            } else {
                var tail = kids.slice(idx);
                kids.length = idx;
                for (var si2 = 0; si2 < moved.length; si2++) kids.push(moved[si2]);
                for (var ti = 0; ti < tail.length; ti++) kids.push(tail[ti]);
            }
        } else {
            prev = kids.length ? kids[kids.length - 1] : null;
            next = null;
            for (var pi = 0; pi < moved.length; pi++) kids.push(moved[pi]);
        }
        for (var mi = 0; mi < moved.length; mi++) {
            var mc = moved[mi];
            mc._parentNode = parent;
            mc.ownerDocument = owner;
            mc._prevSibling = prev;
            if (prev) prev._nextSibling = mc;
            prev = mc;
        }
        if (prev) prev._nextSibling = next;
        if (next) next._prevSibling = prev;
        if (__inHead(parent)) __headVersion++;
        if (__moCount) __moNotify(parent, "childList", null, null, moved, []);
        if (parent.isConnected) {
            for (var cj = 0; cj < moved.length; cj++) {
                var cm = moved[cj];
                __ceConnected(cm);
                if (cm.nodeType === 1) {
                    __maybeFireLinkLoad(cm);
                    __maybeRunDynamicScript(cm);
                }
            }
        }
        if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(parent);
        return n;
    }
    if (n._parentNode) __rawRemoveChild(n._parentNode, n);
    var kids = parent._childNodes;
    var i = parent._findChild ? parent._findChild(ref) : kids.indexOf(ref);
    if (i >= 0) {
        var prev = i > 0 ? kids[i - 1] : null;
        var next = kids[i] || null;
        kids.splice(i, 0, n);
        n._prevSibling = prev;
        n._nextSibling = next;
        if (prev) prev._nextSibling = n;
        if (next) next._prevSibling = n;
    } else {
        var last = kids.length ? kids[kids.length - 1] : null;
        kids.push(n);
        n._prevSibling = last;
        n._nextSibling = null;
        if (last) last._nextSibling = n;
    }
    n._parentNode = parent;
    n.ownerDocument = parent.ownerDocument || parent;
    if (__inHead(parent)) __headVersion++;
    if (__moCount) __moNotify(parent, "childList", null, null, [n], []);
    __ceConnected(n);
    __maybeFireLinkLoad(n);
    __maybeRunDynamicScript(n);
    if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(parent);
    return n;
}
function __rawGetAttribute(el, n) {
    n = String(n);
    var a = el._attributes;
    if (n === "class") return (a && Object.prototype.hasOwnProperty.call(a, "class")) ? a["class"] : (el._className || null);
    if (n === "id") return (a && Object.prototype.hasOwnProperty.call(a, "id")) ? a["id"] : (el._domId || null);
    if (n === "style") {
        if (a && Object.prototype.hasOwnProperty.call(a, "style")) return a.style;
        if (!el._style) return null;
        var st = __styleText(el._style);
        return st || null;
    }
    return (a && Object.prototype.hasOwnProperty.call(a, n)) ? a[n] : null;
}
function __setOwnerDocTree(node, owner) {
    if (!node) return;
    node.ownerDocument = owner;
    var kids = node._childNodes;
    for (var i = 0; kids && i < kids.length; i++) __setOwnerDocTree(kids[i], owner);
}
function __rawCloneNode(node, deep, targetDoc) {
    if (!node) return node;
    var owner = targetDoc || node.ownerDocument || doc;
    var nt = node.nodeType;
    if (nt === 3) { var t = new Text(node._d); t._html = node._html; t.ownerDocument = owner; return t; }
    if (nt === 4) { var cd = new CDATASection(node._d); cd.ownerDocument = owner; return cd; }
    if (nt === 8) { var cm = new Comment(node._d); cm.ownerDocument = owner; return cm; }
    if (nt === 7) { var pi = new ProcessingInstruction(node.target, node._d); pi.ownerDocument = owner; return pi; }
    if (nt === 10) { var dt = new DocumentType(node.name, node.publicId, node.systemId); dt.ownerDocument = owner; return dt; }
    if (nt === 11) {
        var f = new DocumentFragment();
        f.ownerDocument = owner;
        if (deep) {
            for (var fi = 0; fi < node._childNodes.length; fi++) {
                __attachDetachedChild(f, __rawCloneNode(node._childNodes[fi], true, owner));
            }
        }
        return f;
    }
    if (nt === 1) {
        var ns = node.namespaceURI;
        var ltag = node.localName;
        var c;
        if (ns && ns !== "http://www.w3.org/1999/xhtml") {
            c = ns === "http://www.w3.org/2000/svg" ? new SVGElement(ltag, ns) : new Element(ltag, ns);
        } else {
            c = new (__htmlInterfaces[ltag] || __HTMLElementClass)(ltag);
        }
        c.ownerDocument = owner;
        if (node._className) { c._className = node._className; }
        if (node._domId) {
            c._domId = node._domId;
            __idCacheSet(c, "", node._domId);
        }
        var srcAttrs = node._attributes;
        if (srcAttrs) {
            var dstAttrs = c._ensureRawAttrs();
            for (var k in srcAttrs) {
                if (k === "style" || k === "class" || k === "id") continue;
                dstAttrs[k] = srcAttrs[k];
            }
        }
        var st = __elementStyleAttr(node);
        if (st) {
            c._ensureRawAttrs().style = st;
            if (c._style) { __clearStyle(c._style); c._ps(st); }
        }
        if (deep) {
            if (ltag === "template") {
                var srcFrag = node.content;
                var dstFrag = c.content;
                var tplOwner = dstFrag.ownerDocument;
                for (var ti = 0; ti < srcFrag._childNodes.length; ti++) {
                    __attachDetachedChild(dstFrag, __rawCloneNode(srcFrag._childNodes[ti], true, tplOwner));
                }
            } else {
                for (var ei = 0; ei < node._childNodes.length; ei++) {
                    __attachDetachedChild(c, __rawCloneNode(node._childNodes[ei], true, owner));
                }
            }
        }
        if ((owner === doc || owner.defaultView) && c.namespaceURI === "http://www.w3.org/1999/xhtml" && customElements._defs[ltag]) {
            __ceUpgrade(c);
        }
        return c;
    }
    var g = new DOMNode(nt, node.nodeName);
    g.ownerDocument = owner;
    if (deep) {
        for (var gi = 0; gi < node._childNodes.length; gi++) {
            __attachDetachedChild(g, __rawCloneNode(node._childNodes[gi], true, owner));
        }
    }
    return g;
}

function __collectionItem(i) {
    i = i | 0;
    return i >= 0 && i < this.length ? this[i] : null;
}
function __collectionNamedItem(name) {
    name = String(name);
    if (!name) return null;
    for (var i = 0; i < this.length; i++) {
        var el = this[i];
        if (el && el.nodeType === 1 && (el._domId === name || el.getAttribute("name") === name)) return el;
    }
    return null;
}
function NodeList() {}
NodeList.prototype = Object.create(Array.prototype);
NodeList.prototype.constructor = NodeList;
NodeList.prototype.item = __collectionItem;
NodeList.prototype.forEach = Array.prototype.forEach;
NodeList.prototype.entries = Array.prototype.entries;
NodeList.prototype.keys = Array.prototype.keys;
NodeList.prototype.values = Array.prototype.values;
if (typeof Symbol !== "undefined" && Symbol.toStringTag) {
    Object.defineProperty(NodeList.prototype, Symbol.toStringTag, { value: "NodeList", configurable: true });
}
function HTMLCollection() {}
HTMLCollection.prototype = Object.create(Array.prototype);
HTMLCollection.prototype.constructor = HTMLCollection;
HTMLCollection.prototype.item = __collectionItem;
HTMLCollection.prototype.namedItem = __collectionNamedItem;
if (typeof Symbol !== "undefined" && Symbol.toStringTag) {
    Object.defineProperty(HTMLCollection.prototype, Symbol.toStringTag, { value: "HTMLCollection", configurable: true });
}
function __asNodeList(arr) {
    try { Object.setPrototypeOf(arr, NodeList.prototype); } catch (e) {
        if (!arr.item) Object.defineProperty(arr, "item", { value: __collectionItem, configurable: true, writable: true });
    }
    return arr;
}
function __asCollection(arr) {
    try { Object.setPrototypeOf(arr, HTMLCollection.prototype); } catch (e) {
        if (!arr.item) {
            Object.defineProperty(arr, "item", { value: __collectionItem, configurable: true, writable: true });
            Object.defineProperty(arr, "namedItem", { value: __collectionNamedItem, configurable: true, writable: true });
        }
    }
    return arr;
}
var __zippHostLayoutEpoch = 0;
var __zippLocalLayoutEpoch = 0;
var __zippFocusDirty = false;
function __zippSetLayoutEpoch(ep) {
    ep = Number(ep) || 0;
    if (ep !== __zippHostLayoutEpoch) __zippHostLayoutEpoch = ep;
}

var DOMNode = class DOMNode extends EventTarget {
    constructor(nodeType, nodeName) {
        super();
        this.__zid = _nid++;
        this._id = this.__zid;
        if (nodeType === 1) { __nodesById[this.__zid] = this; __nodeCount++; }
        this.nodeType = nodeType;
        this.nodeName = nodeName || "";
        this._childNodes = [];
        this._parentNode = null;
        this._prevSibling = null;
        this._nextSibling = null;
        this.ownerDocument = null;
        this._listeners = null;
    }
    // Use __zid-based lookup on prototype (avoids allocating a closure per DOM node,
    // and stays immune to custom elements assigning `this._id = "..."`).
    _findChild(target) {
        var kids = this._childNodes;
        for (var i = 0; i < kids.length; i++) {
            if (kids[i] === target || (kids[i] && target && kids[i].__zid === target.__zid)) return i;
        }
        return -1;
    }
    get childNodes() {
        var kids = this._childNodes;
        if (!kids._isNL) {
            __asNodeList(kids);
            Object.defineProperty(kids, "_isNL", { value: true, enumerable: false, configurable: true });
        }
        return kids;
    }
    get parentNode() { return this._parentNode; }
    get textContent() {
        var t = "", kids = this._childNodes;
        for (var i = 0; i < kids.length; i++) {
            var c = kids[i];
            if (c.nodeType === 3) t += c.data;
            else if (c.nodeType === 1 || c.nodeType === 11) t += c.textContent;
        }
        return t;
    }
    set textContent(v) {
        var s = v === null || v === undefined ? "" : String(v);
        var kids = this._childNodes;
        if (__moCount === 0 && kids.length === 1 && kids[0].nodeType === 3 && !kids[0]._html && s !== "") {
            if (kids[0]._d === s) return;
            kids[0]._d = s;
            __markMut(this);
            if (__inHead(this)) __headVersion++;
            if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(this);
            return;
        }
        if (__moCount === 0 && kids.length === 0 && s === "") return;
        __clearChildren(this);
        if (s !== "") __rawAppendChild(this, new Text(s));
    }
    get firstChild() { return this._childNodes[0] || null; }
    get lastChild() { return this._childNodes[this._childNodes.length-1] || null; }
    get nextSibling() { return this._nextSibling || null; }
    get previousSibling() { return this._prevSibling || null; }
    get parentElement() { var p=this._parentNode; return p&&p.nodeType===1?p:null; }
    get nextElementSibling() { for(var n=this._nextSibling;n;n=n._nextSibling) if(n.nodeType===1) return n; return null; }
    get previousElementSibling() { for(var n=this._prevSibling;n;n=n._prevSibling) if(n.nodeType===1) return n; return null; }
    // ParentNode's element navigation, the document's included (GitHub reads
    // `document.firstElementChild.classList` as it starts).
    get firstElementChild() { for(var i=0;i<this._childNodes.length;i++) if(this._childNodes[i].nodeType===1) return this._childNodes[i]; return null; }
    get lastElementChild() { for(var i=this._childNodes.length-1;i>=0;i--) if(this._childNodes[i].nodeType===1) return this._childNodes[i]; return null; }
    get childElementCount() { var n=0; for(var i=0;i<this._childNodes.length;i++) if(this._childNodes[i].nodeType===1) n++; return n; }
    appendChild(child) { return __rawAppendChild(this, child); }
    removeChild(child) { return __rawRemoveChild(this, child); }
    insertBefore(n,ref) { return __rawInsertBefore(this, n, ref); }
    // ParentNode's append and prepend: nodes, or strings as text.
    append() { for(var i=0;i<arguments.length;i++){var n=arguments[i]; this.appendChild(n!==null&&typeof n==="object"?n:doc.createTextNode(String(n)));} }
    prepend() { var first=this._childNodes[0]||null; for(var i=0;i<arguments.length;i++){var n=arguments[i]; n=n!==null&&typeof n==="object"?n:doc.createTextNode(String(n)); if(first) this.insertBefore(n,first); else this.appendChild(n);} }
    replaceChild(n,old) {
        if (n === old) return old;
        var i=this._findChild(old);
        if(i>=0){
            var was = __ceCount > 0 && old.isConnected;
            var added = [];
            if (n && n.nodeType === 11) {
                var kids = n._childNodes.slice();
                n._childNodes.length = 0;
                for (var ki = 0; ki < kids.length; ki++) {
                    kids[ki]._parentNode = this;
                    kids[ki].ownerDocument = this.ownerDocument || this;
                    added.push(kids[ki]);
                }
                var prev = old._prevSibling;
                var next = old._nextSibling;
                Array.prototype.splice.apply(this._childNodes, [i, 1].concat(kids));
                if (kids.length > 0) {
                    if (prev) prev._nextSibling = kids[0];
                    kids[0]._prevSibling = prev;
                    for (var li = 0; li < kids.length - 1; li++) {
                        kids[li]._nextSibling = kids[li + 1];
                        kids[li + 1]._prevSibling = kids[li];
                    }
                    kids[kids.length - 1]._nextSibling = next;
                    if (next) next._prevSibling = kids[kids.length - 1];
                } else {
                    if (prev) prev._nextSibling = next;
                    if (next) next._prevSibling = prev;
                }
            } else {
                if (n._parentNode) __rawRemoveChild(n._parentNode, n);
                i = this._findChild(old);
                if (i < 0) return old;
                var prevN = old._prevSibling;
                var nextN = old._nextSibling;
                this._childNodes[i] = n;
                n._parentNode = this;
                n.ownerDocument = this.ownerDocument || this;
                n._prevSibling = prevN;
                n._nextSibling = nextN;
                if (prevN) prevN._nextSibling = n;
                if (nextN) nextN._prevSibling = n;
                added.push(n);
            }
            old._parentNode = null;
            old._prevSibling = null;
            old._nextSibling = null;
            __markMut(this);
            if (__moCount) __moNotify(this, "childList", null, null, added, [old]);
            if (was) __ceDisconnected(old);
            for (var ai = 0; ai < added.length; ai++) __ceConnected(added[ai]);
            __maybeScheduleSlotChange(this);
        }
        return old;
    }
    contains(o) {
        for (var cur = o; cur; cur = cur._parentNode) {
            if (cur === this) return true;
        }
        return false;
    }
    isSameNode(o) { return this === o; }
    // Where `o` is from here, in DOCUMENT_POSITION_* bits: React and xyflow
    // put nodes in document order with it.
    compareDocumentPosition(o) {
        if (o === this) return 0;
        function path(n) { var p = []; for (; n; n = n.parentNode) p.unshift(n); return p; }
        var a = path(this), b = path(o);
        if (a[0] !== b[0]) return 1 | 32 | (this.__zid < o.__zid ? 4 : 2);
        var i = 0;
        while (i < a.length && i < b.length && a[i] === b[i]) i++;
        if (i === a.length) return 16 | 4;
        if (i === b.length) return 8 | 2;
        return a[i - 1]._findChild(a[i]) < a[i - 1]._findChild(b[i]) ? 4 : 2;
    }
    cloneNode(deep) { return __rawCloneNode(this, !!deep); }
    addEventListener(t,fn,opts) {
        if (!fn || (typeof fn !== "function" && typeof fn !== "object")) return;
        t = String(t);
        __listenerId(fn);
        var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
        var once = !!(opts && typeof opts === "object" && opts.once);
        var signal = opts && typeof opts === "object" ? opts.signal : null;
        if (signal && signal.aborted) return;
        if (!this._listeners) this._listeners = {};
        if (!this._listeners[t]) this._listeners[t] = [];
        var list = this._listeners[t];
        for (var di = 0; di < list.length; di++) {
            var ex = list[di];
            var exOrig = (ex && typeof ex === "object" && ex.orig) ? ex.orig : ex;
            var exCap = !!(ex && (ex.cap || ex.__cap));
            if (__sameListener(exOrig, fn) && exCap === cap) return;
        }
        var entry = { fn: fn, orig: fn, cap: cap, once: once };
        if (this.nodeType === 1) __keepNode(this);
        function insertEntry(arr, item) {
            if (cap) {
                var idx = 0;
                while (idx < arr.length && arr[idx] && (arr[idx].cap || arr[idx].__cap)) idx++;
                arr.splice(idx, 0, item);
            } else {
                arr.push(item);
            }
        }
        insertEntry(list, entry);
        if (!__eventHandlers[this.__zid]) __eventHandlers[this.__zid] = {};
        var hadType = !!(__eventHandlers[this.__zid][t] && __eventHandlers[this.__zid][t].length > 0);
        if (!__eventHandlers[this.__zid][t]) __eventHandlers[this.__zid][t] = [];
        insertEntry(__eventHandlers[this.__zid][t], entry);
        var self_ = this;
        if (signal && typeof signal.addEventListener === "function") {
            signal.addEventListener("abort", function () { self_.removeEventListener(t, fn, cap); }, { once: true });
        }
        if (!hadType) __listenerVersion++;
        if (__zippSeeded && this.nodeType === 1 && this !== doc.body && __inBody(this)) __bodyMutations++;
    }
    // Must also drop it from __eventHandlers: that registry is what Rust reads
    // to decide which nodes get events, so a listener removed here but left
    // there keeps being called for the life of the page.
    removeEventListener(t,fn,opts) {
        if (!fn) return;
        t = String(t);
        var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
        function keep(entry) {
            if (!entry) return false;
            var orig = (typeof entry === "object" && entry.orig) ? entry.orig : (entry.__orig || entry);
            var eCap = !!(entry.cap || entry.__cap);
            return !(__sameListener(orig, fn) && eCap === cap);
        }
        if (this._listeners && this._listeners[t]) this._listeners[t] = this._listeners[t].filter(keep);
        var m = __eventHandlers[this.__zid];
        if (m && m[t]) {
            var prevLen = m[t].length;
            m[t] = m[t].filter(keep);
            if (prevLen > 0 && m[t].length === 0) {
                delete m[t];
                __listenerVersion++;
            }
        }
    }
    // Full W3C 3-phase DOM event dispatch (Capture -> Target -> Bubble).
    dispatchEvent(ev) {
        if (!ev || !ev.type) return true;
        try { ev.target = this; } catch (e) {}
        var path = [];
        for (var cur = this; cur; cur = cur._parentNode || (ev.composed !== false ? cur.host : null)) {
            path.push(cur);
        }
        function runOn(node, phase) {
            var raw = node._listeners && node._listeners[ev.type];
            if (!raw || raw.length === 0) return;
            try { ev.currentTarget = node; ev.eventPhase = phase; } catch (e) {}
            var snap = raw.slice();
            for (var i = 0; i < snap.length; i++) {
                var entry = snap[i];
                var isCap = !!(entry && (entry.cap || entry.__cap));
                if (phase === 1 && !isCap) continue;
                if (phase === 3 && isCap) continue;
                var fn = (entry && typeof entry === "object" && entry.fn) ? entry.fn : entry;
                if (entry && typeof entry === "object" && entry.once) {
                    node.removeEventListener(ev.type, entry.orig || entry.fn, isCap);
                }
                try {
                    if (typeof fn === "function") fn.call(node, ev);
                    else if (fn && typeof fn.handleEvent === "function") fn.handleEvent(ev);
                } catch (e) { if (__isHostLimitErr(e)) throw e; console.error("Uncaught " + ((e && (e.stack || e.message)) || e)); }
                if (ev._immStopped) break;
            }
        }
        // Phase 1: Capture (ancestors root -> parent)
        for (var ci = path.length - 1; ci >= 1; ci--) {
            if (ev._stopped) break;
            runOn(path[ci], 1);
        }
        // Phase 2: At Target
        if (!ev._stopped) runOn(this, 2);
        // Phase 3: Bubble (parent -> root)
        if (ev.bubbles) {
            for (var bi = 1; bi < path.length; bi++) {
                if (ev._stopped) break;
                runOn(path[bi], 3);
            }
        }
        try { ev.currentTarget = null; ev.eventPhase = 0; } catch (e) {}
        return !ev.defaultPrevented;
    }
    get isConnected() { var n=this; while(n){if(n.nodeType===9)return true; n=n._parentNode||n.host;} return false; }
    getRootNode(opts) { var n=this; while(n._parentNode||(opts&&opts.composed&&n.host)) n=n._parentNode||n.host; return n; }
    hasChildNodes() { return this.childNodes.length>0; }
    normalize() {}
};

// Dataset helper: maps camelCase property access to data-* attributes.
//
// A live view over the attributes, as DOMStringMap is. It was a plain object,
// so `el.dataset.theme = "light"` stored a property and never became a
// `data-theme` attribute — invisible to the serialiser and therefore to CSS.
// lance.name's theme is exactly that (`:root[data-theme=light]`), which is why
// its toggle flipped the icon but never the colours.
function _makeDataset(el) {
    function toAttr(k) { return "data-" + String(k).replace(/[A-Z]/g, function(m){return "-"+m.toLowerCase();}); }
    function toKey(a) { return a.slice(5).replace(/-([a-z])/g, function(_,c){return c.toUpperCase();}); }
    function get(k) {
        if (typeof k !== "string") return undefined;
        var v = __rawGetAttribute(el, toAttr(k));
        return v === null ? undefined : v;
    }
    return new Proxy({}, {
        get: function(t, k) { return get(k); },
        set: function(t, k, v) { if (typeof k === "string") el.setAttribute(toAttr(k), v); return true; },
        has: function(t, k) { return get(k) !== undefined; },
        deleteProperty: function(t, k) { if (typeof k === "string") el.removeAttribute(toAttr(k)); return true; },
        ownKeys: function() {
            var ks = [], raw = el._attributes;
            if (raw) for (var a in raw) if (a.indexOf("data-") === 0) ks.push(toKey(a));
            return ks;
        },
        getOwnPropertyDescriptor: function(t, k) {
            var v = get(k);
            return v === undefined ? undefined : { value: v, writable: true, enumerable: true, configurable: true };
        }
    });
}

// `element.attributes`: W3C NamedNodeMap live view over `element._attributes`
// (plus `id`, `class`, and inline `style`). Supports numeric indexing (`attrs[0]`),
// named Attr lookup (`attrs["data-info"].value`), `length`, `item()`,
// `getNamedItem()`, `setNamedItem()`, `removeNamedItem()`, and `Symbol.iterator`.
function __elAttrNames(el) {
    var raw = el && el._attributes;
    var names = raw ? Object.keys(raw) : [];
    if (el && el._className && names.indexOf("class") < 0) names.unshift("class");
    if (el && el._domId && names.indexOf("id") < 0) names.unshift("id");
    if (el && el._style && __styleText(el._style) && names.indexOf("style") < 0) names.push("style");
    return names;
}
function __attrNames(map) {
    if (!map) return [];
    if (map.__el) return __elAttrNames(map.__el);
    return Object.keys(map);
}
function Attr() {}
Attr.prototype = Object.create(DOMNode.prototype);
Attr.prototype.constructor = Attr;
if (typeof Symbol !== "undefined" && Symbol.toStringTag) {
    Object.defineProperty(Attr.prototype, Symbol.toStringTag, { value: "Attr", configurable: true });
}
function __attrGetValue() {
    if (this && this.ownerElement) {
        var cur = __rawGetAttribute(this.ownerElement, this.name);
        if (cur !== null) { this._cachedVal = cur; return cur; }
    }
    return this && this._cachedVal != null ? this._cachedVal : "";
}
function __attrSetValue(v) {
    v = String(v);
    if (!this) return;
    this._cachedVal = v;
    if (this.ownerElement) this.ownerElement.setAttribute(this.name, v);
    else if (this._rawMap && !this._rawMap.__el) this._rawMap[this.name] = v;
}
Object.defineProperty(Attr.prototype, "value", { configurable: true, enumerable: true, get: __attrGetValue, set: __attrSetValue });
Object.defineProperty(Attr.prototype, "nodeValue", { configurable: true, enumerable: true, get: __attrGetValue, set: __attrSetValue });
Object.defineProperty(Attr.prototype, "textContent", { configurable: true, enumerable: true, get: __attrGetValue, set: __attrSetValue });

function __attrNode(map, name) {
    var el = map && map.__el;
    var cached = el ? __rawGetAttribute(el, name) : (map && name in map ? map[name] : "");
    var node = Object.create(Attr.prototype);
    node.name = name;
    node.localName = name;
    node.nodeName = name;
    node.namespaceURI = null;
    node.prefix = null;
    node.ownerElement = el || null;
    node.specified = true;
    node.nodeType = 2;
    Object.defineProperty(node, "_cachedVal", { value: cached == null ? "" : cached, writable: true, enumerable: false, configurable: true });
    Object.defineProperty(node, "_rawMap", { value: map || null, writable: true, enumerable: false, configurable: true });
    return node;
}
var __attrMapProto = Object.create(Object.prototype, {
    length: { get: function () { return __elAttrNames(this.__el).length; } },
    item: { value: function (i) { var n = __elAttrNames(this.__el)[i]; return n === undefined ? null : __attrNode(this, n); } },
    getNamedItem: { value: function (n) { n = String(n); return this.__el && this.__el.hasAttribute(n) ? __attrNode(this, n) : null; } },
    getNamedItemNS: { value: function (ns, n) { return this.getNamedItem(n); } },
    removeNamedItem: { value: function (n) {
        n = String(n);
        var a = this.getNamedItem(n);
        if (a && this.__el) {
            void a.value;
            this.__el.removeAttribute(n);
            a.ownerElement = null;
        }
        return a;
    } },
    removeNamedItemNS: { value: function (ns, n) { return this.removeNamedItem(n); } },
    setNamedItem: { value: function (a) {
        if (!this.__el || !a) return null;
        var prev = this.getNamedItem(a.name);
        if (prev) { void prev.value; prev.ownerElement = null; }
        this.__el.setAttribute(a.name, a.value);
        a.ownerElement = this.__el;
        return prev;
    } },
    setNamedItemNS: { value: function (a) { return this.setNamedItem(a); } },
});
function NamedNodeMap() {}
NamedNodeMap.prototype = __attrMapProto;
Object.defineProperty(__attrMapProto, "constructor", { value: NamedNodeMap, writable: true, configurable: true, enumerable: false });
if (typeof Symbol !== "undefined" && Symbol.toStringTag) {
    Object.defineProperty(__attrMapProto, Symbol.toStringTag, { value: "NamedNodeMap", configurable: true });
}
Object.defineProperty(__attrMapProto, Symbol.iterator, {
    value: function () { var self = this; return __elAttrNames(this.__el).map(function (n) { return __attrNode(self, n); })[Symbol.iterator](); }
});
var __attrProxyHandler = {
    get: function (t, k) {
        if (k === Symbol.iterator || k === Symbol.toStringTag || typeof k === "symbol") {
            var sv = t[k];
            return typeof sv === "function" ? sv.bind(t) : sv;
        }
        if (typeof k === "string" && k.length > 0) {
            var c0 = k.charCodeAt(0);
            if (c0 >= 48 && c0 <= 57 && /^(0|[1-9]\d*)$/.test(k)) {
                var name = __elAttrNames(t.__el)[Number(k)];
                return name === undefined ? undefined : __attrNode(t, name);
            }
            if (k in __attrMapProto || k === "__el") {
                var mv = t[k];
                return typeof mv === "function" ? mv.bind(t) : mv;
            }
            if (t.__el && t.__el.hasAttribute(k)) {
                return __attrNode(t, k);
            }
        }
        var v = t[k];
        return typeof v === "function" ? v.bind(t) : v;
    },
    has: function (t, k) {
        if (typeof k === "string") {
            if (/^(0|[1-9]\d*)$/.test(k)) return Number(k) < __elAttrNames(t.__el).length;
            if (k in __attrMapProto) return true;
            if (t.__el && t.__el.hasAttribute(k)) return true;
        }
        return k in t;
    },
    ownKeys: function (t) {
        var names = __elAttrNames(t.__el);
        var out = [];
        for (var i = 0; i < names.length; i++) out.push(String(i));
        for (var j = 0; j < names.length; j++) if (out.indexOf(names[j]) < 0) out.push(names[j]);
        return out;
    },
    getOwnPropertyDescriptor: function (t, k) {
        if (typeof k === "string") {
            if (/^(0|[1-9]\d*)$/.test(k)) {
                var n = __elAttrNames(t.__el)[Number(k)];
                if (n !== undefined) return { value: __attrNode(t, n), writable: false, enumerable: true, configurable: true };
            } else if (t.__el && t.__el.hasAttribute(k)) {
                return { value: __attrNode(t, k), writable: false, enumerable: false, configurable: true };
            }
        }
        return Object.getOwnPropertyDescriptor(t, k);
    }
};
function __makeAttrMap(el) {
    var map = Object.create(__attrMapProto);
    Object.defineProperty(map, "__el", { value: el });
    return new Proxy(map, __attrProxyHandler);
}
var __idCache = Object.create(null);
var __idDup = {};
function __idCacheSet(el, oldId, newId) {
    if (oldId && __idCache[oldId] === el) delete __idCache[oldId];
    if (newId) {
        var cur = __idCache[newId];
        if (cur === undefined) __idCache[newId] = el;
        else if (cur !== el) __idCache[newId] = __idDup;
    }
}

var Element = class Element extends DOMNode {
    constructor(tag,ns) {
        super(1, tag.toUpperCase());
        var ltag = tag.toLowerCase();
        // Lazy-initialize `attributes`, `style`, `dataset`, and `classList` on
        // prototype getters (instead of eagerly allocating 3 Proxies + ~12 closures
        // + 14 property descriptors in every constructor). Also never assigns to
        // `this.style`/`this.dataset` during `super()`, keeping Polymer subclasses safe.
        this.tagName = tag.toUpperCase();
        this.localName = ltag;
        this.namespaceURI = ns || "http://www.w3.org/1999/xhtml";
        this._className = "";
        this._domId = "";
    }

    _ensureRawAttrs() {
        if (!this._attributes) {
            var m = Object.create(null);
            if (this._className) m["class"] = this._className;
            if (this._domId) m["id"] = this._domId;
            this._attributes = m;
        }
        return this._attributes;
    }
    get attributes() {
        if (!this._attrMap) {
            this._attrMap = __makeAttrMap(this);
        }
        return this._attrMap;
    }
    set attributes(v) { this._attributes = v; }
    get style() {
        if (!this._style) {
            var raw = this._attributes && Object.prototype.hasOwnProperty.call(this._attributes, "style")
                ? this._attributes.style : "";
            this._style = __makeStyle(this, raw);
        }
        return this._style;
    }
    set style(v) {
        if (v && typeof v === "object" && v.__moProxy) { this._style = v; return; }
        this.style.cssText = v == null ? "" : String(v);
    }
    get dataset() {
        if (!this._dataset) this._dataset = _makeDataset(this);
        return this._dataset;
    }
    set dataset(v) { this._dataset = v; }
    get classList() {
        if (!this._classList) this._classList = new ClassList(this);
        return this._classList;
    }
    set classList(v) { this._classList = v; }
    get checked() { return this._checked !== undefined ? !!this._checked : this.hasAttribute("checked"); }
    set checked(v) {
        v = !!v;
        if (this._checked !== v) {
            this._checked = v;
            __markMut(this);
        }
    }

    get className() { return this._className || ""; }
    set className(v) {
        v = v == null ? "" : String(v);
        var old = (__ceCount > 0 || __moCount > 0) ? __rawGetAttribute(this, "class") : null;
        if (this._className !== v) __markMut(this);
        this._className = v;
        if (this._attributes) this._attributes["class"] = v;
        if (__ceCount > 0) __ceAttributeChanged(this, "class", old, v);
        if (__moCount && old !== v) __moNotify(this, "attributes", "class", old, null, null);
    }
    get id() { return this._domId || ""; }
    set id(v) {
        v = v == null ? "" : String(v);
        var old = (__ceCount > 0 || __moCount > 0) ? __rawGetAttribute(this, "id") : null;
        if (this._domId !== v) __markMut(this);
        __idCacheSet(this, this._domId, v);
        this._domId = v;
        if (this._attributes) this._attributes["id"] = v;
        if (__ceCount > 0) __ceAttributeChanged(this, "id", old, v);
        if (__moCount && old !== v) __moNotify(this, "attributes", "id", old, null, null);
    }

    /// The `<option>` elements under a `<select>`, in document order.
    get options() {
        if (this.tagName !== "SELECT") return undefined;
        var sel = this;
        var list = this.getElementsByTagName("option");
        list.add = function (el, before) { sel.add(el, before); };
        list.remove = function (idx) { sel.remove(idx); };
        list.item = function (idx) { return (idx >= 0 && idx < list.length) ? list[idx] : null; };
        list.namedItem = function (name) { return sel.namedItem(name); };
        Object.defineProperty(list, "selectedIndex", {
            configurable: true,
            get: function () { return sel.selectedIndex; },
            set: function (v) { sel.selectedIndex = v; }
        });
        return list;
    }
    get textContent() { var t=""; for(var i=0;i<this._childNodes.length;i++){var c=this._childNodes[i]; if(c.nodeType===3)t+=c.data; else if(c.nodeType===1)t+=c.textContent;} return t; }
    set textContent(v) {
        var s = v === null || v === undefined ? "" : String(v);
        var kids = this._childNodes;
        if (__moCount === 0 && kids.length === 1 && kids[0].nodeType === 3 && !kids[0]._html && s !== "") {
            if (kids[0]._d === s) return;
            kids[0]._d = s;
            __markMut(this);
            if (__inHead(this)) __headVersion++;
            if (typeof __maybeScheduleSlotChange === "function") __maybeScheduleSlotChange(this);
            return;
        }
        if (__moCount === 0 && kids.length === 0 && s === "") return;
        __clearChildren(this);
        if (s !== "") __rawAppendChild(this, new Text(s));
    }
    get innerHTML() { return __sc(this); }
    set innerHTML(v) {
        var prevSuppress = __moSuppressTarget;
        __moSuppressTarget = this;
        var removed = null;
        var added = [];
        try {
            removed = __clearChildren(this);
            var s = v == null ? "" : String(v);
            if (s) {
                var ltag = this.localName || (this.tagName ? this.tagName.toLowerCase() : "");
                if (ltag === "style" || ltag === "script" || ltag === "textarea" || ltag === "title") {
                    var rawText = new Text(s);
                    rawText.ownerDocument = this.ownerDocument || doc;
                    __rawAppendChild(this, rawText);
                    added.push(rawText);
                } else {
                    var isSvg = this.namespaceURI === "http://www.w3.org/2000/svg";
                    var parsed = __parseHtmlNodes(s, this.ownerDocument || doc, isSvg);
                    for (var i = 0; i < parsed.length; i++) {
                        __rawAppendChild(this, parsed[i]);
                        added.push(parsed[i]);
                    }
                }
                __markMut(this);
            }
        } finally {
            __moSuppressTarget = prevSuppress;
        }
        if (__moCount > 0 && (added.length || (removed && removed.length))) {
            __moNotify(this, "childList", null, null, added, removed || []);
        }
        if (__ceCount > 0 && added.length && this.isConnected) {
            for (var j = 0; j < added.length; j++) __ceConnected(added[j]);
        }
    }
    get outerHTML() { return __sn(this); }
    set outerHTML(v) {
        var p = this.parentNode;
        if (!p) return;
        var s = v == null ? "" : String(v);
        var isSvg = p.namespaceURI === "http://www.w3.org/2000/svg";
        var parsed = s ? __parseHtmlNodes(s, this.ownerDocument || doc, isSvg) : [];
        var frag = doc.createDocumentFragment();
        for (var i = 0; i < parsed.length; i++) __rawAppendChild(frag, parsed[i]);
        p.insertBefore(frag, this);
        p.removeChild(this);
    }
    // As textContent: the shim lays out no lines for innerText to read its
    // breaks from. Monaco sets its labels' text this way.
    get innerText() { return this.textContent; }
    set innerText(v) { this.textContent = v == null ? "" : String(v); }
    get children() { return __asCollection(this.childNodes.filter(function(c){return c.nodeType===1;})); }
    // Attribute names are DOMStrings: WebIDL stringifies whatever it is given,
    // so `setAttribute(undefined, x)` sets an attribute literally named
    // "undefined" rather than throwing. Taking `n` on trust meant a name that
    // was not already a string blew up on `n.indexOf`, which is how this shim
    // turned a harmless call into a dead page.
    setAttribute(n,v) {
        n=String(n); v=String(v);
        var old = (__ceCount > 0 || __moCount > 0) ? __rawGetAttribute(this, n) : null;
        if (n === "class") {
            if (this._className !== v) __markMut(this);
            this._className = v;
            if (this._attributes) this._attributes["class"] = v;
        } else if (n === "id") {
            if (this._domId !== v) __markMut(this);
            __idCacheSet(this, this._domId, v);
            this._domId = v;
            if (this._attributes) this._attributes["id"] = v;
        } else {
            var attrs = this._ensureRawAttrs();
            if (attrs[n] !== v) __markMut(this);
            attrs[n] = v;
            if (n === "style" && this._style) { __clearStyle(this._style); this._ps(v); }
        }
        if (this.tagName === "LINK" && (n === "rel" || n === "href")) __maybeFireLinkLoad(this);
        if (__moCount > 0) __moNotify(this, "attributes", n, old, null, null);
        if (__ceCount > 0) __ceAttributeChanged(this, n, old, v);
    }
    getAttribute(n) { return __rawGetAttribute(this, n); }
    removeAttribute(n) {
        n = String(n);
        var old = __rawGetAttribute(this, n);
        if (old === null) return;
        __markMut(this);
        if (this._attributes) delete this._attributes[n];
        if (n === "class") this._className = "";
        if (n === "id") {
            __idCacheSet(this, this._domId, "");
            this._domId = "";
        }
        if (n === "style" && this._style) __clearStyle(this._style);
        if (__moCount > 0) __moNotify(this, "attributes", n, old, null, null);
        if (__ceCount > 0) __ceAttributeChanged(this, n, old, null);
    }
    hasAttribute(n) {
        n = String(n);
        var a = this._attributes;
        return !!(a && Object.prototype.hasOwnProperty.call(a, n))
            || !!(n === "class" && this._className)
            || !!(n === "id" && this._domId)
            || !!(n === "style" && this._style && __styleText(this._style));
    }
    hasAttributes() {
        return !!(this._className || this._domId || (this._attributes && __attrNames(this._attributes).length > 0) || (this._style && __styleText(this._style)));
    }
    setAttributeNS(ns,n,v) { this.setAttribute(n,v); }
    getAttributeNS(ns,n) { return this.getAttribute(n); }
    hasAttributeNS(ns,n) { return this.hasAttribute(n); }
    removeAttributeNS(ns,n) { this.removeAttribute(n); }
    getAttributeNode(n) { return this.attributes.getNamedItem(n); }
    getAttributeNodeNS(ns, n) { return this.attributes.getNamedItemNS(ns, n); }
    setAttributeNode(attr) { return this.attributes.setNamedItem(attr); }
    setAttributeNodeNS(attr) { return this.attributes.setNamedItemNS(attr); }
    removeAttributeNode(attr) {
        if (!attr || typeof attr !== "object") {
            throw new TypeError("Failed to execute 'removeAttributeNode' on 'Element': parameter 1 is not of type 'Attr'.");
        }
        var name = attr.name || attr.localName || attr.nodeName;
        if (!name || !this.hasAttribute(name)) {
            throw new DOMException("The node provided is not an attribute of this element.", "NotFoundError");
        }
        void attr.value;
        this.removeAttribute(name);
        attr.ownerElement = null;
        return attr;
    }
    getElementsByTagName(tag) { var r=[]; tag=String(tag||"").toUpperCase(); function w(n){for(var i=0;i<n._childNodes.length;i++){var c=n._childNodes[i];if(c.nodeType===1&&(tag==="*"||c.tagName===tag))r.push(c);if(c.nodeType===1)w(c);}} w(this); return __asCollection(r); }
    getElementsByClassName(cls) {
        var want = String(cls || "").trim().split(/\s+/).filter(function(x){return x;});
        if (!want.length) return __asCollection([]);
        var r = [];
        function w(n) {
            for (var i = 0; i < n._childNodes.length; i++) {
                var c = n._childNodes[i];
                if (c.nodeType === 1) {
                    var cn = c._className;
                    if (cn) {
                        var ok = true;
                        for (var j = 0; j < want.length; j++) {
                            if (cn.indexOf(want[j]) < 0 || !c.classList.contains(want[j])) { ok = false; break; }
                        }
                        if (ok) r.push(c);
                    }
                    w(c);
                }
            }
        }
        w(this);
        return __asCollection(r);
    }
    querySelector(sel) { return _qs(this,sel,false); }
    querySelectorAll(sel) { return _qs(this,sel,true); }
    // Its box in the viewport, from the last layout (zeros before there is one).
    getBoundingClientRect() {
        var cache = this._rectCache;
        var r = null;
        if (
            cache
            && __zippHostLayoutEpoch > 0
            && cache[0] === __zippHostLayoutEpoch
            && cache[1] === __zippLocalLayoutEpoch
            && this.isConnected
        ) {
            r = cache[2];
        } else {
            try { var s = __zippHostCall("rect", String(this.__zid)); if (s) r = JSON.parse(s); } catch (e) {}
            if (r) {
                __lastRects.set(this, r);
                if (__zippHostLayoutEpoch > 0 && this.isConnected) {
                    this._rectCache = [__zippHostLayoutEpoch, __zippLocalLayoutEpoch, r];
                }
            } else {
                r = (this.isConnected && __lastRects.get(this)) || [0, 0, 0, 0];
            }
        }
        return new DOMRect(r[0], r[1], r[2], r[3]);
    }
    // One box per element: the shim lays out no line fragments. None for one
    // without a box (display: none, or out of the document).
    getClientRects() { var r = this.getBoundingClientRect(); return r.width || r.height ? [r] : []; }
    // The nearest positioned ancestor, or the body.
    get offsetParent() {
        if (!this.isConnected || this === doc.body || this === doc.documentElement) return null;
        for (var n = this.parentNode; n && n.nodeType === 1 && n !== doc.body; n = n.parentNode) {
            var p = __getComputedStyle(n).position;
            if (p && p !== "static") return n;
        }
        return doc.body;
    }
    // The host scrolls the viewport on input only: an element asked to come
    // into view stays where it is.
    scrollIntoView(opts) {
        if (!this.isConnected) return;
        var b = typeof this.getBoundingClientRect === "function" ? this.getBoundingClientRect() : null;
        if (b && (b.width > 0 || b.height > 0 || b.top !== 0) && typeof window !== "undefined" && typeof window.scrollTo === "function") {
            var block = opts && typeof opts === "object" ? opts.block : (opts === false ? "end" : "start");
            var y = (window.scrollY || 0) + b.top;
            if (block === "center") y -= (window.innerHeight || 0) / 2;
            else if (block === "end") y -= Math.max(0, (window.innerHeight || 0) - b.height);
            window.scrollTo(window.scrollX || 0, Math.max(0, y));
        }
    }
    scrollIntoViewIfNeeded() { this.scrollIntoView({ block: "nearest" }); }
    matches(sel) { return _sm(this,sel); }
    closest(sel) { var el=this; while(el){if(el.nodeType===1&&el.matches(sel))return el; el=el.parentNode;} return null; }
    cloneNode(deep) { return __rawCloneNode(this, !!deep); }
    _ps(s) { __parseCssDecls(this.style, s); }
    get isConnected() { var n=this; while(n){if(n.nodeType===9)return true; n=n._parentNode||n.host;} return false; }
    // Remembered, for the host to give the element focus (`__zippTakeFocus`):
    // a game's canvas, focused on mousedown, then reads the keys.
    focus() { doc._focusRequest = this; doc._activeElement = this; __zippFocusDirty = true; }
    // A click, as script makes one: a MouseEvent that bubbles, followed by HTML
    // activation behavior when not canceled (checkbox/radio toggle, submit/reset,
    // anchor navigation, label forwarding).
    click() {
        if (this.disabled || __isFormControlDisabled(this)) return;
        var ev = new MouseEvent("click", { bubbles: true, cancelable: true, composed: true, view: window, detail: 1 });
        this.dispatchEvent(ev);
        if (ev.defaultPrevented) return;
        var tag = this.localName;
        if (tag === "input") {
            var t = (this.getAttribute("type") || "text").toLowerCase();
            if (t === "checkbox") {
                this.checked = !this.checked;
                this.dispatchEvent(new Event("input", { bubbles: true }));
                this.dispatchEvent(new Event("change", { bubbles: true }));
            } else if (t === "radio") {
                if (!this.checked) {
                    var rname = this.getAttribute("name");
                    if (rname) {
                        var scope = this.form || doc;
                        var all = scope.querySelectorAll('input[type="radio"]');
                        for (var ri = 0; ri < all.length; ri++) {
                            if (all[ri] !== this && all[ri].getAttribute("name") === rname && (all[ri].form || doc) === scope) {
                                all[ri].checked = false;
                            }
                        }
                    }
                    this.checked = true;
                    this.dispatchEvent(new Event("input", { bubbles: true }));
                    this.dispatchEvent(new Event("change", { bubbles: true }));
                }
            } else if (t === "submit" || t === "image") {
                var sf = this.form;
                if (sf && typeof sf.requestSubmit === "function") sf.requestSubmit(this);
            } else if (t === "reset") {
                var rf = this.form;
                if (rf && typeof rf.reset === "function") rf.reset();
            }
        } else if (tag === "button") {
            var bt = (this.getAttribute("type") || "submit").toLowerCase();
            var bf = this.form;
            if (bf) {
                if (bt === "reset") bf.reset();
                else if (bt !== "button") bf.requestSubmit(this);
            }
        } else if (tag === "a" && this.hasAttribute("href")) {
            var href = this.getAttribute("href");
            var tgt = (this.getAttribute("target") || "").toLowerCase();
            if (tgt === "_blank") window.open(href, "_blank");
            else if (href) location.assign(href);
        } else if (tag === "label") {
            var forId = this.getAttribute("for");
            var ctrl = forId ? doc.getElementById(forId) : this.querySelector("input, select, textarea, button");
            if (ctrl && ctrl !== this && typeof ctrl.click === "function") ctrl.click();
        }
    }
    blur() { if (doc._activeElement === this) doc._activeElement = null; }
    // What an <input type=file> holds: set when its dialog closes on a choice.
    get files() { return this._files || (this.localName === "input" && this.getAttribute("type") === "file" ? [] : undefined); }
    set files(list) { this._files = list; }
    remove() { if(this.parentNode) this.parentNode.removeChild(this); }
    replaceWith() {
        var p = this.parentNode;
        if (!p) return;
        for (var i = 0; i < arguments.length; i++) {
            var arg = arguments[i];
            p.insertBefore(arg !== null && typeof arg === "object" ? arg : doc.createTextNode(String(arg)), this);
        }
        p.removeChild(this);
    }
    replaceChildren() { __clearChildren(this); for(var i=0;i<arguments.length;i++){ var n=arguments[i]; this.appendChild(n!==null&&typeof n==="object"?n:doc.createTextNode(String(n))); } }
    // Text controls' selection editing (an editor inserting a tab, say).
    setSelectionRange(s,e) { this.selectionStart=s; this.selectionEnd=e===undefined?s:e; }
    setRangeText(text,start,end,mode) { var v=String(this.value||""); text=String(text); if(start===undefined){start=this.selectionStart||0;end=this.selectionEnd===undefined?start:this.selectionEnd;} this.value=v.slice(0,start)+text+v.slice(end); var pos=start+text.length; if(mode==="select"){this.selectionStart=start;this.selectionEnd=pos;} else if(mode==="start"){this.selectionStart=this.selectionEnd=start;} else if(mode==="end"){this.selectionStart=this.selectionEnd=pos;} else {this.selectionStart=this.selectionEnd=Math.min(pos,this.value.length);} }
    select() { this.selectionStart=0; this.selectionEnd=String(this.value||"").length; }
    before() {
        var p = this.parentNode;
        if (!p) return;
        for (var i = 0; i < arguments.length; i++) {
            var n = arguments[i];
            p.insertBefore(n !== null && typeof n === "object" ? n : doc.createTextNode(String(n)), this);
        }
    }
    after() {
        var p = this.parentNode;
        if (!p) return;
        var ref = this.nextSibling;
        for (var i = 0; i < arguments.length; i++) {
            var n = arguments[i];
            n = n !== null && typeof n === "object" ? n : doc.createTextNode(String(n));
            if (ref) p.insertBefore(n, ref); else p.appendChild(n);
        }
    }
    insertAdjacentElement(pos,el) {
        if (!el) return null;
        var p = String(pos || "").toLowerCase();
        if (p === "beforebegin" && this.parentNode) this.parentNode.insertBefore(el, this);
        else if (p === "afterbegin") this.insertBefore(el, this.firstChild);
        else if (p === "beforeend") this.appendChild(el);
        else if (p === "afterend" && this.parentNode) { var ns = this.nextSibling; if (ns) this.parentNode.insertBefore(el, ns); else this.parentNode.appendChild(el); }
        else return null;
        return el;
    }
    insertAdjacentText(pos, text) {
        var p = String(pos || "").toLowerCase();
        var tn = doc.createTextNode(String(text == null ? "" : text));
        if (p === "beforebegin" && this.parentNode) this.parentNode.insertBefore(tn, this);
        else if (p === "afterbegin") this.insertBefore(tn, this.firstChild);
        else if (p === "beforeend") this.appendChild(tn);
        else if (p === "afterend" && this.parentNode) { var ns = this.nextSibling; if (ns) this.parentNode.insertBefore(tn, ns); else this.parentNode.appendChild(tn); }
    }
    insertAdjacentHTML(pos, html) {
        var p = String(pos || "").toLowerCase();
        var s = html == null ? "" : String(html);
        if (!s) return;
        var ctxParent = (p === "beforebegin" || p === "afterend") ? this.parentNode : this;
        var isSvg = !!(ctxParent && ctxParent.namespaceURI === "http://www.w3.org/2000/svg");
        var nodes = __parseHtmlNodes(s, this.ownerDocument || doc, isSvg);
        if (!nodes.length) return;
        var frag = doc.createDocumentFragment();
        for (var i = 0; i < nodes.length; i++) __rawAppendChild(frag, nodes[i]);
        if (p === "beforebegin" && this.parentNode) this.parentNode.insertBefore(frag, this);
        else if (p === "afterbegin") this.insertBefore(frag, this.firstChild);
        else if (p === "beforeend") this.appendChild(frag);
        else if (p === "afterend" && this.parentNode) this.parentNode.insertBefore(frag, this.nextSibling);
    }
    getAttributeNames() { return __elAttrNames(this); }
    toggleAttribute(name,force) { if(force!==undefined){var b=!!force;if(b)this.setAttribute(name,"");else this.removeAttribute(name);return b;} if(this.hasAttribute(name)){this.removeAttribute(name);return false;} this.setAttribute(name,""); return true; }
    get assignedSlot() { return __findAssignedSlot(this); }
    animate(keyframes, options) {
        var effect = new __NativeKeyframeEffect(this, keyframes, options);
        var anim = new __NativeAnimation(effect, (this.ownerDocument && this.ownerDocument.timeline) || doc.timeline);
        if (options && typeof options === "object" && options.id !== undefined) anim.id = String(options.id);
        if (!this._animations) this._animations = [];
        this._animations.push(anim);
        anim.play();
        return anim;
    }
    getAnimations() {
        return this._animations ? this._animations.filter(function (a) { return a.playState !== "idle" && a.playState !== "finished"; }) : [];
    }
};

function __applyKeyframeStyles(target, keyframes) {
    if (!target || !target.style || !keyframes) return;
    var finalFrame = null;
    if (Array.isArray(keyframes)) {
        if (keyframes.length > 0) finalFrame = keyframes[keyframes.length - 1];
    } else if (typeof keyframes === "object") {
        finalFrame = {};
        for (var pk in keyframes) {
            if (pk === "offset" || pk === "easing" || pk === "composite") continue;
            var pv = keyframes[pk];
            finalFrame[pk] = Array.isArray(pv) ? pv[pv.length - 1] : pv;
        }
    }
    if (!finalFrame || typeof finalFrame !== "object") return;
    for (var prop in finalFrame) {
        if (prop === "offset" || prop === "easing" || prop === "composite") continue;
        var val = finalFrame[prop];
        if (val !== undefined && val !== null) {
            try { target.style[prop] = String(val); } catch (e) {}
        }
    }
}

function DocumentTimeline(options) {
    this.originTime = (options && Number(options.originTime)) || 0;
}
Object.defineProperty(DocumentTimeline.prototype, "currentTime", {
    configurable: true,
    get: function () { return (typeof performance !== "undefined" && performance.now ? performance.now() : Date.now()) - this.originTime; }
});

function KeyframeEffect(target, keyframes, options) {
    this.target = target || null;
    this._keyframes = keyframes || [];
    this.pseudoElement = (options && typeof options === "object" && options.pseudoElement) || null;
    this.composite = (options && typeof options === "object" && options.composite) || "replace";
    var dur = typeof options === "number" ? options : (options && typeof options === "object" && options.duration !== undefined ? options.duration : 0);
    this._timing = {
        delay: (options && typeof options === "object" && Number(options.delay)) || 0,
        endDelay: (options && typeof options === "object" && Number(options.endDelay)) || 0,
        fill: (options && typeof options === "object" && options.fill) || "none",
        iterationStart: (options && typeof options === "object" && Number(options.iterationStart)) || 0,
        iterations: (options && typeof options === "object" && options.iterations !== undefined) ? Number(options.iterations) : 1,
        duration: dur,
        direction: (options && typeof options === "object" && options.direction) || "normal",
        easing: (options && typeof options === "object" && options.easing) || "linear"
    };
}
KeyframeEffect.prototype.getKeyframes = function () { return Array.isArray(this._keyframes) ? this._keyframes.slice() : []; };
KeyframeEffect.prototype.setKeyframes = function (kf) { this._keyframes = kf || []; };
KeyframeEffect.prototype.getTiming = function () { return Object.assign({}, this._timing); };
KeyframeEffect.prototype.getComputedTiming = function () {
    var d = typeof this._timing.duration === "number" ? this._timing.duration : 0;
    return Object.assign({}, this._timing, { activeDuration: d * (isFinite(this._timing.iterations) ? this._timing.iterations : 1), endTime: this._timing.delay + d, localTime: d, progress: 1, currentIteration: 0 });
};
KeyframeEffect.prototype.updateTiming = function (t) { if (t && typeof t === "object") Object.assign(this._timing, t); };

function Animation(effect, timeline) {
    this.id = "";
    this.effect = effect || null;
    this.timeline = timeline || null;
    this.startTime = 0;
    this.currentTime = 0;
    this.playbackRate = 1;
    this.playState = "idle";
    this.replaceState = "active";
    this.pending = false;
    this.onfinish = null;
    this.oncancel = null;
    this.onremove = null;
    this._listeners = {};
    this._resolveFinished = null;
    var self = this;
    this.ready = Promise.resolve(this);
    this.finished = new Promise(function (res) { self._resolveFinished = res; });
}
Animation.prototype.addEventListener = function (type, fn) {
    if (typeof fn !== "function") return;
    __listenerId(fn);
    if (!this._listeners[type]) this._listeners[type] = [];
    var list = this._listeners[type];
    for (var i = 0; i < list.length; i++) if (__sameListener(list[i], fn)) return;
    list.push(fn);
};
Animation.prototype.removeEventListener = function (type, fn) {
    if (!fn) return;
    var list = this._listeners[type];
    if (!list) return;
    for (var i = 0; i < list.length; i++) {
        if (__sameListener(list[i], fn)) { list.splice(i, 1); return; }
    }
};
Animation.prototype.dispatchEvent = function (ev) {
    var list = (this._listeners[ev.type] || []).slice();
    for (var i = 0; i < list.length; i++) { try { list[i].call(this, ev); } catch (e) {} }
    return true;
};
Animation.prototype._emit = function (type) {
    var ev = { type: type, target: this, currentTarget: this, currentTime: this.currentTime, timelineTime: this.timeline ? this.timeline.currentTime : 0 };
    var prop = this["on" + type];
    if (typeof prop === "function") { try { prop.call(this, ev); } catch (e) {} }
    this.dispatchEvent(ev);
};
Animation.prototype.commitStyles = function () {
    if (this.effect) __applyKeyframeStyles(this.effect.target, this.effect._keyframes);
};
Animation.prototype.persist = function () { this.replaceState = "persisted"; };
Animation.prototype.updatePlaybackRate = function (r) { this.playbackRate = Number(r) || 1; };
Animation.prototype.finish = function () {
    if (this.playState === "finished") return;
    this.playState = "finished";
    if (this.effect) {
        var fill = this.effect._timing && this.effect._timing.fill;
        if (fill === "forwards" || fill === "both") {
            __applyKeyframeStyles(this.effect.target, this.effect._keyframes);
        }
        var d = this.effect._timing && typeof this.effect._timing.duration === "number" ? this.effect._timing.duration : 0;
        this.currentTime = d;
    }
    this._emit("finish");
    if (this._resolveFinished) {
        var fn = this._resolveFinished;
        this._resolveFinished = null;
        fn(this);
    }
};
Animation.prototype.play = function () {
    var self = this;
    this.playState = "running";
    if (this.effect && this.effect._timing && (this.effect._timing.fill === "forwards" || this.effect._timing.fill === "both")) {
        __applyKeyframeStyles(this.effect.target, this.effect._keyframes);
    }
    if (typeof __zippMicrotask === "function") {
        __zippMicrotask(function () { if (self.playState === "running") self.finish(); });
    } else {
        this.finish();
    }
};
Animation.prototype.pause = function () { this.playState = "paused"; };
Animation.prototype.reverse = function () { this.playbackRate = -this.playbackRate; this.play(); };
Animation.prototype.cancel = function () {
    if (this.playState === "idle") return;
    this.playState = "idle";
    this.startTime = null;
    this.currentTime = null;
    if (this._resolveFinished) {
        var fn = this._resolveFinished;
        this._resolveFinished = null;
        fn(this);
    }
    this._emit("cancel");
};

var __NativeDocumentTimeline = DocumentTimeline;
var __NativeKeyframeEffect = KeyframeEffect;
var __NativeAnimation = Animation;

var CharacterData = class CharacterData extends DOMNode {
    constructor(type, name, d) { super(type, name); this._d = String(d == null ? "" : d); }
    // `data`, `nodeValue` and `textContent` are one text, as in the DOM. They
    // were three properties, of which only `data` was drawn: React changes a
    // text node through `nodeValue` (a count going from 3 to 4), and nothing
    // on the screen, or read back through `textContent`, changed.
    get data() { return this._d; }
    set data(v) {
        v = v == null ? "" : String(v);
        if (v !== this._d) {
            var old = this._d;
            this._d = v;
            __markMut(this);
            if (__moCount) __moNotify(this, "characterData", null, old, null, null);
        }
    }
    get nodeValue() { return this._d; }
    set nodeValue(v) { this.data = v; }
    get textContent() { return this._d; }
    set textContent(v) { this.data = v; }
    get length() { return this._d.length; }
    get previousElementSibling() { var n = this.previousSibling; while (n && n.nodeType !== 1) n = n.previousSibling; return n || null; }
    get nextElementSibling() { var n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n || null; }
    before() { if (!this.parentNode) return; for (var i = 0; i < arguments.length; i++) { var n = arguments[i]; this.parentNode.insertBefore(n !== null && typeof n === "object" ? n : doc.createTextNode(String(n)), this); } }
    after() { if (!this.parentNode) return; var ref = this.nextSibling; for (var i = 0; i < arguments.length; i++) { var n = arguments[i]; n = n !== null && typeof n === "object" ? n : doc.createTextNode(String(n)); if (ref) this.parentNode.insertBefore(n, ref); else this.parentNode.appendChild(n); } }
    remove() { if (this.parentNode) this.parentNode.removeChild(this); }
    replaceWith() {
        var p = this.parentNode;
        if (!p) return;
        for (var i = 0; i < arguments.length; i++) {
            var n = arguments[i];
            p.insertBefore(n !== null && typeof n === "object" ? n : doc.createTextNode(String(n)), this);
        }
        p.removeChild(this);
    }
    substringData(offset, count) { return this._d.slice(offset, offset + count); }
    appendData(s) { this.data = this._d + String(s); }
    insertData(offset, s) { this.data = this._d.slice(0, offset) + String(s) + this._d.slice(offset); }
    deleteData(offset, count) { this.data = this._d.slice(0, offset) + this._d.slice(offset + count); }
    replaceData(offset, count, s) { this.data = this._d.slice(0, offset) + String(s) + this._d.slice(offset + count); }
};
var Text = class Text extends CharacterData {
    constructor(d) { super(3, "#text", d); }
    cloneNode() { var t = new Text(this.data); t._html = this._html; return t; }
    get wholeText() { return this._d; }
    get assignedSlot() { return __findAssignedSlot(this); }
    splitText(offset) {
        var tail = new Text(this._d.slice(offset));
        tail.ownerDocument = this.ownerDocument;
        this.data = this._d.slice(0, offset);
        if (this.parentNode) this.parentNode.insertBefore(tail, this.nextSibling);
        return tail;
    }
};
var CDATASection = class CDATASection extends Text {
    constructor(d) { super(d); this.nodeType = 4; this.nodeName = "#cdata-section"; }
    cloneNode() { return new CDATASection(this.data); }
};
// The shim has no HTML parser: `innerHTML` and `insertAdjacentHTML` keep their
// markup as a single text node that the serialisers emit verbatim, and the real
// parser turns it into elements downstream. The `_html` mark is what separates
// that from genuine text (`textContent`, `createTextNode`), which must be
// escaped -- without it, `<b>` set through innerHTML rendered as literal tags.
function __markupText(html) { var t = new Text(html); t._html = true; return t; }
var Comment = class Comment extends CharacterData {
    constructor(d) { super(8, "#comment", d); }
    cloneNode() { return new Comment(this.data); }
};
var ProcessingInstruction = class ProcessingInstruction extends CharacterData {
    constructor(target, d) { super(7, String(target || ""), d); this.target = String(target || ""); }
    cloneNode() { return new ProcessingInstruction(this.target, this.data); }
};
var DocumentType = class DocumentType extends DOMNode {
    constructor(name, publicId, systemId) {
        super(10, String(name || "html"));
        this.name = String(name || "html");
        this.publicId = String(publicId || "");
        this.systemId = String(systemId || "");
    }
    cloneNode() { return new DocumentType(this.name, this.publicId, this.systemId); }
};
var DocumentFragment = class DocumentFragment extends DOMNode {
    constructor() { super(11,"#document-fragment"); }
    // ParentNode, as an element has it: a fragment, and a shadow root, are
    // filled and searched the same way.
    get children() { return __asCollection(this.childNodes.filter(function(c){return c.nodeType===1;})); }
    get firstElementChild() { for(var i=0;i<this.childNodes.length;i++) if(this.childNodes[i].nodeType===1) return this.childNodes[i]; return null; }
    get lastElementChild() { for(var i=this.childNodes.length-1;i>=0;i--) if(this.childNodes[i].nodeType===1) return this.childNodes[i]; return null; }
    get childElementCount() { var n=0; for(var i=0;i<this.childNodes.length;i++) if(this.childNodes[i].nodeType===1) n++; return n; }
    append() { for(var i=0;i<arguments.length;i++){ var n=arguments[i]; this.appendChild(typeof n==="string"?doc.createTextNode(n):n); } }
    prepend() { var first=this.firstChild; for(var i=0;i<arguments.length;i++){ var n=arguments[i]; this.insertBefore(typeof n==="string"?doc.createTextNode(n):n, first); } }
    replaceChildren() { __clearChildren(this); for(var i=0;i<arguments.length;i++){ var n=arguments[i]; this.appendChild(typeof n==="string"?doc.createTextNode(n):n); } }
    querySelector(s) { return _qs(this,s,false); }
    querySelectorAll(s) { return _qs(this,s,true); }
    getElementById(id) { var r=null; (function w(n){for(var i=0;i<n.childNodes.length&&!r;i++){var c=n.childNodes[i]; if(c.nodeType===1&&c.id===id){r=c;return;} w(c);}})(this); return r; }
    cloneNode(deep) { return __rawCloneNode(this, !!deep); }
};

// `Node` is the base of the node hierarchy, which here is DOMNode — Element,
// Text, Comment and DocumentFragment all extend it. Exposing it as the class
// (with the nodeType constants as statics, where the DOM puts them) is what
// makes `x instanceof Node` work; defining Node as a bare object of constants
// makes that expression throw "Right-hand side of 'instanceof' is not
// callable", which is how React's scheduler used to die on the first microtask.
DOMNode.ELEMENT_NODE = 1;
DOMNode.ATTRIBUTE_NODE = 2;
DOMNode.TEXT_NODE = 3;
DOMNode.CDATA_SECTION_NODE = 4;
DOMNode.PROCESSING_INSTRUCTION_NODE = 7;
DOMNode.COMMENT_NODE = 8;
DOMNode.DOCUMENT_NODE = 9;
DOMNode.DOCUMENT_TYPE_NODE = 10;
DOMNode.DOCUMENT_FRAGMENT_NODE = 11;
DOMNode.DOCUMENT_POSITION_DISCONNECTED = 1;
DOMNode.DOCUMENT_POSITION_PRECEDING = 2;
DOMNode.DOCUMENT_POSITION_FOLLOWING = 4;
DOMNode.DOCUMENT_POSITION_CONTAINS = 8;
DOMNode.DOCUMENT_POSITION_CONTAINED_BY = 16;
DOMNode.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC = 32;
// On every node as well, as the DOM has them (monaco reads `n.TEXT_NODE`).
Object.keys(DOMNode).forEach(function (k) { if (/_NODE$|^DOCUMENT_POSITION_/.test(k)) DOMNode.prototype[k] = DOMNode[k]; });

// Event handler properties (`button.onclick = fn`): the handler is one of the
// node's listeners, as in a browser, and one that returns false prevents the
// default. They were plain properties nothing called -- and React, which asks
// `'oninput' in document` whether the input event exists, took this for a
// browser without one and ran old Internet Explorer's code (`attachEvent`)
// instead, so typing into a React form changed nothing.
var __globalEventHandlerTypes = ("abort animationend animationiteration animationstart auxclick beforeinput blur cancel canplay " +
 "canplaythrough change click close contextmenu copy cut dblclick drag dragend dragenter dragleave " +
 "dragover dragstart drop ended error focus focusin focusout fullscreenchange gotpointercapture input invalid keydown " +
 "keypress keyup load loadeddata loadedmetadata lostpointercapture mousedown mouseenter mouseleave mousemove mouseout " +
 "mouseover mouseup paste pause play playing pointercancel pointerdown pointerenter pointerleave pointerlockchange " +
 "pointerlockerror pointermove pointerout pointerover pointerup readystatechange reset resize scroll select " +
 "selectionchange selectstart submit timeupdate toggle touchcancel touchend touchmove touchstart " +
 "transitionend visibilitychange volumechange wheel").split(" ");
function __defineEventHandlers(proto) {
    for (var i = 0; i < __globalEventHandlerTypes.length; i++) {
        (function (type) {
            var key = "__on" + type;
            Object.defineProperty(proto, "on" + type, {
                configurable: true,
                enumerable: true,
                get: function () { var h = this[key]; return h ? h.fn : null; },
                set: function (fn) {
                    var old = this[key];
                    if (old) {
                        this.removeEventListener(type, old.listener);
                        this[key] = null;
                        if (this._onHandlers) delete this._onHandlers[type];
                    }
                    if (typeof fn !== "function") return;
                    var node = this;
                    var entry = { fn: fn, listener: function (ev) {
                        var r = entry.fn.call(node, ev);
                        if (r === false && ev && typeof ev.preventDefault === "function") ev.preventDefault();
                        return r;
                    } };
                    Object.defineProperty(this, key, { value: entry, writable: true, configurable: true, enumerable: false });
                    if (!this._onHandlers) this._onHandlers = Object.create(null);
                    this._onHandlers[type] = entry;
                    this.addEventListener(type, entry.listener);
                }
            });
        })(__globalEventHandlerTypes[i]);
    }
}
__defineEventHandlers(DOMNode.prototype);

// Element subclasses that libraries name in `instanceof` checks. They need to
// exist as CONSTRUCTORS even though nothing here ever constructs one: React
// DOM's focus tracking walks up through frames with
// `while (t instanceof e.HTMLIFrameElement)`, and an undefined right-hand side
// is a TypeError that kills the scheduler microtask, not a quiet `false`.
// Subclassing Element means these answer `false` for ordinary elements, which
// is the correct answer — this browser has no frames.
//
// Each element is an instance of its interface, as in a browser -- a button
// is an HTMLButtonElement, any HTML element an HTMLElement -- and HTMLElement
// is what a custom element extends. Before, every element was a bare Element
// and most interfaces did not exist, so `x instanceof HTMLButtonElement`
// threw (GitHub's behaviors script died on its first one).
var HTMLElement = class HTMLElement extends Element {
    constructor(tag, ns) {
        if (tag === undefined) {
            // `super()` from a custom element's constructor: upgrading an
            // element already made (that element, given the class), or
            // making a new one, named by the registry.
            var up = __ceUpgrading;
            if (up) {
                __ceUpgrading = null;
                Object.setPrototypeOf(up, new.target.prototype);
                return up;
            }
            var name = customElements.getName(new.target);
            if (!name) throw new TypeError("Failed to construct 'HTMLElement': Illegal constructor");
            super(name);
            this.ownerDocument = doc;
            __ceDefinitions.set(this, customElements._defs[name]);
        } else {
            super(tag, ns);
        }
    }
    get popover() {
        var v = this.getAttribute("popover");
        return v === null ? null : v === "manual" || v === "hint" ? v : "auto";
    }
    set popover(v) { if (v === null) this.removeAttribute("popover"); else this.setAttribute("popover", String(v)); }
    showPopover() { this._togglePopover(true); }
    hidePopover() { this._togglePopover(false); }
    togglePopover(force) { var open = force === undefined ? !this._popoverOpen : !!force; this._togglePopover(open); return open; }
    _togglePopover(open) {
        if (!!this._popoverOpen === open) return;
        this._popoverOpen = open;
        var ev = new Event("toggle");
        ev.oldState = open ? "closed" : "open"; ev.newState = open ? "open" : "closed";
        this.dispatchEvent(ev);
    }
};
// Per HTML Living Standard, GlobalEventHandlers (`onerror`, `onload`, `onclick`, ...)
// also live directly on `HTMLElement.prototype` (so `Object.getOwnPropertyDescriptor(
// HTMLElement.prototype, "onerror")` returns a real getter/setter descriptor).
__defineEventHandlers(HTMLElement.prototype);
var HTMLAnchorElement = class HTMLAnchorElement extends HTMLElement {};
var HTMLAreaElement = class HTMLAreaElement extends HTMLElement {};
var TimeRanges = class TimeRanges {
    constructor(ranges) { this._r = ranges || []; }
    get length() { return this._r.length; }
    start(i) {
        if (i < 0 || i >= this._r.length) throw new DOMException("Index out of range", "IndexSizeError");
        return this._r[i][0];
    }
    end(i) {
        if (i < 0 || i >= this._r.length) throw new DOMException("Index out of range", "IndexSizeError");
        return this._r[i][1];
    }
};
var MediaError = class MediaError {
    constructor(code, message) { this.code = code || 0; this.message = message || ""; }
};
MediaError.MEDIA_ERR_ABORTED = MediaError.prototype.MEDIA_ERR_ABORTED = 1;
MediaError.MEDIA_ERR_NETWORK = MediaError.prototype.MEDIA_ERR_NETWORK = 2;
MediaError.MEDIA_ERR_DECODE = MediaError.prototype.MEDIA_ERR_DECODE = 3;
MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED = MediaError.prototype.MEDIA_ERR_SRC_NOT_SUPPORTED = 4;

var TextTrackList = class TextTrackList extends EventTarget {
    constructor() { super(); this._tracks = []; }
    get length() { return this._tracks.length; }
    getTrackById(id) {
        for (var i = 0; i < this._tracks.length; i++) if (this._tracks[i].id === id) return this._tracks[i];
        return null;
    }
    [Symbol.iterator]() { return this._tracks[Symbol.iterator](); }
};
var TextTrack = class TextTrack extends EventTarget {
    constructor(kind, label, language) {
        super();
        this.kind = kind || "subtitles";
        this.label = label || "";
        this.language = language || "";
        this.id = "";
        this.mode = "disabled";
        this.cues = [];
        this.activeCues = [];
    }
    addCue(cue) { this.cues.push(cue); }
    removeCue(cue) { var i = this.cues.indexOf(cue); if (i >= 0) this.cues.splice(i, 1); }
};

function __mediaCanPlayType(type) {
    var raw = String(type || "").trim().toLowerCase();
    if (!raw) return "";
    var semi = raw.indexOf(";");
    var mime = (semi >= 0 ? raw.slice(0, semi) : raw).trim();
    var params = semi >= 0 ? raw.slice(semi + 1) : "";
    var codecsMatch = /codecs\s*=\s*(?:"([^"]*)"|'([^']*)'|([^;\s]+))/i.exec(params);
    var codecsStr = codecsMatch ? (codecsMatch[1] || codecsMatch[2] || codecsMatch[3] || "") : "";
    var codecs = codecsStr ? codecsStr.split(",").map(function (c) { return c.trim(); }).filter(Boolean) : [];
    var isMp4Video = mime === "video/mp4" || mime === "video/x-m4v" || mime === "video/quicktime";
    var isWebmVideo = mime === "video/webm";
    var isOggVideo = mime === "video/ogg";
    var isAudio = mime === "audio/mpeg" || mime === "audio/mp3" || mime === "audio/mp4" || mime === "audio/aac"
        || mime === "audio/x-m4a" || mime === "audio/m4a" || mime === "audio/ogg" || mime === "audio/wav"
        || mime === "audio/wave" || mime === "audio/x-wav" || mime === "audio/flac" || mime === "audio/x-flac"
        || mime === "audio/webm";
    if (!isMp4Video && !isWebmVideo && !isOggVideo && !isAudio) return "";
    if (!codecs.length) return "maybe";
    for (var i = 0; i < codecs.length; i++) {
        var c = codecs[i];
        var ok = false;
        if (isMp4Video) ok = /^(avc1|avc3|h264|mp4v|mp4a|aac|hev1|hvc1|av01|vp09)/i.test(c);
        else if (isWebmVideo) ok = /^(vp8|vp9|vp09|av01|vorbis|opus)/i.test(c);
        else if (isOggVideo) ok = /^(theora|vorbis|opus)/i.test(c);
        else if (isAudio) ok = /^(mp4a|aac|mp3|vorbis|opus|flac|pcm)/i.test(c);
        if (!ok) return "";
    }
    return isMp4Video || isAudio ? "probably" : "maybe";
}

var HTMLMediaElement = class HTMLMediaElement extends HTMLElement {
    get src() { return this.getAttribute("src") || ""; }
    set src(v) { this.setAttribute("src", String(v)); }
    get currentSrc() {
        var s = this.getAttribute("src");
        if (s) return s;
        var srcEl = this.querySelector ? this.querySelector("source[src]") : null;
        return srcEl ? (srcEl.getAttribute("src") || "") : "";
    }
    get srcObject() { return this._srcObject || null; }
    set srcObject(v) { this._srcObject = v || null; }
    get readyState() { return this._readyState || 0; }
    get networkState() { return this._networkState || 0; }
    get paused() { return this._paused !== undefined ? !!this._paused : true; }
    get ended() { return !!this._ended; }
    get seeking() { return !!this._seeking; }
    get error() { return this._mediaError || null; }
    get currentTime() { return this._currentTime || 0; }
    set currentTime(v) { this._currentTime = Math.max(0, Number(v) || 0); }
    get duration() { return this._duration !== undefined ? this._duration : NaN; }
    get volume() { return this._volume !== undefined ? this._volume : 1; }
    set volume(v) { var n = Number(v); if (!isNaN(n)) this._volume = Math.max(0, Math.min(1, n)); }
    get playbackRate() { return this._playbackRate !== undefined ? this._playbackRate : 1; }
    set playbackRate(v) { var n = Number(v); if (n > 0) this._playbackRate = n; }
    get defaultPlaybackRate() { return this._defaultPlaybackRate !== undefined ? this._defaultPlaybackRate : 1; }
    set defaultPlaybackRate(v) { var n = Number(v); if (n > 0) this._defaultPlaybackRate = n; }
    get preservesPitch() { return this._preservesPitch !== undefined ? !!this._preservesPitch : true; }
    set preservesPitch(v) { this._preservesPitch = !!v; }
    get disableRemotePlayback() { return !!this._disableRemotePlayback; }
    set disableRemotePlayback(v) { this._disableRemotePlayback = !!v; }
    get buffered() {
        var d = this.duration;
        return new TimeRanges(isFinite(d) && d > 0 && this.readyState >= 2 ? [[0, d]] : []);
    }
    get seekable() {
        var d = this.duration;
        return new TimeRanges(isFinite(d) && d > 0 ? [[0, d]] : []);
    }
    get played() {
        var t = this.currentTime;
        return new TimeRanges(t > 0 ? [[0, t]] : []);
    }
    get textTracks() { if (!this._textTracks) this._textTracks = new TextTrackList(); return this._textTracks; }
    get audioTracks() { if (!this._audioTracks) this._audioTracks = []; return this._audioTracks; }
    get videoTracks() { if (!this._videoTracks) this._videoTracks = []; return this._videoTracks; }
    addTextTrack(kind, label, language) {
        var tr = new TextTrack(kind, label, language);
        this.textTracks._tracks.push(tr);
        return tr;
    }
    canPlayType(type) { return __mediaCanPlayType(type); }
    load() {}
    play() { this._paused = false; return Promise.resolve(); }
    pause() { this._paused = true; }
    fastSeek(t) { this.currentTime = t; }
    setSinkId() { return Promise.resolve(); }
    setMediaKeys(keys) { this._mediaKeys = keys || null; return Promise.resolve(); }
    get mediaKeys() { return this._mediaKeys || null; }
};
HTMLMediaElement.HAVE_NOTHING = HTMLMediaElement.prototype.HAVE_NOTHING = 0;
HTMLMediaElement.HAVE_METADATA = HTMLMediaElement.prototype.HAVE_METADATA = 1;
HTMLMediaElement.HAVE_CURRENT_DATA = HTMLMediaElement.prototype.HAVE_CURRENT_DATA = 2;
HTMLMediaElement.HAVE_FUTURE_DATA = HTMLMediaElement.prototype.HAVE_FUTURE_DATA = 3;
HTMLMediaElement.HAVE_ENOUGH_DATA = HTMLMediaElement.prototype.HAVE_ENOUGH_DATA = 4;
HTMLMediaElement.NETWORK_EMPTY = HTMLMediaElement.prototype.NETWORK_EMPTY = 0;
HTMLMediaElement.NETWORK_IDLE = HTMLMediaElement.prototype.NETWORK_IDLE = 1;
HTMLMediaElement.NETWORK_LOADING = HTMLMediaElement.prototype.NETWORK_LOADING = 2;
HTMLMediaElement.NETWORK_NO_SOURCE = HTMLMediaElement.prototype.NETWORK_NO_SOURCE = 3;

var HTMLAudioElement = class HTMLAudioElement extends HTMLMediaElement {
    _ensureAudio() {
        if (!globalThis.__zippWebAudioLoaded && typeof globalThis.__zippLoadShim === "function") {
            globalThis.__zippWebAudioLoaded = true;
            globalThis.__zippLoadShim("webaudio");
        }
    }
    play() {
        var prev = HTMLAudioElement.prototype.play;
        this._ensureAudio();
        if (HTMLAudioElement.prototype.play !== prev) return this.play();
        return super.play();
    }
    pause() {
        var prev = HTMLAudioElement.prototype.pause;
        this._ensureAudio();
        if (HTMLAudioElement.prototype.pause !== prev) return this.pause();
        return super.pause();
    }
    load() {
        var prev = HTMLAudioElement.prototype.load;
        this._ensureAudio();
        if (HTMLAudioElement.prototype.load !== prev) return this.load();
        return super.load();
    }
    get src() {
        var prev = Object.getOwnPropertyDescriptor(HTMLAudioElement.prototype, "src");
        this._ensureAudio();
        var next = Object.getOwnPropertyDescriptor(HTMLAudioElement.prototype, "src");
        if (next && next.get && (!prev || next.get !== prev.get)) return next.get.call(this);
        return super.src;
    }
    set src(v) {
        var prev = Object.getOwnPropertyDescriptor(HTMLAudioElement.prototype, "src");
        this._ensureAudio();
        var next = Object.getOwnPropertyDescriptor(HTMLAudioElement.prototype, "src");
        if (next && next.set && (!prev || next.set !== prev.set)) { next.set.call(this, v); return; }
        super.src = v;
    }
};
var HTMLVideoElement = class HTMLVideoElement extends HTMLMediaElement {
    get videoWidth() { return this._videoWidth || 0; }
    get videoHeight() { return this._videoHeight || 0; }
    getVideoPlaybackQuality() {
        return {
            creationTime: typeof performance !== "undefined" ? performance.now() : 0,
            droppedVideoFrames: 0,
            totalVideoFrames: 0,
            corruptedVideoFrames: 0
        };
    }
    requestVideoFrameCallback(cb) {
        if (typeof cb !== "function") return 0;
        var self = this;
        return requestAnimationFrame(function (now) {
            cb(now, {
                presentationTime: now,
                expectedDisplayTime: now + 16.67,
                width: self.videoWidth || 0,
                height: self.videoHeight || 0,
                mediaTime: self.currentTime || 0,
                presentedFrames: 0,
                processingDuration: 0
            });
        });
    }
    cancelVideoFrameCallback(id) { cancelAnimationFrame(id); }
};
var HTMLBRElement = class HTMLBRElement extends HTMLElement {};
var HTMLBaseElement = class HTMLBaseElement extends HTMLElement {};
var HTMLBodyElement = class HTMLBodyElement extends HTMLElement {};
var HTMLButtonElement = class HTMLButtonElement extends HTMLElement {};
var HTMLCanvasElement = class HTMLCanvasElement extends HTMLElement {};
var HTMLDListElement = class HTMLDListElement extends HTMLElement {};
var HTMLDataElement = class HTMLDataElement extends HTMLElement {};
var HTMLDataListElement = class HTMLDataListElement extends HTMLElement {};
var HTMLDetailsElement = class HTMLDetailsElement extends HTMLElement {};
var HTMLDivElement = class HTMLDivElement extends HTMLElement {};
var HTMLEmbedElement = class HTMLEmbedElement extends HTMLElement {};
var HTMLFieldSetElement = class HTMLFieldSetElement extends HTMLElement {};
var HTMLHRElement = class HTMLHRElement extends HTMLElement {};
var HTMLHeadElement = class HTMLHeadElement extends HTMLElement {};
var HTMLHeadingElement = class HTMLHeadingElement extends HTMLElement {};
var HTMLHtmlElement = class HTMLHtmlElement extends HTMLElement {};
function __zippPostEncode(data) {
    try {
        var c = (typeof window !== "undefined" && window.__zippClone) || (typeof globalThis !== "undefined" && globalThis.__zippClone);
        // Use self-contained JSON encoding (fastBin = false) so cross-scope/cross-origin
        // postMessage never depends on sender-scoped host blobs or leaks blobs on drop.
        if (c && typeof c.encode === "function") return "z:" + c.encode(data, false);
    } catch (e) {}
    try { return "j:" + JSON.stringify(data === undefined ? null : data); } catch (e2) { return "j:null"; }
}
function __zippPostDecode(raw) {
    if (typeof raw !== "string") return raw;
    if (raw.indexOf("z:") === 0) {
        try {
            var c = (typeof window !== "undefined" && window.__zippClone) || (typeof globalThis !== "undefined" && globalThis.__zippClone);
            if (c && typeof c.decode === "function") return c.decode(raw.slice(2));
        } catch (e) {}
    }
    var body = raw.indexOf("j:") === 0 ? raw.slice(2) : raw;
    try { return JSON.parse(body); } catch (e2) { return body; }
}
function __zippNormalizeTargetOrigin(arg) {
    if (arg && typeof arg === "object") {
        if (arg.targetOrigin == null) return "/";
        return String(arg.targetOrigin);
    }
    if (arg == null) return "*";
    return String(arg);
}
function __zippOriginMatchesSelf(targetOrigin) {
    var t = String(targetOrigin == null ? "*" : targetOrigin).trim();
    if (t === "*" || t === "/") return true;
    if (typeof loc === "undefined" || loc.origin === "null") return false;
    if (t === loc.origin) return true;
    try { return new URL(t).origin === loc.origin; } catch (e) { return false; }
}
function __zippMakeRemoteWindowProxy(targetKey) {
    var proxy = {
        get closed() { return false; },
        get length() { return 0; },
        postMessage: function (data, targetOrigin) {
            var origin = __zippNormalizeTargetOrigin(targetOrigin);
            if (typeof __zippHostCall === "function") {
                try {
                    __zippHostCall("frame_post_message", targetKey, origin, __zippPostEncode(data), "1");
                } catch (e) {}
            }
        },
        focus: function () {},
        blur: function () {},
        close: function () {}
    };
    proxy.window = proxy;
    proxy.self = proxy;
    proxy.frames = proxy;
    proxy.parent = proxy;
    proxy.top = proxy;
    return proxy;
}
var HTMLIFrameElement = class HTMLIFrameElement extends HTMLElement {
    setAttribute(name, value) {
        var k = String(name).toLowerCase();
        var prev = (k === "src" || k === "srcdoc") ? this.getAttribute(k) : null;
        super.setAttribute(name, value);
        if ((k === "src" || k === "srcdoc") && prev !== String(value)) {
            this._contentWindow = null;
            this._contentDocument = null;
        }
    }
    removeAttribute(name) {
        super.removeAttribute(name);
        var k = String(name).toLowerCase();
        if (k === "src" || k === "srcdoc") {
            this._contentWindow = null;
            this._contentDocument = null;
        }
    }
    _isBlankOrLocal() {
        var src = (this.getAttribute("src") || "").trim();
        var srcdoc = this.getAttribute("srcdoc");
        return !src || src === "about:blank" || src.toLowerCase().indexOf("javascript:") === 0 || srcdoc !== null;
    }
    _expectsSubdoc() {
        var src = (this.getAttribute("src") || "").trim();
        var srcdoc = this.getAttribute("srcdoc");
        if (srcdoc !== null) return true;
        return !!src && src !== "about:blank" && src.toLowerCase().indexOf("javascript:") !== 0;
    }
    _ensureContentWindow() {
        if (!this.isConnected) return null;
        var self = this;
        var isLocal = this._isBlankOrLocal();
        if (this._contentWindow && this._contentWindowLocal !== isLocal) {
            this._contentWindow = null;
            this._contentDocument = null;
        }
        if (isLocal && !this._contentDocument && typeof __createDetachedDocument === "function") {
            var d = __createDetachedDocument("text/html", true);
            var srcdoc = this.getAttribute("srcdoc");
            if (srcdoc) {
                try { d.body.innerHTML = String(srcdoc); } catch (e) {}
            }
            this._contentDocument = d;
        }
        if (!this._contentWindow) {
            var frameWin = isLocal ? Object.create(window) : {};
            var frameListeners = Object.create(null);
            try {
                if (isLocal) {
                    Object.defineProperty(frameWin, "onmessage", { value: null, writable: true, configurable: true, enumerable: true });
                    Object.defineProperty(frameWin, "addEventListener", {
                        value: function (type, fn, opts) {
                            if (!fn) return;
                            type = String(type);
                            var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
                            var once = !!(opts && typeof opts === "object" && opts.once);
                            var sig = opts && typeof opts === "object" ? opts.signal : null;
                            if (sig && sig.aborted) return;
                            __listenerId(fn);
                            var list = frameListeners[type] || (frameListeners[type] = []);
                            for (var i = 0; i < list.length; i++) {
                                if (__sameListener(list[i].fn, fn) && list[i].cap === cap) return;
                            }
                            list.push({ fn: fn, cap: cap, once: once });
                            if (sig && typeof sig.addEventListener === "function") {
                                sig.addEventListener("abort", function () { frameWin.removeEventListener(type, fn, cap); }, { once: true });
                            }
                        },
                        configurable: true, enumerable: true
                    });
                    Object.defineProperty(frameWin, "removeEventListener", {
                        value: function (type, fn, opts) {
                            if (!fn) return;
                            type = String(type);
                            var list = frameListeners[type];
                            if (!list) return;
                            var cap = typeof opts === "boolean" ? opts : !!(opts && opts.capture);
                            frameListeners[type] = list.filter(function (e) { return !(__sameListener(e.fn, fn) && e.cap === cap); });
                        },
                        configurable: true, enumerable: true
                    });
                    Object.defineProperty(frameWin, "dispatchEvent", {
                        value: function (ev) {
                            if (!ev || !ev.type) return true;
                            if (!ev.target) ev.target = frameWin;
                            ev.currentTarget = frameWin;
                            var onProp = frameWin["on" + ev.type];
                            if (typeof onProp === "function") {
                                try { onProp.call(frameWin, ev); } catch (e) {}
                            }
                            var raw = frameListeners[ev.type];
                            if (raw && raw.length) {
                                var snap = raw.slice();
                                for (var i = 0; i < snap.length; i++) {
                                    if (ev._immStopped) break;
                                    var ent = snap[i];
                                    if (ent.once) {
                                        var idx = raw.indexOf(ent);
                                        if (idx >= 0) raw.splice(idx, 1);
                                    }
                                    try {
                                        if (typeof ent.fn === "function") ent.fn.call(frameWin, ev);
                                        else if (ent.fn && typeof ent.fn.handleEvent === "function") ent.fn.handleEvent(ev);
                                    } catch (e) {}
                                }
                            }
                            return !ev.defaultPrevented;
                        },
                        configurable: true, enumerable: true
                    });
                }
                Object.defineProperty(frameWin, "document", {
                    get: function () { return self.contentDocument; },
                    configurable: true, enumerable: true
                });
                Object.defineProperty(frameWin, "closed", {
                    get: function () { return !self.isConnected; },
                    configurable: true, enumerable: true
                });
                Object.defineProperty(frameWin, "parent", {
                    get: function () { return window; },
                    configurable: true, enumerable: true
                });
                Object.defineProperty(frameWin, "top", {
                    get: function () { return window.top || window; },
                    configurable: true, enumerable: true
                });
                Object.defineProperty(frameWin, "frameElement", {
                    get: function () { return self._isBlankOrLocal() ? self : null; },
                    configurable: true, enumerable: true
                });
                Object.defineProperty(frameWin, "self", { value: frameWin, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "window", { value: frameWin, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "frames", { value: frameWin, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "length", { value: 0, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "focus", { value: function () {}, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "blur", { value: function () {}, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "close", { value: function () {}, configurable: true, enumerable: true });
                Object.defineProperty(frameWin, "postMessage", {
                    value: function (data, targetOrigin) {
                        var origin = __zippNormalizeTargetOrigin(targetOrigin);
                        var expect = self._expectsSubdoc() ? "1" : "0";
                        var encoded = __zippPostEncode(data);
                        if (typeof __zippHostCall === "function") {
                            try {
                                var handled = __zippHostCall(
                                    "frame_post_message",
                                    "child:" + String(self.__zid),
                                    origin,
                                    encoded,
                                    expect
                                );
                                if (handled === "1") return;
                            } catch (e) {}
                        }
                        if (!self._isBlankOrLocal()) return;
                        if (!__zippOriginMatchesSelf(origin)) return;
                        var cloned = __zippPostDecode(encoded);
                        setTimeout(function () {
                            var ev = new MessageEvent("message", { data: cloned, origin: loc.origin, source: window });
                            if (typeof frameWin.dispatchEvent === "function") {
                                frameWin.dispatchEvent(ev);
                            }
                        }, 0);
                    },
                    configurable: true, enumerable: true
                });
            } catch (e) {}
            this._contentWindow = frameWin;
            this._contentWindowLocal = isLocal;
        }
        if (this._contentDocument && !this._contentDocument.defaultView) {
            this._contentDocument.defaultView = this._contentWindow;
        }
        return this._contentWindow;
    }
    get contentDocument() {
        if (!this.isConnected || !this._isBlankOrLocal()) return null;
        this._ensureContentWindow();
        return this._contentDocument || null;
    }
    get contentWindow() { return this._ensureContentWindow(); }
};
var HTMLImageElement = class HTMLImageElement extends HTMLElement {};
var HTMLInputElement = class HTMLInputElement extends HTMLElement {};
var HTMLLIElement = class HTMLLIElement extends HTMLElement {};
var HTMLLabelElement = class HTMLLabelElement extends HTMLElement {};
var HTMLLegendElement = class HTMLLegendElement extends HTMLElement {};
var HTMLLinkElement = class HTMLLinkElement extends HTMLElement {};
var HTMLMapElement = class HTMLMapElement extends HTMLElement {};
var HTMLMenuElement = class HTMLMenuElement extends HTMLElement {};
var HTMLMetaElement = class HTMLMetaElement extends HTMLElement {};
var HTMLMeterElement = class HTMLMeterElement extends HTMLElement {};
var HTMLModElement = class HTMLModElement extends HTMLElement {};
var HTMLOListElement = class HTMLOListElement extends HTMLElement {};
var HTMLObjectElement = class HTMLObjectElement extends HTMLElement {};
var HTMLOptGroupElement = class HTMLOptGroupElement extends HTMLElement {};
var HTMLOptionElement = class HTMLOptionElement extends HTMLElement {};
var HTMLOutputElement = class HTMLOutputElement extends HTMLElement {};
var HTMLParagraphElement = class HTMLParagraphElement extends HTMLElement {};
var HTMLPictureElement = class HTMLPictureElement extends HTMLElement {};
var HTMLPreElement = class HTMLPreElement extends HTMLElement {};
var HTMLProgressElement = class HTMLProgressElement extends HTMLElement {};
var HTMLQuoteElement = class HTMLQuoteElement extends HTMLElement {};
var HTMLScriptElement = class HTMLScriptElement extends HTMLElement {
    static supports(type) {
        var t = String(type);
        return t === "classic" || t === "module" || t === "importmap";
    }
};
var HTMLSelectElement = class HTMLSelectElement extends HTMLElement {
    add(element, before) {
        if (!element) return;
        if (before == null) {
            this.appendChild(element);
            return;
        }
        if (typeof before === "number") {
            var opts = this.options;
            var ref = (before >= 0 && before < opts.length) ? opts[before] : null;
            if (ref && ref.parentNode) {
                ref.parentNode.insertBefore(element, ref);
            } else {
                this.appendChild(element);
            }
            return;
        }
        if (before.parentNode === this) {
            this.insertBefore(element, before);
        } else if (before.parentNode && this.contains(before)) {
            before.parentNode.insertBefore(element, before);
        } else {
            this.appendChild(element);
        }
    }
    remove(index) {
        if (arguments.length === 0) {
            return super.remove();
        }
        var i = Number(index);
        var opts = this.options;
        if (i >= 0 && i < opts.length && opts[i].parentNode) {
            opts[i].parentNode.removeChild(opts[i]);
        }
    }
    item(index) {
        var opts = this.options;
        var i = Number(index);
        return (i >= 0 && i < opts.length) ? opts[i] : null;
    }
    namedItem(name) {
        var opts = this.options;
        var s = String(name);
        for (var i = 0; i < opts.length; i++) {
            if (opts[i].id === s || opts[i].getAttribute("name") === s) return opts[i];
        }
        return null;
    }
    get length() { return this.options.length; }
    set length(n) {
        n = Math.max(0, Number(n) || 0);
        var opts = this.options;
        while (opts.length > n) {
            var last = opts[opts.length - 1];
            if (last && last.parentNode) last.parentNode.removeChild(last);
            else break;
            opts = this.options;
        }
    }
};
function __findAssignedSlot(node) {
    if (!node || (node.nodeType !== 1 && node.nodeType !== 3)) return null;
    var p = node._parentNode;
    if (!p || !p._shadowRoot || p._shadowRoot.mode !== "open") return null;
    var want = node.nodeType === 1 ? (node.getAttribute("slot") || "") : "";
    var slots = p._shadowRoot.querySelectorAll ? p._shadowRoot.querySelectorAll("slot") : [];
    for (var i = 0; i < slots.length; i++) {
        if ((slots[i].getAttribute("name") || "") === want) return slots[i];
    }
    return null;
}
function __maybeScheduleSlotChange(host) {
    if (!host || !host._shadowRoot || host._slotChangeQueued) return;
    host._slotChangeQueued = true;
    __zippMicrotask(function () {
        host._slotChangeQueued = false;
        if (!host._shadowRoot || !host._shadowRoot.querySelectorAll) return;
        var slots = host._shadowRoot.querySelectorAll("slot");
        for (var i = 0; i < slots.length; i++) {
            try { slots[i].dispatchEvent(new Event("slotchange", { bubbles: true, composed: false })); } catch (e) { if (__isHostLimitErr(e)) throw e; }
        }
    });
}
var HTMLSlotElement = class HTMLSlotElement extends HTMLElement {
    get name() { return this.getAttribute("name") || ""; }
    set name(v) { this.setAttribute("name", String(v)); }
    assignedNodes(opts) {
        var root = this.getRootNode ? this.getRootNode() : null;
        var host = root && root.host;
        var slotName = this.name;
        var out = [];
        if (host && host.childNodes) {
            for (var i = 0; i < host.childNodes.length; i++) {
                var c = host.childNodes[i];
                if (c.nodeType !== 1 && c.nodeType !== 3) continue;
                var target = c.nodeType === 1 ? (c.getAttribute("slot") || "") : "";
                if (target === slotName) out.push(c);
            }
        }
        if (!out.length && opts && opts.flatten) {
            for (var j = 0; j < this.childNodes.length; j++) out.push(this.childNodes[j]);
        }
        return out;
    }
    assignedElements(opts) {
        return this.assignedNodes(opts).filter(function (n) { return n.nodeType === 1; });
    }
};
var HTMLSourceElement = class HTMLSourceElement extends HTMLElement {};
var HTMLSpanElement = class HTMLSpanElement extends HTMLElement {};
var HTMLStyleElement = class HTMLStyleElement extends HTMLElement {};
var HTMLTableCaptionElement = class HTMLTableCaptionElement extends HTMLElement {};
var HTMLTableCellElement = class HTMLTableCellElement extends HTMLElement {};
var HTMLTableColElement = class HTMLTableColElement extends HTMLElement {};
var HTMLTableElement = class HTMLTableElement extends HTMLElement {};
var HTMLTableRowElement = class HTMLTableRowElement extends HTMLElement {};
var HTMLTableSectionElement = class HTMLTableSectionElement extends HTMLElement {};
var HTMLTemplateElement = class HTMLTemplateElement extends HTMLElement {};
var HTMLTextAreaElement = class HTMLTextAreaElement extends HTMLElement {};
var HTMLTimeElement = class HTMLTimeElement extends HTMLElement {};
var HTMLTitleElement = class HTMLTitleElement extends HTMLElement {};
var HTMLTrackElement = class HTMLTrackElement extends HTMLElement {};
var HTMLUListElement = class HTMLUListElement extends HTMLElement {};
var HTMLUnknownElement = class HTMLUnknownElement extends HTMLElement {};
var HTMLDialogElement = class HTMLDialogElement extends HTMLElement {
    get open() { return this.hasAttribute("open"); }
    set open(v) { if (v) this.setAttribute("open", ""); else { this._isModal = false; this.removeAttribute("open"); } }
    get returnValue() { return this._returnValue !== undefined ? this._returnValue : ""; }
    set returnValue(v) { this._returnValue = String(v == null ? "" : v); }
    show() { this._isModal = false; this.open = true; }
    showModal() { this._isModal = true; this.open = true; }
    close(value) {
        if (!this.open) return;
        if (value !== undefined) this._returnValue = String(value);
        this._isModal = false;
        this.open = false;
        this.dispatchEvent(new Event("close"));
    }
    requestClose(value) {
        var ev = new Event("cancel", { cancelable: true });
        this.dispatchEvent(ev);
        if (!ev.defaultPrevented) this.close(value);
    }
};
function __isFormControlDisabled(el) {
    if (!el || el.nodeType !== 1) return false;
    if (el.disabled || (el.hasAttribute && el.hasAttribute("disabled"))) return true;
    var prev = el, p = el.parentNode;
    while (p && p.nodeType === 1) {
        if (p.localName === "fieldset" && (p.disabled || (p.hasAttribute && p.hasAttribute("disabled")))) {
            var firstLegend = null;
            for (var i = 0; i < p.childNodes.length; i++) {
                if (p.childNodes[i].nodeType === 1 && p.childNodes[i].localName === "legend") {
                    firstLegend = p.childNodes[i];
                    break;
                }
            }
            if (firstLegend !== prev) return true;
        }
        prev = p;
        p = p.parentNode;
    }
    return false;
}
function __hasDatalistAncestor(el) {
    for (var p = el && el.parentNode; p && p.nodeType === 1; p = p.parentNode) {
        if (p.localName === "datalist") return true;
    }
    return false;
}
function __collectFormControls(form) {
    var out = [];
    var seen = new Set();
    var formId = form && form.getAttribute ? form.getAttribute("id") : "";
    function visit(node) {
        if (!node || !node._childNodes) return;
        for (var i = 0; i < node._childNodes.length; i++) {
            var c = node._childNodes[i];
            if (!c || c.nodeType !== 1) continue;
            var tag = c.localName;
            if (tag === "input" || tag === "select" || tag === "textarea" || tag === "button" || tag === "fieldset" || tag === "output" || tag === "object") {
                var explicitForm = c.getAttribute("form");
                var belongs = explicitForm !== null ? (formId !== "" && explicitForm === formId) : (c.form === form);
                if (belongs && !seen.has(c)) {
                    seen.add(c);
                    out.push(c);
                }
            }
            visit(c);
        }
    }
    var root = formId && form.isConnected ? (doc.documentElement || form) : form;
    visit(root);
    // Support named property lookup (`form.elements.email` / `form.elements["email"]`)
    out.namedItem = function(name) {
        var matches = [];
        for (var i = 0; i < out.length; i++) {
            if (out[i].id === name || out[i].getAttribute("name") === name) matches.push(out[i]);
        }
        if (matches.length === 0) return null;
        return matches.length === 1 ? matches[0] : matches;
    };
    for (var i = 0; i < out.length; i++) {
        var nm = out[i].getAttribute("name") || out[i].id;
        if (nm && !(nm in out)) out[nm] = out.namedItem(nm);
    }
    return out;
}
function __zippSubmitForm(form, submitter) {
    var action = (submitter && typeof submitter.getAttribute === "function" && submitter.getAttribute("formaction"))
        || form.getAttribute("action") || "";
    var method = String((submitter && typeof submitter.getAttribute === "function" && submitter.getAttribute("formmethod"))
        || form.getAttribute("method") || "get").toLowerCase();
    if (method === "dialog") {
        var dlg = form.closest ? form.closest("dialog") : null;
        if (dlg && typeof dlg.close === "function") {
            var rv = (submitter && submitter.value !== undefined) ? submitter.value : undefined;
            dlg.close(rv);
        }
        return;
    }
    var enctype = String((submitter && typeof submitter.getAttribute === "function" && submitter.getAttribute("formenctype"))
        || form.getAttribute("enctype") || "application/x-www-form-urlencoded").toLowerCase();
    var target;
    try { target = new URL(action || location.href, __baseURI()); } catch (e) { return; }
    if (target.protocol !== "http:" && target.protocol !== "https:" && target.protocol !== "file:") return;
    var pairs = [];
    var els = form.elements;
    for (var i = 0; i < els.length; i++) {
        var el = els[i];
        if (!el || __isFormControlDisabled(el) || __hasDatalistAncestor(el)) continue;
        var name = el.getAttribute("name");
        if (!name) continue;
        var tag = el.localName;
        if (tag === "fieldset" || tag === "object" || tag === "output") continue;
        var t = (el.getAttribute("type") || "").toLowerCase();
        if (tag === "button" || (tag === "input" && (t === "submit" || t === "button" || t === "reset" || t === "image"))) {
            if (el !== submitter) continue;
            if (tag === "input" && t === "image") {
                pairs.push([name + ".x", "0"]);
                pairs.push([name + ".y", "0"]);
            } else {
                pairs.push([name, el.value != null ? String(el.value) : ""]);
            }
            continue;
        }
        if (tag === "input" && (t === "checkbox" || t === "radio")) {
            if (!el.checked) continue;
            pairs.push([name, el.getAttribute("value") !== null ? String(el.getAttribute("value")) : "on"]);
            continue;
        }
        if (tag === "select") {
            var opts = el.selectedOptions || [];
            for (var oi = 0; oi < opts.length; oi++) {
                var o = opts[oi];
                if (!o.disabled && !(o.parentNode && o.parentNode.localName === "optgroup" && o.parentNode.disabled)) {
                    pairs.push([name, String(o.value || "")]);
                }
            }
            continue;
        }
        pairs.push([name, el.value != null ? String(el.value) : (el.getAttribute("value") || "")]);
    }
    if (method === "post") {
        try {
            __zippHostCall("submit_form", target.href, "POST", enctype, JSON.stringify(pairs));
        } catch (e) {}
    } else {
        var sp = new URLSearchParams();
        for (var pi = 0; pi < pairs.length; pi++) sp.append(pairs[pi][0], pairs[pi][1]);
        target.search = sp.toString();
        location.assign(target.href);
    }
}
var HTMLFormElement = class HTMLFormElement extends HTMLElement {
    requestSubmit(submitter) {
        if (submitter != null) {
            var st = submitter.localName;
            var it = (submitter.getAttribute && submitter.getAttribute("type") || "").toLowerCase();
            var isSubBtn = (st === "button" && it !== "button" && it !== "reset")
                || (st === "input" && (it === "submit" || it === "image"));
            if (!isSubBtn) throw new TypeError("Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button.");
            if (submitter.form !== this) throw new DOMException("The specified element is not owned by this form element.", "NotFoundError");
        }
        var noVal = this.hasAttribute("novalidate") || (submitter && submitter.hasAttribute && submitter.hasAttribute("formnovalidate"));
        if (!noVal && !this.reportValidity()) return;
        var ev = new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter: submitter || null });
        this.dispatchEvent(ev);
        if (!ev.defaultPrevented) __zippSubmitForm(this, submitter || null);
    }
    submit() { __zippSubmitForm(this, null); }
    reset() {
        var ev = new Event("reset", { bubbles: true, cancelable: true });
        this.dispatchEvent(ev);
        if (ev.defaultPrevented) return;
        var els = this.elements;
        for (var i = 0; i < els.length; i++) {
            var el = els[i];
            if (el.localName === "input") {
                var t = (el.getAttribute("type") || "text").toLowerCase();
                if (t === "checkbox" || t === "radio") {
                    el._checked = el.hasAttribute("checked");
                } else {
                    el._value = undefined;
                }
                __markMut(el);
            } else if (el.localName === "textarea") {
                el._value = undefined;
                __markMut(el);
            } else if (el.localName === "select") {
                var opts = el.options || [];
                el._noChoice = false;
                for (var oi = 0; oi < opts.length; oi++) opts[oi]._sel = undefined;
                __markMut(el);
            }
        }
    }
    checkValidity() {
        var els = this.elements;
        var ok = true;
        for (var i = 0; i < els.length; i++) {
            if (typeof els[i].checkValidity === "function" && !els[i].checkValidity()) ok = false;
        }
        return ok;
    }
    reportValidity() { return this.checkValidity(); }
    get elements() { return __collectFormControls(this); }
    get length() { return this.elements.length; }
};
var SVGElement = class SVGElement extends Element {};
// The interface each HTML tag's element has; any other is an HTMLElement.
// The shim's own, for the elements it makes: a page may replace the global
// `HTMLElement` (GitHub's custom-element adapter does).
var __HTMLElementClass = HTMLElement;
__reflectLater();
var __htmlInterfaces = { a: HTMLAnchorElement, area: HTMLAreaElement, audio: HTMLAudioElement, video: HTMLVideoElement, br: HTMLBRElement, base: HTMLBaseElement, body: HTMLBodyElement, button: HTMLButtonElement, canvas: HTMLCanvasElement, dl: HTMLDListElement, data: HTMLDataElement, datalist: HTMLDataListElement, details: HTMLDetailsElement, div: HTMLDivElement, embed: HTMLEmbedElement, fieldset: HTMLFieldSetElement, hr: HTMLHRElement, head: HTMLHeadElement, h1: HTMLHeadingElement, h2: HTMLHeadingElement, h3: HTMLHeadingElement, h4: HTMLHeadingElement, h5: HTMLHeadingElement, h6: HTMLHeadingElement, html: HTMLHtmlElement, iframe: HTMLIFrameElement, img: HTMLImageElement, input: HTMLInputElement, li: HTMLLIElement, label: HTMLLabelElement, legend: HTMLLegendElement, link: HTMLLinkElement, map: HTMLMapElement, menu: HTMLMenuElement, meta: HTMLMetaElement, meter: HTMLMeterElement, ins: HTMLModElement, del: HTMLModElement, ol: HTMLOListElement, object: HTMLObjectElement, optgroup: HTMLOptGroupElement, option: HTMLOptionElement, output: HTMLOutputElement, p: HTMLParagraphElement, picture: HTMLPictureElement, pre: HTMLPreElement, listing: HTMLPreElement, xmp: HTMLPreElement, progress: HTMLProgressElement, q: HTMLQuoteElement, blockquote: HTMLQuoteElement, script: HTMLScriptElement, select: HTMLSelectElement, slot: HTMLSlotElement, source: HTMLSourceElement, span: HTMLSpanElement, style: HTMLStyleElement, caption: HTMLTableCaptionElement, td: HTMLTableCellElement, th: HTMLTableCellElement, col: HTMLTableColElement, colgroup: HTMLTableColElement, table: HTMLTableElement, tr: HTMLTableRowElement, thead: HTMLTableSectionElement, tbody: HTMLTableSectionElement, tfoot: HTMLTableSectionElement, template: HTMLTemplateElement, textarea: HTMLTextAreaElement, time: HTMLTimeElement, title: HTMLTitleElement, track: HTMLTrackElement, ul: HTMLUListElement, dialog: HTMLDialogElement, form: HTMLFormElement };

// --- Links, shadow roots, element internals, templates, fonts ---
//
// `a.href` and `form.action` read as absolute URLs, resolved against the
// document's base, as in a browser (GitHub hands a `<link>`'s `href` to
// `new URL`), and a link's parts -- `a.pathname`, `a.search`... -- are its
// URL's. (`src` stays as written: see webgl_shim.js.)
function __baseURI(ownerDoc) {
    var d = ownerDoc || doc;
    var base = null, head = d.head;
    for (var i = 0; head && i < head.childNodes.length; i++) {
        var c = head.childNodes[i];
        if (c.localName === "base" && c.getAttribute("href") !== null) { base = c.getAttribute("href"); break; }
    }
    var fallback = d === doc ? location.href : (d._url || "about:blank");
    if (base === null) return fallback;
    try { return new URL(base, fallback).href; } catch (e) { return fallback; }
}
Object.defineProperty(DOMNode.prototype, "baseURI", { configurable: true, get: function () { return __baseURI(this.nodeType === 9 ? this : this.ownerDocument); } });
function __absoluteAttr(el, attr) {
    var v = el.getAttribute(attr);
    if (v === null) return "";
    try { return new URL(v, __baseURI(el.ownerDocument)).href; } catch (e) { return v; }
}
[HTMLAnchorElement, HTMLAreaElement, HTMLLinkElement, HTMLBaseElement].forEach(function (cls) {
    Object.defineProperty(cls.prototype, "href", {
        configurable: true, enumerable: true,
        get: function () { return __absoluteAttr(this, "href"); },
        set: function (v) { this.setAttribute("href", String(v)); }
    });
});
[HTMLIFrameElement, HTMLScriptElement, HTMLSourceElement, HTMLEmbedElement, HTMLTrackElement].forEach(function (cls) {
    Object.defineProperty(cls.prototype, "src", {
        configurable: true, enumerable: true,
        get: function () { return __absoluteAttr(this, "src"); },
        set: function (v) { this.setAttribute("src", String(v)); }
    });
});
Object.defineProperty(HTMLScriptElement.prototype, "text", {
    configurable: true, enumerable: true,
    get: function () { return this.textContent; },
    set: function (v) { this.textContent = v == null ? "" : String(v); }
});
var __linkSupportedRels = {
    alternate: 1, canonical: 1, "dns-prefetch": 1, icon: 1, manifest: 1,
    modulepreload: 1, next: 1, nofollow: 1, noopener: 1, noreferrer: 1,
    pingback: 1, preconnect: 1, prefetch: 1, preload: 1, prev: 1,
    search: 1, shortcut: 1, stylesheet: 1
};
var __anchorSupportedRels = {
    alternate: 1, author: 1, bookmark: 1, external: 1, help: 1, license: 1,
    next: 1, nofollow: 1, noopener: 1, noreferrer: 1, opener: 1, prev: 1,
    search: 1, tag: 1
};
var __iframeSupportedSandbox = {
    "allow-downloads": 1, "allow-forms": 1, "allow-modals": 1,
    "allow-orientation-lock": 1, "allow-pointer-lock": 1, "allow-popups": 1,
    "allow-popups-to-escape-sandbox": 1, "allow-presentation": 1,
    "allow-same-origin": 1, "allow-scripts": 1, "allow-top-navigation": 1,
    "allow-top-navigation-by-user-activation": 1
};
Object.defineProperty(HTMLLinkElement.prototype, "relList", {
    configurable: true, enumerable: true,
    get: function () { return this._relList || (this._relList = new ClassList(this, "rel", __linkSupportedRels)); },
    set: function (v) { this.relList.value = v; }
});
[HTMLAnchorElement, HTMLAreaElement, HTMLFormElement].forEach(function (cls) {
    Object.defineProperty(cls.prototype, "relList", {
        configurable: true, enumerable: true,
        get: function () { return this._relList || (this._relList = new ClassList(this, "rel", __anchorSupportedRels)); },
        set: function (v) { this.relList.value = v; }
    });
});
Object.defineProperty(HTMLIFrameElement.prototype, "sandbox", {
    configurable: true, enumerable: true,
    get: function () { return this._sandboxList || (this._sandboxList = new ClassList(this, "sandbox", __iframeSupportedSandbox)); },
    set: function (v) { this.sandbox.value = v; }
});
Object.defineProperty(Element.prototype, "part", {
    configurable: true, enumerable: true,
    get: function () { return this._partList || (this._partList = new ClassList(this, "part", null)); },
    set: function (v) { this.part.value = v; }
});
Object.defineProperty(HTMLFormElement.prototype, "action", {
    configurable: true, enumerable: true,
    get: function () { return this.getAttribute("action") === null ? location.href : __absoluteAttr(this, "action"); },
    set: function (v) { this.setAttribute("action", String(v)); }
});
["protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"].forEach(function (part) {
    [HTMLAnchorElement, HTMLAreaElement].forEach(function (cls) {
        Object.defineProperty(cls.prototype, part, {
            configurable: true, enumerable: true,
            get: function () { var h = this.href; if (!h) return ""; try { return new URL(h)[part]; } catch (e) { return ""; } },
            set: function (v) { try { var u = new URL(this.href); u[part] = v; this.href = u.href; } catch (e) {} }
        });
    });
});
[HTMLAnchorElement, HTMLAreaElement].forEach(function (cls) {
    Object.defineProperty(cls.prototype, "origin", {
        configurable: true, enumerable: true,
        get: function () { var h = this.href; if (!h) return ""; try { return new URL(h).origin; } catch (e) { return ""; } }
    });
});

    // Build a standalone Document hydrated from Rust's html5ever parser.
    var __NS_MAP = { s: "http://www.w3.org/2000/svg", m: "http://www.w3.org/1998/Math/MathML" };
    function __hydrateTree(n, parent, ownerDoc, inert) {
        if (typeof n === "string") {
            var t = new Text(n);
            t.ownerDocument = ownerDoc;
            __attachDetachedChild(parent, t);
            return;
        }
        if (Array.isArray(n) && n[0] === 8) {
            var cm = new Comment(n[1] || "");
            cm.ownerDocument = ownerDoc;
            __attachDetachedChild(parent, cm);
            return;
        }
        var el;
        if (n[3]) {
            el = doc.createElementNS(__NS_MAP[n[3]], n[0]);
        } else if (inert) {
            var tagName = String(n[0]).toLowerCase();
            el = new (__htmlInterfaces[tagName] || __HTMLElementClass)(tagName);
        } else {
            el = doc.createElement(n[0]);
        }
        el.ownerDocument = ownerDoc;
        var a = n[1], c = n[2];
        for (var i = 0; i < a.length; i += 2) el.setAttribute(a[i], a[i + 1]);
        var isTpl = el.localName === "template";
        var target = isTpl ? el.content : el;
        var childOwner = isTpl ? target.ownerDocument : ownerDoc;
        for (var j = 0; j < c.length; j++) __hydrateTree(c[j], target, childOwner, inert || isTpl);
        __attachDetachedChild(parent, el);
    }
    function __parseHtmlNodes(html, ownerDoc, isSvgCtx) {
        var s = String(html == null ? "" : html);
        if (!s) return [];
        var owner = ownerDoc || doc;
        if (s.indexOf("<") < 0 && s.indexOf("&") < 0) {
            var tn = new Text(s);
            tn.ownerDocument = owner;
            return [tn];
        }
        var wrapped = isSvgCtx ? ("<template><svg>" + s + "</svg></template>") : ("<template>" + s + "</template>");
        var raw = "";
        try { raw = __zippHostCall("parse_html", wrapped); } catch (e) {}
        if (raw) {
            try {
                var tree = JSON.parse(raw);
                var nodes = (tree[2] && tree[2].length && tree[2][0] && tree[2][0][0] === "template")
                    ? tree[2][0][2]
                    : (tree[1] && tree[1].length && tree[1][0] && tree[1][0][0] === "template" ? tree[1][0][2] : null);
                if (nodes) {
                    if (isSvgCtx && nodes.length && nodes[0] && nodes[0][0] === "svg") {
                        nodes = nodes[0][2] || [];
                    }
                    var frag = new DocumentFragment();
                    frag.ownerDocument = owner;
                    var inert = owner !== doc;
                    for (var i = 0; i < nodes.length; i++) __hydrateTree(nodes[i], frag, owner, inert);
                    var out = frag._childNodes.slice();
                    for (var k = 0; k < out.length; k++) { out[k]._parentNode = null; out[k]._prevSibling = null; out[k]._nextSibling = null; }
                    frag._childNodes.length = 0;
                    return out;
                }
            } catch (e) {}
        }
        var mt = __markupText(s);
        mt.ownerDocument = owner;
        return [mt];
    }
    function __createDetachedDocument(kind, withHtmlSkeleton) {
        var d = new Document(9, "#document");
        d._url = "about:blank";
        d.contentType = kind || "text/html";
        d.compatMode = "CSS1Compat";
        d.characterSet = "UTF-8";
        d.readyState = "complete";
        d.defaultView = null;
        if (withHtmlSkeleton !== false) {
            d.documentElement = new HTMLHtmlElement("html");
            d.head = new HTMLHeadElement("head");
            d.body = new HTMLBodyElement("body");
            d.documentElement.ownerDocument = d;
            d.head.ownerDocument = d;
            d.body.ownerDocument = d;
            d.documentElement.appendChild(d.head);
            d.documentElement.appendChild(d.body);
            d.appendChild(d.documentElement);
        } else {
            d.documentElement = null;
            d.head = null;
            d.body = null;
        }
        Object.defineProperty(d, "title", {
            configurable: true,
            get: function () {
                var t = d.querySelector("title");
                return t ? (t.textContent || "").trim() : "";
            },
            set: function (v) {
                var t = d.querySelector("title");
                if (!t && d.head) { t = d.createElement("title"); d.head.appendChild(t); }
                if (t) t.textContent = String(v);
            }
        });
        return d;
    }
    // Use function constructors (not zero-field ES6 `class`) for DOM interfaces
    // whose instances hold zero own properties (`EMPTY` shape), avoiding a
    // `zipp-vm v0.0.44` keyed_slot_memo collision with `{}` (`EMPTY` shape).
    function DOMImplementation() {}
    DOMImplementation.prototype.createHTMLDocument = function (title) {
        var d = __createDetachedDocument("text/html", true);
        d.implementation = this;
        if (title !== undefined) {
            var t = d.createElement("title");
            t.textContent = String(title);
            d.head.appendChild(t);
        }
        return d;
    };
    DOMImplementation.prototype.createDocument = function (namespaceURI, qualifiedName, doctype) {
        var kind = namespaceURI === "http://www.w3.org/1999/xhtml" ? "application/xhtml+xml"
            : (namespaceURI === "http://www.w3.org/2000/svg" ? "image/svg+xml" : "application/xml");
        var d = __createDetachedDocument(kind, false);
        d.implementation = this;
        if (doctype) { doctype.ownerDocument = d; d.appendChild(doctype); }
        if (qualifiedName) {
            var root = namespaceURI ? d.createElementNS(namespaceURI, qualifiedName) : d.createElement(qualifiedName);
            d.documentElement = root;
            d.appendChild(root);
        }
        return d;
    };
    DOMImplementation.prototype.createDocumentType = function (qualifiedName, publicId, systemId) {
        return new DocumentType(qualifiedName, publicId, systemId);
    };
    DOMImplementation.prototype.hasFeature = function () { return true; };

    function DOMParser() {}
    DOMParser.prototype.parseFromString = function (str, type) {
        var kind = String(type || "text/html").toLowerCase();
        if (kind !== "text/html" && kind !== "text/xml" && kind !== "application/xml" && kind !== "application/xhtml+xml" && kind !== "image/svg+xml") {
            throw new TypeError("Failed to execute 'parseFromString' on 'DOMParser': The provided value '" + type + "' is not a valid enum value of type SupportedType.");
        }
        var isXml = kind !== "text/html";
        var parsedDoc = __createDetachedDocument(kind, true);
        parsedDoc.implementation = doc.implementation;
        var raw = "";
        try { raw = __zippHostCall("parse_html", String(str == null ? "" : str)); } catch (e) {}
        if (raw) {
            try {
                var tree = JSON.parse(raw);
                for (var i = 0; i < tree[0].length; i += 2) parsedDoc.body.setAttribute(tree[0][i], tree[0][i + 1]);
                for (var j = 0; j < tree[1].length; j++) __hydrateTree(tree[1][j], parsedDoc.body, parsedDoc);
                if (tree[2]) for (var k = 0; k < tree[2].length; k++) __hydrateTree(tree[2][k], parsedDoc.head, parsedDoc);
                if (tree[3]) for (var m = 0; m < tree[3].length; m += 2) parsedDoc.documentElement.setAttribute(tree[3][m], tree[3][m + 1]);
            } catch (e) {}
        }
        if (isXml && parsedDoc.body) {
            var rootEl = null;
            for (var ri = 0; ri < parsedDoc.body._childNodes.length; ri++) {
                if (parsedDoc.body._childNodes[ri].nodeType === 1) { rootEl = parsedDoc.body._childNodes[ri]; break; }
            }
            if (rootEl) {
                __rawRemoveChild(parsedDoc.body, rootEl);
                while (parsedDoc._childNodes.length) __rawRemoveChild(parsedDoc, parsedDoc._childNodes[parsedDoc._childNodes.length - 1]);
                __rawAppendChild(parsedDoc, rootEl);
                parsedDoc.documentElement = rootEl;
                parsedDoc.head = null;
                parsedDoc.body = null;
            }
        }
        return parsedDoc;
    };

    function XMLSerializer() {}
    XMLSerializer.prototype.serializeToString = function (node) {
        if (!node) throw new TypeError("Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.");
        return __serializeNode(node);
    };

// CSSOM rule parser and `CSSStyleSheet` implementation.
// Populates typed `cssRules` (CSSStyleRule, CSSMediaRule, CSSSupportsRule,
// CSSContainerRule, CSSLayerBlockRule, CSSLayerStatementRule,
// CSSStartingStyleRule, CSSKeyframesRule, CSSKeyframeRule, CSSFontFaceRule,
// CSSNestedDeclarations, etc.) on `replaceSync` / `insertRule` so CSSOM-based
// style sanitisers (e.g. SoftN's `scopeAppCss`) and Shadow DOM stylesheets
// inspect, filter, and round-trip rules faithfully.
function __cssSkipUrl(s, openParen) {
    var n = s.length, i = openParen + 1;
    while (i < n && /\s/.test(s.charAt(i))) i++;
    if (i < n && (s.charAt(i) === '"' || s.charAt(i) === "'")) {
        return __cssSkipBalanced(s, openParen, 0);
    }
    var close = s.indexOf(")", i);
    return close < 0 ? n : close + 1;
}
function __cssSkipString(s, start) {
    var q = s.charAt(start), n = s.length;
    for (var i = start + 1; i < n; i++) {
        var ch = s.charAt(i);
        if (ch === q) return i + 1;
        if (ch === "\\") i++;
        else if (ch === "\n" || ch === "\r" || ch === "\f") return i;
    }
    return n;
}
function __cssSkipBalanced(s, start, depth) {
    var n = s.length;
    if (depth >= 64) return n;
    var open = s.charAt(start);
    var close = open === "{" ? "}" : open === "[" ? "]" : ")";
    var i = start + 1;
    while (i < n) {
        if (s.charAt(i) === close) return i + 1;
        i = __cssNextToken(s, i, depth + 1);
    }
    return n;
}
function __cssNextToken(s, i, depth) {
    var n = s.length;
    var ch = s.charAt(i);
    if (ch === "\\") return Math.min(i + 2, n);
    if (ch === "/" && s.charAt(i + 1) === "*") {
        var ce = s.indexOf("*/", i + 2);
        return ce < 0 ? n : ce + 2;
    }
    if (ch === '"' || ch === "'") return __cssSkipString(s, i);
    if (ch === "{" || ch === "(" || ch === "[") return __cssSkipBalanced(s, i, depth);
    if ((ch === "u" || ch === "U") && /^url\(/i.test(s.slice(i, i + 4)) && (i === 0 || !/[\w-]/.test(s.charAt(i - 1)))) {
        return __cssSkipUrl(s, i + 3);
    }
    return i + 1;
}
function __cssStripComments(s) {
    if (s.indexOf("/*") < 0) return s;
    var out = "", n = s.length, i = 0;
    while (i < n) {
        var ch = s.charAt(i);
        if (ch === "/" && s.charAt(i + 1) === "*") {
            var ce = s.indexOf("*/", i + 2);
            out += " ";
            i = ce < 0 ? n : ce + 2;
            continue;
        }
        if (ch === '"' || ch === "'") {
            var se = __cssSkipString(s, i);
            out += s.slice(i, se);
            i = se;
            continue;
        }
        out += ch;
        i++;
    }
    return out;
}
function __cssUnquoteName(s) {
    var t = String(s || "").trim();
    if (t.length >= 2 && ((t.charAt(0) === '"' && t.charAt(t.length - 1) === '"') || (t.charAt(0) === "'" && t.charAt(t.length - 1) === "'"))) {
        return t.slice(1, -1);
    }
    return t;
}
function __cssNormProp(prop) {
    var p = String(prop == null ? "" : prop).trim();
    return p.indexOf("--") === 0 ? p : p.toLowerCase();
}
function __cssParseDeclChunk(chunk, out) {
    var clean = __cssStripComments(chunk).trim();
    if (!clean) return;
    var n = clean.length, colon = -1, i = 0;
    while (i < n) {
        var ch = clean.charAt(i);
        if (ch === ":") { colon = i; break; }
        i = __cssNextToken(clean, i, 0);
    }
    if (colon <= 0) return;
    var rawName = clean.slice(0, colon).trim();
    var rawVal = clean.slice(colon + 1).trim();
    if (!rawName || !rawVal) return;
    var priority = "";
    if (/\s*!\s*important\s*$/i.test(rawVal)) {
        priority = "important";
        rawVal = rawVal.replace(/\s*!\s*important\s*$/i, "").trim();
    }
    if (!rawVal) return;
    out.push({ name: __cssNormProp(rawName), value: rawVal, priority: priority });
}

var __CSSRuleStyle = class CSSStyleDeclaration {
    constructor(text, ownerRule) {
        this._decls = [];
        this._ownerRule = ownerRule || null;
        if (text) this._parse(text);
        return new Proxy(this, {
            get: function (t, k) {
                var v = t[k];
                if (typeof v === "function") return v.bind(t);
                if (v !== undefined) return v;
                if (typeof k === "string" && k.charAt(0) !== "_" && !(k in Object.prototype)) {
                    var prop = k === "cssFloat" ? "float" : (k.indexOf("--") === 0 ? k : k.replace(/[A-Z]/g, function (m) { return "-" + m.toLowerCase(); }));
                    return t.getPropertyValue(prop);
                }
                return v;
            },
            set: function (t, k, v) {
                if (typeof k === "string" && k !== "cssText" && k.charAt(0) !== "_" && typeof t[k] !== "function" && !(k in Object.prototype) && k !== "length") {
                    var prop = k === "cssFloat" ? "float" : (k.indexOf("--") === 0 ? k : k.replace(/[A-Z]/g, function (m) { return "-" + m.toLowerCase(); }));
                    t.setProperty(prop, v);
                    return true;
                }
                t[k] = v;
                return true;
            }
        });
    }
    _markDirty() {
        var sheet = this._ownerRule && this._ownerRule.parentStyleSheet;
        if (sheet) sheet._touch();
    }
    _parse(text) {
        this._decls = [];
        var s = String(text || ""), n = s.length, i = 0;
        while (i < n) {
            var start = i;
            while (i < n && s.charAt(i) !== ";") i = __cssNextToken(s, i, 0);
            __cssParseDeclChunk(s.slice(start, i), this._decls);
            if (i < n && s.charAt(i) === ";") i++;
        }
    }
    get length() { return this._decls.length; }
    item(i) { return (this._decls[i] && this._decls[i].name) || ""; }
    getPropertyValue(prop) {
        var p = __cssNormProp(prop);
        for (var i = this._decls.length - 1; i >= 0; i--) {
            if (this._decls[i].name === p) return this._decls[i].value;
        }
        return "";
    }
    getPropertyPriority(prop) {
        var p = __cssNormProp(prop);
        for (var i = this._decls.length - 1; i >= 0; i--) {
            if (this._decls[i].name === p) return this._decls[i].priority;
        }
        return "";
    }
    setProperty(prop, value, priority) {
        var p = __cssNormProp(prop);
        if (!p) return;
        var v = value == null ? "" : String(value).trim();
        var prio = typeof priority === "string" && priority.trim().toLowerCase() === "important" ? "important" : "";
        if (!prio && /\s*!\s*important\s*$/i.test(v)) {
            prio = "important";
            v = v.replace(/\s*!\s*important\s*$/i, "").trim();
        }
        if (v === "") {
            this.removeProperty(p);
            return;
        }
        for (var i = this._decls.length - 1; i >= 0; i--) {
            if (this._decls[i].name === p) this._decls.splice(i, 1);
        }
        this._decls.push({ name: p, value: v, priority: prio });
        this._markDirty();
    }
    removeProperty(prop) {
        var p = __cssNormProp(prop);
        var prev = "";
        var removed = false;
        for (var i = this._decls.length - 1; i >= 0; i--) {
            if (this._decls[i].name === p) {
                if (!removed) prev = this._decls[i].value;
                this._decls.splice(i, 1);
                removed = true;
            }
        }
        if (removed) this._markDirty();
        return prev;
    }
    get cssText() {
        if (!this._decls.length) return "";
        var parts = [];
        for (var i = 0; i < this._decls.length; i++) {
            var d = this._decls[i];
            parts.push(d.name + ": " + d.value + (d.priority ? " !important" : "") + ";");
        }
        return parts.join(" ");
    }
    set cssText(v) {
        this._parse(v);
        this._markDirty();
    }
};
Object.defineProperty(__CSSRuleStyle.prototype, Symbol.toStringTag, { value: "CSSStyleDeclaration", configurable: true });

var CSSRule = class CSSRule {
    constructor(rawText, sheet, parentRule) {
        this._rawText = String(rawText || "");
        this.parentStyleSheet = sheet || null;
        this.parentRule = parentRule || null;
        this.type = 0;
    }
    get cssText() { return this._rawText; }
};
Object.defineProperty(CSSRule.prototype, Symbol.toStringTag, { value: "CSSRule", configurable: true });

var CSSGroupingRule = class CSSGroupingRule extends CSSRule {
    constructor(sheet, parentRule) {
        super("", sheet, parentRule);
        this.cssRules = [];
    }
    insertRule(rule, idx) {
        var pos = idx === undefined ? this.cssRules.length : Number(idx);
        if (isNaN(pos) || pos < 0 || pos > this.cssRules.length) {
            throw new DOMException("Failed to execute 'insertRule': index out of bounds.", "IndexSizeError");
        }
        var parsed = __parseCssRules(String(rule || ""), this.parentStyleSheet, this, this instanceof CSSStyleRule);
        var r = parsed.length ? parsed[0] : new CSSRule(String(rule || ""), this.parentStyleSheet, this);
        this.cssRules.splice(pos, 0, r);
        if (this.parentStyleSheet) this.parentStyleSheet._touch();
        return pos;
    }
    deleteRule(idx) {
        var pos = Number(idx);
        if (isNaN(pos) || pos < 0 || pos >= this.cssRules.length) {
            throw new DOMException("Failed to execute 'deleteRule': index out of bounds.", "IndexSizeError");
        }
        this.cssRules.splice(pos, 1);
        if (this.parentStyleSheet) this.parentStyleSheet._touch();
    }
};
Object.defineProperty(CSSGroupingRule.prototype, Symbol.toStringTag, { value: "CSSGroupingRule", configurable: true });

var CSSNestedDeclarations = class CSSNestedDeclarations extends CSSRule {
    constructor(declsText, sheet, parentRule) {
        super("", sheet, parentRule);
        this.style = new __CSSRuleStyle(declsText, this);
    }
    get cssText() { return this.style.cssText; }
};
Object.defineProperty(CSSNestedDeclarations.prototype, Symbol.toStringTag, { value: "CSSNestedDeclarations", configurable: true });

var CSSStyleRule = class CSSStyleRule extends CSSGroupingRule {
    constructor(selectorText, bodyText, sheet, parentRule) {
        super(sheet, parentRule);
        this.type = 1;
        this.selectorText = selectorText;
        this.style = new __CSSRuleStyle("", this);
        __parseStyleBody(bodyText, this.style, this.cssRules, sheet, this);
    }
    get cssText() {
        var decls = this.style.cssText;
        var nested = "";
        if (this.cssRules.length) {
            var parts = [];
            for (var i = 0; i < this.cssRules.length; i++) {
                var ct = this.cssRules[i].cssText;
                if (ct) parts.push(ct);
            }
            nested = parts.join("\n");
        }
        var inner = decls && nested ? (decls + "\n" + nested) : (decls || nested);
        return this.selectorText + " { " + inner + " }";
    }
};
Object.defineProperty(CSSStyleRule.prototype, Symbol.toStringTag, { value: "CSSStyleRule", configurable: true });

var CSSMediaRule = class CSSMediaRule extends CSSGroupingRule {
    constructor(conditionText, bodyText, sheet, parentRule, inStyleRule) {
        super(sheet, parentRule);
        this.type = 4;
        this.conditionText = conditionText;
        this.media = { mediaText: conditionText };
        this.cssRules = __parseCssRules(bodyText, sheet, this, !!inStyleRule);
    }
    get cssText() {
        var inner = this.cssRules.map(function (r) { return r.cssText; }).filter(Boolean).join("\n");
        return "@media " + this.conditionText + " {\n" + inner + "\n}";
    }
};
Object.defineProperty(CSSMediaRule.prototype, Symbol.toStringTag, { value: "CSSMediaRule", configurable: true });

var CSSSupportsRule = class CSSSupportsRule extends CSSGroupingRule {
    constructor(conditionText, bodyText, sheet, parentRule, inStyleRule) {
        super(sheet, parentRule);
        this.type = 12;
        this.conditionText = conditionText;
        this.cssRules = __parseCssRules(bodyText, sheet, this, !!inStyleRule);
    }
    get cssText() {
        var inner = this.cssRules.map(function (r) { return r.cssText; }).filter(Boolean).join("\n");
        return "@supports " + this.conditionText + " {\n" + inner + "\n}";
    }
};
Object.defineProperty(CSSSupportsRule.prototype, Symbol.toStringTag, { value: "CSSSupportsRule", configurable: true });

var CSSContainerRule = class CSSContainerRule extends CSSGroupingRule {
    constructor(conditionText, bodyText, sheet, parentRule, inStyleRule) {
        super(sheet, parentRule);
        this.conditionText = conditionText;
        this.containerName = "";
        this.containerQuery = conditionText;
        this.cssRules = __parseCssRules(bodyText, sheet, this, !!inStyleRule);
    }
    get cssText() {
        var inner = this.cssRules.map(function (r) { return r.cssText; }).filter(Boolean).join("\n");
        return "@container " + this.conditionText + " {\n" + inner + "\n}";
    }
};
Object.defineProperty(CSSContainerRule.prototype, Symbol.toStringTag, { value: "CSSContainerRule", configurable: true });

var CSSLayerBlockRule = class CSSLayerBlockRule extends CSSGroupingRule {
    constructor(name, bodyText, sheet, parentRule, inStyleRule) {
        super(sheet, parentRule);
        this.name = name || "";
        this.cssRules = __parseCssRules(bodyText, sheet, this, !!inStyleRule);
    }
    get cssText() {
        var inner = this.cssRules.map(function (r) { return r.cssText; }).filter(Boolean).join("\n");
        return "@layer" + (this.name ? " " + this.name : "") + " {\n" + inner + "\n}";
    }
};
Object.defineProperty(CSSLayerBlockRule.prototype, Symbol.toStringTag, { value: "CSSLayerBlockRule", configurable: true });

var CSSLayerStatementRule = class CSSLayerStatementRule extends CSSRule {
    constructor(nameList, sheet, parentRule) {
        super("", sheet, parentRule);
        this.nameList = nameList;
    }
    get cssText() { return "@layer " + this.nameList.join(", ") + ";"; }
};
Object.defineProperty(CSSLayerStatementRule.prototype, Symbol.toStringTag, { value: "CSSLayerStatementRule", configurable: true });

var CSSStartingStyleRule = class CSSStartingStyleRule extends CSSGroupingRule {
    constructor(bodyText, sheet, parentRule, inStyleRule) {
        super(sheet, parentRule);
        this.cssRules = __parseCssRules(bodyText, sheet, this, !!inStyleRule);
    }
    get cssText() {
        var inner = this.cssRules.map(function (r) { return r.cssText; }).filter(Boolean).join("\n");
        return "@starting-style {\n" + inner + "\n}";
    }
};
Object.defineProperty(CSSStartingStyleRule.prototype, Symbol.toStringTag, { value: "CSSStartingStyleRule", configurable: true });

var CSSKeyframeRule = class CSSKeyframeRule extends CSSRule {
    constructor(keyText, bodyText, sheet, parentRule) {
        super("", sheet, parentRule);
        this.type = 8;
        this.keyText = keyText;
        this.style = new __CSSRuleStyle(bodyText, this);
    }
    get cssText() { return this.keyText + " { " + this.style.cssText + " }"; }
};
Object.defineProperty(CSSKeyframeRule.prototype, Symbol.toStringTag, { value: "CSSKeyframeRule", configurable: true });

var CSSKeyframesRule = class CSSKeyframesRule extends CSSRule {
    constructor(atName, name, bodyText, sheet, parentRule) {
        super("", sheet, parentRule);
        this.type = 7;
        this._at = "@" + atName;
        this.name = __cssUnquoteName(name);
        this.cssRules = __parseKeyframeRules(bodyText, sheet, this);
    }
    appendRule(rule) {
        var parsed = __parseKeyframeRules(String(rule || ""), this.parentStyleSheet, this);
        for (var i = 0; i < parsed.length; i++) this.cssRules.push(parsed[i]);
        if (this.parentStyleSheet) this.parentStyleSheet._touch();
    }
    deleteRule(select) {
        var key = String(select || "").trim();
        for (var i = this.cssRules.length - 1; i >= 0; i--) {
            if (this.cssRules[i].keyText === key) {
                this.cssRules.splice(i, 1);
                if (this.parentStyleSheet) this.parentStyleSheet._touch();
                break;
            }
        }
    }
    get cssText() {
        var inner = this.cssRules.map(function (r) { return r.cssText; }).join("\n");
        return this._at + " " + this.name + " {\n" + inner + "\n}";
    }
};
Object.defineProperty(CSSKeyframesRule.prototype, Symbol.toStringTag, { value: "CSSKeyframesRule", configurable: true });

var CSSFontFaceRule = class CSSFontFaceRule extends CSSRule {
    constructor(bodyText, sheet, parentRule) {
        super("", sheet, parentRule);
        this.type = 5;
        this.style = new __CSSRuleStyle(bodyText, this);
    }
    get cssText() { return "@font-face { " + this.style.cssText + " }"; }
};
Object.defineProperty(CSSFontFaceRule.prototype, Symbol.toStringTag, { value: "CSSFontFaceRule", configurable: true });

var CSSImportRule = class CSSImportRule extends CSSRule {
    constructor(stmt, sheet, parentRule) {
        super(stmt + ";", sheet, parentRule);
        this.type = 3;
        var m = /^@import\s+(?:url\(\s*)?(?:["']([^"']*)["']|([^)\s;]+))/i.exec(stmt);
        this.href = m ? (m[1] || m[2] || "") : "";
    }
};
Object.defineProperty(CSSImportRule.prototype, Symbol.toStringTag, { value: "CSSImportRule", configurable: true });

var CSSNamespaceRule = class CSSNamespaceRule extends CSSRule {
    constructor(stmt, sheet, parentRule) {
        super(stmt + ";", sheet, parentRule);
        this.type = 10;
    }
};
Object.defineProperty(CSSNamespaceRule.prototype, Symbol.toStringTag, { value: "CSSNamespaceRule", configurable: true });

function __parseKeyframeRules(css, sheet, parentRule) {
    var out = [], s = String(css || ""), n = s.length, a = 0;
    while (a < n) {
        var ch = s.charAt(a);
        if (/\s/.test(ch) || ch === ";" || ch === "}") { a++; continue; }
        if (ch === "/" && s.charAt(a + 1) === "*") {
            var ce = s.indexOf("*/", a + 2);
            a = ce < 0 ? n : ce + 2;
            continue;
        }
        var o = a;
        while (o < n && s.charAt(o) !== "{" && s.charAt(o) !== ";" && s.charAt(o) !== "}") {
            o = __cssNextToken(s, o, 0);
        }
        if (o >= n || s.charAt(o) !== "{") { a = o + 1; continue; }
        var keyText = __cssStripComments(s.slice(a, o)).trim();
        var end = __cssNextToken(s, o, 0);
        var body = s.slice(o + 1, s.charAt(end - 1) === "}" ? end - 1 : end);
        a = end;
        if (keyText) out.push(new CSSKeyframeRule(keyText, body, sheet, parentRule));
    }
    return out;
}

function __buildBlockRule(prelude, body, sheet, parentRule, inStyleRule) {
    if (prelude.charAt(0) === "@") {
        var m = /^@([\w-]+)/.exec(prelude);
        var atName = m ? m[1].toLowerCase() : "";
        var rest = m ? prelude.slice(m[0].length).trim() : "";
        if (atName === "media") return new CSSMediaRule(rest, body, sheet, parentRule, inStyleRule);
        if (atName === "supports") return new CSSSupportsRule(rest, body, sheet, parentRule, inStyleRule);
        if (atName === "container") return new CSSContainerRule(rest, body, sheet, parentRule, inStyleRule);
        if (atName === "layer") return new CSSLayerBlockRule(rest, body, sheet, parentRule, inStyleRule);
        if (atName === "starting-style") return new CSSStartingStyleRule(body, sheet, parentRule, inStyleRule);
        if (atName === "keyframes" || atName === "-webkit-keyframes") return new CSSKeyframesRule(atName, rest, body, sheet, parentRule);
        if (atName === "font-face") return new CSSFontFaceRule(body, sheet, parentRule);
        return new CSSRule(prelude + " { " + body + " }", sheet, parentRule);
    }
    return new CSSStyleRule(prelude, body, sheet, parentRule);
}

function __parseStyleBody(css, styleObj, nestedRules, sheet, parentRule) {
    var s = String(css || ""), n = s.length, a = 0;
    var seenNested = false;
    var pendingNestedDecls = [];
    function flushNestedDecls() {
        if (!pendingNestedDecls.length) return;
        var nd = new CSSNestedDeclarations("", sheet, parentRule);
        nd.style._decls = pendingNestedDecls;
        nestedRules.push(nd);
        pendingNestedDecls = [];
    }
    while (a < n) {
        var ch = s.charAt(a);
        if (/\s/.test(ch) || ch === ";" || ch === "}") { a++; continue; }
        if (ch === "/" && s.charAt(a + 1) === "*") {
            var ce = s.indexOf("*/", a + 2);
            a = ce < 0 ? n : ce + 2;
            continue;
        }
        var o = a;
        while (o < n && s.charAt(o) !== "{" && s.charAt(o) !== ";" && s.charAt(o) !== "}") {
            o = __cssNextToken(s, o, 0);
        }
        if (o < n && s.charAt(o) === "{") {
            flushNestedDecls();
            var prelude = __cssStripComments(s.slice(a, o)).trim();
            var end = __cssNextToken(s, o, 0);
            var body = s.slice(o + 1, s.charAt(end - 1) === "}" ? end - 1 : end);
            a = end;
            if (prelude) {
                nestedRules.push(__buildBlockRule(prelude, body, sheet, parentRule, true));
                seenNested = true;
            }
        } else {
            var chunk = s.slice(a, o);
            a = o + 1;
            if (seenNested) __cssParseDeclChunk(chunk, pendingNestedDecls);
            else __cssParseDeclChunk(chunk, styleObj._decls);
        }
    }
    flushNestedDecls();
}

function __parseCssRules(css, sheet, parentRule, inStyleRule) {
    var out = [], s = String(css || ""), n = s.length, a = 0;
    var pendingDecls = [];
    function flushDecls() {
        if (!pendingDecls.length) return;
        var nd = new CSSNestedDeclarations("", sheet, parentRule);
        nd.style._decls = pendingDecls;
        out.push(nd);
        pendingDecls = [];
    }
    while (a < n) {
        var ch = s.charAt(a);
        if (/\s/.test(ch) || ch === ";" || ch === "}") { a++; continue; }
        if (ch === "/" && s.charAt(a + 1) === "*") {
            var ce = s.indexOf("*/", a + 2);
            a = ce < 0 ? n : ce + 2;
            continue;
        }
        if (s.slice(a, a + 4) === "<!--") { a += 4; continue; }
        if (s.slice(a, a + 3) === "-->") { a += 3; continue; }
        var o = a;
        while (o < n && s.charAt(o) !== "{" && s.charAt(o) !== ";" && s.charAt(o) !== "}") {
            o = __cssNextToken(s, o, 0);
        }
        if (o >= n || s.charAt(o) !== "{") {
            var stmt = __cssStripComments(s.slice(a, o)).trim();
            a = o + 1;
            if (!stmt) continue;
            if (stmt.charAt(0) === "@") {
                flushDecls();
                var m = /^@([\w-]+)/.exec(stmt);
                var atName = m ? m[1].toLowerCase() : "";
                var rest = m ? stmt.slice(m[0].length).trim() : "";
                if (atName === "layer" && rest) {
                    var names = rest.split(",").map(function (x) { return x.trim(); }).filter(Boolean);
                    if (names.length) out.push(new CSSLayerStatementRule(names, sheet, parentRule));
                } else if (atName === "import") {
                    out.push(new CSSImportRule(stmt, sheet, parentRule));
                } else if (atName === "namespace") {
                    out.push(new CSSNamespaceRule(stmt, sheet, parentRule));
                } else {
                    out.push(new CSSRule(stmt + ";", sheet, parentRule));
                }
            } else if (inStyleRule) {
                __cssParseDeclChunk(stmt, pendingDecls);
            }
            continue;
        }
        flushDecls();
        var prelude = __cssStripComments(s.slice(a, o)).trim();
        var end = __cssNextToken(s, o, 0);
        var body = s.slice(o + 1, s.charAt(end - 1) === "}" ? end - 1 : end);
        a = end;
        if (prelude) out.push(__buildBlockRule(prelude, body, sheet, parentRule, inStyleRule));
    }
    flushDecls();
    return out;
}

var __cssSheetMutGen = 0;
var __shadowHostCount = 0;
function __markCssSheetDirty() {
    __domMutations++;
    __cssSheetMutGen = __domMutations;
    __headVersion++;
    if (__zippSeeded) __bodyMutations++;
}
var CSSStyleSheet = class CSSStyleSheet {
    constructor() { this._rawText = ""; this._dirty = false; this._cachedText = null; this._zssId = null; this._cssRules = []; }
    get cssRules() {
        if (this._cssRules === null) {
            this._cssRules = this._rawText ? __parseCssRules(this._rawText, this, null, false) : [];
        }
        return this._cssRules;
    }
    set cssRules(v) { this._cssRules = v; }
    _touch() {
        this._dirty = true;
        this._cachedText = null;
        this._zssId = null;
        if (this.ownerNode) __markMut(this.ownerNode);
        __markCssSheetDirty();
    }
    get _text() {
        if (!this._dirty) return this._rawText;
        if (this._cachedText === null) {
            this._cachedText = this.cssRules.map(function (r) { return r.cssText; }).filter(Boolean).join("\n");
        }
        return this._cachedText;
    }
    set _text(v) { this._rawText = String(v == null ? "" : v); this._dirty = false; this._cachedText = null; this._zssId = null; this._cssRules = null; }
    replaceSync(text) {
        var s = String(text == null ? "" : text);
        this._rawText = s;
        this._dirty = false;
        this._cachedText = null;
        this._zssId = null;
        this._cssRules = null;
        if (this.ownerNode) __markMut(this.ownerNode);
        __markCssSheetDirty();
    }
    replace(text) { this.replaceSync(text); return Promise.resolve(this); }
    insertRule(rule, idx) {
        var s = String(rule || "");
        var pos = idx === undefined ? this.cssRules.length : Number(idx);
        if (isNaN(pos) || pos < 0 || pos > this.cssRules.length) {
            throw new DOMException("Failed to execute 'insertRule': index out of bounds.", "IndexSizeError");
        }
        var parsed = __parseCssRules(s, this, null, false);
        var r = parsed.length ? parsed[0] : new CSSRule(s, this, null);
        this.cssRules.splice(pos, 0, r);
        this._touch();
        return pos;
    }
    deleteRule(idx) {
        var pos = Number(idx);
        if (isNaN(pos) || pos < 0 || pos >= this.cssRules.length) {
            throw new DOMException("Failed to execute 'deleteRule': index out of bounds.", "IndexSizeError");
        }
        this.cssRules.splice(pos, 1);
        this._touch();
    }
};
Object.defineProperty(CSSStyleSheet.prototype, Symbol.toStringTag, { value: "CSSStyleSheet", configurable: true });

var __shadowRootsById = {};
var ShadowRoot = class ShadowRoot extends DocumentFragment {
    constructor(host, init) {
        super();
        this.host = host;
        this.mode = init.mode === "closed" ? "closed" : "open";
        this.delegatesFocus = !!init.delegatesFocus;
        this.slotAssignment = init.slotAssignment === "manual" ? "manual" : "named";
        this.ownerDocument = doc;
        this._adoptedStyleSheets = [];
        __shadowRootsById[this.__zid] = this;
    }
    get adoptedStyleSheets() { return this._adoptedStyleSheets; }
    set adoptedStyleSheets(v) {
        this._adoptedStyleSheets = Array.isArray(v) ? v : (v ? Array.prototype.slice.call(v) : []);
        __markMut(this);
        __markCssSheetDirty();
    }
    get innerHTML() { return __sc(this); }
    set innerHTML(v) {
        while (this._childNodes.length) __rawRemoveChild(this, this._childNodes[this._childNodes.length - 1]);
        var s = v == null ? "" : String(v);
        if (s) {
            var parsed = __parseHtmlNodes(s, this.ownerDocument || doc, false);
            for (var i = 0; i < parsed.length; i++) __rawAppendChild(this, parsed[i]);
            if (__ceCount > 0 && this.host && this.host.isConnected) {
                for (var j = 0; j < parsed.length; j++) __ceConnected(parsed[j]);
            }
        }
        __markMut(this);
    }
    get activeElement() { var a = doc.activeElement; return a && this.contains(a) ? a : null; }
    getElementById(id) { function w(n) { for (var i = 0; i < n.childNodes.length; i++) { var c = n.childNodes[i]; if (c.nodeType === 1 && c.id === id) return c; var f = w(c); if (f) return f; } return null; } return w(this); }
    querySelector(s) { return _qs(this, s, false); }
    querySelectorAll(s) { return _qs(this, s, true); }
};
Element.prototype.attachShadow = function (init) {
    if (!init || (init.mode !== "open" && init.mode !== "closed")) throw new TypeError("Failed to execute 'attachShadow' on 'Element': The provided value is not a valid enum value of type ShadowRootMode.");
    if (this._shadowRoot) throw new DOMException("Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.", "NotSupportedError");
    this._shadowRoot = new ShadowRoot(this, init);
    __shadowHostCount++;
    __markMut(this);
    return this._shadowRoot;
};
Object.defineProperty(Element.prototype, "shadowRoot", {
    configurable: true,
    get: function () { return this._shadowRoot && this._shadowRoot.mode === "open" ? this._shadowRoot : null; }
});

// What a custom element tells the browser about itself: its custom states
// (`:state(x)`), its form value and validity, its ARIA.
var CustomStateSet = class CustomStateSet extends Set {};
var ElementInternals = class ElementInternals {
    constructor(el) { this._el = el; this.states = new CustomStateSet(); this._value = null; this._validity = { valid: true }; this._message = ""; }
    get shadowRoot() { return this._el._shadowRoot || null; }
    get form() { return this._el.closest ? this._el.closest("form") : null; }
    get labels() { return []; }
    get willValidate() { return true; }
    get validity() { return this._validity; }
    get validationMessage() { return this._message; }
    setFormValue(value) { this._value = value; }
    setValidity(flags, message) {
        var valid = true;
        for (var k in flags || {}) if (flags[k]) valid = false;
        this._validity = Object.assign({ valid: valid }, flags || {});
        this._message = message || "";
    }
    checkValidity() { return this._validity.valid; }
    reportValidity() { return this._validity.valid; }
};
HTMLElement.prototype.attachInternals = function () {
    if (this._internals) throw new DOMException("Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals for the specified element was already attached.", "NotSupportedError");
    this._internals = new ElementInternals(this);
    return this._internals;
};

// A template's contents: a fragment of their own, as parsed. The page's
// markup gives them as the template's children, which move there when they
// are first asked for. Setting `template.innerHTML` parses the markup in
// HTML5 template mode (preserving `<style>`, `<tr>`, `<option>`, and nested
// `<template>` order) into `template.content`, and `cloneNode(true)` clones
// `content` too, as Polymer / Web Components rely on both.
var __templateDoc = null;
function __getTemplateDocument() {
    if (!__templateDoc) {
        __templateDoc = __createDetachedDocument("text/html", false);
    }
    return __templateDoc;
}
function __hydrateTemplateHtml(tpl, html) {
    var frag = tpl.content;
    while (frag._childNodes.length) __rawRemoveChild(frag, frag._childNodes[frag._childNodes.length - 1]);
    var s = String(html == null ? "" : html);
    if (!s) return;
    var owner = frag.ownerDocument || __getTemplateDocument();
    if (s.indexOf("<") < 0 && s.indexOf("&") < 0) {
        var tn = new Text(s);
        tn.ownerDocument = owner;
        __rawAppendChild(frag, tn);
        return;
    }
    var raw = "";
    try { raw = __zippHostCall("parse_html", "<template>" + s + "</template>"); } catch (e) {}
    if (raw) {
        try {
            var tree = JSON.parse(raw);
            var nodes = (tree[2] && tree[2].length && tree[2][0] && tree[2][0][0] === "template")
                ? tree[2][0][2]
                : (tree[1] && tree[1].length && tree[1][0] && tree[1][0][0] === "template" ? tree[1][0][2] : null);
            if (nodes) {
                for (var i = 0; i < nodes.length; i++) __hydrateTree(nodes[i], frag, owner, true);
                return;
            }
        } catch (e) {}
    }
    var mt = __markupText(s);
    mt.ownerDocument = owner;
    __rawAppendChild(frag, mt);
}
Object.defineProperty(HTMLTemplateElement.prototype, "content", {
    configurable: true,
    get: function () {
        if (!this._content) {
            var tdoc = __getTemplateDocument();
            this._content = new DocumentFragment();
            this._content.ownerDocument = tdoc;
            var kids = this._childNodes.slice();
            for (var i = 0; i < kids.length; i++) {
                __rawAppendChild(this._content, kids[i]);
                __setOwnerDocTree(kids[i], tdoc);
            }
        }
        return this._content;
    }
});
Object.defineProperty(HTMLTemplateElement.prototype, "innerHTML", {
    configurable: true,
    get: function () { return __sc(this.content); },
    set: function (v) { __hydrateTemplateHtml(this, v); }
});
HTMLTemplateElement.prototype.cloneNode = function (deep) {
    return __rawCloneNode(this, !!deep);
};

// The document's fonts. The page's are loaded with it, so `ready` has
// settled: GitHub waits on it before fading its hero in.
var FontFace = class FontFace {
    constructor(family, source, descriptors) {
        this.family = String(family); this.status = "loaded";
        Object.assign(this, { style: "normal", weight: "normal", stretch: "normal", display: "auto" }, descriptors || {});
        this.loaded = Promise.resolve(this);
    }
    load() { return Promise.resolve(this); }
};
var FontFaceSet = class FontFaceSet extends EventTarget {
    constructor() { super(); this._faces = new Set(); this.status = "loaded"; this.ready = Promise.resolve(this); this.onloading = null; this.onloadingdone = null; this.onloadingerror = null; }
    get size() { return this._faces.size; }
    add(f) { this._faces.add(f); return this; }
    delete(f) { return this._faces.delete(f); }
    clear() { this._faces.clear(); }
    has(f) { return this._faces.has(f); }
    forEach(fn, that) { this._faces.forEach(function (f) { fn.call(that, f, f, this); }, this); }
    values() { return this._faces.values(); }
    [Symbol.iterator]() { return this._faces.values(); }
    check() { return true; }
    load() { return Promise.resolve([]); }
};

// `CSS.escape` (the CSSOM's algorithm) and `CSS.supports`. Support is
// answered yes: pages use it to choose a modern path, and the styles a page
// sends a modern browser are the ones this one is built to follow.
var CSS = {
    escape: function (value) {
        var s = String(value), out = "";
        for (var i = 0; i < s.length; i++) {
            var c = s.charCodeAt(i);
            if (c === 0) out += "\ufffd";
            else if ((c >= 1 && c <= 31) || c === 127 || (i === 0 && c >= 48 && c <= 57) || (i === 1 && c >= 48 && c <= 57 && s.charCodeAt(0) === 45)) out += "\\" + c.toString(16) + " ";
            else if (i === 0 && c === 45 && s.length === 1) out += "\\" + s.charAt(i);
            else if (c >= 128 || c === 45 || c === 95 || (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) out += s.charAt(i);
            else out += "\\" + s.charAt(i);
        }
        return out;
    },
    supports: function () { return true; },
    registerProperty: function () {},
};

var __perfObservers = [];
var PerformanceObserver = class PerformanceObserver {
    constructor(callback) {
        if (typeof callback !== "function") throw new TypeError("Failed to construct 'PerformanceObserver': callback must be a function");
        this._callback = callback;
        this._types = [];
        this._records = [];
    }
    observe(opts) {
        opts = opts || {};
        var types = opts.entryTypes ? Array.prototype.slice.call(opts.entryTypes) : (opts.type ? [String(opts.type)] : []);
        this._types = types;
        if (__perfObservers.indexOf(this) < 0) __perfObservers.push(this);
        if (opts.buffered && typeof __perfEntries !== "undefined") {
            var matched = __perfEntries.filter(function (e) { return types.indexOf(e.entryType) >= 0; });
            if (matched.length) {
                var self = this;
                __zippMicrotask(function () {
                    if (__perfObservers.indexOf(self) < 0) return;
                    try {
                        self._callback({
                            getEntries: function () { return matched.slice(); },
                            getEntriesByType: function (t) { return matched.filter(function (e) { return e.entryType === t; }); },
                            getEntriesByName: function (n, t) { return matched.filter(function (e) { return e.name === n && (!t || e.entryType === t); }); }
                        }, self);
                    } catch (e) {}
                });
            }
        }
    }
    disconnect() {
        var i = __perfObservers.indexOf(this);
        if (i >= 0) __perfObservers.splice(i, 1);
        this._records = [];
    }
    takeRecords() { var out = this._records.slice(); this._records = []; return out; }
    static get supportedEntryTypes() { return ["navigation", "mark", "measure", "resource"]; }
};
function __notifyPerfObservers(entry) {
    for (var i = 0; i < __perfObservers.length; i++) {
        var obs = __perfObservers[i];
        if (obs._types.indexOf(entry.entryType) >= 0) {
            obs._records.push(entry);
            (function (o, e) {
                __zippMicrotask(function () {
                    if (__perfObservers.indexOf(o) < 0) return;
                    try {
                        o._callback({
                            getEntries: function () { return [e]; },
                            getEntriesByType: function (t) { return e.entryType === t ? [e] : []; },
                            getEntriesByName: function (n, t) { return e.name === n && (!t || e.entryType === t) ? [e] : []; }
                        }, o);
                    } catch (err) {}
                });
            })(obs, entry);
        }
    }
}

// --- Custom elements ---
//
// `customElements.define(name, Class)` upgrades the elements of that name
// already in the document -- the class's constructor runs on each, its
// observed attributes are reported, it is told it is connected -- and later
// ones as they are made or inserted. Connected, disconnected and
// attribute-changed callbacks follow the tree operations.
var __ceUpgrading = null;
var __ceCount = 0;
var __ceDefinitions = new WeakMap();
var __ceReserved = ["annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format", "font-face-name", "missing-glyph"];
var CustomElementRegistry = class CustomElementRegistry {
    constructor() { this._defs = {}; this._waiting = {}; }
    define(name, ctor, options) {
        name = String(name);
        if (!/^[a-z][-._0-9a-z\u00b7\u00c0-\uffff]*-[-._0-9a-z\u00b7\u00c0-\uffff]*$/.test(name) || __ceReserved.indexOf(name) >= 0) {
            throw new DOMException("Failed to execute 'define' on 'CustomElementRegistry': \"" + name + "\" is not a valid custom element name", "SyntaxError");
        }
        if (this._defs[name]) throw new DOMException("Failed to execute 'define' on 'CustomElementRegistry': the name \"" + name + "\" has already been used with this registry", "NotSupportedError");
        if (typeof ctor !== "function") throw new TypeError("Failed to execute 'define' on 'CustomElementRegistry': The provided value cannot be converted to a constructor.");
        __listenerId(ctor);
        for (var k in this._defs) if (__sameListener(this._defs[k].ctor, ctor)) throw new DOMException("Failed to execute 'define' on 'CustomElementRegistry': this constructor has already been used with this registry", "NotSupportedError");
        var observed = ctor.observedAttributes;
        this._defs[name] = { name: name, ctor: ctor, observed: observed ? Array.from(observed, String) : [] };
        __ceCount++;
        __ceUpgradeByName(doc, name);
        var w = this._waiting[name];
        if (w) { delete this._waiting[name]; w(ctor); }
    }
    get(name) { var d = this._defs[String(name)]; return d ? d.ctor : undefined; }
    getName(ctor) { for (var k in this._defs) if (__sameListener(this._defs[k].ctor, ctor)) return k; return null; }
    whenDefined(name) {
        name = String(name);
        var d = this._defs[name], waiting = this._waiting;
        if (d) return Promise.resolve(d.ctor);
        return new Promise(function (resolve) {
            var prev = waiting[name];
            waiting[name] = prev ? function (c) { prev(c); resolve(c); } : resolve;
        });
    }
    upgrade(root) { __ceWalk(root, __ceUpgrade); }
};
var customElements = new CustomElementRegistry();
function __ceWalk(node, fn) {
    var sr = null;
    if (node.nodeType === 1) {
        // Capture any pre-existing shadow root before `fn(node)` so a shadow
        // root newly attached during `connectedCallback` (whose children already
        // notified on insertion) is not walked redundantly a second time.
        sr = node._shadowRoot || null;
        fn(node);
        if (sr) __ceWalk(sr, fn);
    }
    var c = node._childNodes;
    if (!c) return;
    for (var i = 0; i < c.length; i++) {
        var ch = c[i];
        var nt = ch.nodeType;
        if (nt === 1 || nt === 11) __ceWalk(ch, fn);
    }
}
function __ceUpgradeByName(node, name) {
    if (node.nodeType === 1) {
        if (node.localName === name) __ceUpgrade(node);
        if (node._shadowRoot) __ceUpgradeByName(node._shadowRoot, name);
    }
    var c = node._childNodes;
    if (!c) return;
    for (var i = 0; i < c.length; i++) {
        var ch = c[i];
        var nt = ch.nodeType;
        if (nt === 1 || nt === 11) __ceUpgradeByName(ch, name);
    }
}
function __ceCall(el, method, args) {
    var f = el[method];
    if (typeof f !== "function") return;
    try { f.apply(el, args || []); }
    catch (e) { if (__isHostLimitErr(e)) throw e; console.error("Uncaught (in <" + el.localName + "> " + method + ") " + ((e && (e.stack || e.message)) || e)); }
}
function __ceMake(def) {
    try { return new def.ctor(); }
    catch (e) {
        if (__isHostLimitErr(e)) throw e;
        console.error("Uncaught (constructing <" + def.name + ">) " + ((e && (e.stack || e.message)) || e));
        return new HTMLUnknownElement(def.name);
    }
}
var __ceConnectedSet = new WeakSet();
function __ceUpgrade(el) {
    if (__ceDefinitions.has(el) || el.namespaceURI !== "http://www.w3.org/1999/xhtml") return;
    var def = customElements._defs[el.localName];
    if (!def) return;
    __ceDefinitions.set(el, def);
    __ceUpgrading = el;
    try { new def.ctor(); }
    catch (e) { if (__isHostLimitErr(e)) throw e; console.error("Uncaught (upgrading <" + def.name + ">) " + ((e && (e.stack || e.message)) || e)); return; }
    finally { __ceUpgrading = null; }
    for (var i = 0; i < def.observed.length; i++) {
        var v = el.getAttribute(def.observed[i]);
        if (v !== null) __ceCall(el, "attributeChangedCallback", [def.observed[i], null, v]);
    }
    if (el.isConnected) {
        __ceConnectedSet.add(el);
        __ceCall(el, "connectedCallback");
    }
}
// A node joined the document: elements already custom are told so, and those
// whose name is defined are upgraded.
function __ceConnected(node) {
    if (__ceCount === 0 || !node || !node.isConnected) return;
    __ceWalk(node, function (el) {
        if (__ceDefinitions.has(el)) {
            if (!__ceConnectedSet.has(el)) {
                __ceConnectedSet.add(el);
                __ceCall(el, "connectedCallback");
            }
        } else {
            __ceUpgrade(el);
        }
    });
}
function __ceDisconnected(node) {
    __ceWalk(node, function (el) {
        if (__ceDefinitions.has(el) && __ceConnectedSet.has(el)) {
            __ceConnectedSet.delete(el);
            __ceCall(el, "disconnectedCallback");
        }
    });
}
function __ceAttributeChanged(el, name, old, value) {
    var def = __ceDefinitions.get(el);
    if (def && def.observed.indexOf(name) >= 0) __ceCall(el, "attributeChangedCallback", [name, old, value]);
}

// A form control's value, as the HTML spec has it set: a <textarea>'s line
// breaks normalised to LF (a file with CRLF endings put in an editor), a
// single-line <input>'s stripped. A data property kept the CRs, and code
// reading `value` back -- a highlighter over a textarea -- doubled every line.
var __valueDescriptor = {
    configurable: true,
    enumerable: true,
    get: function () {
        if (this.tagName === "SELECT") { var i = __selectIndex(this); return i < 0 ? "" : this.options[i].value; }
        if (this.tagName === "OPTION") { var a = this.getAttribute("value"); return a !== null ? a : __optionText(this); }
        if (this._value !== undefined) return this._value;
        if (this.tagName === "TEXTAREA") return (this.textContent || "").replace(/\r\n?/g, "\n");
        if (this.tagName === "INPUT") {
            var aVal = this.getAttribute("value");
            if (aVal !== null) return aVal;
            var it = (this.getAttribute("type") || "text").toLowerCase();
            return (it === "checkbox" || it === "radio") ? "on" : "";
        }
        if (this.tagName === "BUTTON") return this.getAttribute("value") || "";
        return "";
    },
    set: function (v) {
        v = v === null || v === undefined ? "" : String(v);
        if (this.tagName === "SELECT") { __selectValue(this, v); return; }
        if (this.tagName === "OPTION") { this.setAttribute("value", v); return; }
        if (this.tagName === "BUTTON") { this.setAttribute("value", v); return; }
        if (this.tagName === "TEXTAREA") v = v.replace(/\r\n?/g, "\n");
        else if (this.tagName === "INPUT" && !/^(checkbox|radio|file|hidden|range|color)$/i.test(this.getAttribute && this.getAttribute("type") || "")) v = v.replace(/[\r\n]/g, "");
        if (this._value !== v) {
            this._value = v;
            __markMut(this);
        }
    }
};
Object.defineProperty(Element.prototype, "value", __valueDescriptor);
Object.defineProperty(HTMLInputElement.prototype, "value", __valueDescriptor);
Object.defineProperty(HTMLTextAreaElement.prototype, "value", __valueDescriptor);
Object.defineProperty(HTMLSelectElement.prototype, "value", __valueDescriptor);
Object.defineProperty(HTMLOptionElement.prototype, "value", __valueDescriptor);
Object.defineProperty(HTMLButtonElement.prototype, "value", __valueDescriptor);
Object.defineProperty(HTMLInputElement.prototype, "checked", {
    configurable: true,
    enumerable: true,
    get: function () { return this._checked !== undefined ? !!this._checked : this.hasAttribute("checked"); },
    set: function (v) {
        v = !!v;
        if (this._checked !== v) {
            this._checked = v;
            __markMut(this);
        }
    }
});
Object.defineProperty(HTMLInputElement.prototype, "indeterminate", {
    configurable: true,
    enumerable: true,
    get: function () { return !!this._indeterminate; },
    set: function (v) { this._indeterminate = !!v; }
});
Object.defineProperty(HTMLInputElement.prototype, "valueAsNumber", {
    configurable: true,
    enumerable: true,
    get: function () {
        var t = (this.getAttribute("type") || "text").toLowerCase();
        var s = String(this.value || "").trim();
        if (!s) return NaN;
        if (t === "number" || t === "range") return Number(s);
        if (t === "date" || t === "datetime-local" || t === "month" || t === "week") {
            var ts = Date.parse(s);
            return isNaN(ts) ? NaN : ts;
        }
        return NaN;
    },
    set: function (v) {
        var n = Number(v);
        if (isNaN(n) || !isFinite(n)) this.value = "";
        else this.value = String(n);
    }
});
Object.defineProperty(HTMLSelectElement.prototype, "type", {
    configurable: true, enumerable: true,
    get: function () { return this.multiple ? "select-multiple" : "select-one"; }
});
Object.defineProperty(HTMLTextAreaElement.prototype, "type", {
    configurable: true, enumerable: true,
    get: function () { return "textarea"; }
});
Object.defineProperty(HTMLFieldSetElement.prototype, "type", {
    configurable: true, enumerable: true,
    get: function () { return "fieldset"; }
});
// <select> and its <option>s, as the DOM has them: one option chosen (the
// first, until one is), `value` and `selectedIndex` the chosen one's, and
// choosing one unchoosing the rest. They were plain properties, so a
// select's value was "" and React's controlled selects read nothing back.
function __selectOf(option) {
    for (var n = option.parentNode; n && n.nodeType === 1; n = n.parentNode) if (n.tagName === "SELECT") return n;
    return null;
}
function __optionText(option) { return String(option.textContent || "").replace(/\s+/g, " ").trim(); }
function __selectIndex(sel) {
    var opts = sel.options || [], marked = -1;
    for (var i = 0; i < opts.length; i++) {
        var o = opts[i], on = o._sel !== undefined ? o._sel : o.hasAttribute("selected");
        if (on) { marked = i; if (sel.multiple) break; }
    }
    if (marked >= 0 || sel.multiple || sel._noChoice) return marked;
    for (var j = 0; j < opts.length; j++) if (!opts[j].disabled) return j;
    return -1;
}
function __selectValue(sel, v) {
    var opts = sel.options || [];
    for (var i = 0; i < opts.length; i++) if (opts[i].value === v) { opts[i].selected = true; return; }
    for (var k = 0; k < opts.length; k++) opts[k]._sel = false;
    sel._noChoice = true;
    __markMut(sel);
}
Object.defineProperty(Element.prototype, "selected", {
    configurable: true,
    get: function () {
        if (this.tagName !== "OPTION") return false;
        var sel = __selectOf(this);
        if (sel && !sel.multiple) return sel.options[__selectIndex(sel)] === this;
        return this._sel !== undefined ? this._sel : this.hasAttribute("selected");
    },
    set: function (v) {
        if (this.tagName !== "OPTION") return;
        v = !!v;
        var sel = __selectOf(this);
        if (sel && !sel.multiple && v) {
            var opts = sel.options;
            for (var i = 0; i < opts.length; i++) if (opts[i] !== this) opts[i]._sel = false;
        }
        if (sel && v) sel._noChoice = false;
        this._sel = v;
        __markMut(sel || this);
    }
});
Object.defineProperty(Element.prototype, "selectedIndex", {
    configurable: true,
    get: function () { return this.tagName === "SELECT" ? __selectIndex(this) : undefined; },
    set: function (i) {
        if (this.tagName !== "SELECT") return;
        var opts = this.options;
        i = Number(i);
        if (i >= 0 && i < opts.length) { opts[i].selected = true; return; }
        for (var k = 0; k < opts.length; k++) opts[k]._sel = false;
        this._noChoice = true;
        __markMut(this);
    }
});
Object.defineProperty(Element.prototype, "selectedOptions", {
    configurable: true,
    get: function () { return this.tagName === "SELECT" ? Array.prototype.filter.call(this.options, function (o) { return o.selected; }) : undefined; }
});
Object.defineProperty(Element.prototype, "text", {
    configurable: true,
    get: function () { return this.tagName === "OPTION" ? __optionText(this) : undefined; },
    set: function (v) { if (this.tagName === "OPTION") this.textContent = v; }
});
Object.defineProperty(Element.prototype, "label", {
    configurable: true,
    get: function () { if (this.tagName !== "OPTION" && this.tagName !== "OPTGROUP") return undefined; var a = this.getAttribute("label"); return a !== null ? a : (this.tagName === "OPTION" ? __optionText(this) : ""); },
    set: function (v) { this.setAttribute("label", v); }
});
// What a select shows: its chosen option's label (drawn as its text).
function __selectLabel(sel) {
    var i = __selectIndex(sel);
    return i < 0 ? "" : sel.options[i].label;
}

// A select's list, as a browser opens its own: on a press on the select,
// its options as rows below it, one chosen with a click; Escape or a press
// elsewhere closes it, and the arrow keys choose on a focused select. There
// was none: a select could not be changed at all.
var __selectPopup = null;
function __closeSelectPopup() {
    var p = __selectPopup;
    __selectPopup = null;
    if (p && p.list.parentNode) p.list.parentNode.removeChild(p.list);
    return p;
}
function __chooseOption(sel, index) {
    var opts = sel.options || [];
    if (index < 0 || index >= opts.length || opts[index].disabled || index === __selectIndex(sel)) return;
    opts[index].selected = true;
    sel.dispatchEvent(new Event("input", { bubbles: true }));
    sel.dispatchEvent(new Event("change", { bubbles: true }));
}
function __openSelectPopup(sel) {
    __closeSelectPopup();
    var opts = sel.options || [];
    if (!opts.length) return;
    var r = sel.getBoundingClientRect(), cs = __getComputedStyle(sel);
    // Placed in the body, from the document's corner -- or the body's, when
    // it is positioned and so what an absolute box is placed from.
    var left = r.left + (window.scrollX || 0), top = r.bottom + (window.scrollY || 0);
    if (doc.body && /^(relative|absolute|fixed|sticky)$/.test(__getComputedStyle(doc.body).position || "")) {
        var b = doc.body.getBoundingClientRect();
        left = r.left - b.left; top = r.bottom - b.top;
    }
    var list = doc.createElement("div");
    list.setAttribute("style", "position:absolute;left:" + left + "px;top:" + (top + 2) + "px;min-width:" + Math.max(r.width, 80) +
        "px;max-height:320px;overflow-y:auto;box-sizing:border-box;padding:4px 0;background:#ffffff;color:#111827;" +
        "border:1px solid #9ca3af;border-radius:6px;box-shadow:0 8px 24px rgba(0,0,0,0.35);z-index:2147483646;" +
        "font-family:" + (cs.fontFamily || "sans-serif") + ";font-size:" + (cs.fontSize || "14px") + ";line-height:1.3;text-align:left");
    var current = __selectIndex(sel);
    for (var i = 0; i < opts.length; i++) (function (i) {
        var o = opts[i], row = doc.createElement("div");
        row.textContent = o.label || "\u00a0";
        row.setAttribute("style", "padding:6px 14px;white-space:nowrap;" +
            (i === current ? "background:#2563eb;color:#ffffff;" : "") + (o.disabled ? "color:#9ca3af;" : ""));
        row.addEventListener("click", function () { __closeSelectPopup(); __chooseOption(sel, i); });
        list.appendChild(row);
    })(i);
    (doc.body || doc.documentElement).appendChild(list);
    __selectPopup = { sel: sel, list: list };
}
function __selectFrom(node) {
    for (var n = node; n && n.nodeType === 1; n = n.parentNode) if (n.tagName === "SELECT") return n;
    return null;
}
// Attributes their properties reflect, as an element's IDL attributes do:
// `script.type`, `link.rel`, `input.name`, `meta.content`... They were
// undefined, so a script asking `el.type === "application/json"` of the
// JSON `<script>` holding its settings concluded there was none (softn.com's
// apps then fetched a config that does not exist, and failed to open).
// Strings read "" when the attribute is absent, unless a default is given.
function __reflectAttr(classes, prop, attr, kind, dflt) {
    classes.forEach(function (cls) {
        if (!cls || Object.prototype.hasOwnProperty.call(cls.prototype, prop)) return;
        Object.defineProperty(cls.prototype, prop, {
            configurable: true, enumerable: true,
            get: kind === "bool"
                ? function () { return this.hasAttribute(attr); }
                : kind === "int"
                ? function () { var v = parseInt(this.getAttribute(attr), 10); return isNaN(v) ? dflt : v; }
                : function () { var v = this.getAttribute(attr); return v === null ? (dflt === undefined ? "" : dflt) : v; },
            set: kind === "bool"
                ? function (v) { if (v) this.setAttribute(attr, ""); else this.removeAttribute(attr); }
                : function (v) { this.setAttribute(attr, String(v)); }
        });
    });
}
function __reflectLater() {
    var E = __HTMLElementClass;
    __reflectAttr([E], "title", "title"); __reflectAttr([E], "lang", "lang"); __reflectAttr([E], "dir", "dir");
    __reflectAttr([E], "accessKey", "accesskey"); __reflectAttr([E], "slot", "slot"); __reflectAttr([E], "inert", "inert", "bool");
    __reflectAttr([E], "draggable", "draggable", "bool"); __reflectAttr([E], "spellcheck", "spellcheck", "bool");
    __reflectAttr([E], "autofocus", "autofocus", "bool"); __reflectAttr([E], "contentEditable", "contenteditable", "", "inherit");
    __reflectAttr([E], "tabIndex", "tabindex", "int", -1); __reflectAttr([E], "nonce", "nonce");
    __reflectAttr([HTMLScriptElement, HTMLStyleElement, HTMLLinkElement, HTMLSourceElement, HTMLEmbedElement, HTMLObjectElement, HTMLOListElement], "type", "type");
    __reflectAttr([HTMLButtonElement], "type", "type", "", "submit");
    __reflectAttr([HTMLInputElement], "type", "type", "", "text");
    __reflectAttr([HTMLInputElement, HTMLButtonElement, HTMLSelectElement, HTMLTextAreaElement, HTMLFormElement, HTMLIFrameElement,
        HTMLMetaElement, HTMLMapElement, HTMLOutputElement, HTMLFieldSetElement, HTMLSlotElement, HTMLObjectElement, HTMLImageElement, HTMLAnchorElement], "name", "name");
    __reflectAttr([HTMLAnchorElement, HTMLAreaElement, HTMLLinkElement], "rel", "rel");
    __reflectAttr([HTMLAnchorElement, HTMLAreaElement, HTMLFormElement, HTMLBaseElement], "target", "target");
    __reflectAttr([HTMLAnchorElement, HTMLAreaElement], "download", "download");
    __reflectAttr([HTMLAnchorElement, HTMLLinkElement], "hreflang", "hreflang");
    __reflectAttr([HTMLImageElement, HTMLAreaElement, HTMLInputElement], "alt", "alt");
    __reflectAttr([HTMLImageElement, HTMLSourceElement, HTMLLinkElement], "srcset", "srcset");
    __reflectAttr([HTMLImageElement, HTMLSourceElement, HTMLLinkElement], "sizes", "sizes");
    __reflectAttr([HTMLImageElement, HTMLIFrameElement], "loading", "loading", "", "eager");
    __reflectAttr([HTMLImageElement], "decoding", "decoding", "", "auto");
    __reflectAttr([HTMLMetaElement], "content", "content");
    __reflectAttr([HTMLMetaElement], "httpEquiv", "http-equiv");
    __reflectAttr([HTMLMetaElement, HTMLScriptElement], "charset", "charset");
    __reflectAttr([HTMLScriptElement], "async", "async", "bool"); __reflectAttr([HTMLScriptElement], "defer", "defer", "bool");
    __reflectAttr([HTMLScriptElement], "noModule", "nomodule", "bool");
    __reflectAttr([HTMLScriptElement, HTMLLinkElement, HTMLImageElement, HTMLMediaElement], "crossOrigin", "crossorigin", "", null);
    __reflectAttr([HTMLScriptElement, HTMLLinkElement], "integrity", "integrity");
    __reflectAttr([HTMLScriptElement, HTMLLinkElement, HTMLAnchorElement, HTMLAreaElement, HTMLImageElement, HTMLIFrameElement], "referrerPolicy", "referrerpolicy");
    __reflectAttr([HTMLLinkElement, HTMLStyleElement, HTMLSourceElement], "media", "media");
    __reflectAttr([HTMLLinkElement], "as", "as");
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement], "placeholder", "placeholder");
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLFormElement], "autocomplete", "autocomplete");
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement], "required", "required", "bool");
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement], "readOnly", "readonly", "bool");
    __reflectAttr([HTMLInputElement], "accept", "accept"); __reflectAttr([HTMLInputElement], "pattern", "pattern");
    __reflectAttr([HTMLInputElement, HTMLMeterElement, HTMLProgressElement], "max", "max");
    __reflectAttr([HTMLInputElement, HTMLMeterElement], "min", "min"); __reflectAttr([HTMLInputElement], "step", "step");
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement], "maxLength", "maxlength", "int", -1);
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement], "minLength", "minlength", "int", -1);
    __reflectAttr([HTMLInputElement, HTMLSelectElement], "size", "size", "int", 20);
    __reflectAttr([HTMLTextAreaElement], "rows", "rows", "int", 2); __reflectAttr([HTMLTextAreaElement], "cols", "cols", "int", 20);
    __reflectAttr([HTMLInputElement, HTMLTextAreaElement], "inputMode", "inputmode");
    __reflectAttr([HTMLLabelElement, HTMLOutputElement], "htmlFor", "for");
    __reflectAttr([HTMLFormElement], "method", "method", "", "get"); __reflectAttr([HTMLFormElement], "enctype", "enctype", "", "application/x-www-form-urlencoded");
    __reflectAttr([HTMLFormElement], "noValidate", "novalidate", "bool");
    __reflectAttr([HTMLButtonElement, HTMLInputElement], "formNoValidate", "formnovalidate", "bool");
    __reflectAttr([HTMLButtonElement, HTMLInputElement], "formAction", "formaction");
    __reflectAttr([HTMLButtonElement, HTMLInputElement], "formMethod", "formmethod");
    __reflectAttr([HTMLButtonElement, HTMLInputElement], "formEnctype", "formenctype");
    __reflectAttr([HTMLButtonElement, HTMLInputElement], "formTarget", "formtarget");
    [HTMLButtonElement, HTMLInputElement, HTMLSelectElement, HTMLTextAreaElement, HTMLFieldSetElement, HTMLLabelElement, HTMLOutputElement, HTMLObjectElement].forEach(function (C) {
        Object.defineProperty(C.prototype, "form", {
            configurable: true,
            get: function () {
                var fid = this.getAttribute("form");
                if (fid) {
                    var root = this.getRootNode ? this.getRootNode() : doc;
                    var f = root && root.getElementById ? root.getElementById(fid) : null;
                    return f && f.tagName === "FORM" ? f : null;
                }
                return this.closest ? this.closest("form") : null;
            }
        });
    });
    [HTMLInputElement, HTMLSelectElement, HTMLTextAreaElement, HTMLButtonElement].forEach(function (C) {
        Object.defineProperty(C.prototype, "validity", {
            configurable: true,
            get: function () {
                var val = String(this.value || "");
                var t = (this.type || "").toLowerCase();
                var customError = !!(this._validationMessage && this._validationMessage.length > 0);
                var valueMissing = false;
                if (!__isFormControlDisabled(this)) {
                    if (this.tagName === "INPUT" && t === "radio") {
                        var rname = this.getAttribute("name");
                        if (rname) {
                            var scope = this.form || (this.getRootNode ? this.getRootNode() : doc) || doc;
                            var radios = scope.querySelectorAll ? scope.querySelectorAll('input[type="radio"]') : [];
                            var anyReq = !!this.required, anyChecked = !!this.checked;
                            for (var ri = 0; ri < radios.length; ri++) {
                                var r = radios[ri];
                                if (r.getAttribute("name") === rname && (r.form || (r.getRootNode ? r.getRootNode() : doc)) === scope) {
                                    if (r.required) anyReq = true;
                                    if (r.checked) anyChecked = true;
                                }
                            }
                            valueMissing = anyReq && !anyChecked;
                        } else if (this.required) {
                            valueMissing = !this.checked;
                        }
                    } else if (this.required) {
                        if (this.tagName === "INPUT" && t === "checkbox") valueMissing = !this.checked;
                        else valueMissing = !val;
                    }
                }
                var typeMismatch = false;
                if (this.tagName === "INPUT" && val) {
                    if (t === "email" && !/^[^\s@]+@[^\s@]+$/.test(val)) typeMismatch = true;
                    else if (t === "url" && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(val)) typeMismatch = true;
                }
                var patternMismatch = false;
                var pat = this.getAttribute && this.getAttribute("pattern");
                if (pat && val) {
                    try { if (!(new RegExp("^(?:" + pat + ")$").test(val))) patternMismatch = true; } catch (e) {}
                }
                var rangeUnderflow = false, rangeOverflow = false, stepMismatch = false, badInput = false;
                if (this.tagName === "INPUT" && (t === "number" || t === "range") && val !== "") {
                    var num = Number(val);
                    if (isNaN(num)) {
                        badInput = true;
                    } else {
                        var minAttr = this.getAttribute("min");
                        var maxAttr = this.getAttribute("max");
                        var stepAttr = this.getAttribute("step");
                        var minNum = (minAttr !== null && minAttr !== "") ? Number(minAttr) : NaN;
                        var maxNum = (maxAttr !== null && maxAttr !== "") ? Number(maxAttr) : NaN;
                        if (!isNaN(minNum) && num < minNum) rangeUnderflow = true;
                        if (!isNaN(maxNum) && num > maxNum) rangeOverflow = true;
                        if (stepAttr !== null && stepAttr !== "" && String(stepAttr).toLowerCase() !== "any") {
                            var stepNum = Number(stepAttr);
                            if (isFinite(stepNum) && stepNum > 0) {
                                var base = !isNaN(minNum) ? minNum : 0;
                                var diff = Math.abs((num - base) / stepNum);
                                if (Math.abs(diff - Math.round(diff)) > 1e-6) stepMismatch = true;
                            }
                        }
                    }
                }
                var tooShort = false, tooLong = false;
                var minL = this.minLength, maxL = this.maxLength;
                if (val && typeof minL === "number" && minL > 0 && val.length < minL) tooShort = true;
                if (val && typeof maxL === "number" && maxL >= 0 && val.length > maxL) tooLong = true;
                var valid = !(badInput || customError || valueMissing || typeMismatch || patternMismatch || rangeUnderflow || rangeOverflow || stepMismatch || tooShort || tooLong);
                return {
                    badInput: badInput,
                    customError: customError,
                    patternMismatch: patternMismatch,
                    rangeOverflow: rangeOverflow,
                    rangeUnderflow: rangeUnderflow,
                    stepMismatch: stepMismatch,
                    tooLong: tooLong,
                    tooShort: tooShort,
                    typeMismatch: typeMismatch,
                    valueMissing: valueMissing,
                    valid: valid
                };
            }
        });
        Object.defineProperty(C.prototype, "validationMessage", {
            configurable: true,
            get: function () {
                if (this._validationMessage) return this._validationMessage;
                var v = this.validity;
                if (v.valueMissing) return "Please fill out this field.";
                if (v.typeMismatch) return "Please enter a valid value.";
                if (v.patternMismatch) return "Please match the requested format.";
                if (v.tooShort) return "Value is too short.";
                if (v.tooLong) return "Value is too long.";
                return "";
            }
        });
        Object.defineProperty(C.prototype, "willValidate", {
            configurable: true,
            get: function () {
                if (__isFormControlDisabled(this) || this.readOnly) return false;
                if (this.tagName === "INPUT" && /^(hidden|reset|button)$/i.test(this.type || "")) return false;
                if (this.tagName === "BUTTON" && /^(reset|button)$/i.test(this.type || "")) return false;
                return true;
            }
        });
        C.prototype.checkValidity = function () {
            if (!this.willValidate) return true;
            if (this.validity.valid) return true;
            this.dispatchEvent(new Event("invalid", { bubbles: false, cancelable: true }));
            return false;
        };
        C.prototype.reportValidity = function () { return this.checkValidity(); };
        C.prototype.setCustomValidity = function (msg) { this._validationMessage = String(msg || ""); };
    });
    __reflectAttr([HTMLTableCellElement], "colSpan", "colspan", "int", 1); __reflectAttr([HTMLTableCellElement], "rowSpan", "rowspan", "int", 1);
    __reflectAttr([HTMLTableCellElement], "headers", "headers"); __reflectAttr([HTMLTableCellElement], "scope", "scope");
    __reflectAttr([HTMLMediaElement], "autoplay", "autoplay", "bool"); __reflectAttr([HTMLMediaElement], "loop", "loop", "bool");
    __reflectAttr([HTMLMediaElement], "muted", "muted", "bool"); __reflectAttr([HTMLMediaElement], "controls", "controls", "bool");
    __reflectAttr([HTMLMediaElement], "preload", "preload", "", "auto"); __reflectAttr([HTMLVideoElement], "poster", "poster");
    __reflectAttr([HTMLVideoElement], "playsInline", "playsinline", "bool");
    __reflectAttr([HTMLIFrameElement], "allow", "allow"); __reflectAttr([HTMLIFrameElement], "sandbox", "sandbox"); __reflectAttr([HTMLIFrameElement], "srcdoc", "srcdoc");
    __reflectAttr([HTMLTimeElement], "dateTime", "datetime");
    __reflectAttr([HTMLDetailsElement, HTMLDialogElement], "open", "open", "bool");
    __reflectAttr([HTMLOListElement], "reversed", "reversed", "bool"); __reflectAttr([HTMLOListElement], "start", "start", "int", 1);
    __reflectAttr([HTMLQuoteElement, HTMLModElement], "cite", "cite");
    __reflectAttr([HTMLTrackElement], "kind", "kind", "", "subtitles"); __reflectAttr([HTMLTrackElement], "srclang", "srclang");
    __reflectAttr([HTMLTrackElement], "label", "label"); // an option's and an optgroup's: their text without one (Element.prototype.label)
    __reflectAttr([HTMLOptionElement], "defaultSelected", "selected", "bool");
    __reflectAttr([HTMLInputElement], "defaultChecked", "checked", "bool");
    __reflectAttr([HTMLInputElement], "defaultValue", "value");
    __reflectAttr([HTMLInputElement, HTMLSelectElement], "multiple", "multiple", "bool");
}

// `<style>.sheet` / `<link rel="stylesheet">.sheet`: returns a live CSSStyleSheet
// while connected so CSS-in-JS / FAST / Fluent / Lit can call `insertRule()` and
// `cssRules[i].style.setProperty(...)`.
Object.defineProperty(Element.prototype, "sheet", {
    configurable: true,
    get: function () {
        if (this.tagName !== "STYLE" && !(this.tagName === "LINK" && /\bstylesheet\b/i.test(this.getAttribute("rel") || ""))) {
            return undefined;
        }
        if (!this.isConnected) return null;
        if (!this._sheet) {
            var s = new CSSStyleSheet();
            s.ownerNode = this;
            if (this.tagName === "STYLE") {
                var txt = this.textContent || "";
                if (txt) {
                    s._rawText = txt;
                    s._cssRules = null;
                }
            }
            this._sheet = s;
        }
        return this._sheet;
    }
});

// Boolean attributes their properties reflect: `el.hidden = true` must hide
// it (a menu, a placeholder), and `button.disabled` must reach `:disabled`.
["hidden", "disabled"].forEach(function (name) {
    Object.defineProperty(Element.prototype, name, {
        configurable: true,
        get: function () { return this.hasAttribute(name); },
        set: function (v) { if (v) this.setAttribute(name, ""); else this.removeAttribute(name); }
    });
});

// Whether the element is shown, as far as the attributes and inline styles
// on it and its ancestors say.
Element.prototype.checkVisibility = function () {
    for (var n = this; n && n.nodeType === 1; n = n.parentNode) {
        if (n.hasAttribute("hidden") || (n.style && n.style.display === "none")) return false;
    }
    return true;
};

// Thrown by DOM APIs; the router checks `err instanceof DOMException` in its
// history.pushState fallback path.
var DOMException = class DOMException extends Error {
    constructor(message, name) {
        super(message);
        this.name = name || "Error";
        this.message = message || "";
    }
};

var Event = class Event {
    constructor(type,opts) { opts=opts||{}; this.type=type; this.bubbles=!!opts.bubbles; this.cancelable=!!opts.cancelable; this.composed=!!opts.composed; this.target=null; this.currentTarget=null; this.defaultPrevented=false; this._stopped=false; this._immStopped=false; }
    initEvent(type, bubbles, cancelable) { this.type=String(type); this.bubbles=!!bubbles; this.cancelable=!!cancelable; }
    preventDefault() { if (this.cancelable !== false) this.defaultPrevented=true; }
    stopPropagation() { this._stopped=true; }
    stopImmediatePropagation() { this._stopped=true; this._immStopped=true; }
    composedPath() {
        var path = [], n = this.target;
        while (n) { path.push(n); n = n.parentNode || n.host || null; }
        if (path.length && path[path.length - 1] === doc) path.push(window);
        return path;
    }
};
var CustomEvent = class CustomEvent extends Event {
    constructor(type,opts) { super(type,opts); this.detail=(opts&&opts.detail!==undefined)?opts.detail:null; }
    initCustomEvent(type, bubbles, cancelable, detail) {
        this.initEvent(type, bubbles, cancelable);
        this.detail = detail === undefined ? null : detail;
    }
};
Event.NONE = 0; Event.CAPTURING_PHASE = 1; Event.AT_TARGET = 2; Event.BUBBLING_PHASE = 3;
var NodeFilter = {
    FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3,
    SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4,
    SHOW_CDATA_SECTION: 8, SHOW_ENTITY_REFERENCE: 16, SHOW_ENTITY: 32,
    SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256,
    SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024, SHOW_NOTATION: 2048
};

// Event's family, for pages that make their own (`new KeyboardEvent(...)`),
// build on one (monaco declares `class extends UIEvent` as it loads, and
// everything that imports it failed with it) or ask `instanceof MouseEvent`.
// Each takes its fields from the init dictionary, or as browsers default them.
function __eventInit(ev, opts, fields) {
    for (var k in fields) {
        var v = opts && opts[k] !== undefined ? opts[k] : fields[k];
        ev[k] = Array.isArray(v) ? v.slice() : v;
    }
}
function __modifierState(key) {
    return key === "Control" ? !!this.ctrlKey : key === "Shift" ? !!this.shiftKey
        : key === "Alt" ? !!this.altKey : key === "Meta" ? !!this.metaKey : false;
}
var __modifierFields = {ctrlKey:false, shiftKey:false, altKey:false, metaKey:false};
var __mouseFields = {screenX:0, screenY:0, clientX:0, clientY:0, movementX:0, movementY:0,
    ctrlKey:false, shiftKey:false, altKey:false, metaKey:false, button:0, buttons:0, relatedTarget:null};
var UIEvent = class UIEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {view:null, detail:0}); }
};
var MouseEvent = class MouseEvent extends UIEvent {
    constructor(type,opts) {
        super(type,opts); __eventInit(this, opts, __mouseFields);
        this.pageX = this.offsetX = this.x = this.clientX;
        this.pageY = this.offsetY = this.y = this.clientY;
    }
    getModifierState(key) { return __modifierState.call(this, key); }
};
var PointerEvent = class PointerEvent extends MouseEvent {
    constructor(type,opts) {
        super(type,opts);
        __eventInit(this, opts, {pointerId:0, width:1, height:1, pressure:0, tangentialPressure:0,
            tiltX:0, tiltY:0, twist:0, pointerType:"", isPrimary:false});
    }
    getCoalescedEvents() { return []; }
    getPredictedEvents() { return []; }
};
var WheelEvent = class WheelEvent extends MouseEvent {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {deltaX:0, deltaY:0, deltaZ:0, deltaMode:0}); }
};
WheelEvent.DOM_DELTA_PIXEL = 0; WheelEvent.DOM_DELTA_LINE = 1; WheelEvent.DOM_DELTA_PAGE = 2;
var DragEvent = class DragEvent extends MouseEvent {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {dataTransfer:null}); }
};
var KeyboardEvent = class KeyboardEvent extends UIEvent {
    constructor(type,opts) {
        super(type,opts);
        __eventInit(this, opts, {key:"", code:"", location:0, repeat:false, isComposing:false,
            charCode:0, keyCode:0, which:0});
        __eventInit(this, opts, __modifierFields);
    }
    getModifierState(key) { return __modifierState.call(this, key); }
};
KeyboardEvent.DOM_KEY_LOCATION_STANDARD = 0; KeyboardEvent.DOM_KEY_LOCATION_LEFT = 1;
KeyboardEvent.DOM_KEY_LOCATION_RIGHT = 2; KeyboardEvent.DOM_KEY_LOCATION_NUMPAD = 3;
var FocusEvent = class FocusEvent extends UIEvent {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {relatedTarget:null}); }
};
var InputEvent = class InputEvent extends UIEvent {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {data:null, inputType:"", isComposing:false, dataTransfer:null}); }
    getTargetRanges() { return []; }
};
var CompositionEvent = class CompositionEvent extends UIEvent {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {data:""}); }
};
var TouchEvent = class TouchEvent extends UIEvent {
    constructor(type,opts) {
        super(type,opts);
        __eventInit(this, opts, {touches:[], targetTouches:[], changedTouches:[]});
        __eventInit(this, opts, __modifierFields);
    }
};
var ClipboardEvent = class ClipboardEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {clipboardData:null}); }
};
var ErrorEvent = class ErrorEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {message:"", filename:"", lineno:0, colno:0, error:null}); }
};
var MessageEvent = class MessageEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {data:null, origin:"", lastEventId:"", source:null, ports:[]}); }
};
var ProgressEvent = class ProgressEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {lengthComputable:false, loaded:0, total:0}); }
};
var PopStateEvent = class PopStateEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {state:null}); }
};
var HashChangeEvent = class HashChangeEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {oldURL:"", newURL:""}); }
};
var PageTransitionEvent = class PageTransitionEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {persisted:false}); }
};
var StorageEvent = class StorageEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {key:null, oldValue:null, newValue:null, url:"", storageArea:null}); }
};
var SubmitEvent = class SubmitEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {submitter:null}); }
};
var AnimationEvent = class AnimationEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {animationName:"", elapsedTime:0, pseudoElement:""}); }
};
var TransitionEvent = class TransitionEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {propertyName:"", elapsedTime:0, pseudoElement:""}); }
};
var PromiseRejectionEvent = class PromiseRejectionEvent extends Event {
    constructor(type,opts) { super(type,opts); __eventInit(this, opts, {promise:null, reason:undefined}); }
};

// The class a browser gives an event of this type, for the events the host
// dispatches: they are plain objects, made what they are by this.
function __nativeEventClass(type) {
    type = String(type);
    if (type.indexOf("pointer") >= 0) return PointerEvent;
    if (type === "wheel") return WheelEvent;
    if (type.lastIndexOf("drag", 0) === 0 || type === "drop") return DragEvent;
    if (type.lastIndexOf("mouse", 0) === 0 || type === "click" || type === "dblclick"
        || type === "auxclick" || type === "contextmenu") return MouseEvent;
    if (type.lastIndexOf("key", 0) === 0) return KeyboardEvent;
    if (type.lastIndexOf("focus", 0) === 0 || type === "blur") return FocusEvent;
    if (type === "input" || type === "beforeinput") return InputEvent;
    if (type.lastIndexOf("composition", 0) === 0) return CompositionEvent;
    if (type.lastIndexOf("touch", 0) === 0) return TouchEvent;
    if (type === "copy" || type === "cut" || type === "paste") return ClipboardEvent;
    if (type === "resize") return UIEvent;
    return Event;
}

var __moObservers = [];
var __moPending = [];
var __moCount = 0;
var __moAttrOldCount = 0;
var __moSubtreeCount = 0;
var __moScheduled = false;
var __moSuppressTarget = null;
function __moSyncCounts() {
    __moCount = __moObservers.length;
    var oldCnt = 0, subCnt = 0;
    for (var i = 0; i < __moObservers.length; i++) {
        var regs = __moObservers[i]._regs;
        for (var j = 0; j < regs.length; j++) {
            if (regs[j].opts.attributeOldValue) oldCnt++;
            if (regs[j].opts.subtree) subCnt++;
        }
    }
    __moAttrOldCount = oldCnt;
    __moSubtreeCount = subCnt;
}
function __moFlush() {
    __moScheduled = false;
    var list = __moPending;
    if (list.length === 0) return;
    __moPending = [];
    for (var i = 0; i < list.length; i++) {
        var obs = list[i];
        if (obs._records.length === 0) continue;
        var recs = obs._records.splice(0, obs._records.length);
        try { obs._cb.call(obs, recs, obs); }
        catch (e) { if (__isHostLimitErr(e)) throw e; console.error("Uncaught (in MutationObserver) " + ((e && (e.stack || e.message)) || e)); }
    }
}
function __moRegMatches(o, type, attrName) {
    if (type === "attributes") {
        if (!o.attributes) return false;
        if (o.attributeFilter && o.attributeFilter.indexOf(attrName) < 0) return false;
        return true;
    }
    if (type === "childList") return !!o.childList;
    if (type === "characterData") return !!o.characterData;
    return false;
}
function __moNotify(target, type, attrName, oldValue, addedNodes, removedNodes) {
    if (__moCount === 0 || !target || target === __moSuppressTarget) return;
    var direct = target._moRegs;
    if (!direct && __moSubtreeCount === 0) return;
    var matchedObs = null;
    var matchedOld = null;
    if (direct) {
        for (var i = 0; i < direct.length; i++) {
            var reg = direct[i];
            var o = reg.opts;
            if (!__moRegMatches(o, type, attrName)) continue;
            var wantOld = (type === "attributes" && o.attributeOldValue) || (type === "characterData" && o.characterDataOldValue);
            var obs = reg.obs;
            if (!matchedObs) { matchedObs = [obs]; matchedOld = [wantOld]; }
            else {
                var idx = matchedObs.indexOf(obs);
                if (idx < 0) { matchedObs.push(obs); matchedOld.push(wantOld); }
                else if (wantOld) { matchedOld[idx] = true; }
            }
        }
    }
    if (__moSubtreeCount > 0) {
        for (var p = target._parentNode; p; p = p._parentNode) {
            var sub = p._moSubtree;
            if (!sub) continue;
            for (var j = 0; j < sub.length; j++) {
                var sreg = sub[j];
                var so = sreg.opts;
                if (!__moRegMatches(so, type, attrName)) continue;
                var sWantOld = (type === "attributes" && so.attributeOldValue) || (type === "characterData" && so.characterDataOldValue);
                var sobs = sreg.obs;
                if (!matchedObs) { matchedObs = [sobs]; matchedOld = [sWantOld]; }
                else {
                    var sidx = matchedObs.indexOf(sobs);
                    if (sidx < 0) { matchedObs.push(sobs); matchedOld.push(sWantOld); }
                    else if (sWantOld) { matchedOld[sidx] = true; }
                }
            }
        }
    }
    if (!matchedObs) return;
    for (var k = 0; k < matchedObs.length; k++) {
        var mo = matchedObs[k];
        if (mo._records.length === 0) __moPending.push(mo);
        mo._records.push({
            type: type,
            target: target,
            addedNodes: addedNodes || [],
            removedNodes: removedNodes || [],
            previousSibling: null,
            nextSibling: null,
            attributeName: attrName || null,
            attributeNamespace: null,
            oldValue: matchedOld[k] ? oldValue : null
        });
    }
    if (!__moScheduled) {
        __moScheduled = true;
        __zippMicrotask(__moFlush);
    }
}
// `__styleProxyHandler` already emits MutationObserver records for inline style edits,
// so no secondary wrapper Proxy is needed.
function __moWatchStyle() {}
function __moRemoveTargetReg(target, obs) {
    if (!target) return;
    var regs = target._moRegs;
    if (regs) {
        for (var i = regs.length - 1; i >= 0; i--) {
            if (regs[i].obs === obs) regs.splice(i, 1);
        }
        if (regs.length === 0) target._moRegs = null;
    }
    var sub = target._moSubtree;
    if (sub) {
        for (var j = sub.length - 1; j >= 0; j--) {
            if (sub[j].obs === obs) sub.splice(j, 1);
        }
        if (sub.length === 0) target._moSubtree = null;
    }
}
var MutationObserver = class MutationObserver {
    constructor(cb) {
        if (typeof cb !== "function") throw new TypeError("MutationObserver callback must be a function");
        this._cb = cb;
        this._regs = [];
        this._records = [];
    }
    observe(target, options) {
        if (!target) throw new TypeError("MutationObserver.observe requires a Node target");
        var opts = options || {};
        var norm = {
            childList: !!opts.childList,
            attributes: opts.attributes !== undefined ? !!opts.attributes : !!(opts.attributeOldValue || opts.attributeFilter),
            characterData: opts.characterData !== undefined ? !!opts.characterData : !!opts.characterDataOldValue,
            subtree: !!opts.subtree,
            attributeOldValue: !!opts.attributeOldValue,
            characterDataOldValue: !!opts.characterDataOldValue,
            attributeFilter: Array.isArray(opts.attributeFilter) ? opts.attributeFilter.slice() : null
        };
        if (!norm.childList && !norm.attributes && !norm.characterData) {
            throw new TypeError("MutationObserver.observe: at least one of childList, attributes, or characterData must be true");
        }
        if (norm.attributes && (!norm.attributeFilter || norm.attributeFilter.indexOf("style") >= 0)) {
            __moWatchStyle(target);
        }
        var reg = null;
        for (var i = 0; i < this._regs.length; i++) {
            if (this._regs[i].target === target) {
                reg = this._regs[i];
                reg.opts = norm;
                break;
            }
        }
        if (!reg) {
            reg = { obs: this, target: target, opts: norm };
            this._regs.push(reg);
            var regs = target._moRegs || (target._moRegs = []);
            regs.push(reg);
        }
        var sub = target._moSubtree;
        if (norm.subtree) {
            if (!sub) target._moSubtree = [reg];
            else if (sub.indexOf(reg) < 0) sub.push(reg);
        } else if (sub) {
            var si = sub.indexOf(reg);
            if (si >= 0) sub.splice(si, 1);
            if (sub.length === 0) target._moSubtree = null;
        }
        if (__moObservers.indexOf(this) < 0) {
            __moObservers.push(this);
        }
        __moSyncCounts();
    }
    disconnect() {
        for (var r = 0; r < this._regs.length; r++) {
            __moRemoveTargetReg(this._regs[r].target, this);
        }
        this._regs = [];
        this._records = [];
        var idx = __moObservers.indexOf(this);
        if (idx >= 0) {
            __moObservers.splice(idx, 1);
        }
        __moSyncCounts();
    }
    takeRecords() {
        return this._records.splice(0, this._records.length);
    }
};

// --- Selectors (querySelector, matches, closest) ---
//
// Selector lists of compound selectors -- type, `#id`, `.class`, attribute
// tests with every operator and the `i`/`s` flags, pseudo-classes -- joined
// by the four combinators, and `:not`/`:is`/`:where`/`:has`/`:nth-*()` taking
// selectors in turn. Escapes are understood (Tailwind's `hover\:bg-x`). An
// invalid selector throws SyntaxError, as in a browser. This used to match
// only a bare `#id`, `.class` or tag, so `script[type="application/json"]`,
// `.a > .b` or `[data-target~="x"]` found nothing, and so did every custom
// element looking for its parts.
var __selCache = new Map();
function __selError(text) {
    return new DOMException("Failed to execute 'querySelector' on 'Document': '" + text + "' is not a valid selector.", "SyntaxError");
}
function __selParse(text) {
    var hit = __selCache.get(text);
    if (hit) return hit;
    var s = String(text), i = 0;
    function ws() { while (i < s.length && /[ \t\n\r\f]/.test(s[i])) i++; }
    function ident() {
        var out = "";
        while (i < s.length) {
            var c = s[i];
            if (c === "\\") {
                var hex = /^[0-9a-fA-F]{1,6}[ \t\n\r\f]?/.exec(s.slice(i + 1));
                if (hex) { out += String.fromCodePoint(parseInt(hex[0], 16) || 0xfffd); i += 1 + hex[0].length; }
                else { out += s[i + 1] || ""; i += 2; }
            } else if (/[-_a-zA-Z0-9]/.test(c) || c.charCodeAt(0) >= 0x80) { out += c; i++; }
            else break;
        }
        if (!out) throw __selError(text);
        return out;
    }
    function str() {
        var q = s[i++], out = "";
        while (i < s.length && s[i] !== q) {
            if (s[i] === "\\") { out += s[i + 1] || ""; i += 2; } else out += s[i++];
        }
        if (s[i] !== q) throw __selError(text);
        i++;
        return out;
    }
    // `an+b`, `odd`, `even`, then optionally `of <selector list>`.
    function nth() {
        ws();
        var m = /^(odd|even|[+-]?\d*n(?:\s*[+-]\s*\d+)?|[+-]?\d+)/i.exec(s.slice(i));
        if (!m) throw __selError(text);
        i += m[0].length;
        var t = m[0].replace(/\s+/g, "").toLowerCase(), a, b;
        if (t === "odd") { a = 2; b = 1; }
        else if (t === "even") { a = 2; b = 0; }
        else if (t.indexOf("n") < 0) { a = 0; b = parseInt(t, 10); }
        else {
            var parts = t.split("n");
            a = parts[0] === "" || parts[0] === "+" ? 1 : parts[0] === "-" ? -1 : parseInt(parts[0], 10);
            b = parts[1] ? parseInt(parts[1], 10) : 0;
        }
        ws();
        var of = null;
        if (/^of[ \t\n\r\f]/i.test(s.slice(i))) { i += 2; of = list(false); }
        return { a: a, b: b, of: of };
    }
    function compound() {
        var c = { tag: null, tests: [] };
        if (s[i] === "*") { i++; c.tag = "*"; }
        else if (i < s.length && /[-_a-zA-Z\\]/.test(s[i]) || s.charCodeAt(i) >= 0x80) c.tag = ident().toLowerCase();
        for (;;) {
            var ch = s[i];
            if (ch === "#") { i++; c.tests.push({ k: "id", v: ident() }); }
            else if (ch === ".") { i++; c.tests.push({ k: "class", v: ident() }); }
            else if (ch === "[") {
                i++; ws();
                var name = ident(); ws();
                var op = null, val = null, flag = "";
                var m = /^([~|^$*]?=)/.exec(s.slice(i));
                if (m) {
                    op = m[1]; i += op.length; ws();
                    val = s[i] === '"' || s[i] === "'" ? str() : ident();
                    ws();
                    if (/[iIsS]/.test(s[i] || "")) { flag = s[i].toLowerCase(); i++; ws(); }
                }
                if (s[i] !== "]") throw __selError(text);
                i++;
                c.tests.push({ k: "attr", name: name.toLowerCase(), op: op, v: val, ci: flag === "i" });
            } else if (ch === ":") {
                i++;
                if (s[i] === ":") { i++; ident(); c.tests.push({ k: "never" }); if (s[i] === "(") skipArgs(); continue; }
                var p = ident().toLowerCase();
                if (s[i] === "(") {
                    i++;
                    var arg;
                    if (p === "not" || p === "is" || p === "where" || p === "matches" || p === "-webkit-any") arg = list(false);
                    else if (p === "has") arg = list(true);
                    else if (/^nth-(last-)?(child|of-type)$/.test(p)) arg = nth();
                    else if (p === "lang" || p === "dir" || p === "state") { ws(); arg = s[i] === '"' || s[i] === "'" ? str() : ident(); ws(); }
                    else throw __selError(text);
                    if (s[i] !== ")") throw __selError(text);
                    i++;
                    c.tests.push({ k: "pseudo", p: p, arg: arg });
                } else {
                    if (!(p in __selPseudo)) throw __selError(text);
                    c.tests.push({ k: "pseudo", p: p });
                }
            } else break;
        }
        if (c.tag === null && !c.tests.length) throw __selError(text);
        return c;
    }
    function skipArgs() { var depth = 0; do { if (s[i] === "(") depth++; else if (s[i] === ")") depth--; i++; } while (depth > 0 && i < s.length); }
    // A complex selector, stored right to left: [compound, combinator, compound, ...].
    function complex(relative) {
        ws();
        var parts = [], comb = null;
        if (relative && /[>+~]/.test(s[i])) { comb = s[i++]; ws(); }
        else if (relative) comb = " ";
        if (relative) parts.push({ tag: null, tests: [{ k: "pseudo", p: "scope" }] }, comb);
        parts.push(compound());
        for (;;) {
            var before = i;
            ws();
            var ch = s[i];
            if (ch === ">" || ch === "+" || ch === "~") { i++; ws(); parts.push(ch, compound()); }
            else if (i > before && i < s.length && ch !== "," && ch !== ")") parts.push(" ", compound());
            else break;
        }
        return parts.reverse();
    }
    function list(relative) {
        var out = [complex(relative)];
        ws();
        while (s[i] === ",") { i++; out.push(complex(relative)); ws(); }
        return out;
    }
    var result = list(false);
    ws();
    if (i < s.length) throw __selError(text);
    if (__selCache.size > 2000) __selCache.clear();
    __selCache.set(text, result);
    return result;
}

function __hasClass(el, cls) {
    var s = el._className;
    if (!s || !cls) return false;
    if (s === cls) return true;
    var len = cls.length, slen = s.length, idx = 0;
    while ((idx = s.indexOf(cls, idx)) >= 0) {
        var beforeOk = idx === 0 || s.charCodeAt(idx - 1) <= 32;
        var afterPos = idx + len;
        var afterOk = afterPos === slen || s.charCodeAt(afterPos) <= 32;
        if (beforeOk && afterOk) return true;
        idx = afterPos;
    }
    return false;
}
function __hasAttr(el, name) {
    return !!(el._attributes && Object.prototype.hasOwnProperty.call(el._attributes, name));
}
function __selElementSiblings(el) {
    var p = el._parentNode;
    if (!p) return [el];
    var out = [], kids = p._childNodes;
    for (var i = 0; i < kids.length; i++) if (kids[i].nodeType === 1) out.push(kids[i]);
    return out;
}
function __selNth(el, f, last, ofType, scope) {
    if (!f.of) {
        var pos = 1, cur = last ? el._nextSibling : el._prevSibling;
        var tag = ofType ? el.localName : null;
        while (cur) {
            if (cur.nodeType === 1 && (!ofType || cur.localName === tag)) pos++;
            cur = last ? cur._nextSibling : cur._prevSibling;
        }
        if (f.a === 0) return pos === f.b;
        var k0 = (pos - f.b) / f.a;
        return k0 >= 0 && Math.floor(k0) === k0;
    }
    var sibs = __selElementSiblings(el);
    if (ofType) sibs = sibs.filter(function (n) { return n.localName === el.localName; });
    sibs = sibs.filter(function (n) { return __selMatchList(n, f.of, scope); });
    var idx = sibs.indexOf(el);
    if (idx < 0) return false;
    var pos2 = last ? sibs.length - idx : idx + 1;
    if (f.a === 0) return pos2 === f.b;
    var k = (pos2 - f.b) / f.a;
    return k >= 0 && Math.floor(k) === k;
}
function __selFormControl(el) {
    var l = el.localName;
    return l === "button" || l === "input" || l === "select" || l === "textarea" || l === "optgroup" || l === "option" || l === "fieldset";
}
// Pseudo-classes without arguments. A state this shim does not have (hover,
// a link visited) never matches, as on a page the user has not touched.
var __selPseudo = {
    "root": function (el) { return el._parentNode !== null && el._parentNode.nodeType === 9; },
    "scope": function (el, scope) { return scope ? el === scope : el._parentNode !== null && el._parentNode.nodeType === 9; },
    "first-child": function (el) { for (var n = el._prevSibling; n; n = n._prevSibling) if (n.nodeType === 1) return false; return true; },
    "last-child": function (el) { for (var n = el._nextSibling; n; n = n._nextSibling) if (n.nodeType === 1) return false; return true; },
    "only-child": function (el) {
        for (var p = el._prevSibling; p; p = p._prevSibling) if (p.nodeType === 1) return false;
        for (var n = el._nextSibling; n; n = n._nextSibling) if (n.nodeType === 1) return false;
        return true;
    },
    "first-of-type": function (el) {
        var tag = el.localName;
        for (var n = el._prevSibling; n; n = n._prevSibling) if (n.nodeType === 1 && n.localName === tag) return false;
        return true;
    },
    "last-of-type": function (el) {
        var tag = el.localName;
        for (var n = el._nextSibling; n; n = n._nextSibling) if (n.nodeType === 1 && n.localName === tag) return false;
        return true;
    },
    "only-of-type": function (el) {
        var tag = el.localName;
        for (var p = el._prevSibling; p; p = p._prevSibling) if (p.nodeType === 1 && p.localName === tag) return false;
        for (var n = el._nextSibling; n; n = n._nextSibling) if (n.nodeType === 1 && n.localName === tag) return false;
        return true;
    },
    "empty": function (el) {
        var kids = el._childNodes;
        for (var i = 0; i < kids.length; i++) {
            var n = kids[i];
            if (n.nodeType === 1 || (n.nodeType === 3 && n.data)) return false;
        }
        return true;
    },
    "checked": function (el) { return el.localName === "option" ? !!el.selected : el.localName === "input" && !!el.checked && /^(checkbox|radio)$/i.test(el.getAttribute("type") || ""); },
    "disabled": function (el) { return __selFormControl(el) && __isFormControlDisabled(el); },
    "enabled": function (el) { return __selFormControl(el) && !__isFormControlDisabled(el); },
    "required": function (el) { return __hasAttr(el, "required"); },
    "optional": function (el) { return __selFormControl(el) && !__hasAttr(el, "required"); },
    "read-only": function (el) { return (el.localName !== "input" && el.localName !== "textarea") || __hasAttr(el, "readonly") || __isFormControlDisabled(el); },
    "read-write": function (el) { return (el.localName === "input" || el.localName === "textarea") && !__hasAttr(el, "readonly") && !__isFormControlDisabled(el); },
    "link": function (el) { return (el.localName === "a" || el.localName === "area") && __hasAttr(el, "href"); },
    "any-link": function (el) { return (el.localName === "a" || el.localName === "area") && __hasAttr(el, "href"); },
    "defined": function (el) { return el.localName.indexOf("-") < 0 || __ceDefinitions.has(el); },
    "open": function (el) { return __hasAttr(el, "open"); },
    "popover-open": function (el) { return !!el._popoverOpen; },
    "focus": function (el) { return doc.activeElement === el; },
    "focus-visible": function (el) { return doc.activeElement === el; },
    "focus-within": function (el) { var a = doc.activeElement; return !!a && el.contains(a); },
    "placeholder-shown": function (el) { return __hasAttr(el, "placeholder") && !el.value; },
    "hover": function () { return false; }, "active": function () { return false; }, "visited": function () { return false; },
    "target": function (el) { var h = (typeof loc !== "undefined" && loc.hash) ? loc.hash.slice(1) : ""; return !!h && el.id === h; },
    "modal": function (el) { return el.localName === "dialog" && !!el._isModal && el.hasAttribute("open"); },
    "fullscreen": function () { return false; },
    "indeterminate": function (el) { return (el.localName === "input" && !!el.indeterminate) || (el.localName === "progress" && !el.hasAttribute("value")); },
    "autofill": function () { return false; }, "-webkit-autofill": function () { return false; },
    "invalid": function (el) {
        if (el.localName === "form") return !el.checkValidity || !!(el.querySelector && el.querySelector("input:invalid,select:invalid,textarea:invalid"));
        return __selFormControl(el) && !!el.willValidate && !!(el.validity && !el.validity.valid);
    },
    "user-invalid": function () { return false; },
    "valid": function (el) {
        if (el.localName === "form") return !(el.querySelector && el.querySelector("input:invalid,select:invalid,textarea:invalid"));
        return __selFormControl(el) && (!el.willValidate || !!(el.validity && el.validity.valid));
    },
    "user-valid": function () { return false; },
    "in-range": function (el) {
        if (el.localName !== "input" || (!el.hasAttribute("min") && !el.hasAttribute("max"))) return false;
        var v = el.validity;
        return !!(v && !v.rangeUnderflow && !v.rangeOverflow && !v.badInput);
    },
    "out-of-range": function (el) {
        if (el.localName !== "input" || (!el.hasAttribute("min") && !el.hasAttribute("max"))) return false;
        var v = el.validity;
        return !!(v && (v.rangeUnderflow || v.rangeOverflow));
    },
    "default": function () { return false; },
    "playing": function () { return false; }, "paused": function () { return false; }, "host": function () { return false; },
};
function __selAttr(el, t) {
    var v = el.getAttribute(t.name);
    if (v === null) return false;
    if (t.op === null) return true;
    var want = t.v;
    if (t.ci) { v = v.toLowerCase(); want = want.toLowerCase(); }
    switch (t.op) {
        case "=": return v === want;
        case "~=": return want !== "" && !/\s/.test(want) && v.split(/[ \t\n\r\f]+/).indexOf(want) >= 0;
        case "|=": return v === want || v.indexOf(want + "-") === 0;
        case "^=": return want !== "" && v.indexOf(want) === 0;
        case "$=": return want !== "" && v.slice(-want.length) === want;
        case "*=": return want !== "" && v.indexOf(want) >= 0;
    }
    return false;
}
function __selCompound(el, c, scope) {
    if (c.tag && c.tag !== "*" && el.localName.toLowerCase() !== c.tag) return false;
    for (var i = 0; i < c.tests.length; i++) {
        var t = c.tests[i];
        switch (t.k) {
            case "id": if (el._domId !== t.v) return false; break;
            case "class": if (!__hasClass(el, t.v)) return false; break;
            case "attr": if (!__selAttr(el, t)) return false; break;
            case "never": return false;
            case "pseudo":
                var p = t.p;
                if (p === "not") { if (__selMatchList(el, t.arg, scope)) return false; }
                else if (p === "is" || p === "where" || p === "matches" || p === "-webkit-any") { if (!__selMatchList(el, t.arg, scope)) return false; }
                else if (p === "has") { if (!__selHas(el, t.arg)) return false; }
                else if (p === "nth-child") { if (!__selNth(el, t.arg, false, false, scope)) return false; }
                else if (p === "nth-last-child") { if (!__selNth(el, t.arg, true, false, scope)) return false; }
                else if (p === "nth-of-type") { if (!__selNth(el, t.arg, false, true, scope)) return false; }
                else if (p === "nth-last-of-type") { if (!__selNth(el, t.arg, true, true, scope)) return false; }
                else if (p === "lang") {
                    var n = el, lang = null;
                    while (n && n.nodeType === 1 && lang === null) { lang = n.getAttribute("lang"); n = n._parentNode; }
                    lang = (lang || "").toLowerCase(); var want = String(t.arg).toLowerCase();
                    if (lang !== want && lang.indexOf(want + "-") !== 0) return false;
                }
                else if (p === "dir") { if (String(t.arg).toLowerCase() !== "ltr") return false; }
                else if (p === "state") { if (!(el._internals && el._internals.states.has(String(t.arg)))) return false; }
                else if (!__selPseudo[p](el, scope)) return false;
        }
    }
    return true;
}
// `parts` right to left from index `k`: the compound at k matches `el`, and
// what is left of it matches through its combinator.
function __selComplex(el, parts, k, scope) {
    if (!__selCompound(el, parts[k], scope)) return false;
    if (k === parts.length - 1) return true;
    var comb = parts[k + 1], n;
    if (comb === ">") { n = el._parentNode; return !!n && n.nodeType === 1 && __selComplex(n, parts, k + 2, scope); }
    if (comb === " ") {
        for (n = el._parentNode; n && n.nodeType === 1; n = n._parentNode) if (__selComplex(n, parts, k + 2, scope)) return true;
        return false;
    }
    if (comb === "+") {
        n = el.previousElementSibling;
        return !!n && __selComplex(n, parts, k + 2, scope);
    }
    for (n = el.previousElementSibling; n; n = n.previousElementSibling) {
        if (__selComplex(n, parts, k + 2, scope)) return true;
    }
    return false;
}
function __selMatchList(el, list, scope) {
    for (var i = 0; i < list.length; i++) if (__selComplex(el, list[i], 0, scope)) return true;
    return false;
}
// `:has(...)`: some element after or inside `el` matches, with `el` as `:scope`.
function __selHas(el, list) {
    var found = false;
    function walk(n) {
        var kids = n._childNodes;
        for (var i = 0; i < kids.length && !found; i++) {
            var c = kids[i];
            if (c.nodeType !== 1) continue;
            if (__selMatchList(c, list, el)) { found = true; return; }
            walk(c);
        }
    }
    walk(el);
    if (!found && el._parentNode) {
        for (var s = el.nextElementSibling; s && !found; s = s.nextElementSibling) {
            if (__selMatchList(s, list, el)) found = true;
            else walk(s);
        }
    }
    return found;
}
function _sm(el, sel, scope) {
    if (!el || el.nodeType !== 1) return false;
    return __selMatchList(el, __selParse(sel), scope === undefined ? el : scope);
}
function _qs(root, sel, all) {
    var list = __selParse(sel), scope = root.nodeType === 1 ? root : null, r = [];
    // O(1) fast path for single `#id` querySelector lookups via `__idCache`.
    if (!all && list.length === 1 && list[0].length === 1) {
        var c0 = list[0][0];
        if ((!c0.tag || c0.tag === "*") && c0.tests.length === 1 && c0.tests[0].k === "id") {
            var wantId = c0.tests[0].v;
            var hit = __idCache[wantId];
            if (hit && hit !== __idDup && hit._domId === wantId && hit !== root && root.contains(hit)) {
                return hit;
            }
        }
    }
    function w(n) {
        var kids = n._childNodes;
        for (var i = 0; i < kids.length; i++) {
            var c = kids[i];
            if (c.nodeType !== 1) continue;
            if (__selMatchList(c, list, scope)) { r.push(c); if (!all) return true; }
            if (c._childNodes.length && w(c) && !all) return true;
        }
        return false;
    }
    w(root);
    if (!all) return r[0] || null;
    return __asNodeList(r);
}

function __sn(node) {
    if(node.nodeType===3) return node._html ? (node.data||"") : __eh(node.data||"");
    if(node.nodeType===8) return "<!--"+(node.data||"")+"-->";
    if(node.nodeType!==1) return __sc(node);
    var tag=(node.tagName||node.nodeName||"div").toLowerCase();
    var h="<"+tag;
    if(node.id) h+=" id=\""+__ea(node.id)+"\"";
    if(node.className) h+=" class=\""+__ea(node.className)+"\"";
    var attrs = node._attributes;
    if(attrs) { for(var k in attrs) { if(k==="id"||k==="class"||k==="style") continue; h+=" "+k+"=\""+__ea(attrs[k])+"\""; } }
    var st = __elementStyleAttr(node);
    if(st!=="" && st!==";") h+=" style=\""+__ea(st)+"\"";
    h+=">";
    var voids=["area","base","br","col","embed","hr","img","input","link","meta","param","source","track","wbr"];
    if(voids.indexOf(tag)>=0) return h;
    h+=(tag==="template" && node.content) ? __sc(node.content) : __sc(node);
    h+="</"+tag+">";
    return h;
}
function __sc(node) { var h=""; for(var i=0;i<node.childNodes.length;i++) h+=__sn(node.childNodes[i]); return h; }
function __eh(s) {
    if (s.indexOf("&") < 0 && s.indexOf("<") < 0 && s.indexOf(">") < 0) return s;
    return s.replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;");
}
function __ea(s) {
    s = String(s);
    if (s.indexOf("&") < 0 && s.indexOf('"') < 0 && s.indexOf("<") < 0 && s.indexOf(">") < 0) return s;
    return s.replace(/&/g,"&amp;").replace(/"/g,"&quot;").replace(/</g,"&lt;").replace(/>/g,"&gt;");
}

function __treeWalkerAccept(node, whatToShow, filter) {
    if (!node) return 2;
    var bit = 1 << ((node.nodeType || 1) - 1);
    if ((whatToShow & bit) === 0) return 3; // FILTER_SKIP
    if (!filter) return 1; // FILTER_ACCEPT
    if (typeof filter === "function") return filter(node);
    if (typeof filter.acceptNode === "function") return filter.acceptNode(node);
    return 1;
}
function __rawFirstChild(n) { return (n && n._childNodes && n._childNodes[0]) || null; }
function __rawLastChild(n) { return (n && n._childNodes && n._childNodes[n._childNodes.length - 1]) || null; }
function __rawNextSibling(n) { return (n && n._nextSibling) || null; }
function __rawPrevSibling(n) { return (n && n._prevSibling) || null; }
function __makeTreeWalker(root, whatToShow, filter) {
    var mask = whatToShow === undefined ? 0xFFFFFFFF : (whatToShow >>> 0);
    return {
        root: root,
        whatToShow: mask,
        filter: filter || null,
        currentNode: root,
        parentNode: function () {
            var n = this.currentNode;
            while (n && n !== this.root) {
                n = n._parentNode;
                if (n && __treeWalkerAccept(n, mask, filter) === 1) {
                    this.currentNode = n;
                    return n;
                }
            }
            return null;
        },
        firstChild: function () {
            var n = __rawFirstChild(this.currentNode);
            while (n) {
                var r = __treeWalkerAccept(n, mask, filter);
                if (r === 1) { this.currentNode = n; return n; }
                if (r === 3 && __rawFirstChild(n)) { n = __rawFirstChild(n); continue; }
                while (n && !__rawNextSibling(n)) {
                    n = n._parentNode;
                    if (!n || n === this.currentNode || n === this.root) return null;
                }
                n = __rawNextSibling(n);
            }
            return null;
        },
        lastChild: function () {
            var n = __rawLastChild(this.currentNode);
            while (n) {
                var r = __treeWalkerAccept(n, mask, filter);
                if (r === 1) { this.currentNode = n; return n; }
                if (r === 3 && __rawLastChild(n)) { n = __rawLastChild(n); continue; }
                while (n && !__rawPrevSibling(n)) {
                    n = n._parentNode;
                    if (!n || n === this.currentNode || n === this.root) return null;
                }
                n = __rawPrevSibling(n);
            }
            return null;
        },
        nextSibling: function () {
            var n = this.currentNode;
            if (!n || n === this.root) return null;
            var cur = __rawNextSibling(n);
            while (cur) {
                var r = __treeWalkerAccept(cur, mask, filter);
                if (r === 1) { this.currentNode = cur; return cur; }
                if (r === 3 && __rawFirstChild(cur)) { cur = __rawFirstChild(cur); continue; }
                while (cur && !__rawNextSibling(cur)) {
                    cur = cur._parentNode;
                    if (!cur || cur === n._parentNode || cur === this.root) return null;
                }
                cur = __rawNextSibling(cur);
            }
            return null;
        },
        previousSibling: function () {
            var n = this.currentNode;
            if (!n || n === this.root) return null;
            var cur = __rawPrevSibling(n);
            while (cur) {
                var r = __treeWalkerAccept(cur, mask, filter);
                if (r === 1) { this.currentNode = cur; return cur; }
                if (r === 3 && __rawLastChild(cur)) { cur = __rawLastChild(cur); continue; }
                while (cur && !__rawPrevSibling(cur)) {
                    cur = cur._parentNode;
                    if (!cur || cur === n._parentNode || cur === this.root) return null;
                }
                cur = __rawPrevSibling(cur);
            }
            return null;
        },
        nextNode: function () {
            var n = this.currentNode;
            var r = 1;
            while (true) {
                while (r !== 2 && __rawFirstChild(n)) {
                    n = __rawFirstChild(n);
                    r = __treeWalkerAccept(n, mask, filter);
                    if (r === 1) { this.currentNode = n; return n; }
                }
                var sib = null;
                var tmp = n;
                while (tmp) {
                    if (tmp === this.root) return null;
                    sib = __rawNextSibling(tmp);
                    if (sib) { n = sib; break; }
                    tmp = tmp._parentNode;
                }
                if (!sib) return null;
                r = __treeWalkerAccept(n, mask, filter);
                if (r === 1) { this.currentNode = n; return n; }
            }
        },
        previousNode: function () {
            var n = this.currentNode;
            while (n && n !== this.root) {
                if (__rawPrevSibling(n)) {
                    n = __rawPrevSibling(n);
                    while (__rawLastChild(n)) n = __rawLastChild(n);
                } else {
                    n = n._parentNode;
                }
                if (n && __treeWalkerAccept(n, mask, filter) === 1) {
                    this.currentNode = n;
                    return n;
                }
            }
            return null;
        }
    };
}

// The document. `document.location` is the window's: GitHub's marketing script
// reads `document.location.search` as it starts, and it was undefined.
var Document = class Document extends DOMNode {
    get location() { return this._url !== undefined ? null : location; }
    set location(v) { if (this._url === undefined) location.assign(String(v)); }
    get domain() { return location.hostname; }
    set domain(v) {}
    get URL() { return this._url !== undefined ? this._url : location.href; }
    get documentURI() { return this._url !== undefined ? this._url : location.href; }
    get activeElement() { return this._activeElement || this.body || null; }
    createElement(tag) {
        __createElement_count++;
        var name = String(tag).toLowerCase();
        var def = (this === doc || this.defaultView) ? customElements._defs[name] : null;
        if ((name === "audio" || name === "video") && typeof globalThis.__zippLoadShim === "function") {
            globalThis.__zippLoadShim("webaudio");
        }
        var el = def ? __ceMake(def) : new (__htmlInterfaces[name] || __HTMLElementClass)(name);
        el.ownerDocument = this;
        return el;
    }
    createElementNS(ns, tag) {
        if (ns == null || ns === "http://www.w3.org/1999/xhtml") return this.createElement(tag);
        var el = ns === "http://www.w3.org/2000/svg" ? new SVGElement(tag, ns) : new Element(tag, ns);
        el.ownerDocument = this;
        return el;
    }
    createTextNode(d) { var t = new Text(d); t.ownerDocument = this; return t; }
    createComment(d) { var c = new Comment(d); c.ownerDocument = this; return c; }
    createDocumentFragment() { var f = new DocumentFragment(); f.ownerDocument = this; return f; }
    createAttribute(name) { return __attrNode(null, String(name || "").toLowerCase()); }
    createAttributeNS(ns, name) {
        var a = __attrNode(null, String(name || ""));
        a.namespaceURI = ns || null;
        return a;
    }
    createEvent(iface) {
        var k = String(iface || "").toLowerCase();
        if (k === "customevent") return new CustomEvent("");
        if (k === "mouseevent" || k === "mouseevents") return new MouseEvent("");
        if (k === "keyboardevent" || k === "keyevents") return new KeyboardEvent("");
        if (k === "uievent" || k === "uievents") return new UIEvent("");
        return new Event("");
    }
    createTreeWalker(root, what, filter) { return __makeTreeWalker(root, what, filter); }
    createNodeIterator(root, what, filter) {
        var tw = __makeTreeWalker(root, what, filter);
        var started = false;
        return {
            root: root,
            whatToShow: tw.whatToShow,
            filter: tw.filter,
            nextNode: function () {
                if (!started) {
                    started = true;
                    if (__treeWalkerAccept(root, tw.whatToShow, tw.filter) === 1) return root;
                }
                return tw.nextNode();
            },
            previousNode: function () { return tw.previousNode(); }
        };
    }
    createRange() { return new Range(); }
    getElementById(id) {
        id = String(id);
        if (this === doc) {
            var cached = __idCache[id];
            if (cached && cached !== __idDup && cached._domId === id && this.contains(cached)) return cached;
        }
        function w(n) { if (n.nodeType === 1 && n._domId === id) return n; for (var i = 0; i < n._childNodes.length; i++) { var f = w(n._childNodes[i]); if (f) return f; } return null; }
        var found = w(this);
        if (found && this === doc && __idCache[id] !== __idDup) __idCache[id] = found;
        return found;
    }
    getElementsByName(name) {
        name = String(name);
        var r = [];
        (function w(n) { for (var i = 0; i < n._childNodes.length; i++) { var c = n._childNodes[i]; if (c.nodeType === 1) { if (c.getAttribute("name") === name) r.push(c); w(c); } } })(this);
        return __asNodeList(r);
    }
    getElementsByTagName(t) {
        var root = this.documentElement;
        if (!root) return __asCollection([]);
        var up = String(t || "").toUpperCase();
        var rest = root.getElementsByTagName(t);
        if (up === "*" || root.tagName === up) rest.unshift(root);
        return rest;
    }
    getElementsByClassName(c) {
        var root = this.documentElement;
        if (!root) return __asCollection([]);
        var rest = root.getElementsByClassName(c);
        var want = String(c || "").trim().split(/\s+/).filter(Boolean);
        if (want.length && root._className && want.every(function (w) { return root.classList.contains(w); })) rest.unshift(root);
        return rest;
    }
    querySelector(s) { return _qs(this, s, false); }
    querySelectorAll(s) { return _qs(this, s, true); }
    adoptNode(node) {
        if (node && node.parentNode) node.parentNode.removeChild(node);
        var target = this;
        (function setOwner(n) { if (!n) return; n.ownerDocument = target; for (var i = 0; n.childNodes && i < n.childNodes.length; i++) setOwner(n.childNodes[i]); })(node);
        return node;
    }
    importNode(node, deep) {
        return __rawCloneNode(node, !!deep, this);
    }
    hasFocus() { return true; }
    getAnimations() { return []; }
    evaluate(expression, contextNode, resolver, type, result) {
        return __xpathEvaluate(expression, contextNode || this, type || 0);
    }
};
var XPathResult = class XPathResult {
    constructor(resultType, nodes) {
        this.resultType = resultType || 4;
        this._nodes = nodes || [];
        this._idx = 0;
        this.invalidIteratorState = false;
    }
    get singleNodeValue() { return this._nodes.length ? this._nodes[0] : null; }
    get snapshotLength() { return this._nodes.length; }
    snapshotItem(i) { return (i >= 0 && i < this._nodes.length) ? this._nodes[i] : null; }
    iterateNext() { return this._idx < this._nodes.length ? this._nodes[this._idx++] : null; }
    get stringValue() {
        var n = this._nodes[0];
        if (!n) return "";
        return n.nodeType === 2 ? String(n.value || "") : String(n.textContent || "");
    }
    get numberValue() { return Number(this.stringValue); }
    get booleanValue() { return this._nodes.length > 0; }
};
var __xpathConsts = {
    ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3,
    UNORDERED_NODE_ITERATOR_TYPE: 4, ORDERED_NODE_ITERATOR_TYPE: 5,
    UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7,
    ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9
};
for (var __xk in __xpathConsts) {
    XPathResult[__xk] = __xpathConsts[__xk];
    XPathResult.prototype[__xk] = __xpathConsts[__xk];
}
function __xpathMatchPred(el, pred, pos1) {
    var p = String(pred || "").trim();
    if (!p) return true;
    if (/^\d+$/.test(p)) return pos1 === Number(p);
    var orParts = p.split(/\s+or\s+/);
    if (orParts.length > 1) return orParts.some(function (sub) { return __xpathMatchPred(el, sub, pos1); });
    var andParts = p.split(/\s+and\s+/);
    if (andParts.length > 1) return andParts.every(function (sub) { return __xpathMatchPred(el, sub, pos1); });
    var m;
    if ((m = /^@([\w:-]+)\s*=\s*(['"])(.*)\2$/.exec(p))) {
        return el.nodeType === 1 && el.getAttribute(m[1]) === m[3];
    }
    if ((m = /^@([\w:-]+)\s*!=\s*(['"])(.*)\2$/.exec(p))) {
        return el.nodeType === 1 && el.hasAttribute(m[1]) && el.getAttribute(m[1]) !== m[3];
    }
    if ((m = /^contains\(\s*@([\w:-]+)\s*,\s*(['"])(.*)\2\s*\)$/.exec(p))) {
        var av = el.nodeType === 1 ? el.getAttribute(m[1]) : null;
        return av !== null && av.indexOf(m[3]) >= 0;
    }
    if ((m = /^starts-with\(\s*@([\w:-]+)\s*,\s*(['"])(.*)\2\s*\)$/.exec(p))) {
        var sv = el.nodeType === 1 ? el.getAttribute(m[1]) : null;
        return sv !== null && sv.indexOf(m[3]) === 0;
    }
    if ((m = /^@([\w:-]+)$/.exec(p))) {
        return el.nodeType === 1 && el.hasAttribute(m[1]);
    }
    if ((m = /^text\(\)\s*=\s*(['"])(.*)\1$/.exec(p))) {
        return (el.textContent || "") === m[2];
    }
    if ((m = /^contains\(\s*(?:text\(\)|\.)\s*,\s*(['"])(.*)\1\s*\)$/.exec(p))) {
        return (el.textContent || "").indexOf(m[2]) >= 0;
    }
    return false;
}
function __xpathEvalSingle(expr, root) {
    var s = String(expr || "").trim();
    if (!s || !root) return [];
    var cur = [root];
    if (s.charAt(0) === "." && (s.charAt(1) === "/" || s.length === 1)) s = s.slice(1);
    else if (s.charAt(0) === "/" && root.ownerDocument) cur = [root.ownerDocument];
    var steps = [], i = 0;
    while (i < s.length) {
        var deep = false;
        if (s.slice(i, i + 2) === "//") { deep = true; i += 2; }
        else if (s.charAt(i) === "/") { i += 1; }
        var start = i, depth = 0, quote = "";
        while (i < s.length) {
            var ch = s.charAt(i);
            if (quote) { if (ch === quote) quote = ""; }
            else if (ch === "'" || ch === '"') quote = ch;
            else if (ch === "[") depth++;
            else if (ch === "]") depth--;
            else if (ch === "/" && depth === 0) break;
            i++;
        }
        var raw = s.slice(start, i).trim();
        if (raw) steps.push({ deep: deep, raw: raw });
    }
    for (var si = 0; si < steps.length; si++) {
        var st = steps[si], next = [];
        if (st.raw.charAt(0) === "@") {
            var attrName = st.raw.slice(1);
            for (var ai = 0; ai < cur.length; ai++) {
                var an = cur[ai];
                if (an && an.nodeType === 1 && an.hasAttribute(attrName)) {
                    var attrObj = an.getAttributeNode(attrName);
                    if (attrObj) next.push(attrObj);
                }
            }
            cur = next;
            continue;
        }
        var preds = [];
        var stepStr = st.raw;
        var br = stepStr.indexOf("[");
        var test = br >= 0 ? stepStr.slice(0, br).trim() : stepStr;
        if (br >= 0) {
            var pi = br;
            while (pi < stepStr.length) {
                if (stepStr.charAt(pi) !== "[") { pi++; continue; }
                var ps = pi + 1, pd = 1, pq = "";
                pi++;
                while (pi < stepStr.length && pd > 0) {
                    var pc = stepStr.charAt(pi);
                    if (pq) { if (pc === pq) pq = ""; }
                    else if (pc === "'" || pc === '"') pq = pc;
                    else if (pc === "[") pd++;
                    else if (pc === "]") pd--;
                    pi++;
                }
                preds.push(stepStr.slice(ps, pi - 1));
            }
        }
        var upTest = test === "*" || test === "text()" ? test : test.toUpperCase();
        var seen = new Set();
        var collect = function (parent, deep) {
            var kids = parent && parent._childNodes ? parent._childNodes : [];
            var matchPos = 0;
            for (var ci = 0; ci < kids.length; ci++) {
                var c = kids[ci];
                var ok = upTest === "text()" ? c.nodeType === 3 : (c.nodeType === 1 && (upTest === "*" || c.tagName === upTest));
                if (ok) {
                    matchPos++;
                    var predOk = true;
                    for (var pj = 0; pj < preds.length; pj++) {
                        if (!__xpathMatchPred(c, preds[pj], matchPos)) { predOk = false; break; }
                    }
                    if (predOk && !seen.has(c)) { seen.add(c); next.push(c); }
                }
                if (deep && c._childNodes && c._childNodes.length) collect(c, true);
            }
        };
        for (var ci2 = 0; ci2 < cur.length; ci2++) collect(cur[ci2], st.deep);
        cur = next;
        if (!cur.length) break;
    }
    return cur;
}
function __xpathEvaluate(expr, contextNode, type) {
    var parts = String(expr || "").split("|");
    var all = [], seen = new Set();
    for (var i = 0; i < parts.length; i++) {
        var found = __xpathEvalSingle(parts[i], contextNode);
        for (var j = 0; j < found.length; j++) {
            if (!seen.has(found[j])) { seen.add(found[j]); all.push(found[j]); }
        }
    }
    var rtype = type || 5;
    return new XPathResult(rtype, all);
}
var doc = new Document(9, "#document");
doc.implementation = new DOMImplementation();
doc.documentElement = new HTMLHtmlElement("html");
doc.head = new HTMLHeadElement("head");
doc.body = new HTMLBodyElement("body");
doc.documentElement.ownerDocument = doc;
doc.head.ownerDocument = doc;
doc.body.ownerDocument = doc;


doc.documentElement.appendChild(doc.head);
doc.documentElement.appendChild(doc.body);
doc.appendChild(doc.documentElement);
doc.readyState = "loading";
doc.compatMode = "CSS1Compat";
doc.characterSet = "UTF-8";
doc.contentType = "text/html";
doc.currentScript = null;
doc._adoptedStyleSheets = [];
doc.fonts = new FontFaceSet();
doc.timeline = new DocumentTimeline();
Document.prototype.open = function () { return this; };
Document.prototype.close = function () {};
Document.prototype.write = function () {
    var html = "";
    for (var i = 0; i < arguments.length; i++) html += String(arguments[i]);
    if (!html) return;
    var target = (this.currentScript && this.currentScript.parentNode) ? this.currentScript.parentNode : this.body;
    if (!target) return;
    var parsed = typeof __parseHtmlNodes === "function" ? __parseHtmlNodes(html, this, false) : [];
    var ref = (this.currentScript && this.currentScript.parentNode === target) ? this.currentScript.nextSibling : null;
    for (var j = 0; j < parsed.length; j++) {
        if (ref) __rawInsertBefore(target, parsed[j], ref);
        else __rawAppendChild(target, parsed[j]);
    }
};
Document.prototype.writeln = function () {
    var args = Array.prototype.slice.call(arguments);
    args.push("\n");
    this.write.apply(this, args);
};
function __zippSetCurrentScript(domIdx) {
    if (typeof domIdx !== "number" || domIdx < 0) {
        doc.currentScript = null;
        return;
    }
    var scripts = doc.querySelectorAll("script");
    doc.currentScript = scripts[domIdx] || null;
}
function __zippFinishDocumentLoad() {
    if (doc._zippLoadFinished) return;
    doc._zippLoadFinished = true;
    doc.currentScript = null;
    if (doc.readyState === "loading") {
        doc.readyState = "interactive";
        try { doc.dispatchEvent(new Event("readystatechange")); } catch (e) {}
        try { doc.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true })); } catch (e) {}
    }
    if (doc.readyState !== "complete") {
        doc.readyState = "complete";
        try { doc.dispatchEvent(new Event("readystatechange")); } catch (e) {}
    }
    try { window.dispatchEvent(new Event("load")); } catch (e) {}
    try { window.dispatchEvent(new PageTransitionEvent("pageshow", { persisted: false })); } catch (e) {}
}

// --- document.cookie ---
//
// The browser's own jar (zipp-shell's `cookies`): what servers set, what the
// page's requests carry, kept in the profile between runs. Reading gives the
// page's cookies as `name=value; ...`; writing sets one, attributes and all. An
// HttpOnly cookie is neither shown nor settable, as in any browser.
Object.defineProperty(Document.prototype, "cookie", {
    configurable: true,
    enumerable: true,
    get: function () {
        try { return __zippHostCall("cookie_get", String(location.href)); } catch (e) { return ""; }
    },
    set: function (v) {
        try { __zippHostCall("cookie_set", String(location.href), String(v)); } catch (e) {}
    }
});

var __createElement_count = 0;
var __domMutations = 0;
var __zippSeeded = false;
var __bodyMutations = 0;
function __inBody(n) {
    if (typeof doc === "undefined" || !doc || !doc.body) return false;
    var cur = n;
    while (cur) {
        if (cur === doc.body) return true;
        cur = cur.parentNode || cur.host || null;
    }
    return false;
}
function __markMut(n) {
    __domMutations++;
    if (!n) return;
    var gen = __domMutations;
    var body = typeof doc !== "undefined" && doc ? doc.body : null;
    var cur = n;
    while (cur) {
        cur._mutGen = gen;
        if (cur === body) {
            if (__zippSeeded) __bodyMutations++;
            break;
        }
        cur = cur._parentNode || cur.host || null;
    }
}
// Document properties (core methods live on Document.prototype so detached
// documents from DOMImplementation.createHTMLDocument() and prototype-patching
// polyfills like ShadyDOM/Polymer share them).
Object.defineProperty(Document.prototype, "dir", {
    configurable: true,
    enumerable: true,
    get: function () {
        var el = this.documentElement;
        return (el && el.getAttribute("dir")) || "";
    },
    set: function (v) {
        var el = this.documentElement;
        if (el) el.setAttribute("dir", v == null ? "" : String(v));
    }
});
Object.defineProperty(Document.prototype, "scrollingElement", {
    configurable: true,
    enumerable: true,
    get: function () { return this.documentElement || this.body || null; }
});
Object.defineProperty(Document.prototype, "forms", {
    configurable: true,
    enumerable: true,
    get: function () { return this.querySelectorAll("form"); }
});
Object.defineProperty(Document.prototype, "images", {
    configurable: true,
    enumerable: true,
    get: function () { return this.querySelectorAll("img"); }
});
Object.defineProperty(Document.prototype, "links", {
    configurable: true,
    enumerable: true,
    get: function () { return this.querySelectorAll("a[href], area[href]"); }
});
Object.defineProperty(Document.prototype, "scripts", {
    configurable: true,
    enumerable: true,
    get: function () { return this.querySelectorAll("script"); }
});
Object.defineProperty(Document.prototype, "adoptedStyleSheets", {
    configurable: true,
    enumerable: true,
    get: function () {
        if (!this._adoptedStyleSheets) this._adoptedStyleSheets = [];
        return this._adoptedStyleSheets;
    },
    set: function (v) {
        this._adoptedStyleSheets = Array.isArray(v) ? v : (v ? Array.prototype.slice.call(v) : []);
        __markCssSheetDirty();
    }
});
Object.defineProperty(Document.prototype, "styleSheets", {
    configurable: true,
    enumerable: true,
    get: function () {
        var out = [];
        var walk = function (n) {
            if (!n || !n._childNodes) return;
            for (var i = 0; i < n._childNodes.length; i++) {
                var c = n._childNodes[i];
                if (c.nodeType === 1) {
                    if (c.tagName === "STYLE" || (c.tagName === "LINK" && /\bstylesheet\b/i.test(c.getAttribute("rel") || ""))) {
                        var s = c.sheet;
                        if (s) out.push(s);
                    }
                    walk(c);
                }
            }
        };
        walk(this);
        out.item = function (i) { return out[i] || null; };
        return out;
    }
});
// A select's list opens and closes on these (see __openSelectPopup).
doc.addEventListener("mousedown", function (e) {
    var t = e && e.target;
    if (__selectPopup && t && __selectPopup.list.contains(t)) return;
    var was = __closeSelectPopup();
    var sel = __selectFrom(t);
    if (sel && !sel.disabled && !sel.multiple && !(was && was.sel === sel)) __openSelectPopup(sel);
});
doc.addEventListener("keydown", function (e) {
    var sel = __selectPopup ? __selectPopup.sel : __selectFrom(doc.activeElement);
    if (!sel || sel.multiple) return;
    var k = e.key, i = __selectIndex(sel), n = (sel.options || []).length;
    if (k === "Escape" && __selectPopup) { __closeSelectPopup(); return; }
    if (k === "Enter" || k === " ") {
        if (__selectPopup) __closeSelectPopup(); else __openSelectPopup(sel);
        if (e.preventDefault) e.preventDefault();
        return;
    }
    var step = k === "ArrowDown" ? 1 : k === "ArrowUp" ? -1 : 0;
    if (!step) return;
    if (e.preventDefault) e.preventDefault();
    for (var j = i + step; j >= 0 && j < n; j += step) if (!sel.options[j].disabled) { __chooseOption(sel, j); break; }
    if (__selectPopup) __openSelectPopup(sel);
});
// Editing commands (`execCommand`) are not here: say so when asked, as a
// browser does of one it lacks. Monaco asks of "copy" and "cut" as it loads.
doc.queryCommandSupported = function() { return false; };
doc.queryCommandEnabled = function() { return false; };
doc.execCommand = function() { return false; };
// Shown, as a page in a window is.
doc.visibilityState = "visible";
doc.hidden = false;
doc.currentScript = null;
doc.referrer = "";
doc.getSelection = function() { return __selection; };
// The innermost element at a point in the viewport, from the last layout
// (xyflow finds the handle a connection is dropped on with it).
doc.elementFromPoint = function(x, y) {
    var s = "";
    try { s = __zippHostCall("hit", String(x), String(y)); } catch (e) {}
    return (s && __nodesById[s]) || null;
};
doc.elementsFromPoint = function(x, y) {
    var out = [];
    for (var el = doc.elementFromPoint(x, y); el && el.nodeType === 1; el = el.parentNode) out.push(el);
    return out;
};
// The caret at a point: in the text of the element there, at the character
// its share of the element's width puts it -- exact for monospaced text, as
// an editor's lines are (monaco places its cursor on a click with this).
doc.caretRangeFromPoint = function(x, y) {
    var el = doc.elementFromPoint(x, y);
    if (!el) return null;
    var r = new Range();
    var text = null;
    for (var i = 0; i < el.childNodes.length; i++) if (el.childNodes[i].nodeType === 3) { text = el.childNodes[i]; break; }
    if (!text) { r.setStart(el, 0); return r; }
    var box = el.getBoundingClientRect(), len = text.data.length;
    var at = box.width > 0 ? Math.round((x - box.left) / box.width * len) : 0;
    r.setStart(text, Math.max(0, Math.min(len, at)));
    return r;
};

// A stretch of the document between two boundary points. Its boxes come from
// its nodes' (the shim lays out no glyphs): within one text node, the range
// takes its share of the parent's box by characters, which is exact for
// monospaced text -- how monaco measures where its cursor goes.
var Range = class Range {
    constructor() { this.startContainer = doc; this.startOffset = 0; this.endContainer = doc; this.endOffset = 0; }
    get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
    get commonAncestorContainer() {
        for (var n = this.startContainer; n; n = n.parentNode) if (n === this.endContainer || (n.contains && n.contains(this.endContainer))) return n;
        return doc;
    }
    // A start past the end moves the end to it, and an end before the start
    // the start (compared within one node; the initial end is before all).
    setStart(n, o) {
        this.startContainer = n; this.startOffset = o | 0;
        if ((this.endContainer === doc && this.endOffset === 0) || (this.endContainer === n && this.endOffset < this.startOffset)) { this.endContainer = n; this.endOffset = this.startOffset; }
    }
    setEnd(n, o) {
        this.endContainer = n; this.endOffset = o | 0;
        if (this.startContainer === n && this.startOffset > this.endOffset) { this.startContainer = n; this.startOffset = this.endOffset; }
    }
    setStartBefore(n) { this.setStart(n.parentNode, n.parentNode._findChild(n)); }
    setStartAfter(n) { this.setStart(n.parentNode, n.parentNode._findChild(n) + 1); }
    setEndBefore(n) { this.setEnd(n.parentNode, n.parentNode._findChild(n)); }
    setEndAfter(n) { this.setEnd(n.parentNode, n.parentNode._findChild(n) + 1); }
    selectNode(n) { this.setStartBefore(n); this.setEndAfter(n); }
    selectNodeContents(n) {
        this.startContainer = this.endContainer = n; this.startOffset = 0;
        this.endOffset = n.nodeType === 3 || n.nodeType === 8 ? String(n.data || "").length : n.childNodes.length;
    }
    collapse(toStart) {
        if (toStart) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; }
        else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; }
    }
    cloneRange() {
        var r = new Range();
        r.startContainer = this.startContainer; r.startOffset = this.startOffset;
        r.endContainer = this.endContainer; r.endOffset = this.endOffset;
        return r;
    }
    detach() {}
    _comparePoints(n1, o1, n2, o2) {
        if (n1 === n2) return o1 < o2 ? -1 : o1 > o2 ? 1 : 0;
        var pos = n1.compareDocumentPosition ? n1.compareDocumentPosition(n2) : 0;
        if (pos & 16) { // n1 contains n2 (check before pos & 4 because containment also sets 4)
            var child = n2;
            while (child && child.parentNode !== n1) child = child.parentNode;
            var idx = child && n1._findChild ? n1._findChild(child) : 0;
            return o1 <= idx ? -1 : 1;
        }
        if (pos & 8) { // n2 contains n1 (check before pos & 2 because containment also sets 2)
            var ch = n1;
            while (ch && ch.parentNode !== n2) ch = ch.parentNode;
            var idx2 = ch && n2._findChild ? n2._findChild(ch) : 0;
            return idx2 < o2 ? -1 : 1;
        }
        if (pos & 4) return -1; // n2 follows n1
        if (pos & 2) return 1;  // n2 precedes n1
        return 0;
    }
    compareBoundaryPoints(how, sourceRange) {
        if (how === 0) return this._comparePoints(this.startContainer, this.startOffset, sourceRange.startContainer, sourceRange.startOffset);
        if (how === 1) return this._comparePoints(this.startContainer, this.startOffset, sourceRange.endContainer, sourceRange.endOffset);
        if (how === 2) return this._comparePoints(this.endContainer, this.endOffset, sourceRange.endContainer, sourceRange.endOffset);
        if (how === 3) return this._comparePoints(this.endContainer, this.endOffset, sourceRange.startContainer, sourceRange.startOffset);
        throw new DOMException("Failed to execute 'compareBoundaryPoints': invalid how parameter", "NotSupportedError");
    }
    intersectsNode(node) {
        if (!node || !node.parentNode) return false;
        var p = node.parentNode, idx = p._findChild ? p._findChild(node) : p.childNodes.indexOf(node);
        if (idx < 0) return false;
        return this._comparePoints(p, idx, this.endContainer, this.endOffset) < 0 &&
               this._comparePoints(p, idx + 1, this.startContainer, this.startOffset) > 0;
    }
    insertNode(node) {
        if (!node) return;
        var sc = this.startContainer, so = this.startOffset;
        if (sc.nodeType === 3) {
            var tail = sc.splitText(so);
            if (sc.parentNode) sc.parentNode.insertBefore(node, tail);
        } else {
            var ref = sc.childNodes[so] || null;
            sc.insertBefore(node, ref);
        }
    }
    deleteContents() {
        if (this.collapsed) return;
        var sc = this.startContainer, ec = this.endContainer, so = this.startOffset, eo = this.endOffset;
        if (sc === ec) {
            if (sc.nodeType === 3 || sc.nodeType === 8) {
                sc.deleteData(so, eo - so);
            } else {
                var kids = sc.childNodes.slice(so, eo);
                for (var i = 0; i < kids.length; i++) sc.removeChild(kids[i]);
            }
            this.collapse(true);
            return;
        }
        var anc = this.commonAncestorContainer;
        var toRemove = [];
        var self = this;
        (function walk(n) {
            var kids = n.childNodes ? n.childNodes.slice() : [];
            for (var i = 0; i < kids.length; i++) {
                var c = kids[i];
                if (c === sc) {
                    if (sc.nodeType === 3) sc.deleteData(so, sc.length - so);
                } else if (c === ec) {
                    if (ec.nodeType === 3) ec.deleteData(0, eo);
                } else if (c.contains && (c.contains(sc) || c.contains(ec))) {
                    walk(c);
                } else {
                    var cmpStart = self._comparePoints(c.parentNode, c.parentNode._findChild(c), sc, so);
                    var cmpEnd = self._comparePoints(c.parentNode, c.parentNode._findChild(c) + 1, ec, eo);
                    if (cmpStart >= 0 && cmpEnd <= 0) toRemove.push(c);
                }
            }
        })(anc);
        for (var j = 0; j < toRemove.length; j++) if (toRemove[j].parentNode) toRemove[j].parentNode.removeChild(toRemove[j]);
        this.collapse(true);
    }
    cloneContents() {
        var frag = doc.createDocumentFragment();
        if (this.collapsed) return frag;
        var sc = this.startContainer, ec = this.endContainer, so = this.startOffset, eo = this.endOffset;
        if (sc === ec) {
            if (sc.nodeType === 3) frag.appendChild(doc.createTextNode(sc.data.slice(so, eo)));
            else {
                for (var i = so; i < eo && i < sc.childNodes.length; i++) frag.appendChild(sc.childNodes[i].cloneNode(true));
            }
            return frag;
        }
        var anc = this.commonAncestorContainer;
        var self = this;
        function cloneWalk(n, dst) {
            for (var i = 0; i < n.childNodes.length; i++) {
                var c = n.childNodes[i];
                if (c === sc && sc.nodeType === 3) {
                    dst.appendChild(doc.createTextNode(sc.data.slice(so)));
                } else if (c === ec && ec.nodeType === 3) {
                    dst.appendChild(doc.createTextNode(ec.data.slice(0, eo)));
                } else if (c.contains && (c.contains(sc) || c.contains(ec))) {
                    var shallow = c.cloneNode(false);
                    cloneWalk(c, shallow);
                    dst.appendChild(shallow);
                } else {
                    var idx = n._findChild(c);
                    if (self._comparePoints(n, idx, sc, so) >= 0 && self._comparePoints(n, idx + 1, ec, eo) <= 0) {
                        dst.appendChild(c.cloneNode(true));
                    }
                }
            }
        }
        cloneWalk(anc, frag);
        return frag;
    }
    extractContents() {
        var frag = this.cloneContents();
        this.deleteContents();
        return frag;
    }
    surroundContents(newParent) {
        var frag = this.extractContents();
        while (newParent.firstChild) newParent.removeChild(newParent.firstChild);
        this.insertNode(newParent);
        newParent.appendChild(frag);
        this.selectNode(newParent);
    }
    toString() {
        if (this.collapsed) return "";
        var s = this.startContainer, e = this.endContainer;
        if (s === e && s.nodeType === 3) return s.data.slice(this.startOffset, this.endOffset);
        return this.cloneContents().textContent;
    }
    getClientRects() {
        var s = this.startContainer, p = s.parentNode;
        if (s === this.endContainer && s.nodeType === 3 && p && p.getBoundingClientRect) {
            var box = p.getBoundingClientRect(), total = p.textContent.length, before = 0;
            for (var i = 0; i < p.childNodes.length && p.childNodes[i] !== s; i++) before += String(p.childNodes[i].textContent || "").length;
            if (!total) return box.width || box.height ? [box] : [];
            var x0 = box.left + box.width * (before + this.startOffset) / total;
            var x1 = box.left + box.width * (before + this.endOffset) / total;
            return [new DOMRect(x0, box.top, x1 - x0, box.height)];
        }
        var n = this.commonAncestorContainer;
        while (n && n.nodeType !== 1) n = n.parentNode;
        return n && n.getClientRects ? n.getClientRects() : [];
    }
    getBoundingClientRect() {
        var rects = this.getClientRects();
        if (!rects.length) return new DOMRect(0, 0, 0, 0);
        var l = Infinity, t = Infinity, r = -Infinity, b = -Infinity;
        for (var i = 0; i < rects.length; i++) {
            l = Math.min(l, rects[i].left); t = Math.min(t, rects[i].top);
            r = Math.max(r, rects[i].right); b = Math.max(b, rects[i].bottom);
        }
        return new DOMRect(l, t, r - l, b - t);
    }
    createContextualFragment(html) {
        var f = doc.createDocumentFragment();
        var s = html == null ? "" : String(html);
        if (s) {
            var ctx = this.startContainer;
            var isSvg = !!(ctx && ctx.namespaceURI === "http://www.w3.org/2000/svg");
            var parsed = __parseHtmlNodes(s, doc, isSvg);
            for (var i = 0; i < parsed.length; i++) __rawAppendChild(f, parsed[i]);
        }
        return f;
    }
};
Range.START_TO_START = 0; Range.START_TO_END = 1; Range.END_TO_END = 2; Range.END_TO_START = 3;
Range.prototype.START_TO_START = 0; Range.prototype.START_TO_END = 1; Range.prototype.END_TO_END = 2; Range.prototype.END_TO_START = 3;

// The page's selection: one, as a browser keeps, with at most one range --
// what script puts in it (React restores an editable's with it).
var Selection = class Selection {
    constructor() { this._range = null; }
    get rangeCount() { return this._range ? 1 : 0; }
    get anchorNode() { return this._range ? this._range.startContainer : null; }
    get anchorOffset() { return this._range ? this._range.startOffset : 0; }
    get focusNode() { return this._range ? this._range.endContainer : null; }
    get focusOffset() { return this._range ? this._range.endOffset : 0; }
    get isCollapsed() { return !this._range || this._range.collapsed; }
    get type() { return !this._range ? "None" : this._range.collapsed ? "Caret" : "Range"; }
    // A browser throws for a range it does not have; the shim's selection
    // used to hand out an empty one, which pages have come to rely on.
    getRangeAt() { return this._range || new Range(); }
    addRange(r) { if (!this._range) this._range = r; }
    removeRange(r) { if (this._range === r) this._range = null; }
    removeAllRanges() { this._range = null; }
    empty() { this._range = null; }
    collapse(node, offset) { if (!node) { this._range = null; return; } var r = new Range(); r.setStart(node, offset || 0); this._range = r; }
    setPosition(node, offset) { this.collapse(node, offset); }
    collapseToStart() { if (this._range) { var r = this._range.cloneRange(); r.collapse(true); this._range = r; } }
    collapseToEnd() { if (this._range) { var r = this._range.cloneRange(); r.collapse(false); this._range = r; } }
    extend(node, offset) { if (this._range) { var r = this._range.cloneRange(); r.setEnd(node, offset || 0); this._range = r; } }
    setBaseAndExtent(an, ao, fn, fo) { var r = new Range(); r.setStart(an, ao); r.setEnd(fn, fo); this._range = r; }
    selectAllChildren(n) { var r = new Range(); r.selectNodeContents(n); this._range = r; }
    containsNode(n) { if (!this._range) return false; var c = this._range.commonAncestorContainer; return c === n || !!(c.contains && c.contains(n)); }
    toString() { return this._range ? this._range.toString() : ""; }
};
var __selection = new Selection();

// Geometry: rectangles, and 2D matrices from numbers or a CSS transform --
// xyflow reads its zoom off `new DOMMatrixReadOnly(getComputedStyle(viewport).transform)`.
var DOMRectReadOnly = class DOMRectReadOnly {
    constructor(x, y, width, height) { this.x = +x || 0; this.y = +y || 0; this.width = +width || 0; this.height = +height || 0; }
    get left() { return Math.min(this.x, this.x + this.width); }
    get right() { return Math.max(this.x, this.x + this.width); }
    get top() { return Math.min(this.y, this.y + this.height); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    toJSON() { return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left }; }
    static fromRect(r) { r = r || {}; return new this(r.x, r.y, r.width, r.height); }
};
var DOMRect = class DOMRect extends DOMRectReadOnly {};
var DOMPointReadOnly = class DOMPointReadOnly {
    constructor(x, y, z, w) { this.x = +x || 0; this.y = +y || 0; this.z = +z || 0; this.w = w === undefined ? 1 : (+w || 0); }
    static fromPoint(p) { return p ? new this(p.x, p.y, p.z, p.w) : new this(); }
    toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
};
var DOMPoint = class DOMPoint extends DOMPointReadOnly {};

// [a, b, c, d, e, f] times [a, b, c, d, e, f]: `m` then `n`, as CSS lists them.
function __matrixTimes(m, n) {
    return [m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1], m[0] * n[2] + m[2] * n[3],
            m[1] * n[2] + m[3] * n[3], m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]];
}
// A CSS transform list as one 2D matrix ("none" is the identity).
function __cssTransformMatrix(text) {
    var m = [1, 0, 0, 1, 0, 0], re = /([a-zA-Z0-9]+)\(([^)]*)\)/g, f;
    function angle(v) {
        var n = parseFloat(v) || 0;
        return /turn$/.test(v) ? n * 2 * Math.PI : /grad$/.test(v) ? n * Math.PI / 200 : /rad$/.test(v) ? n : n * Math.PI / 180;
    }
    while ((f = re.exec(String(text || "")))) {
        var name = f[1].toLowerCase(), raw = f[2].split(/[\s,]+/).filter(Boolean), a = raw.map(parseFloat);
        var t = null;
        if (name === "matrix" && a.length === 6) t = a;
        else if (name === "matrix3d" && a.length === 16) t = [a[0], a[1], a[4], a[5], a[12], a[13]];
        else if (name === "translate" || name === "translate3d") t = [1, 0, 0, 1, a[0] || 0, a[1] || 0];
        else if (name === "translatex") t = [1, 0, 0, 1, a[0] || 0, 0];
        else if (name === "translatey") t = [1, 0, 0, 1, 0, a[0] || 0];
        else if (name === "scale" || name === "scale3d") t = [a[0], 0, 0, a.length > 1 ? a[1] : a[0], 0, 0];
        else if (name === "scalex") t = [a[0], 0, 0, 1, 0, 0];
        else if (name === "scaley") t = [1, 0, 0, a[0], 0, 0];
        else if (name === "rotate" || name === "rotatez") { var r = angle(raw[0] || "0"); t = [Math.cos(r), Math.sin(r), -Math.sin(r), Math.cos(r), 0, 0]; }
        else if (name === "skewx") t = [1, 0, Math.tan(angle(raw[0] || "0")), 1, 0, 0];
        else if (name === "skewy") t = [1, Math.tan(angle(raw[0] || "0")), 0, 1, 0, 0];
        if (t && t.every(function (v) { return isFinite(v); })) m = __matrixTimes(m, t);
    }
    return m;
}
var DOMMatrixReadOnly = class DOMMatrixReadOnly {
    constructor(init) {
        var m = [1, 0, 0, 1, 0, 0];
        if (typeof init === "string") m = __cssTransformMatrix(init);
        else if (init && init.length === 6) m = Array.prototype.map.call(init, Number);
        else if (init && init.length === 16) m = [init[0], init[1], init[4], init[5], init[12], init[13]].map(Number);
        this.a = this.m11 = m[0]; this.b = this.m12 = m[1]; this.c = this.m21 = m[2];
        this.d = this.m22 = m[3]; this.e = this.m41 = m[4]; this.f = this.m42 = m[5];
        this.m13 = this.m14 = this.m23 = this.m24 = this.m31 = this.m32 = this.m34 = this.m43 = 0;
        this.m33 = this.m44 = 1;
        this.is2D = true;
    }
    get isIdentity() { return this.a === 1 && this.b === 0 && this.c === 0 && this.d === 1 && this.e === 0 && this.f === 0; }
    _m() { return [this.a, this.b, this.c, this.d, this.e, this.f]; }
    multiply(o) { o = o instanceof DOMMatrixReadOnly ? o : new DOMMatrix(o); return new DOMMatrix(__matrixTimes(this._m(), o._m())); }
    translate(tx, ty) { return this.multiply([1, 0, 0, 1, tx || 0, ty || 0]); }
    scale(sx, sy) { if (sx === undefined) sx = 1; return this.multiply([sx, 0, 0, sy === undefined ? sx : sy, 0, 0]); }
    inverse() {
        var m = this._m(), det = m[0] * m[3] - m[1] * m[2];
        if (!det) return new DOMMatrix([NaN, NaN, NaN, NaN, NaN, NaN]);
        return new DOMMatrix([m[3] / det, -m[1] / det, -m[2] / det, m[0] / det,
            (m[2] * m[5] - m[3] * m[4]) / det, (m[1] * m[4] - m[0] * m[5]) / det]);
    }
    transformPoint(p) {
        p = p || {}; var x = p.x || 0, y = p.y || 0;
        return { x: this.a * x + this.c * y + this.e, y: this.b * x + this.d * y + this.f, z: p.z || 0, w: p.w === undefined ? 1 : p.w };
    }
    toString() { return "matrix(" + this._m().join(", ") + ")"; }
};
var DOMMatrix = class DOMMatrix extends DOMMatrixReadOnly {};
// The title: the window's, when script sets it (SoftN names its app's window
// this way). It was a plain property, and the window kept the page's <title>.
var __docTitle = (__zippBoot && __zippBoot.title != null) ? __zippBoot.title : '__PAGE_TITLE__';
Object.defineProperty(doc, 'title', {
    get: function() { return __docTitle; },
    set: function(v) {
        v = String(v);
        if (v === __docTitle) return;
        __docTitle = v;
        try { __zippHostCall("window_title", v); } catch (e) {}
    },
    configurable: true
});

// Full screen: the window, over the whole screen (under ZIPP OS the desktop
// puts it there). The element asked for is not shown alone, as a browser
// shows it: the page is, at the screen's size.
var __fullscreenElement = null;
function __fullscreenChange(el) {
    __fullscreenElement = el;
    try { doc.dispatchEvent(new Event("fullscreenchange", { bubbles: true })); } catch (e) {}
}
Object.defineProperty(doc, 'fullscreenElement', { get: function() { return __fullscreenElement; }, configurable: true });
Object.defineProperty(doc, 'webkitFullscreenElement', { get: function() { return __fullscreenElement; }, configurable: true });
Object.defineProperty(doc, 'fullscreen', { get: function() { return !!__fullscreenElement; }, configurable: true });
doc.fullscreenEnabled = true;
doc.webkitFullscreenEnabled = true;
doc.exitFullscreen = function() {
    if (!__fullscreenElement) return Promise.reject(new TypeError("The document is not in full screen"));
    try { __zippHostCall("fullscreen", "0"); } catch (e) {}
    __fullscreenChange(null);
    return Promise.resolve();
};
doc.webkitExitFullscreen = doc.exitFullscreen;
Element.prototype.requestFullscreen = function() {
    // The host refuses unless the person just did something (see
    // `note_user_gesture`).
    try {
        if (__zippHostCall("fullscreen", "1") !== "1") return Promise.reject(new TypeError("requestFullscreen needs a click or a key press"));
    } catch (e) { return Promise.reject(e); }
    __fullscreenChange(this);
    return Promise.resolve();
};
Element.prototype.webkitRequestFullscreen = Element.prototype.requestFullscreen;

// Pointer Lock API (for 3D games / first-person mouse look).
var __pointerLockElement = null;
function __pointerLockChange(el) {
    __pointerLockElement = el;
    try { doc.dispatchEvent(new Event("pointerlockchange", { bubbles: true })); } catch (e) {}
}
function __pointerLockError() {
    try { doc.dispatchEvent(new Event("pointerlockerror", { bubbles: true })); } catch (e) {}
}
function __zippPointerLockLost(isError) {
    var had = !!__pointerLockElement;
    __pointerLockElement = null;
    if (isError) {
        __pointerLockError();
    } else if (had) {
        __pointerLockChange(null);
    }
}
function __zippWindowBlur() {
    try { doc.dispatchEvent(new FocusEvent("blur", { bubbles: false })); } catch (e) {}
}
Object.defineProperty(doc, 'pointerLockElement', { get: function() { return __pointerLockElement; }, configurable: true });
Object.defineProperty(doc, 'mozPointerLockElement', { get: function() { return __pointerLockElement; }, configurable: true });
Object.defineProperty(doc, 'webkitPointerLockElement', { get: function() { return __pointerLockElement; }, configurable: true });
doc.exitPointerLock = function() {
    if (!__pointerLockElement) return;
    try { __zippHostCall("pointer_lock", "0"); } catch (e) {}
    __pointerLockChange(null);
};
doc.mozExitPointerLock = doc.exitPointerLock;
doc.webkitExitPointerLock = doc.exitPointerLock;
Element.prototype.requestPointerLock = function() {
    if (!this.isConnected) {
        __pointerLockError();
        return Promise.reject(new DOMException("The target element is not connected to a document", "InvalidStateError"));
    }
    try {
        if (__zippHostCall("pointer_lock", String(this.__zid)) !== "1") {
            __pointerLockError();
            return Promise.reject(new DOMException("requestPointerLock needs a click or a key press", "NotAllowedError"));
        }
    } catch (e) {
        __pointerLockError();
        return Promise.reject(e);
    }
    __pointerLockChange(this);
    return Promise.resolve();
};
Element.prototype.mozRequestPointerLock = Element.prototype.requestPointerLock;
Element.prototype.webkitRequestPointerLock = Element.prototype.requestPointerLock;

// Pointer Capture API (used by Three.js OrbitControls, drag-to-look canvases, sliders).
Element.prototype.setPointerCapture = function(pointerId) {
    if (!this._capturedPointers) this._capturedPointers = Object.create(null);
    this._capturedPointers[pointerId] = true;
    try { this.dispatchEvent(new PointerEvent("gotpointercapture", { bubbles: true, pointerId: pointerId })); } catch (e) {}
};
Element.prototype.releasePointerCapture = function(pointerId) {
    if (this._capturedPointers && this._capturedPointers[pointerId]) {
        delete this._capturedPointers[pointerId];
        try { this.dispatchEvent(new PointerEvent("lostpointercapture", { bubbles: true, pointerId: pointerId })); } catch (e) {}
    }
};
Element.prototype.hasPointerCapture = function(pointerId) {
    return !!(this._capturedPointers && this._capturedPointers[pointerId]);
};

// Layout sizes: the element's boxes as the page was last laid out (the
// host's `box`). Before the first layout there are none, and they are 0 --
// except a canvas's, which is its drawing buffer's, as it is when no CSS sizes
// it: pages size a canvas from its `clientWidth`, and 0 left it empty. Between
// a re-render and the layout after it the element's new node has no boxes
// yet, and it keeps the ones it had -- while it is in the page: one taken
// out has none, as in Chrome.
Element.prototype.offsetTop = 0;
Element.prototype.offsetLeft = 0;
Element.prototype.clientTop = 0;
Element.prototype.clientLeft = 0;
var __lastBoxes = new WeakMap();
var __lastRects = new WeakMap();
function __zippBox(el) {
    var cache = el._boxCache;
    if (cache && __zippHostLayoutEpoch > 0 && cache[0] === __zippHostLayoutEpoch && el.isConnected) {
        return cache[1];
    }
    var b = null;
    try { var s = __zippHostCall("box", String(el.__zid)); if (s) b = JSON.parse(s); } catch (e) {}
    if (b) {
        __lastBoxes.set(el, b);
        if (__zippHostLayoutEpoch > 0 && el.isConnected) {
            el._boxCache = [__zippHostLayoutEpoch, b];
        }
    } else if (el.isConnected) {
        b = __lastBoxes.get(el) || null;
    }
    return b;
}
[["offsetWidth", 0], ["offsetHeight", 1], ["clientWidth", 2], ["clientHeight", 3]].forEach(function (pi) {
    var p = pi[0], isW = p.indexOf("Width") > 0, dim = isW ? "width" : "height", store = "_" + p;
    Object.defineProperty(Element.prototype, p, {
        configurable: true,
        get: function () {
            if (this[store] !== undefined) return this[store];
            // Per CSSOM View §6.1: `document.documentElement.clientWidth/Height`
            // are always the layout viewport dimensions.
            if (this === doc.documentElement) {
                if (p === "clientWidth") return window.innerWidth || 0;
                if (p === "clientHeight") return window.innerHeight || 0;
            }
            var b = __zippBox(this);
            if (b) return Math.round(b[pi[1]]);
            if (this === doc.documentElement || this === doc.body) {
                return (isW ? window.innerWidth : window.innerHeight) || 0;
            }
            return this.tagName === "CANVAS" ? (Number(this[dim]) || 0) : 0;
        },
        set: function (v) { this[store] = v; },
    });
});

// ResizeObserver: delivers an initial observation when observed (even before
// first layout so components like YouTube's `ytd-rich-grid-renderer` that skip
// the initial callback still fire when layout produces real dimensions), and
// re-delivers whenever layout dimensions change.
var __resizeObservers = [];
var __resizeTimer = 0;
var __intersectionObservers = [];
function __zippResizeEntry(el, b) {
    var size = function (w, h) { return [{ inlineSize: w, blockSize: h }]; };
    return {
        target: el,
        contentRect: { x: 0, y: 0, width: b[4], height: b[5], top: 0, left: 0, right: b[4], bottom: b[5] },
        contentBoxSize: size(b[4], b[5]), borderBoxSize: size(b[0], b[1]),
        devicePixelContentBoxSize: size(b[4] * (window.devicePixelRatio || 1), b[5] * (window.devicePixelRatio || 1)),
    };
}
function __parseRootMargin(marginStr, rw, rh) {
    var parts = String(marginStr || "0px").trim().split(/\s+/);
    function toPx(tok, dim) {
        if (!tok) return 0;
        var m = String(tok).match(/^(-?\d+(?:\.\d+)?)(px|%)?$/i);
        if (!m) return 0;
        var n = parseFloat(m[1]);
        return m[2] === "%" ? (n / 100) * dim : n;
    }
    var t = toPx(parts[0], rh);
    var r = parts.length > 1 ? toPx(parts[1], rw) : t;
    var b = parts.length > 2 ? toPx(parts[2], rh) : t;
    var l = parts.length > 3 ? toPx(parts[3], rw) : r;
    return [t, r, b, l];
}
function __computeIntersectionEntry(obs, el, preRootBounds, preMargins) {
    var rootBounds = preRootBounds || ((obs.root && obs.root.getBoundingClientRect)
        ? obs.root.getBoundingClientRect()
        : new DOMRect(0, 0, window.innerWidth || 0, window.innerHeight || 0));
    var rect = (el && el.getBoundingClientRect) ? el.getBoundingClientRect() : new DOMRect(0, 0, 0, 0);
    var m = preMargins || __parseRootMargin(obs.rootMargin, rootBounds.width, rootBounds.height);
    var rLeft = rootBounds.left - m[3], rTop = rootBounds.top - m[0];
    var rRight = rootBounds.right + m[1], rBottom = rootBounds.bottom + m[2];
    var minThresh = obs.thresholds && obs.thresholds.length ? obs.thresholds[0] : 0;
    var area = rect.width * rect.height;
    var isIntersecting = false, ratio = 0, interRect = new DOMRect(0, 0, 0, 0);
    if (el && el.isConnected !== false) {
        if (area > 0) {
            if (rect.right > rLeft && rect.left < rRight && rect.bottom > rTop && rect.top < rBottom) {
                var ix1 = Math.max(rect.left, rLeft), iy1 = Math.max(rect.top, rTop);
                var ix2 = Math.min(rect.right, rRight), iy2 = Math.min(rect.bottom, rBottom);
                var iw = Math.max(0, ix2 - ix1), ih = Math.max(0, iy2 - iy1);
                ratio = Math.min(1, Math.max(0, (iw * ih) / area));
                isIntersecting = minThresh === 0 ? ratio > 0 : ratio >= minThresh;
                if (isIntersecting) interRect = new DOMRect(ix1, iy1, iw, ih);
            }
        } else {
            // Do not fire `isIntersecting = true` for synthetic pre-layout or
            // unlaid-out `(0, 0, 0, 0)` fallback rects before the host has
            // produced a real box for this element (`__lastRects`), otherwise
            // below-the-fold scroll-triggered animations (e.g. stat count-ups,
            // reveals, lazy iframes) fire prematurely on initial script load.
            var hasRealRect = __lastRects.has(el)
                || (el && el.getBoundingClientRect !== Element.prototype.getBoundingClientRect);
            var inside = hasRealRect
                && rect.left >= rLeft && rect.left <= rRight
                && rect.top >= rTop && rect.top <= rBottom;
            if (inside) {
                isIntersecting = true;
                ratio = 1;
                interRect = new DOMRect(rect.left, rect.top, 0, 0);
            }
        }
    }
    return {
        target: el,
        isIntersecting: isIntersecting,
        intersectionRatio: ratio,
        boundingClientRect: rect,
        intersectionRect: interRect,
        rootBounds: rootBounds,
        time: typeof performance !== "undefined" ? performance.now() : 0
    };
}
function __thresholdBucket(thresholds, ratio, isIntersecting) {
    if (!isIntersecting) return -1;
    var idx = 0;
    for (var i = 0; i < thresholds.length; i++) {
        if (ratio >= thresholds[i]) idx = i + 1;
    }
    return idx;
}
function IntersectionObserver(callback, options) {
    if (typeof callback !== "function") throw new TypeError("Failed to construct 'IntersectionObserver': parameter 1 is not of type 'Function'.");
    this._cb = callback;
    this._targets = [];
    this.root = (options && options.root) || null;
    this.rootMargin = (options && options.rootMargin) || "0px 0px 0px 0px";
    var rawT = (options && options.threshold !== undefined) ? (Array.isArray(options.threshold) ? options.threshold : [options.threshold]) : [0];
    this.thresholds = rawT.map(Number).sort(function (a, b) { return a - b; });
    if (!this.thresholds.length) this.thresholds = [0];
}
var __ioDeliverPending = false;
var __resizeDeliverPending = false;
IntersectionObserver.prototype.observe = function (el) {
    if (!el) return;
    if (this._targets.some(function (t) { return t.el === el; })) return;
    var self = this;
    var state = { el: el, lastBucket: null, lastBox: false, polls: 0 };
    this._targets.push(state);
    if (__intersectionObservers.indexOf(self) < 0) __intersectionObservers.push(self);
    if (!__resizeTimer) __resizeTimer = __zippSetTimer(__zippDeliverResizeObservations, 50, [], true);
    if (!__ioDeliverPending) {
        __ioDeliverPending = true;
        __mcQueue.push(function () {
            __ioDeliverPending = false;
            __zippDeliverIntersectionUpdates();
        });
    }
};
IntersectionObserver.prototype.unobserve = function (el) {
    this._targets = this._targets.filter(function (t) { return t.el !== el; });
    if (!this._targets.length) {
        var i = __intersectionObservers.indexOf(this);
        if (i >= 0) __intersectionObservers.splice(i, 1);
        if (!__resizeObservers.length && !__intersectionObservers.length && __resizeTimer) { clearTimeout(__resizeTimer); __resizeTimer = 0; }
    }
};
IntersectionObserver.prototype.disconnect = function () {
    this._targets = [];
    var i = __intersectionObservers.indexOf(this);
    if (i >= 0) __intersectionObservers.splice(i, 1);
    if (!__resizeObservers.length && !__intersectionObservers.length && __resizeTimer) { clearTimeout(__resizeTimer); __resizeTimer = 0; }
};
IntersectionObserver.prototype.takeRecords = function () { return []; };

function __zippDeliverIntersectionUpdates() {
    var pending = 0;
    var list = __intersectionObservers.slice();
    for (var oi = 0; oi < list.length; oi++) {
        var obs = list[oi];
        if (!obs._targets.length) continue;
        // Hoist rootBounds and parsed rootMargin once per observer instead of per target.
        var rootBounds = (obs.root && obs.root.getBoundingClientRect)
            ? obs.root.getBoundingClientRect()
            : new DOMRect(0, 0, window.innerWidth || 0, window.innerHeight || 0);
        var margins = __parseRootMargin(obs.rootMargin, rootBounds.width, rootBounds.height);
        var entries = [];
        var targets = obs._targets;
        for (var ti = 0; ti < targets.length; ti++) {
            var t = targets[ti];
            if (!t.el) continue;
            if (!t.el.isConnected) {
                if (!t.lastBox && t.polls < 20) {
                    t.polls++;
                    pending++;
                }
                continue;
            }
            var entry = __computeIntersectionEntry(obs, t.el, rootBounds, margins);
            var hasBox = entry.boundingClientRect.width > 0 || entry.boundingClientRect.height > 0;
            var bucket = __thresholdBucket(obs.thresholds, entry.intersectionRatio, entry.isIntersecting);
            if (!t.lastBox && !hasBox && t.polls < 20) {
                t.polls++;
                pending++;
            }
            if (bucket !== t.lastBucket || (!t.lastBox && hasBox)) {
                t.lastBucket = bucket;
                t.lastBox = hasBox;
                entries.push(entry);
            }
        }
        if (entries.length) {
            try { obs._cb.call(obs, entries, obs); }
            catch (e) { if (__isHostLimitErr(e)) throw e; console.error("Uncaught (in IntersectionObserver callback) " + ((e && (e.stack || e.message)) || e)); }
        }
    }
    return pending;
}
function __zippDeliverResizeObservations() {
    var pendingResize = 0;
    var list = __resizeObservers.slice();
    for (var oi = 0; oi < list.length; oi++) {
        var obs = list[oi];
        var entries = [];
        var targets = obs._targets;
        for (var ti = 0; ti < targets.length; ti++) {
            var t = targets[ti];
            if (!t.el) continue;
            if (!t.el.isConnected) {
                if (!t.gotBox && t.polls < 20) {
                    t.polls++;
                    pendingResize++;
                }
                continue;
            }
            var b = __zippBox(t.el);
            if (!b) {
                if (t.polls < 20) {
                    t.polls++;
                    pendingResize++;
                }
                // Deliver initial pre-layout 0x0 observation once so listeners
                // that ignore the first callback still trigger on post-layout resize.
                if (t.last !== null) continue;
                b = [0, 0, 0, 0, 0, 0];
            } else {
                t.gotBox = true;
            }
            var key = t.box === "border-box" ? b[0] + "," + b[1] : b[4] + "," + b[5];
            if (key === t.last) continue;
            t.last = key;
            entries.push(__zippResizeEntry(t.el, b));
        }
        if (entries.length) {
            try { obs._cb.call(obs, entries, obs); }
            catch (e) { if (__isHostLimitErr(e)) throw e; console.error("Uncaught (in ResizeObserver callback) " + ((e && (e.stack || e.message)) || e)); }
        }
    }
    var pendingIO = __zippDeliverIntersectionUpdates();
    // Stop the 20Hz startup poll timer once initial layout boxes have arrived
    // (subsequent viewport resizes/scrolls invoke `__zippOnLayoutUpdated()`).
    if (!pendingResize && !pendingIO && __resizeTimer) { clearTimeout(__resizeTimer); __resizeTimer = 0; }
}
function __zippOnLayoutUpdated() {
    __zippLocalLayoutEpoch++;
    if (__resizeObservers.length || __intersectionObservers.length) {
        __zippDeliverResizeObservations();
    }
}
var ResizeObserver = class ResizeObserver {
    constructor(callback) {
        if (typeof callback !== "function") throw new TypeError("Failed to construct 'ResizeObserver': parameter 1 is not of type 'Function'.");
        this._cb = callback; this._targets = [];
    }
    observe(el, opts) {
        if (!el || el.nodeType !== 1) throw new TypeError("Failed to execute 'observe' on 'ResizeObserver': parameter 1 is not of type 'Element'.");
        if (this._targets.some(function (t) { return t.el === el; })) return;
        this._targets.push({ el: el, box: (opts && opts.box) || "content-box", last: null, gotBox: false, polls: 0 });
        if (__resizeObservers.indexOf(this) < 0) __resizeObservers.push(this);
        if (!__resizeDeliverPending) {
            __resizeDeliverPending = true;
            __mcQueue.push(function () {
                __resizeDeliverPending = false;
                __zippDeliverResizeObservations();
            });
        }
        if (!__resizeTimer) __resizeTimer = __zippSetTimer(__zippDeliverResizeObservations, 50, [], true);
    }
    unobserve(el) {
        this._targets = this._targets.filter(function (t) { return t.el !== el; });
        if (!this._targets.length) {
            var i = __resizeObservers.indexOf(this);
            if (i >= 0) __resizeObservers.splice(i, 1);
            if (!__resizeObservers.length && !__intersectionObservers.length && __resizeTimer) { clearTimeout(__resizeTimer); __resizeTimer = 0; }
        }
    }
    disconnect() {
        this._targets = [];
        var i = __resizeObservers.indexOf(this);
        if (i >= 0) __resizeObservers.splice(i, 1);
        if (!__resizeObservers.length && !__intersectionObservers.length && __resizeTimer) { clearTimeout(__resizeTimer); __resizeTimer = 0; }
    }
};

// Scrolling. Where a scroll container is scrolled to and how big it is come
// from the layout (`__zippScrollMetrics`, and again as it scrolls); setting
// `scrollTop` or `scrollLeft` scrolls it there (`__zippTakeScrolls`).
var __zippScrollRequests = {};
["scrollTop", "scrollLeft"].forEach(function (p) {
    var store = "_" + p, index = p === "scrollTop" ? 0 : 1;
    Object.defineProperty(Element.prototype, p, {
        configurable: true,
        get: function () { return this[store] || 0; },
        set: function (v) {
            v = Math.max(0, Number(v) || 0);
            this[store] = v;
            if (this === doc.documentElement || this === doc.body) {
                if (index === 0) window.scrollY = window.pageYOffset = v;
                else window.scrollX = window.pageXOffset = v;
                var wAsked = __zippScrollRequests.window || (__zippScrollRequests.window = [null, null]);
                wAsked[index] = v;
            } else {
                var asked = __zippScrollRequests[this.__zid] || (__zippScrollRequests[this.__zid] = [null, null]);
                asked[index] = v;
            }
        },
    });
});
["scrollWidth", "scrollHeight"].forEach(function (p) {
    var store = "_" + p, client = p === "scrollWidth" ? "clientWidth" : "clientHeight";
    Object.defineProperty(Element.prototype, p, {
        configurable: true,
        get: function () { return this[store] !== undefined ? this[store] : this[client]; },
        set: function (v) { this[store] = v; },
    });
});
Element.prototype.scrollTo = function (x, y) {
    if (x && typeof x === "object") {
        if (x.top !== undefined) this.scrollTop = x.top;
        if (x.left !== undefined) this.scrollLeft = x.left;
    } else {
        this.scrollLeft = x;
        this.scrollTop = y;
    }
};
Element.prototype.scroll = Element.prototype.scrollTo;
Element.prototype.scrollBy = function (x, y) {
    if (x && typeof x === "object") { this.scrollTop += x.top || 0; this.scrollLeft += x.left || 0; }
    else { this.scrollLeft += x || 0; this.scrollTop += y || 0; }
};

// The page's own body (seed.rs): `[attributes, children, headChildren,
// htmlAttributes]`, an element being
// `[tag, [name, value, ...], [children], ns?]` and text a string. Its scripts
// find its elements, a canvas in its markup among them. `#root` comes empty,
// for a client-rendered app to fill; a page without one gets one, as every
// page used to.
var __hasSeededHtml = false;
(function () {
    var raw = "";
    try { raw = __zippHostCall("seed"); } catch (e) {}
    if (!raw) return;
    var seed;
    try { seed = JSON.parse(raw); } catch (e) { return; }
    __hasSeededHtml = true;
    var NS = { s: "http://www.w3.org/2000/svg", m: "http://www.w3.org/1998/Math/MathML" };
    function build(n, parent, inert) {
        if (typeof n === "string") {
            var tn = doc.createTextNode(n);
            if (inert && parent && parent.ownerDocument) tn.ownerDocument = parent.ownerDocument;
            __rawAppendChild(parent, tn);
            return;
        }
        if (Array.isArray(n) && n[0] === 8) {
            var cm = doc.createComment(n[1] || "");
            if (inert && parent && parent.ownerDocument) cm.ownerDocument = parent.ownerDocument;
            __rawAppendChild(parent, cm);
            return;
        }
        var el = n[3] ? doc.createElementNS(NS[n[3]], n[0]) : doc.createElement(n[0]);
        if (inert && parent && parent.ownerDocument) el.ownerDocument = parent.ownerDocument;
        var a = n[1], c = n[2];
        for (var i = 0; i < a.length; i += 2) el.setAttribute(a[i], a[i + 1]);
        var isTpl = el.localName === "template";
        var target = isTpl ? el.content : el;
        for (var j = 0; j < c.length; j++) build(c[j], target, inert || isTpl);
        __rawAppendChild(parent, el);
    }
    for (var i = 0; i < seed[0].length; i += 2) doc.body.setAttribute(seed[0][i], seed[0][i + 1]);
    for (var k = 0; k < seed[1].length; k++) build(seed[1][k], doc.body);
    // The head, for scripts that read it (GitHub's settings live in a JSON
    // `<script id="client-env">` there, MSN's in `<head data-client-settings>`),
    // and `<html>`'s attributes.
    for (var h = 0; seed[2] && h < seed[2].length; h++) build(seed[2][h], doc.head);
    for (var a = 0; seed[3] && a < seed[3].length; a += 2) doc.documentElement.setAttribute(seed[3][a], seed[3][a + 1]);
    for (var ha = 0; seed[4] && ha < seed[4].length; ha += 2) doc.head.setAttribute(seed[4][ha], seed[4][ha + 1]);
})();
var _rootDiv = doc.getElementById("root");
if (!_rootDiv && !__hasSeededHtml) {
    _rootDiv = doc.createElement("div");
    _rootDiv.id = "root";
    doc.body.appendChild(_rootDiv);
}
// The DOM as the page's HTML made it: what the page's script changes after
// this is the script's (`__getRenderedHTML`).
var __zippSeedMutations = __domMutations;
__zippSeeded = true;

// `performance`: a real clock, in milliseconds since the page started. It
// was a counter creeping 0.01 ms a call, so that React's scheduler -- when the
// page's tasks ran in one batch -- never thought it time to yield. Tasks run
// one at a time now (`__zippRunTask`), and an animation timed by that counter
// (GSAP, a motion library) barely moved. `timing` is the old Navigation
// Timing API, which analytics scripts read on load.
var __perfOrigin = Date.now();
var __perfEntries = [{
    name: (__zippBoot && __zippBoot.url) || "__PAGE_URL__",
    entryType: "navigation",
    startTime: 0,
    duration: 0,
    initiatorType: "navigation",
    type: "navigate",
    redirectCount: 0,
    domInteractive: 0,
    domContentLoadedEventStart: 0,
    domContentLoadedEventEnd: 0,
    domComplete: 0,
    loadEventStart: 0,
    loadEventEnd: 0,
    fetchStart: 0,
    responseStart: 0,
    responseEnd: 0,
    toJSON: function () { return { name: this.name, entryType: "navigation", startTime: 0, duration: 0, type: "navigate" }; }
}];
var performance = {
    timeOrigin: __perfOrigin,
    now: function () { return Date.now() - __perfOrigin; },
    timing: (function () {
        var t = {};
        ["navigationStart", "unloadEventStart", "unloadEventEnd", "redirectStart", "redirectEnd", "fetchStart",
         "domainLookupStart", "domainLookupEnd", "connectStart", "connectEnd", "secureConnectionStart", "requestStart",
         "responseStart", "responseEnd", "domLoading", "domInteractive", "domContentLoadedEventStart",
         "domContentLoadedEventEnd", "domComplete", "loadEventStart", "loadEventEnd"].forEach(function (k) { t[k] = __perfOrigin; });
        return t;
    })(),
    navigation: { type: 0, redirectCount: 0 },
    mark: function (name, opts) {
        var e = { name: String(name), entryType: "mark", startTime: opts && opts.startTime !== undefined ? opts.startTime : performance.now(), duration: 0, detail: opts && opts.detail };
        __perfEntries.push(e);
        if (typeof __notifyPerfObservers === "function") __notifyPerfObservers(e);
        return e;
    },
    measure: function (name, start, end) {
        function at(m, dflt) { if (typeof m === "number") return m; for (var i = __perfEntries.length - 1; i >= 0; i--) if (__perfEntries[i].name === m) return __perfEntries[i].startTime; return dflt; }
        var s0 = start && typeof start === "object" ? at(start.start, 0) : at(start, 0);
        var s1 = start && typeof start === "object" ? at(start.end, performance.now()) : at(end, performance.now());
        var e = { name: String(name), entryType: "measure", startTime: s0, duration: s1 - s0 };
        __perfEntries.push(e);
        if (typeof __notifyPerfObservers === "function") __notifyPerfObservers(e);
        return e;
    },
    getEntries: function () { return __perfEntries.slice(); },
    getEntriesByName: function (n, type) { return __perfEntries.filter(function (e) { return e.name === n && (!type || e.entryType === type); }); },
    getEntriesByType: function (type) { return __perfEntries.filter(function (e) { return e.entryType === type; }); },
    clearMarks: function (n) { __perfEntries = __perfEntries.filter(function (e) { return e.entryType !== "mark" || (n !== undefined && e.name !== n); }); },
    clearMeasures: function (n) { __perfEntries = __perfEntries.filter(function (e) { return e.entryType !== "measure" || (n !== undefined && e.name !== n); }); },
    setResourceTimingBufferSize: function (n) { __perfResourceLimit = Math.max(0, Number(n) || 250); },
    clearResourceTimings: function () { __perfEntries = __perfEntries.filter(function (e) { return e.entryType !== "resource"; }); __perfResourceCount = 0; },
    toJSON: function () { return { timeOrigin: __perfOrigin }; },
    addEventListener: function () {}, removeEventListener: function () {},
};
var __perfResourceLimit = 250;
var __perfResourceCount = 0;
function __recordPerfResource(url, startTime, initiatorType, size, status) {
    if (!url || __perfResourceLimit <= 0) return;
    var name = String(url);
    if (!/^(?:https?:|blob:|data:|file:)/i.test(name) && typeof URL === "function" && typeof location === "object" && location && location.href) {
        try { name = new URL(name, location.href).href; } catch (_) {}
    }
    var end = performance.now();
    var start = typeof startTime === "number" && startTime >= 0 ? Math.min(startTime, end) : end;
    var bytes = Number(size) || 0;
    var entry = {
        name: name,
        entryType: "resource",
        startTime: start,
        duration: Math.max(0, end - start),
        initiatorType: initiatorType || "fetch",
        nextHopProtocol: "h2",
        workerStart: 0,
        redirectStart: 0,
        redirectEnd: 0,
        fetchStart: start,
        domainLookupStart: start,
        domainLookupEnd: start,
        connectStart: start,
        connectEnd: start,
        secureConnectionStart: start,
        requestStart: start,
        responseStart: end,
        responseEnd: end,
        transferSize: bytes,
        encodedBodySize: bytes,
        decodedBodySize: bytes,
        responseStatus: Number(status) || 0,
        toJSON: function () { return this; }
    };
    if (__perfResourceCount >= __perfResourceLimit) {
        for (var i = 0; i < __perfEntries.length; i++) {
            if (__perfEntries[i].entryType === "resource") {
                __perfEntries.splice(i, 1);
                __perfResourceCount--;
                break;
            }
        }
    }
    __perfEntries.push(entry);
    __perfResourceCount++;
    if (typeof __notifyPerfObservers === "function") __notifyPerfObservers(entry);
}
function Plugin() {}
function PluginArray() {}
PluginArray.prototype = Object.create(Array.prototype);
PluginArray.prototype.constructor = PluginArray;
PluginArray.prototype.item = __collectionItem;
PluginArray.prototype.namedItem = function () { return null; };
PluginArray.prototype.refresh = function () {};
function MimeType() {}
function MimeTypeArray() {}
MimeTypeArray.prototype = Object.create(Array.prototype);
MimeTypeArray.prototype.constructor = MimeTypeArray;
MimeTypeArray.prototype.item = __collectionItem;
MimeTypeArray.prototype.namedItem = function () { return null; };
var __navPlugins = [];
try { Object.setPrototypeOf(__navPlugins, PluginArray.prototype); } catch (e) {}
var __navMimeTypes = [];
try { Object.setPrototypeOf(__navMimeTypes, MimeTypeArray.prototype); } catch (e) {}
var navigator = {
    // The one the browser's requests carry (main.rs `USER_AGENT`): a page
    // sniffing it in script should come to the same answer as its server.
    userAgent:"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0",
    appName:"Netscape",
    appVersion:"5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0",
    product:"Gecko",
    webdriver:false,
    language:"en-US", languages:["en-US","en"],
    platform:"Win32", vendor:"", onLine:true,
    cookieEnabled:true, hardwareConcurrency:4, maxTouchPoints:0,
    plugins:__navPlugins, mimeTypes:__navMimeTypes, pdfViewerEnabled:false,
    storage:{
        estimate:function(){ return Promise.resolve({ quota: 1073741824, usage: 0, usageDetails: {} }); },
        persisted:function(){ return Promise.resolve(false); },
        persist:function(){ return Promise.resolve(false); }
    },
    locks:{
        request:function(name, opts, cb){
            var fn = typeof opts === "function" ? opts : cb;
            var mode = (opts && typeof opts === "object" && opts.mode) ? opts.mode : "exclusive";
            var lock = { name: String(name), mode: mode };
            try { return Promise.resolve(typeof fn === "function" ? fn(lock) : undefined); }
            catch (e) { return Promise.reject(e); }
        },
        query:function(){ return Promise.resolve({ held: [], pending: [] }); }
    },
    clipboard:{
        writeText:function(text){ try { __zippHostCall("clipboard_write", String(text)); return Promise.resolve(); } catch (e) { return Promise.reject(e); } },
        readText:function(){ try { return Promise.resolve(__zippHostCall("clipboard_read")); } catch (e) { return Promise.reject(e); } }
    },
    permissions:{ query:function(){return Promise.resolve({state:"granted"});} },
    sendBeacon:function(){return true;},
    // Registering succeeds and nothing runs: the registration is there to
    // listen on (oaiy watches it for `updatefound`), with no worker in it.
    serviceWorker:{ ready:Promise.resolve({active:null}), controller:null,
        register:function(url,opts){return Promise.resolve({scope:(opts&&opts.scope)||"/", active:null, installing:null, waiting:null,
            addEventListener:function(){}, removeEventListener:function(){},
            update:function(){return Promise.resolve();}, unregister:function(){return Promise.resolve(true);}});},
        getRegistrations:function(){return Promise.resolve([]);},
        getRegistration:function(){return Promise.resolve(undefined);},
        addEventListener:function(){}, removeEventListener:function(){} },
    mediaDevices:{ getUserMedia:function(){return Promise.reject(new Error("not supported"));} },
    mediaCapabilities:{
        decodingInfo:function(config){
            var cfg = config || {};
            var supported = true;
            if (cfg.video && cfg.video.contentType) {
                supported = supported && __mediaCanPlayType(cfg.video.contentType) !== "";
            }
            if (cfg.audio && cfg.audio.contentType) {
                supported = supported && __mediaCanPlayType(cfg.audio.contentType) !== "";
            }
            return Promise.resolve({
                supported: supported,
                smooth: supported,
                powerEfficient: supported,
                configuration: cfg
            });
        },
        encodingInfo:function(){ return Promise.resolve({ supported:false, smooth:false, powerEfficient:false }); }
    },
    geolocation: (function () {
        var nextWatchId = 1;
        var activeWatches = Object.create(null);
        function makeErr() {
            return {
                code: 2,
                message: "Geolocation position unavailable",
                PERMISSION_DENIED: 1,
                POSITION_UNAVAILABLE: 2,
                TIMEOUT: 3
            };
        }
        return {
            getCurrentPosition: function (success, error) {
                if (typeof error === "function") {
                    __zippSetTimer(function () { error(makeErr()); }, 0, [], false, true);
                }
            },
            watchPosition: function (success, error) {
                var id = nextWatchId++;
                activeWatches[id] = true;
                if (typeof error === "function") {
                    __zippSetTimer(function () { if (activeWatches[id]) error(makeErr()); }, 0, [], false, true);
                }
                return id;
            },
            clearWatch: function (id) {
                delete activeWatches[id];
            }
        };
    })()
};

// Parse __PAGE_URL__ to populate location fields
var __pageUrl = (__zippBoot && __zippBoot.url) || "__PAGE_URL__";
var __locUrl = {};
(function() {
    if (typeof __zippHostCall === "function") {
        try {
            var parsed = JSON.parse(__zippHostCall("url", __pageUrl, ""));
            if (parsed && typeof parsed.href === "string") {
                __locUrl = parsed;
                return;
            }
        } catch (e) {}
    }
    var href = __pageUrl;
    var protoEnd = href.indexOf("://");
    if (protoEnd > 0) {
        __locUrl.protocol = href.substring(0, protoEnd + 1);
        href = href.substring(protoEnd + 3);
    } else {
        __locUrl.protocol = "https:";
    }
    var pathStart = href.indexOf("/");
    if (pathStart < 0) pathStart = href.length;
    var hostPort = href.substring(0, pathStart);
    href = href.substring(pathStart) || "/";
    if (hostPort.charAt(0) === "[") {
        var closeBracket = hostPort.indexOf("]");
        if (closeBracket >= 0) {
            __locUrl.hostname = hostPort.substring(0, closeBracket + 1);
            __locUrl.port = hostPort.charAt(closeBracket + 1) === ":" ? hostPort.substring(closeBracket + 2) : "";
        } else {
            __locUrl.hostname = hostPort;
            __locUrl.port = "";
        }
    } else {
        var portIdx = hostPort.indexOf(":");
        if (portIdx >= 0) {
            __locUrl.hostname = hostPort.substring(0, portIdx);
            __locUrl.port = hostPort.substring(portIdx + 1);
        } else {
            __locUrl.hostname = hostPort;
            __locUrl.port = "";
        }
    }
    var hashIdx = href.indexOf("#");
    if (hashIdx >= 0) { __locUrl.hash = href.substring(hashIdx); href = href.substring(0, hashIdx); } else { __locUrl.hash = ""; }
    var searchIdx = href.indexOf("?");
    if (searchIdx >= 0) { __locUrl.search = href.substring(searchIdx); __locUrl.pathname = href.substring(0, searchIdx); } else { __locUrl.search = ""; __locUrl.pathname = href; }
    __locUrl.origin = __locUrl.protocol + "//" + __locUrl.hostname + (__locUrl.port ? ":" + __locUrl.port : "");
    __locUrl.href = __pageUrl;
})();
// DOM_SHIM URL parsed: pathname available for React Router
var loc = {
    _href: __pageUrl,
    _pathname: __locUrl.pathname || "/",
    _search: __locUrl.search || "",
    _hash: __locUrl.hash || "",
    get href() { return this._href; },
    set href(v) { this.assign(v); },
    protocol: __locUrl.protocol || "https:",
    host: __locUrl.hostname + (__locUrl.port ? ":" + __locUrl.port : ""),
    hostname: __locUrl.hostname || "",
    port: __locUrl.port || "",
    get pathname() { return this._pathname; },
    set pathname(v) {
        var s = String(v == null ? "" : v);
        if (s.charAt(0) !== "/") s = "/" + s;
        this.assign(this.origin + s + this._search + this._hash);
    },
    get search() { return this._search; },
    set search(v) {
        var s = String(v == null ? "" : v);
        if (s && s.charAt(0) !== "?") s = "?" + s;
        this.assign(this.origin + this._pathname + s + this._hash);
    },
    get hash() { return this._hash; },
    set hash(v) {
        var s = String(v == null ? "" : v);
        if (s && s.charAt(0) !== "#") s = "#" + s;
        if (s === this._hash) return;
        var oldURL = this._href;
        var base = oldURL.split("#")[0];
        this._hash = s;
        this._href = base + s;
        __locationVersion++;
        try {
            var ev = new HashChangeEvent("hashchange", { bubbles: false, cancelable: false, oldURL: oldURL, newURL: this._href });
            if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") window.dispatchEvent(ev);
        } catch (e) {}
    },
    origin: __locUrl.origin || (__locUrl.protocol + "//" + __locUrl.hostname + (__locUrl.port ? ":" + __locUrl.port : "")),
    assign: function(url) { __locationGo(url, "assign"); },
    replace: function(url) { __locationGo(url, "replace"); },
    reload: function() { try { __zippHostCall("navigate", "", "reload"); } catch(e) {} },
    toString: function() { return this._href; }
};
function __locationGo(url, mode) {
    if (url == null || url === "") return;
    url = String(url);
    if (url.charAt(0) === "#") { loc.hash = url; return; }
    try { __zippHostCall("navigate", url, mode || "assign"); } catch(e) {}
}

// `pushState`/`replaceState`: the URL moves, resolved against the current one
// -- `href`, path, query and fragment.
function __historyMove(u) {
    if (u == null || u === "") return;
    var p;
    try { p = JSON.parse(__zippHostCall("url", String(u), String(loc.href))); } catch (e) { return; }
    if (p.protocol !== loc.protocol) {
        throw new DOMException("SecurityError: cannot change URL scheme via history API", "SecurityError");
    }
    if (p.protocol === "http:" || p.protocol === "https:") {
        if (p.origin !== loc.origin || p.origin === "null") {
            throw new DOMException("SecurityError: cannot change origin via history API", "SecurityError");
        }
    } else if (p.protocol === "file:") {
        if (p.pathname !== loc._pathname) {
            throw new DOMException("SecurityError: cannot change file path via history API", "SecurityError");
        }
    }
    loc._href = p.href; loc._pathname = p.pathname; loc._search = p.search; loc._hash = p.hash;
    __locationVersion++;
}
var __locationVersion = 0;
function __getLocationHref() { return String(loc.href || ""); }

var _rafId=0, _tid=1000;
var __rafQueue = [];
var __rafPendingCount = 0;
var __rafCancelled = Object.create(null);
var __inRafBatch = false;
function __zippRunAnimationFrame(now) {
    var batch = __rafQueue;
    __rafQueue = [];
    __rafPendingCount = 0;
    __inRafBatch = true;
    var deadline = batch.length > 1 ? Date.now() + 200 : 0;
    var ran = 0;
    try {
        for (var i = 0; i < batch.length; i++) {
            if (i > 0 && deadline && Date.now() >= deadline) {
                var rest = batch.slice(i);
                __rafQueue = __rafQueue.length ? rest.concat(__rafQueue) : rest;
                __rafPendingCount = __rafQueue.length;
                break;
            }
            var id = batch[i][0];
            if (__rafCancelled[id]) { delete __rafCancelled[id]; continue; }
            ran++;
            try { batch[i][1](now); }
            catch (e) {
                if (__isHostLimitErr(e)) throw e;
                env.log('error', 'animation frame callback threw: ' + ((e && (e.stack || e.message)) || e));
            }
        }
    } finally {
        __inRafBatch = false;
        if (__rafQueue.length === 0) __rafCancelled = Object.create(null);
    }
    return ran;
}
// A URL from script, resolved against the document's base URI (`<base href>` or page URL).
function __zippAbsoluteUrl(u) {
    u = String(u);
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(u)) return u;
    var base = typeof __baseURI === "function" ? __baseURI() : __pageUrl;
    try { return new URL(u, base || __pageUrl).href; } catch (e) { return u; }
}
// Callbacks due now: zero-delay work, and timers whose time has come.
var __timerQueue = [];
// Timers, by id: [due, fn, args, interval (0: once), order, noFastForward].
var __timers = {};
var __timerCount = 0;
var __nextTimerAt = -1;
var __timerCancelled = Object.create(null);
var __timerOrder = 0;
var __zippSettleUntil = Date.now() + 1000;
function __zippSetTimer(fn, ms, args, repeat, noFastForward) {
    var id = ++_tid;
    if (typeof fn !== "function") return id;
    ms = Math.max(0, +ms || 0);
    var dueAt = Date.now() + ms;
    __timers[id] = [dueAt, fn, args, repeat ? Math.max(ms, 4) : 0, __timerOrder++, !!noFastForward];
    __timerCount++;
    if (__nextTimerAt < 0 || dueAt < __nextTimerAt) __nextTimerAt = dueAt;
    return id;
}
function __zippClearTimer(id) {
    if (Object.prototype.hasOwnProperty.call(__timers, id)) {
        var wasDue = __timers[id][0];
        delete __timers[id];
        __timerCount = Math.max(0, __timerCount - 1);
        if (__timerCount === 0) __nextTimerAt = -1;
        else if (wasDue === __nextTimerAt) __nextTimerAt = -2; // recompute lazily
    }
    if (__timerQueue.length > 0) __timerCancelled[id] = true;
}
// Move the timers that are due into `__timerQueue`, earliest first.
function __zippDueTimers() {
    if (__timerQueue.length === 0) __timerCancelled = Object.create(null);
    if (__timerCount === 0) return;
    var now = Date.now(), settling = __zippSettleUntil > 0;
    if (!settling && __nextTimerAt >= 0 && now < __nextTimerAt) return;
    var due = [];
    var minFuture = -1;
    for (var id in __timers) {
        var t = __timers[id];
        if (t[0] <= now || (settling && !t[3] && !t[5] && t[0] <= __zippSettleUntil)) {
            due.push(id);
        } else if (minFuture < 0 || t[0] < minFuture) {
            minFuture = t[0];
        }
    }
    if (due.length === 0) {
        __nextTimerAt = minFuture;
        return;
    }
    due.sort(function (a, b) { return __timers[a][0] - __timers[b][0] || __timers[a][4] - __timers[b][4]; });
    for (var i = 0; i < due.length; i++) {
        var tid = due[i];
        var t = __timers[tid];
        if (t[3]) {
            t[0] = now + t[3];
            if (minFuture < 0 || t[0] < minFuture) minFuture = t[0];
        } else {
            delete __timers[tid];
            __timerCount = Math.max(0, __timerCount - 1);
        }
        __timerQueue.push(function (id, fn, args) {
            return function () {
                if (__timerCancelled[id]) return;
                fn.apply(window, args);
            };
        }(tid, t[1], t[2]));
    }
    __nextTimerAt = __timerCount === 0 ? -1 : minFuture;
}
// Milliseconds until the next timer is due; -1 when there is none.
function __zippNextTimer() {
    if (__timerQueue.length > 0 || __mcQueue.length > 0) return 0;
    if (__timerCount === 0) return -1;
    var now = Date.now();
    if (__nextTimerAt >= 0) return Math.max(0, __nextTimerAt - now);
    var minDue = -1;
    for (var id in __timers) {
        var d = __timers[id][0];
        if (minDue < 0 || d < minDue) minDue = d;
    }
    __nextTimerAt = minDue;
    return minDue < 0 ? -1 : Math.max(0, minDue - now);
}
// The page has settled: from now on timers keep real time.
function __zippEndSettle() { __zippSettleUntil = 0; }
// How many times the DOM has changed, to tell whether to render it again.
function __zippDomMutationCount() { return __domMutations; }

// MessageChannel - React's scheduler uses this for async work.
// We simulate it with an iterative task queue to avoid infinite recursion
// (React's scheduler calls postMessage from within onmessage handlers).
var __mcQueue = [];
var __mcDraining = false;
var __mcMaxIter = 5000; // Safety limit for task queue iterations

var MessagePort = class MessagePort extends EventTarget {
    constructor() {
        super();
        this._peer = null;
        this._closed = false;
        this._started = false;
        this._queue = [];
        this._onmessage = null;
        this.onmessageerror = null;
    }
    get onmessage() { return this._onmessage; }
    set onmessage(fn) {
        this._onmessage = typeof fn === "function" ? fn : null;
        if (this._onmessage) this.start();
    }
    start() {
        if (this._started) return;
        this._started = true;
        this._flush();
    }
    _flush() {
        if (!this._started || this._closed) return;
        var port = this;
        while (this._queue.length > 0) {
            (function (ev) {
                __mcQueue.push(function () {
                    if (port._closed) return;
                    try { port.dispatchEvent(ev); }
                    catch (e) { console.error("MC callback threw: name=" + (e && e.name) + " msg=" + (e && e.message) + " stack=" + (e && e.stack)); }
                });
            })(this._queue.shift());
        }
    }
    postMessage(data) {
        if (this._closed || !this._peer || this._peer._closed) return;
        var payload = data;
        if (data !== null && typeof data === "object" && typeof __zippClone !== "undefined") {
            payload = __zippClone.decode(__zippClone.encode(data));
        }
        var ev = new MessageEvent("message", { data: payload, ports: [] });
        this._peer._queue.push(ev);
        if (this._peer._started) this._peer._flush();
    }
    close() {
        this._closed = true;
        this._queue = [];
    }
};
var MessageChannel = class MessageChannel {
    constructor() {
        this.port1 = new MessagePort();
        this.port2 = new MessagePort();
        this.port1._peer = this.port2;
        this.port2._peer = this.port1;
    }
};

// --- Promise ---
//
// The VM's own. A polyfill used to replace it here that settled promises
// synchronously -- `Promise.resolve().then(f)` ran `f` before the next line --
// while `await` went through the VM's promises regardless, so the two orders
// disagreed and code mixing them (most code: a library's `.then` chains
// around an app's `async` functions) ran its steps out of order. Reactions
// now run as microtasks, after each task of the event loop (`__zippRunTask`).


// --- Number static methods ---
if (typeof Number.isFinite === 'undefined') Number.isFinite = function(v) { return typeof v === 'number' && isFinite(v); };
if (typeof Number.isNaN === 'undefined') Number.isNaN = function(v) { return typeof v === 'number' && isNaN(v); };
if (typeof Number.isInteger === 'undefined') Number.isInteger = function(v) { return typeof v === 'number' && isFinite(v) && Math.floor(v) === v; };
if (typeof Number.parseInt === 'undefined') Number.parseInt = parseInt;
if (typeof Number.parseFloat === 'undefined') Number.parseFloat = parseFloat;
Number.MAX_SAFE_INTEGER = 9007199254740991;
Number.MIN_SAFE_INTEGER = -9007199254740991;
Number.EPSILON = 2.220446049250313e-16;
Number.isSafeInteger = function(v) { return Number.isInteger(v) && Math.abs(v) <= Number.MAX_SAFE_INTEGER; };

// --- Map/Set iterator extensions ---
// Only where the engine has none: zipp-vm's own are iterable, and these
// replacements were not, so `for (const v of map.values())` threw.
if (typeof Map !== "undefined" && !Map.prototype.entries) {
    Map.prototype.entries = function() { var arr = []; this.forEach(function(v,k){ arr.push([k,v]); }); var i = 0; return { next: function() { return i < arr.length ? {value:arr[i++],done:false} : {done:true}; } }; };
    Map.prototype.keys = function() { var arr = []; this.forEach(function(v,k){ arr.push(k); }); var i = 0; return { next: function() { return i < arr.length ? {value:arr[i++],done:false} : {done:true}; } }; };
    Map.prototype.values = function() { var arr = []; this.forEach(function(v,k){ arr.push(v); }); var i = 0; return { next: function() { return i < arr.length ? {value:arr[i++],done:false} : {done:true}; } }; };
}
if (typeof Set !== "undefined" && !Set.prototype.entries) {
    Set.prototype.entries = function() { var arr = []; this.forEach(function(v){ arr.push([v,v]); }); var i = 0; return { next: function() { return i < arr.length ? {value:arr[i++],done:false} : {done:true}; } }; };
    Set.prototype.keys = function() { var arr = []; this.forEach(function(v){ arr.push(v); }); var i = 0; return { next: function() { return i < arr.length ? {value:arr[i++],done:false} : {done:true}; } }; };
    Set.prototype.values = Set.prototype.keys;
}

// --- String prototype extensions ---
if (!String.prototype.endsWith) String.prototype.endsWith = function(s, len) { if (len === undefined || len > this.length) len = this.length; return this.substring(len - s.length, len) === s; };
if (!String.prototype.repeat) String.prototype.repeat = function(n) { var s = '', t = this; while (n > 0) { if (n & 1) s += t; n >>= 1; t += t; } return s; };
if (!String.prototype.padStart) String.prototype.padStart = function(len, fill) { fill = fill || ' '; var s = this; while (s.length < len) s = fill + s; return s.substring(0, Math.max(len, this.length)); };
if (!String.prototype.padEnd) String.prototype.padEnd = function(len, fill) { fill = fill || ' '; var s = this; while (s.length < len) s = s + fill; return s.substring(0, Math.max(len, this.length)); };
if (!String.prototype.trimStart) String.prototype.trimStart = function() { return this.replace(/^\s+/, ''); };
if (!String.prototype.trimEnd) String.prototype.trimEnd = function() { return this.replace(/\s+$/, ''); };
if (!String.prototype.replaceAll) String.prototype.replaceAll = function(search, replace) { return this.split(search).join(replace); };
if (!String.prototype.at) String.prototype.at = function(i) { if (i < 0) i = this.length + i; return this[i]; };

// --- URL and URLSearchParams ---
//
// The browser's own URL parser, the WHATWG one (the `url` crate), through the
// host: `new URL("./x.js", base)` resolves dot segments and percent-encodes as
// Chrome does, and setting a part (`url.search = ...`) gives the URL the
// standard's setter gives. The stand-in joined strings -- `a/./b` stayed so,
// and a bundler's chunk URL matched no module -- and its parts never changed
// after construction. `searchParams` and the URL stay in step both ways.
function __urlForm(s) {
    return encodeURIComponent(s).replace(/%20/g, "+").replace(/[!'()~]/g, function (c) { return "%" + c.charCodeAt(0).toString(16).toUpperCase(); });
}
function __urlUnform(s) {
    s = s.replace(/\+/g, " ");
    try { return decodeURIComponent(s); } catch (e) { return s; }
}
var URLSearchParams = class URLSearchParams {
    constructor(init) {
        this._list = [];
        this._url = null;
        if (init === undefined || init === null) return;
        if (init instanceof URLSearchParams) { this._list = init._list.map(function (p) { return [p[0], p[1]]; }); return; }
        if (typeof init === "object" && typeof init[Symbol.iterator] === "function") {
            for (var pair of init) {
                pair = Array.from(pair);
                if (pair.length !== 2) throw new TypeError("Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements");
                this._list.push([String(pair[0]), String(pair[1])]);
            }
            return;
        }
        if (typeof init === "object") { for (var k in init) if (Object.prototype.hasOwnProperty.call(init, k)) this._list.push([k, String(init[k])]); return; }
        this._load(String(init));
    }
    _load(s) {
        this._list = [];
        if (s.charAt(0) === "?") s = s.slice(1);
        var pairs = s.split("&");
        for (var i = 0; i < pairs.length; i++) {
            if (!pairs[i]) continue;
            var eq = pairs[i].indexOf("=");
            this._list.push(eq >= 0 ? [__urlUnform(pairs[i].slice(0, eq)), __urlUnform(pairs[i].slice(eq + 1))] : [__urlUnform(pairs[i]), ""]);
        }
    }
    _changed() { if (this._url) this._url._fromParams(this.toString()); }
    get size() { return this._list.length; }
    append(k, v) { this._list.push([String(k), String(v)]); this._changed(); }
    delete(k, v) { k = String(k); this._list = this._list.filter(function (p) { return p[0] !== k || (v !== undefined && p[1] !== String(v)); }); this._changed(); }
    get(k) { k = String(k); for (var i = 0; i < this._list.length; i++) if (this._list[i][0] === k) return this._list[i][1]; return null; }
    getAll(k) { k = String(k); return this._list.filter(function (p) { return p[0] === k; }).map(function (p) { return p[1]; }); }
    has(k, v) { k = String(k); return this._list.some(function (p) { return p[0] === k && (v === undefined || p[1] === String(v)); }); }
    set(k, v) {
        k = String(k); v = String(v);
        var at = -1;
        this._list = this._list.filter(function (p, i) { if (p[0] !== k) return true; if (at < 0) { at = i; return true; } return false; });
        if (at >= 0) this._list[at][1] = v; else this._list.push([k, v]);
        this._changed();
    }
    sort() {
        var keyed = this._list.map(function (p, i) { return [p, i]; });
        keyed.sort(function (a, b) { return a[0][0] < b[0][0] ? -1 : a[0][0] > b[0][0] ? 1 : a[1] - b[1]; });
        this._list = keyed.map(function (e) { return e[0]; });
        this._changed();
    }
    forEach(fn, that) { var self = this; this._list.slice().forEach(function (p) { fn.call(that, p[1], p[0], self); }); }
    keys() { return this._list.map(function (p) { return p[0]; })[Symbol.iterator](); }
    values() { return this._list.map(function (p) { return p[1]; })[Symbol.iterator](); }
    entries() { return this._list.map(function (p) { return [p[0], p[1]]; })[Symbol.iterator](); }
    [Symbol.iterator]() { return this.entries(); }
    toString() { return this._list.map(function (p) { return __urlForm(p[0]) + "=" + __urlForm(p[1]); }).join("&"); }
};
function __urlParse(url, base) {
    try { return JSON.parse(__zippHostCall("url", url, base)); }
    catch (e) { throw new TypeError("Failed to construct 'URL': Invalid URL"); }
}
function __urlText(v) { return v instanceof URL ? v.href : String(v); }
var URL = class URL {
    constructor(url, base) {
        var baseStr = "";
        if (base !== undefined) {
            baseStr = __urlText(base);
            if (!baseStr) throw new TypeError("Failed to construct 'URL': Invalid base URL");
        }
        this._p = __urlParse(__urlText(url), baseStr);
        this._sp = null;
    }
    static canParse(url, base) { try { new URL(url, base); return true; } catch (e) { return false; } }
    static parse(url, base) { try { return new URL(url, base); } catch (e) { return null; } }
    static createObjectURL(blob) {
        if (!blob || !(blob instanceof Blob)) {
            throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
        }
        var bytes = typeof blob._ensureBytes === "function" ? blob._ensureBytes() : (blob._bytes || new Uint8Array(0));
        if (bytes.length > 0) {
            if (typeof __zippHostBytes === "undefined" || __zippHostBytes.length < bytes.length) {
                __zippHostBytes = new Uint8Array(Math.max(bytes.length, (typeof __zippHostBytes !== "undefined" ? __zippHostBytes.length : 0) * 2));
            }
            __zippHostBytes.set(bytes, 0);
        }
        return __zippHostCall("blob_create", String(bytes.length), String(blob.type || ""), String((typeof loc !== "undefined" && loc.origin) || "null"));
    }
    static revokeObjectURL(url) {
        if (typeof url === "string" && url.indexOf("blob:") === 0) {
            try { __zippHostCall("blob_revoke", url); } catch (e) {}
        }
    }
    _set(part, value) {
        this._p = JSON.parse(__zippHostCall("url_set", this._p.href, part, String(value)));
        if (this._sp) this._sp._load(this._p.search);
    }
    _fromParams(query) {
        this._p = JSON.parse(__zippHostCall("url_set", this._p.href, "search", query));
        // An empty query leaves no `?` behind, as in a browser.
        if (!query) this._p = JSON.parse(__zippHostCall("url", this._p.href.replace(/\?(?=#|$)/, ""), ""));
    }
    get href() { return this._p.href; }
    set href(v) { this._p = __urlParse(String(v), ""); if (this._sp) this._sp._load(this._p.search); }
    get origin() { return this._p.origin; }
    get protocol() { return this._p.protocol; }
    set protocol(v) { this._set("protocol", v); }
    get username() { return this._p.username; }
    set username(v) { this._set("username", v); }
    get password() { return this._p.password; }
    set password(v) { this._set("password", v); }
    get host() { return this._p.host; }
    set host(v) { this._set("host", v); }
    get hostname() { return this._p.hostname; }
    set hostname(v) { this._set("hostname", v); }
    get port() { return this._p.port; }
    set port(v) { this._set("port", v); }
    get pathname() { return this._p.pathname; }
    set pathname(v) { this._set("pathname", v); }
    get search() { return this._p.search; }
    set search(v) { this._set("search", v); }
    get hash() { return this._p.hash; }
    set hash(v) { this._set("hash", v); }
    get searchParams() {
        if (!this._sp) { this._sp = new URLSearchParams(this._p.search); this._sp._url = this; }
        return this._sp;
    }
    toString() { return this._p.href; }
    toJSON() { return this._p.href; }
};

// --- TextEncoder/TextDecoder ---
// The engine's own where it has them, as a worker does: native, and the whole
// API -- a `Uint8Array` from `encode`, `encodeInto`, characters past the BMP.
// This stand-in returned a plain array and dropped those characters, and as a
// loop in script it was slow for wasm-bindgen glue, which decodes every string
// coming out of WebAssembly.
var __zippNativeText = typeof globalThis.TextEncoder === "function" && typeof globalThis.TextDecoder === "function"
    ? { encoder: globalThis.TextEncoder, decoder: globalThis.TextDecoder } : null;
var TextEncoder = __zippNativeText ? __zippNativeText.encoder : function() {};
if (!__zippNativeText) TextEncoder.prototype.encode = function(str) {
    var arr = [];
    for (var i = 0; i < str.length; i++) {
        var c = str.charCodeAt(i);
        if (c < 128) arr.push(c);
        else if (c < 2048) { arr.push(192 | (c >> 6)); arr.push(128 | (c & 63)); }
        else { arr.push(224 | (c >> 12)); arr.push(128 | ((c >> 6) & 63)); arr.push(128 | (c & 63)); }
    }
    return arr;
};
var __CP1252 = {
    0x80: 0x20AC, 0x82: 0x201A, 0x83: 0x0192, 0x84: 0x201E, 0x85: 0x2026, 0x86: 0x2020, 0x87: 0x2021,
    0x88: 0x02C6, 0x89: 0x2030, 0x8A: 0x0160, 0x8B: 0x2039, 0x8C: 0x0152, 0x8E: 0x017D, 0x91: 0x2018,
    0x92: 0x2019, 0x93: 0x201C, 0x94: 0x201D, 0x95: 0x2022, 0x96: 0x2013, 0x97: 0x2014, 0x98: 0x02DC,
    0x99: 0x2122, 0x9A: 0x0161, 0x9B: 0x203A, 0x9C: 0x0153, 0x9E: 0x017E, 0x9F: 0x0178
};
function __normEncodingLabel(label) {
    var l = (label == null ? "utf-8" : String(label)).trim().toLowerCase();
    if (l === "utf8" || l === "utf-8" || l === "unicode-1-1-utf-8") return "utf-8";
    if (l === "windows-1252" || l === "cp1252" || l === "x-cp1252" || l === "latin1" || l === "iso-8859-1" || l === "iso8859-1" || l === "iso88591" || l === "ascii" || l === "us-ascii") return "windows-1252";
    if (l === "utf-16le" || l === "utf-16" || l === "ucs-2" || l === "utf16le") return "utf-16le";
    if (l === "utf-16be" || l === "utf16be") return "utf-16be";
    return l;
}
var TextDecoder = function (label, opts) {
    opts = opts || {};
    var enc = __normEncodingLabel(label);
    this.encoding = enc;
    this.fatal = !!opts.fatal;
    this.ignoreBOM = !!opts.ignoreBOM;
    this._native = null;
    if (__zippNativeText && enc === "utf-8") {
        try { this._native = new __zippNativeText.decoder("utf-8", opts); } catch (e) {}
    }
};
TextDecoder.prototype.decode = function (input, options) {
    if (input === undefined || input === null) return "";
    var u8 = input instanceof Uint8Array ? input :
        (input instanceof ArrayBuffer ? new Uint8Array(input) :
        (ArrayBuffer.isView(input) ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength) : input));
    if (this._native) return this._native.decode(u8, options);
    var out = "";
    if (this.encoding === "windows-1252") {
        for (var i = 0; i < u8.length; i++) {
            var b = u8[i];
            out += String.fromCharCode(__CP1252[b] || b);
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
    if (__zippNativeText) {
        try { return new __zippNativeText.decoder("utf-8", { fatal: this.fatal, ignoreBOM: this.ignoreBOM }).decode(u8, options); } catch (e) {}
    }
    var idx = 0;
    while (idx < u8.length) {
        var c = u8[idx];
        if (c < 128) { out += String.fromCharCode(c); idx++; }
        else if (c < 224) { out += String.fromCharCode(((c & 31) << 6) | (u8[idx + 1] & 63)); idx += 2; }
        else { out += String.fromCharCode(((c & 15) << 12) | ((u8[idx + 1] & 63) << 6) | (u8[idx + 2] & 63)); idx += 3; }
    }
    return out;
};

// --- AbortController/AbortSignal polyfill ---
// A signal that aborts, and tells its listeners: `fetch`es and listeners
// added with it, and `AbortSignal.timeout`/`any`/`abort`. The old one was a
// flag with no events, and with no AbortSignal at all GitHub's check for a
// modern browser threw on `"abort" in AbortSignal`.
var AbortSignal = class AbortSignal extends EventTarget {
    constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) { var c = new AbortController(); c.abort(reason); return c.signal; }
    static timeout(ms) {
        var c = new AbortController();
        __zippSetTimer(function () { c.abort(new DOMException("signal timed out", "TimeoutError")); }, ms, [], false, true);
        return c.signal;
    }
    static any(signals) {
        var c = new AbortController();
        for (var s of signals) {
            if (s.aborted) { c.abort(s.reason); break; }
            s.addEventListener("abort", function (e) { c.abort(e.target.reason); }, { once: true });
        }
        return c.signal;
    }
};
var AbortController = class AbortController {
    constructor() { this.signal = new AbortSignal(); }
    abort(reason) {
        var s = this.signal;
        if (s.aborted) return;
        s.aborted = true;
        s.reason = reason === undefined ? new DOMException("signal is aborted without reason", "AbortError") : reason;
        s.dispatchEvent(new Event("abort"));
    }
};

// Messages between the page's channels of one name. (One page: no other
// tab or window to hear them.)
var __broadcastChannels = [];
var BroadcastChannel = class BroadcastChannel extends EventTarget {
    constructor(name) { super(); this.name = String(name); this.onmessage = null; this.onmessageerror = null; this._closed = false; __broadcastChannels.push(this); }
    postMessage(data) {
        if (this._closed) throw new DOMException("Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed", "InvalidStateError");
        var from = this;
        // Validate cloneability even with 0 receivers, using fastBin=false so multiple
        // receivers decode cleanly without double-revoking or leaking host blobs.
        var text = __zippClone.encode(data, false);
        var receivers = __broadcastChannels.filter(function (to) { return to !== from && !to._closed && to.name === from.name; });
        if (receivers.length === 0) return;
        receivers.forEach(function (to) {
            setTimeout(function () {
                if (to._closed) return;
                var ev = new MessageEvent("message", { data: __zippClone.decode(text), origin: location.origin });
                to.dispatchEvent(ev);
            }, 0);
        });
    }
    close() { this._closed = true; var i = __broadcastChannels.indexOf(this); if (i >= 0) __broadcastChannels.splice(i, 1); }
};

// --- Array.prototype extras ---
if (!Array.prototype.at) Array.prototype.at = function(i) { if (i < 0) i = this.length + i; return this[i]; };
if (!Array.prototype.entries) Array.prototype.entries = function() { var i = 0, self = this; return { next: function() { return i < self.length ? {value:[i,self[i++]],done:false} : {done:true}; } }; };
if (!Array.prototype.values) Array.prototype.values = function() { var i = 0, self = this; return { next: function() { return i < self.length ? {value:self[i++],done:false} : {done:true}; } }; };
if (!Array.prototype.keys) Array.prototype.keys = function() { var i = 0, self = this; return { next: function() { return i < this.length ? {value:i++,done:false} : {done:true}; } }; };

// --- Storage (localStorage / sessionStorage) ---
//
// The previous objects had only the four methods. `length` and `key(i)` were
// missing, so the standard enumeration loop
//   for (var i = 0; i < localStorage.length; i++) localStorage.key(i)
// read `undefined` as the bound, silently iterated zero times, and any code
// restoring saved state on startup just found nothing. `getItem` also used
// `|| null`, which turned a stored "" or "0" into null.
//
// `localStorage` is persisted per origin in `<profile>/storage/` and
// `sessionStorage` is scoped per `(tab_id, origin)` in memory (site_storage.rs).
// Wrapped in a `Proxy` so `Object.keys(localStorage)`, `for..in`, `'k' in localStorage`,
// and direct property get/set/delete work identically to Chrome/Firefox (used by
// Supabase, Auth0, Firebase, NextAuth, etc.), always reading fresh state and
// propagating `QuotaExceededError` / `SecurityError` as real `DOMException`s.
function __Storage(kind) {
    this._kind = kind === true ? "local" : (typeof kind === "string" ? kind : "");
    this._mem = Object.create(null);
}
__Storage.prototype._readAll = function() {
    if (!this._kind) return this._mem;
    var raw = "";
    try {
        raw = __zippHostCall("site_read", this._kind, "") || "";
    } catch (e) {
        var msg = String((e && e.message) || e || "");
        if (msg.indexOf("SecurityError") >= 0) throw new DOMException(msg, "SecurityError");
        return Object.create(null);
    }
    if (!raw) return Object.create(null);
    try {
        var parsed = JSON.parse(raw);
        if (parsed && typeof parsed === "object") {
            var out = Object.create(null);
            for (var k in parsed) {
                if (Object.prototype.hasOwnProperty.call(parsed, k)) out[k] = String(parsed[k]);
            }
            return out;
        }
    } catch (e) {}
    return Object.create(null);
};
__Storage.prototype._writeAll = function(obj) {
    if (!this._kind) { this._mem = obj; return; }
    try {
        __zippHostCall("site_write", this._kind, "", JSON.stringify(obj));
    } catch (e) {
        var msg = String((e && e.message) || e || "");
        if (msg.indexOf("QuotaExceededError") >= 0) throw new DOMException(msg, "QuotaExceededError");
        if (msg.indexOf("SecurityError") >= 0) throw new DOMException(msg, "SecurityError");
        throw e;
    }
};
__Storage.prototype.getItem = function(k) {
    var data = this._readAll();
    k = String(k);
    return Object.prototype.hasOwnProperty.call(data, k) ? data[k] : null;
};
__Storage.prototype.setItem = function(k, v) {
    var data = this._readAll();
    k = String(k); v = String(v);
    if (Object.prototype.hasOwnProperty.call(data, k) && data[k] === v) return;
    data[k] = v;
    this._writeAll(data);
};
__Storage.prototype.removeItem = function(k) {
    var data = this._readAll();
    k = String(k);
    if (!Object.prototype.hasOwnProperty.call(data, k)) return;
    delete data[k];
    this._writeAll(data);
};
__Storage.prototype.clear = function() {
    this._writeAll(Object.create(null));
};
__Storage.prototype.key = function(i) {
    var keys = Object.keys(this._readAll());
    return i >= 0 && i < keys.length ? keys[i] : null;
};
Object.defineProperty(__Storage.prototype, "length", {
    configurable: true,
    get: function() { return Object.keys(this._readAll()).length; }
});
var __storageMethods = { getItem: 1, setItem: 1, removeItem: 1, clear: 1, key: 1, length: 1 };
function __wrapStorage(inst) {
    return new Proxy(inst, {
        get: function(target, prop, receiver) {
            if (typeof prop === "symbol") return target[prop];
            if (prop in __storageMethods || prop in Object.prototype) {
                var val = target[prop];
                return typeof val === "function" ? val.bind(target) : val;
            }
            var v = target.getItem(prop);
            return v === null ? undefined : v;
        },
        set: function(target, prop, value) {
            if (typeof prop === "symbol" || prop in __storageMethods) return false;
            target.setItem(prop, value);
            return true;
        },
        deleteProperty: function(target, prop) {
            if (typeof prop === "symbol" || prop in __storageMethods) return false;
            target.removeItem(prop);
            return true;
        },
        has: function(target, prop) {
            if (typeof prop === "symbol") return prop in target;
            if (prop in __storageMethods) return true;
            return target.getItem(prop) !== null;
        },
        ownKeys: function(target) {
            return Object.keys(target._readAll());
        },
        getOwnPropertyDescriptor: function(target, prop) {
            if (typeof prop !== "string") return undefined;
            var v = target.getItem(prop);
            if (v === null) return undefined;
            return { value: v, writable: true, enumerable: true, configurable: true };
        }
    });
}
var Storage = __Storage;
var sessionStorage = __wrapStorage(new __Storage("session"));
var localStorage = __wrapStorage(new __Storage("local"));

var __b64chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function __btoa(s) {
    s = String(s); var o = "", i = 0;
    while (i < s.length) {
        var a = s.charCodeAt(i++), b = i < s.length ? s.charCodeAt(i++) : NaN, c = i < s.length ? s.charCodeAt(i++) : NaN;
        if (a > 255 || (!isNaN(b) && b > 255) || (!isNaN(c) && c > 255)) {
            throw new DOMException("The string to be encoded contains characters outside of the Latin1 range.", "InvalidCharacterError");
        }
        var d1 = a >> 2, d2 = ((a & 3) << 4) | (isNaN(b) ? 0 : b >> 4), d3 = isNaN(b) ? 64 : ((b & 15) << 2) | (isNaN(c) ? 0 : c >> 6), d4 = isNaN(c) ? 64 : c & 63;
        o += __b64chars[d1] + __b64chars[d2] + (d3 === 64 ? "=" : __b64chars[d3]) + (d4 === 64 ? "=" : __b64chars[d4]);
    }
    return o;
}
function __atob(s) {
    s = String(s).replace(/[\t\n\f\r ]+/g, "").replace(/=+$/, "");
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) {
        throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
    }
    var o = "", i = 0;
    while (i < s.length) {
        var a = __b64chars.indexOf(s[i++]), b = __b64chars.indexOf(s[i++]), c = i < s.length ? __b64chars.indexOf(s[i++]) : -1, d = i < s.length ? __b64chars.indexOf(s[i++]) : -1;
        o += String.fromCharCode((a << 2) | (b >> 4));
        if (c >= 0) o += String.fromCharCode(((b & 15) << 4) | (c >> 2));
        if (d >= 0) o += String.fromCharCode(((c & 3) << 6) | d);
    }
    return o;
}

function __bytesToB64(u8) {
    var out = "", i = 0, n = u8.length;
    while (i < n) {
        var a = u8[i++];
        var b = i < n ? u8[i++] : NaN;
        var c = i < n ? u8[i++] : NaN;
        var d1 = a >> 2;
        var d2 = ((a & 3) << 4) | (isNaN(b) ? 0 : (b >> 4));
        var d3 = isNaN(b) ? 64 : (((b & 15) << 2) | (isNaN(c) ? 0 : (c >> 6)));
        var d4 = isNaN(c) ? 64 : (c & 63);
        out += __b64chars[d1] + __b64chars[d2] + (d3 === 64 ? "=" : __b64chars[d3]) + (d4 === 64 ? "=" : __b64chars[d4]);
    }
    return out;
}
function __zippConcatBytes(chunks) {
    var total = 0;
    for (var i = 0; i < chunks.length; i++) total += chunks[i].byteLength;
    var out = new Uint8Array(total), off = 0;
    for (var j = 0; j < chunks.length; j++) { out.set(chunks[j], off); off += chunks[j].byteLength; }
    return out;
}
// Encode any Fetch / XHR body (`FormData`, `URLSearchParams`, `Blob`/`File`,
// `ArrayBuffer`/TypedArray, or string) into `{ body, contentType }` cleanly.
function __zippEncodeBody(body, explicitCt) {
    if (body == null) return { body: "", contentType: explicitCt || "" };
    if (typeof FormData === "function" && body instanceof FormData) {
        var boundary = "----ZippFormBoundary" + Math.random().toString(16).slice(2) + Date.now().toString(16);
        var enc = new TextEncoder();
        var chunks = [];
        for (var i = 0; i < body._data.length; i++) {
            var k = String(body._data[i][0]).replace(/"/g, "%22").replace(/[\r\n]/g, "");
            var v = body._data[i][1];
            chunks.push(enc.encode("--" + boundary + "\r\n"));
            if (typeof Blob === "function" && v instanceof Blob) {
                var fname = (v.name ? String(v.name) : "blob").replace(/"/g, "%22").replace(/[\r\n]/g, "");
                var btype = v.type || "application/octet-stream";
                chunks.push(enc.encode('Content-Disposition: form-data; name="' + k + '"; filename="' + fname + '"\r\nContent-Type: ' + btype + '\r\n\r\n'));
                var bytes = typeof v._ensureBytes === "function" ? v._ensureBytes() : (v._bytes || new Uint8Array(0));
                chunks.push(bytes);
                chunks.push(enc.encode("\r\n"));
            } else {
                chunks.push(enc.encode('Content-Disposition: form-data; name="' + k + '"\r\n\r\n' + String(v) + "\r\n"));
            }
        }
        chunks.push(enc.encode("--" + boundary + "--\r\n"));
        return {
            body: "B64:" + __bytesToB64(__zippConcatBytes(chunks)),
            contentType: explicitCt || ("multipart/form-data; boundary=" + boundary)
        };
    }
    if (typeof URLSearchParams === "function" && body instanceof URLSearchParams) {
        return {
            body: body.toString(),
            contentType: explicitCt || "application/x-www-form-urlencoded;charset=UTF-8"
        };
    }
    if (typeof Blob === "function" && body instanceof Blob) {
        var bb = typeof body._ensureBytes === "function" ? body._ensureBytes() : (body._bytes || new Uint8Array(0));
        return {
            body: "B64:" + __bytesToB64(bb),
            contentType: explicitCt || body.type || ""
        };
    }
    if (body instanceof ArrayBuffer) {
        return { body: "B64:" + __bytesToB64(new Uint8Array(body)), contentType: explicitCt || "" };
    }
    if (ArrayBuffer.isView(body)) {
        return {
            body: "B64:" + __bytesToB64(new Uint8Array(body.buffer, body.byteOffset, body.byteLength)),
            contentType: explicitCt || ""
        };
    }
    var str = String(body);
    return {
        body: str,
        contentType: explicitCt || (str.length > 0 ? "text/plain;charset=UTF-8" : "")
    };
}
function __zippTakeFetchBodyBytes(bodyId, fallbackText) {
    if (bodyId && typeof __zippHostCall === "function") {
        try {
            var len = Number(__zippHostCall("take_fetch_body", String(bodyId)));
            if (len > 0) {
                if (__zippHostBytes.length < len) {
                    __zippHostBytes = new Uint8Array(Math.max(len, __zippHostBytes.length * 2));
                }
                __zippHostCall("take_bytes");
                return __zippHostBytes.slice(0, len);
            }
            if (len === 0) return new Uint8Array(0);
        } catch (e) {}
    }
    return new TextEncoder().encode(String(fallbackText || ""));
}

// XMLHttpRequest supporting async & sync modes, EventTarget multi-listeners,
// FormData/URLSearchParams/Blob/ArrayBuffer bodies, responseURL, and safe JSON.
var XMLHttpRequestEventTarget = class XMLHttpRequestEventTarget extends EventTarget {
    constructor() {
        super();
        this._onload = null;
        this._onerror = null;
        this._onabort = null;
        this._onprogress = null;
        this._ontimeout = null;
        this._onloadstart = null;
        this._onloadend = null;
    }
};
["loadstart", "progress", "abort", "error", "load", "timeout", "loadend"].forEach(function (evName) {
    var prop = "on" + evName;
    var store = "_" + prop;
    Object.defineProperty(XMLHttpRequestEventTarget.prototype, prop, {
        configurable: true,
        enumerable: true,
        get: function () { return this[store] !== undefined ? this[store] : null; },
        set: function (v) { this[store] = typeof v === "function" ? v : null; }
    });
});
var XMLHttpRequestUpload = class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {};
var XMLHttpRequest = class XMLHttpRequest extends XMLHttpRequestEventTarget {
    constructor() {
        super();
        this._readyState = 0;
        this._status = 0;
        this._statusText = "";
        this._responseURL = "";
        this._responseText = "";
        this._response = "";
        this._onreadystatechange = null;
        this.responseType = "";
        this._headers = {};
        this._respHeaders = {};
        this._method = "GET";
        this._url = "";
        this._async = true;
        this._aborted = false;
        this.__et = {};
        this.withCredentials = false;
        this.timeout = 0;
        this.upload = new XMLHttpRequestUpload();
    }
    _emit(type, ev) {
        ev = ev || new ProgressEvent(type);
        this.dispatchEvent(ev);
    }
};
["readyState", "status", "statusText", "responseURL", "responseText", "response"].forEach(function (prop) {
    var store = "_" + prop;
    Object.defineProperty(XMLHttpRequest.prototype, prop, {
        configurable: true,
        enumerable: true,
        get: function () { return this[store]; },
        set: function (v) { this[store] = v; }
    });
});
Object.defineProperty(XMLHttpRequest.prototype, "onreadystatechange", {
    configurable: true,
    enumerable: true,
    get: function () { return this._onreadystatechange !== undefined ? this._onreadystatechange : null; },
    set: function (v) { this._onreadystatechange = typeof v === "function" ? v : null; }
});
XMLHttpRequest.prototype.open = function(method, url, isAsync) {
    this._method = String(method || "GET").toUpperCase();
    this._url = String(url || "");
    this._async = isAsync !== false;
    this._aborted = false;
    this._headers = {};
    this.readyState = 1;
    this._emit("readystatechange", new Event("readystatechange"));
};
XMLHttpRequest.prototype.setRequestHeader = function(name, value) {
    var k = String(name), v = String(value), kl = k.toLowerCase();
    for (var existing in this._headers) {
        if (existing.toLowerCase() === kl) {
            this._headers[existing] = this._headers[existing] + ", " + v;
            return;
        }
    }
    this._headers[k] = v;
};
XMLHttpRequest.prototype.getResponseHeader = function(name) {
    if (!this._respHeaders) return null;
    var k = String(name).toLowerCase();
    return Object.prototype.hasOwnProperty.call(this._respHeaders, k) ? this._respHeaders[k] : null;
};
XMLHttpRequest.prototype.getAllResponseHeaders = function() {
    if (!this._respHeaders) return "";
    var out = "";
    for (var k in this._respHeaders) {
        if (Object.prototype.hasOwnProperty.call(this._respHeaders, k)) {
            out += k + ": " + this._respHeaders[k] + "\r\n";
        }
    }
    return out;
};
XMLHttpRequest.prototype.overrideMimeType = function(mime) {
    this._overrideMime = String(mime || "");
};
XMLHttpRequest.prototype._finishResponse = function(r) {
    if (this._aborted) return;
    this.status = r.status || 0;
    this.statusText = r.statusText !== undefined ? String(r.statusText) : (r.ok ? "OK" : "Error");
    this.responseURL = r.url || __zippAbsoluteUrl(this._url);
    this._respHeaders = r.headers || (r.contentType ? { "content-type": r.contentType } : {});
    this.readyState = 2;
    this._emit("readystatechange", new Event("readystatechange"));
    this.readyState = 3;
    this._emit("readystatechange", new Event("readystatechange"));
    var bodyStr = r.body != null ? String(r.body) : "";
    this.responseText = (this.responseType === "" || this.responseType === "text") ? bodyStr : "";
    this.responseXML = null;
    if (this.responseType === "json") {
        if (this.status === 204 || !bodyStr.trim()) {
            this.response = null;
        } else {
            try { this.response = JSON.parse(bodyStr); } catch (e) { this.response = null; }
        }
    } else if (this.responseType === "arraybuffer") {
        this.response = __zippTakeFetchBodyBytes(r.bodyId, bodyStr).buffer;
    } else if (this.responseType === "blob") {
        var bytes = __zippTakeFetchBodyBytes(r.bodyId, bodyStr);
        this.response = new Blob([bytes], { type: this._overrideMime || r.contentType || "" });
    } else if (this.responseType === "document") {
        var mime = (this._overrideMime || r.contentType || "text/html").split(";")[0].trim().toLowerCase();
        var parsedDoc = null;
        try {
            if (mime === "text/html" || mime === "application/xhtml+xml" || mime === "text/xml" || mime === "application/xml" || mime === "image/svg+xml") {
                parsedDoc = new DOMParser().parseFromString(bodyStr, mime);
            } else {
                parsedDoc = new DOMParser().parseFromString(bodyStr, "text/html");
            }
        } catch (e) {}
        this.response = parsedDoc;
        this.responseXML = parsedDoc;
    } else {
        this.response = bodyStr;
        var ctLow = (this._overrideMime || r.contentType || "").split(";")[0].trim().toLowerCase();
        if (ctLow === "text/xml" || ctLow === "application/xml" || ctLow === "application/xhtml+xml" || ctLow === "image/svg+xml") {
            try { this.responseXML = new DOMParser().parseFromString(bodyStr, ctLow); } catch (e) {}
        }
    }
    this.readyState = 4;
    this._emit("readystatechange", new Event("readystatechange"));
    this._emit("load", new ProgressEvent("load", { loaded: bodyStr.length, total: bodyStr.length, lengthComputable: true }));
    this._emit("loadend", new ProgressEvent("loadend", { loaded: bodyStr.length, total: bodyStr.length, lengthComputable: true }));
};
XMLHttpRequest.prototype._failResponse = function() {
    if (this._aborted) return;
    this.readyState = 4;
    this.status = 0;
    this.statusText = "";
    this._emit("readystatechange", new Event("readystatechange"));
    this._emit("error", new ProgressEvent("error"));
    this._emit("loadend", new ProgressEvent("loadend"));
};
XMLHttpRequest.prototype.send = function(body) {
    var self = this;
    self._aborted = false;
    var method = String(self._method || "GET").toUpperCase();
    var resolvedUrl = __zippAbsoluteUrl(self._url);
    var creds = self.withCredentials ? "include" : "same-origin";
    var explicitCt = __headerNamed(self._headers, "content-type") || "";
    var encoded = __zippEncodeBody(body, explicitCt);
    var hdrJson = JSON.stringify(self._headers || {});
    var reqStart = performance.now();
    self._emit("loadstart", new ProgressEvent("loadstart"));
    try {
        if (self._async && typeof __zippHostCall === "function") {
            var asyncRes = __zippHostCall("http_async", method, resolvedUrl, encoded.body, encoded.contentType, creds, hdrJson, "{}");
            if (asyncRes && asyncRes.indexOf("ASYNC:") === 0) {
                var rid = asyncRes.slice(6);
                __zippPendingFetches[rid] = {
                    isXhr: true,
                    xhr: self,
                    url: resolvedUrl,
                    credentials: creds,
                    startTime: reqStart
                };
                return;
            }
            if (asyncRes && asyncRes.indexOf("SYNC:") === 0) {
                var parsed = JSON.parse(asyncRes.slice(5));
                __recordPerfResource(resolvedUrl, reqStart, "xmlhttprequest", parsed && parsed.body ? String(parsed.body).length : 0, parsed && parsed.status);
                Promise.resolve().then(function() { self._finishResponse(parsed); });
                return;
            }
        }
        var raw = typeof __zippHostCall === "function"
            ? JSON.parse(__zippHostCall("http", method, resolvedUrl, encoded.body, encoded.contentType, creds, hdrJson, "{}"))
            : http.request(method, resolvedUrl, encoded.body, encoded.contentType);
        __recordPerfResource(resolvedUrl, reqStart, "xmlhttprequest", raw && raw.body ? String(raw.body).length : 0, raw && raw.status);
        self._finishResponse(raw);
    } catch (e) {
        self._failResponse();
    }
};
XMLHttpRequest.prototype.abort = function() {
    this._aborted = true;
    this.readyState = 0;
    this._emit("abort", new ProgressEvent("abort"));
    this._emit("loadend", new ProgressEvent("loadend"));
};
XMLHttpRequest.UNSENT = 0; XMLHttpRequest.OPENED = 1; XMLHttpRequest.HEADERS_RECEIVED = 2;
XMLHttpRequest.LOADING = 3; XMLHttpRequest.DONE = 4;

// --- String.matchAll polyfill ---
if (!String.prototype.matchAll) {
    String.prototype.matchAll = function(re) {
        var s = this, matches = [], m;
        if (typeof re === "string") re = new RegExp(re, "g");
        while ((m = re.exec(s)) !== null) { matches.push(m); if (!re.global) break; }
        var i = 0;
        return { next: function() { return i < matches.length ? {value:matches[i++],done:false} : {done:true}; } };
    };
}

// --- String.raw polyfill ---
if (!String.raw) {
    String.raw = function(strs) {
        var result = "";
        for (var i = 0; i < strs.raw.length; i++) {
            result += strs.raw[i];
            if (i < arguments.length - 1) result += arguments[i + 1];
        }
        return result;
    };
}

// --- Headers class (for fetch API) ---
var Headers = function(init) {
    this._headers = Object.create(null);
    if (!init) return;
    if (init instanceof Headers) {
        for (var hk in init._headers) this._headers[hk] = init._headers[hk];
    } else if (Array.isArray(init)) {
        for (var i = 0; i < init.length; i++) {
            if (init[i] && init[i].length >= 2) this.append(init[i][0], init[i][1]);
        }
    } else if (typeof init.forEach === "function") {
        var self = this;
        init.forEach(function(v, k) { self.append(k, v); });
    } else {
        for (var k in init) {
            if (Object.prototype.hasOwnProperty.call(init, k)) this._headers[String(k).toLowerCase()] = String(init[k]);
        }
    }
};
Headers.prototype.get = function(name) {
    var k = String(name).toLowerCase();
    return Object.prototype.hasOwnProperty.call(this._headers, k) ? this._headers[k] : null;
};
Headers.prototype.set = function(name, value) { this._headers[String(name).toLowerCase()] = String(value); };
Headers.prototype.append = function(name, value) {
    var k = String(name).toLowerCase();
    var v = String(value);
    this._headers[k] = Object.prototype.hasOwnProperty.call(this._headers, k) ? (this._headers[k] + ", " + v) : v;
};
Headers.prototype.has = function(name) { return Object.prototype.hasOwnProperty.call(this._headers, String(name).toLowerCase()); };
Headers.prototype.delete = function(name) { delete this._headers[String(name).toLowerCase()]; };
Headers.prototype.forEach = function(fn, thisArg) {
    var keys = Object.keys(this._headers).sort();
    for (var i = 0; i < keys.length; i++) fn.call(thisArg, this._headers[keys[i]], keys[i], this);
};
Headers.prototype.entries = function() {
    var keys = Object.keys(this._headers).sort(), self = this, i = 0;
    return {
        next: function() { return i < keys.length ? { value: [keys[i], self._headers[keys[i++]]], done: false } : { value: undefined, done: true }; },
        [Symbol.iterator]: function() { return this; }
    };
};
Headers.prototype.keys = function() {
    var keys = Object.keys(this._headers).sort(), i = 0;
    return {
        next: function() { return i < keys.length ? { value: keys[i++], done: false } : { value: undefined, done: true }; },
        [Symbol.iterator]: function() { return this; }
    };
};
Headers.prototype.values = function() {
    var keys = Object.keys(this._headers).sort(), self = this, i = 0;
    return {
        next: function() { return i < keys.length ? { value: self._headers[keys[i++]], done: false } : { value: undefined, done: true }; },
        [Symbol.iterator]: function() { return this; }
    };
};
Headers.prototype[Symbol.iterator] = Headers.prototype.entries;

// --- Streams API (ReadableStream, WritableStream, TransformStream) ---
var ReadableStream = class ReadableStream {
    constructor(underlyingSource) {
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
                if (self_._waiters.length > 0) self_._waiters.shift().resolve({ value: chunk, done: false });
                else self_._chunks.push(chunk);
            },
            close: function () {
                if (self_._closed || self_._errored) return;
                self_._closed = true;
                while (self_._waiters.length > 0) self_._waiters.shift().resolve({ value: undefined, done: true });
            },
            error: function (e) {
                if (self_._closed || self_._errored) return;
                self_._errored = true;
                self_._error = e;
                while (self_._waiters.length > 0) self_._waiters.shift().reject(e);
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
    }
    get locked() { return this._locked; }
    _readNext() {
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
    }
    getReader() {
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
    }
    cancel(reason) {
        this._closed = true;
        this._chunks = [];
        while (this._waiters.length > 0) this._waiters.shift().resolve({ value: undefined, done: true });
        if (this._source && typeof this._source.cancel === "function") {
            try { return Promise.resolve(this._source.cancel(reason)); } catch (e) { return Promise.reject(e); }
        }
        return Promise.resolve();
    }
    pipeTo(dest, opts) {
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
    }
    pipeThrough(pair, opts) {
        this.pipeTo(pair.writable, opts).then(null, function () {});
        return pair.readable;
    }
    tee() {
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
    }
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
var WritableStream = class WritableStream {
    constructor(underlyingSink) {
        this._sink = underlyingSink || {};
        this._locked = false;
        this._closed = false;
        var self_ = this;
        this._ctrl = { error: function (e) { self_._error = e; } };
        if (typeof this._sink.start === "function") this._sink.start(this._ctrl);
    }
    get locked() { return this._locked; }
    getWriter() {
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
    }
    abort(r) { var w = this.getWriter(); return w.abort(r).then(function () { w.releaseLock(); }); }
    close() { var w = this.getWriter(); return w.close().then(function () { w.releaseLock(); }); }
};
var TransformStream = class TransformStream {
    constructor(transformer) {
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
    }
};
var TextDecoderStream = class TextDecoderStream {
    constructor(label, opts) {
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
    }
};
var TextEncoderStream = class TextEncoderStream {
    constructor() {
        var enc = new TextEncoder();
        this.encoding = "utf-8";
        var ts = new TransformStream({
            transform: function (chunk, ctrl) {
                if (chunk != null && String(chunk).length > 0) ctrl.enqueue(enc.encode(String(chunk)));
            }
        });
        this.readable = ts.readable;
        this.writable = ts.writable;
    }
};
function __zippReadStreamToUint8(stream) {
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
            var v = r.value;
            var u8 = v instanceof Uint8Array ? v :
                (v instanceof ArrayBuffer ? new Uint8Array(v) :
                (ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : new TextEncoder().encode(String(v))));
            chunks.push(u8); total += u8.byteLength;
            return pump();
        });
    }
    return pump();
}

// A response made by script -- `new Response(blob).arrayBuffer()` reads a
// body as bytes -- and what fetch's resolve to, for `instanceof Response`.
var Response = class Response {
    constructor(body, init) {
        init = init || {};
        this.status = init.status === undefined ? 200 : Number(init.status);
        this.statusText = init.statusText !== undefined ? String(init.statusText) : "";
        this.ok = this.status >= 200 && this.status < 300;
        this.headers = new Headers(init.headers instanceof Headers ? init.headers._headers : init.headers);
        this.url = init.url || "";
        this.type = init.type || "default";
        this.redirected = !!init.redirected;
        this.bodyUsed = false;
        this._body = body === undefined ? null : body;
        this._stream = body instanceof ReadableStream ? this._wrapStream(body) : null;
        if (!this.headers.has("content-type")) {
            if (body instanceof Blob && body.type) this.headers.set("content-type", body.type);
            else if (body instanceof URLSearchParams) this.headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
            else if (typeof body === "string") this.headers.set("content-type", "text/plain;charset=UTF-8");
        }
    }
    _wrapStream(stream) {
        if (!stream || stream._zippResOwner === this) return stream;
        var self_ = this;
        var origGetReader = typeof stream.getReader === "function" ? stream.getReader.bind(stream) : null;
        if (origGetReader) {
            stream.getReader = function () {
                var r = origGetReader.apply(stream, arguments);
                if (!self_._cloning) self_.bodyUsed = true;
                return r;
            };
        }
        var origTee = typeof stream.tee === "function" ? stream.tee.bind(stream) : null;
        if (origTee) {
            stream._zippOrigTee = origTee;
            stream.tee = function () {
                var out = origTee.apply(stream, arguments);
                if (!self_._cloning) self_.bodyUsed = true;
                return out;
            };
        }
        stream._zippResOwner = this;
        return stream;
    }
    get body() {
        if (this._body === null && !this._stream && !this._bytesProvider) return null;
        if (this._stream) return this._stream;
        var self_ = this;
        this._stream = this._wrapStream(new ReadableStream({
            start: function (ctrl) {
                var p = self_._readRawBytes();
                p.then(function (u8) {
                    if (u8 && u8.byteLength > 0) ctrl.enqueue(u8);
                    ctrl.close();
                }, function (e) { ctrl.error(e); });
            }
        }));
        return this._stream;
    }
    _readRawBytes() {
        if (typeof this._bytesProvider === "function") return Promise.resolve(this._bytesProvider());
        var b = this._body;
        if (b === null) return Promise.resolve(new Uint8Array(0));
        if (b instanceof ReadableStream) return __zippReadStreamToUint8(b);
        if (b instanceof Uint8Array) return Promise.resolve(b.slice(0));
        if (b instanceof ArrayBuffer) return Promise.resolve(new Uint8Array(b.slice(0)));
        if (ArrayBuffer.isView(b)) return Promise.resolve(new Uint8Array(b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength)));
        if (b instanceof URLSearchParams) return Promise.resolve(new TextEncoder().encode(b.toString()));
        if (b && typeof b.arrayBuffer === "function") {
            return b.arrayBuffer().then(function (v) { return v instanceof ArrayBuffer ? new Uint8Array(v) : new TextEncoder().encode(String(v)); });
        }
        return Promise.resolve(new TextEncoder().encode(String(b)));
    }
    _consumeBytes() {
        if (this.bodyUsed) return Promise.reject(new TypeError("Body has already been consumed."));
        this.bodyUsed = true;
        if (this._stream && this._body instanceof ReadableStream) return __zippReadStreamToUint8(this._stream);
        return this._readRawBytes();
    }
    arrayBuffer() { return this._consumeBytes().then(function (u8) { return u8.buffer; }); }
    bytes() { return this._consumeBytes(); }
    text() {
        if (this._rawText !== undefined) {
            if (this.bodyUsed) return Promise.reject(new TypeError("Body has already been consumed."));
            this.bodyUsed = true;
            return Promise.resolve(this._rawText);
        }
        return this._consumeBytes().then(function (u8) { return new TextDecoder().decode(u8); });
    }
    json() { return this.text().then(JSON.parse); }
    blob() {
        var type = this.headers.get("content-type") || "";
        var finalUrl = this.url;
        return this._consumeBytes().then(function (u8) {
            var b = new Blob([u8], { type: type });
            if (finalUrl) b._url = __zippAbsoluteUrl(finalUrl);
            return b;
        });
    }
    clone() {
        if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
        if (this._stream && this._body instanceof ReadableStream) {
            this._cloning = true;
            var pair;
            try {
                pair = typeof this._stream._zippOrigTee === "function" ? this._stream._zippOrigTee() : this._stream.tee();
            } finally {
                this._cloning = false;
            }
            this._stream = this._wrapStream(pair[0]);
            this._body = this._stream;
            return new Response(pair[1], { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, redirected: this.redirected, type: this.type });
        }
        var copy = new Response(this._body, { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, redirected: this.redirected, type: this.type });
        if (this._bytesProvider) copy._bytesProvider = this._bytesProvider;
        if (this._rawText !== undefined) copy._rawText = this._rawText;
        return copy;
    }
    static json(data, init) { init = init || {}; var r = new Response(JSON.stringify(data), init); r.headers.set("content-type", "application/json"); return r; }
    static redirect(url, status) {
        var st = status === undefined ? 302 : Number(status);
        return new Response(null, { status: st, headers: { location: __zippAbsoluteUrl(url) } });
    }
    static error() { var r = new Response(null, { status: 0 }); r.type = "error"; r.ok = false; return r; }
};
function __asResponse(r) { Object.setPrototypeOf(r, Response.prototype); return r; }

// Request class (Fetch API) — required by Three.js FileLoader/GLTFLoader/RGBELoader.
var Request = class Request {
    constructor(input, init) {
        init = init || {};
        if (input instanceof Request) {
            this.url = input.url;
            this.method = (init.method || input.method || "GET").toUpperCase();
            this.headers = new Headers(init.headers !== undefined ? (init.headers instanceof Headers ? init.headers._headers : init.headers) : input.headers._headers);
            this.body = init.body !== undefined ? init.body : input.body;
            this.credentials = init.credentials || input.credentials || "same-origin";
            this.mode = init.mode || input.mode || "cors";
            this.cache = init.cache || input.cache || "default";
            this.redirect = init.redirect || input.redirect || "follow";
            this.referrer = init.referrer !== undefined ? init.referrer : input.referrer;
            this.referrerPolicy = init.referrerPolicy || input.referrerPolicy || "";
            this.integrity = init.integrity || input.integrity || "";
            this.keepalive = init.keepalive !== undefined ? !!init.keepalive : input.keepalive;
            this.signal = init.signal || input.signal || null;
        } else {
            var rawUrl = input && input.href ? input.href : String(input);
            this.url = __zippAbsoluteUrl(rawUrl);
            this.method = (init.method || "GET").toUpperCase();
            this.headers = new Headers(init.headers instanceof Headers ? init.headers._headers : init.headers);
            this.body = init.body !== undefined ? init.body : null;
            this.credentials = init.credentials || "same-origin";
            this.mode = init.mode || "cors";
            this.cache = init.cache || "default";
            this.redirect = init.redirect || "follow";
            this.referrer = init.referrer || "about:client";
            this.referrerPolicy = init.referrerPolicy || "";
            this.integrity = init.integrity || "";
            this.keepalive = !!init.keepalive;
            this.signal = init.signal || null;
        }
        this.bodyUsed = false;
    }
    clone() { return new Request(this); }
    arrayBuffer() { return new Response(this.body).arrayBuffer(); }
    text() { return new Response(this.body).text(); }
    json() { return new Response(this.body).json(); }
    bytes() { return new Response(this.body).bytes(); }
    blob() { return new Response(this.body).blob(); }
};

// A header from what a page gives: a plain object in any case of name, or
// Headers. Only the exact spelling "Content-Type" was found.
function __headerNamed(headers, name) {
    if (!headers) return "";
    if (typeof headers.get === "function") return headers.get(name) || "";
    var target = String(name).toLowerCase();
    if (Array.isArray(headers)) {
        for (var i = 0; i < headers.length; i++) {
            if (headers[i] && headers[i].length >= 2 && String(headers[i][0]).toLowerCase() === target) {
                return String(headers[i][1]);
            }
        }
        return "";
    }
    for (var k in headers) if (k.toLowerCase() === target) return headers[k];
    return "";
}

// The machine's randomness, as WebCrypto's is. It was Math.random, which
// starts the same way in every page: each launch of an app made the same
// "random" ids, and a SoftN app's new record took the id of one it had saved
// in an earlier session, over it.
function __randomFill(arr) {
    var n = arr && arr.byteLength !== undefined ? arr.byteLength : (arr ? arr.length : 0);
    if (n > 65536) throw new DOMException("getRandomValues: more than 65536 bytes asked for", "QuotaExceededError");
    var hex = __zippHostCall("random", String(n));
    var view = ArrayBuffer.isView(arr) ? new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength) : arr;
    for (var i = 0; i < n; i++) view[i] = parseInt(hex.substr(i * 2, 2), 16);
    return arr;
}
function __randomUUID() {
    var b = __randomFill(new Uint8Array(16)), s = "";
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    for (var i = 0; i < 16; i++) {
        s += (b[i] < 16 ? "0" : "") + b[i].toString(16);
        if (i === 3 || i === 5 || i === 7 || i === 9) s += "-";
    }
    return s;
}
function __cryptoToU8(data) {
    if (data instanceof Uint8Array) return data;
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    throw new TypeError("WebCrypto: expected ArrayBuffer or ArrayBufferView");
}
function __cryptoToHex(u8) {
    var out = "";
    for (var i = 0; i < u8.length; i++) {
        var b = u8[i];
        out += (b < 16 ? "0" : "") + b.toString(16);
    }
    return out;
}
function __cryptoFromHex(hex) {
    var out = new Uint8Array(hex.length >> 1);
    for (var i = 0; i < out.length; i++) out[i] = parseInt(hex.substr(i * 2, 2), 16);
    return out;
}
function __cryptoB64UrlEncode(u8) {
    var bin = "";
    for (var i = 0; i < u8.length; i++) bin += String.fromCharCode(u8[i]);
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function __cryptoB64UrlDecode(str) {
    var s = String(str || "").replace(/-/g, "+").replace(/_/g, "/");
    while (s.length % 4) s += "=";
    var bin = atob(s);
    var out = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
}
function __cryptoAlgName(alg) {
    if (typeof alg === "string") return alg;
    if (alg && typeof alg.name === "string") return alg.name;
    return "";
}
function __cryptoHashName(h) {
    var n = __cryptoAlgName(h).toUpperCase();
    if (n === "SHA1") return "SHA-1";
    if (n === "SHA256") return "SHA-256";
    if (n === "SHA384") return "SHA-384";
    if (n === "SHA512") return "SHA-512";
    return n || "SHA-256";
}
function __cryptoWrapErr(e) {
    if (e instanceof DOMException || e instanceof TypeError) return e;
    var msg = e && e.message ? String(e.message) : String(e);
    if (msg.indexOf("NotSupportedError") !== -1) return new DOMException(msg, "NotSupportedError");
    if (msg.indexOf("DataError") !== -1) return new DOMException(msg, "DataError");
    if (msg.indexOf("InvalidAccessError") !== -1) return new DOMException(msg, "InvalidAccessError");
    if (msg.indexOf("OperationError") !== -1) return new DOMException(msg, "OperationError");
    return new DOMException(msg, "OperationError");
}
var CryptoKey = class CryptoKey {
    constructor(type, extractable, algorithm, usages, raw) {
        this.type = type || "secret";
        this.extractable = !!extractable;
        this.algorithm = algorithm || {};
        this.usages = Array.isArray(usages) ? usages.slice() : [];
        this._raw = raw instanceof Uint8Array ? new Uint8Array(raw) : new Uint8Array(0);
    }
};
Object.defineProperty(CryptoKey.prototype, Symbol.toStringTag, { value: "CryptoKey", configurable: true });
function __subtleDigest(algorithm, data) {
    return new Promise(function (resolve, reject) {
        try {
            var alg = __cryptoAlgName(algorithm);
            if (!alg) { reject(new DOMException("digest: missing algorithm", "NotSupportedError")); return; }
            var u8 = __cryptoToU8(data);
            if (u8.byteLength > 0) {
                if (typeof __zippHostBytes === "undefined" || __zippHostBytes.length < u8.byteLength) {
                    __zippHostBytes = new Uint8Array(Math.max(u8.byteLength, (typeof __zippHostBytes !== "undefined" ? __zippHostBytes.length : 0) * 2));
                }
                __zippHostBytes.set(u8, 0);
            }
            var hex = __zippHostCall("crypto_digest", alg, String(u8.byteLength));
            resolve(__cryptoFromHex(hex).buffer);
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleGenerateKey(algorithm, extractable, keyUsages) {
    return new Promise(function (resolve, reject) {
        try {
            var name = __cryptoAlgName(algorithm).toUpperCase();
            if (name === "AES-GCM" || name === "AES-CBC" || name === "AES-CTR") {
                var bits = (algorithm && Number(algorithm.length)) || 256;
                if (bits !== 128 && bits !== 192 && bits !== 256) {
                    reject(new DOMException("AES key length must be 128, 192, or 256", "OperationError"));
                    return;
                }
                var raw = __randomFill(new Uint8Array(bits >> 3));
                resolve(new CryptoKey("secret", extractable, { name: name, length: bits }, keyUsages, raw));
                return;
            }
            if (name === "HMAC") {
                var h = __cryptoHashName(algorithm && algorithm.hash);
                var defBits = (h === "SHA-384" || h === "SHA-512") ? 1024 : 512;
                var hBits = (algorithm && Number(algorithm.length)) || defBits;
                var hRaw = __randomFill(new Uint8Array(Math.ceil(hBits / 8)));
                resolve(new CryptoKey("secret", extractable, { name: "HMAC", hash: { name: h }, length: hBits }, keyUsages, hRaw));
                return;
            }
            reject(new DOMException("generateKey: unsupported algorithm " + name, "NotSupportedError"));
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleImportKey(format, keyData, algorithm, extractable, keyUsages) {
    return new Promise(function (resolve, reject) {
        try {
            var fmt = String(format || "").toLowerCase();
            var name = __cryptoAlgName(algorithm).toUpperCase();
            var raw;
            if (fmt === "raw") {
                raw = new Uint8Array(__cryptoToU8(keyData));
            } else if (fmt === "jwk") {
                if (!keyData || typeof keyData !== "object" || keyData.kty !== "oct" || typeof keyData.k !== "string") {
                    reject(new DOMException("importKey: unsupported JWK key type", "DataError"));
                    return;
                }
                raw = __cryptoB64UrlDecode(keyData.k);
            } else {
                reject(new DOMException("importKey: unsupported format " + fmt, "NotSupportedError"));
                return;
            }
            if (name === "AES-GCM" || name === "AES-CBC" || name === "AES-CTR") {
                var bits = raw.byteLength * 8;
                if (bits !== 128 && bits !== 192 && bits !== 256) {
                    reject(new DOMException("importKey: invalid AES key length " + bits, "DataError"));
                    return;
                }
                resolve(new CryptoKey("secret", extractable, { name: name, length: bits }, keyUsages, raw));
                return;
            }
            if (name === "HKDF" || name === "PBKDF2") {
                resolve(new CryptoKey("secret", false, { name: name }, keyUsages, raw));
                return;
            }
            if (name === "HMAC") {
                var h = __cryptoHashName(algorithm && algorithm.hash);
                resolve(new CryptoKey("secret", extractable, { name: "HMAC", hash: { name: h }, length: raw.byteLength * 8 }, keyUsages, raw));
                return;
            }
            reject(new DOMException("importKey: unsupported algorithm " + name, "NotSupportedError"));
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleExportKey(format, key) {
    return new Promise(function (resolve, reject) {
        try {
            if (!(key instanceof CryptoKey)) { reject(new TypeError("exportKey: invalid CryptoKey")); return; }
            if (!key.extractable) { reject(new DOMException("exportKey: key is not extractable", "InvalidAccessError")); return; }
            var fmt = String(format || "").toLowerCase();
            if (fmt === "raw") {
                resolve(new Uint8Array(key._raw).buffer);
                return;
            }
            if (fmt === "jwk") {
                var algName = (key.algorithm && key.algorithm.name || "").toUpperCase();
                var jwkAlg;
                if (algName === "AES-GCM") jwkAlg = "A" + (key._raw.byteLength * 8) + "GCM";
                else if (algName === "HMAC") {
                    var hn = __cryptoHashName(key.algorithm && key.algorithm.hash);
                    jwkAlg = hn === "SHA-256" ? "HS256" : hn === "SHA-384" ? "HS384" : hn === "SHA-512" ? "HS512" : "HS1";
                }
                var jwk = { kty: "oct", k: __cryptoB64UrlEncode(key._raw), ext: true, key_ops: key.usages.slice() };
                if (jwkAlg) jwk.alg = jwkAlg;
                resolve(jwk);
                return;
            }
            reject(new DOMException("exportKey: unsupported format " + fmt, "NotSupportedError"));
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleDeriveBits(algorithm, baseKey, length) {
    return new Promise(function (resolve, reject) {
        try {
            if (!(baseKey instanceof CryptoKey)) { reject(new TypeError("deriveBits: invalid baseKey")); return; }
            var name = __cryptoAlgName(algorithm).toUpperCase();
            var bits = Number(length);
            if (!isFinite(bits) || bits < 0 || (bits % 8) !== 0) {
                reject(new DOMException("deriveBits: length must be a non-negative multiple of 8", "OperationError"));
                return;
            }
            var outBytes = bits >> 3;
            if (name === "HKDF") {
                var h = __cryptoHashName(algorithm.hash);
                var salt = algorithm.salt ? __cryptoToU8(algorithm.salt) : new Uint8Array(0);
                var info = algorithm.info ? __cryptoToU8(algorithm.info) : new Uint8Array(0);
                var hex = __zippHostCall("crypto_hkdf", h, __cryptoToHex(baseKey._raw), __cryptoToHex(salt), __cryptoToHex(info), String(outBytes));
                resolve(__cryptoFromHex(hex).buffer);
                return;
            }
            if (name === "PBKDF2") {
                var ph = __cryptoHashName(algorithm.hash);
                var psalt = algorithm.salt ? __cryptoToU8(algorithm.salt) : new Uint8Array(0);
                var iters = Number(algorithm.iterations) || 1;
                var phex = __zippHostCall("crypto_pbkdf2", ph, __cryptoToHex(baseKey._raw), __cryptoToHex(psalt), String(iters), String(outBytes));
                resolve(__cryptoFromHex(phex).buffer);
                return;
            }
            reject(new DOMException("deriveBits: unsupported algorithm " + name, "NotSupportedError"));
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleDeriveKey(algorithm, baseKey, derivedKeyType, extractable, keyUsages) {
    var dName = __cryptoAlgName(derivedKeyType).toUpperCase();
    var bits = derivedKeyType && Number(derivedKeyType.length);
    if (!bits) {
        if (dName === "HMAC") {
            var hn = __cryptoHashName(derivedKeyType && derivedKeyType.hash);
            bits = (hn === "SHA-384" || hn === "SHA-512") ? 1024 : 512;
        } else {
            bits = 256;
        }
    }
    return __subtleDeriveBits(algorithm, baseKey, bits).then(function (buf) {
        return __subtleImportKey("raw", buf, derivedKeyType, extractable, keyUsages);
    });
}
function __subtleAesGcm(mode, algorithm, key, data) {
    return new Promise(function (resolve, reject) {
        try {
            if (!(key instanceof CryptoKey)) { reject(new TypeError(mode + ": invalid CryptoKey")); return; }
            var name = __cryptoAlgName(algorithm).toUpperCase();
            if (name !== "AES-GCM") {
                reject(new DOMException(mode + ": unsupported algorithm " + name, "NotSupportedError"));
                return;
            }
            var iv = __cryptoToU8(algorithm.iv);
            var aad = algorithm.additionalData ? __cryptoToU8(algorithm.additionalData) : new Uint8Array(0);
            var payload = __cryptoToU8(data);
            var tagBits = algorithm.tagLength !== undefined ? Number(algorithm.tagLength) : 128;
            var hex = __zippHostCall("crypto_aes_gcm", mode, __cryptoToHex(key._raw), __cryptoToHex(iv), __cryptoToHex(aad), __cryptoToHex(payload), String(tagBits));
            resolve(__cryptoFromHex(hex).buffer);
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleSign(algorithm, key, data) {
    return new Promise(function (resolve, reject) {
        try {
            if (!(key instanceof CryptoKey)) { reject(new TypeError("sign: invalid CryptoKey")); return; }
            var name = __cryptoAlgName(algorithm).toUpperCase();
            if (name === "HMAC") {
                var h = __cryptoHashName((algorithm && algorithm.hash) || (key.algorithm && key.algorithm.hash));
                var payload = __cryptoToU8(data);
                var hex = __zippHostCall("crypto_hmac", h, __cryptoToHex(key._raw), __cryptoToHex(payload));
                resolve(__cryptoFromHex(hex).buffer);
                return;
            }
            reject(new DOMException("sign: unsupported algorithm " + name, "NotSupportedError"));
        } catch (e) {
            reject(__cryptoWrapErr(e));
        }
    });
}
function __subtleVerify(algorithm, key, signature, data) {
    return __subtleSign(algorithm, key, data).then(function (expectedBuf) {
        var exp = new Uint8Array(expectedBuf);
        var got = __cryptoToU8(signature);
        if (exp.length !== got.length) return false;
        var diff = 0;
        for (var i = 0; i < exp.length; i++) diff |= exp[i] ^ got[i];
        return diff === 0;
    });
}
function SubtleCrypto() {}
Object.defineProperty(SubtleCrypto.prototype, Symbol.toStringTag, { value: "SubtleCrypto", configurable: true });
SubtleCrypto.prototype.digest = __subtleDigest;
SubtleCrypto.prototype.generateKey = __subtleGenerateKey;
SubtleCrypto.prototype.importKey = __subtleImportKey;
SubtleCrypto.prototype.exportKey = __subtleExportKey;
SubtleCrypto.prototype.deriveBits = __subtleDeriveBits;
SubtleCrypto.prototype.deriveKey = __subtleDeriveKey;
SubtleCrypto.prototype.encrypt = function (algorithm, key, data) { return __subtleAesGcm("encrypt", algorithm, key, data); };
SubtleCrypto.prototype.decrypt = function (algorithm, key, data) { return __subtleAesGcm("decrypt", algorithm, key, data); };
SubtleCrypto.prototype.sign = __subtleSign;
SubtleCrypto.prototype.verify = __subtleVerify;
var __subtleCrypto = new SubtleCrypto();

// --- FormData class ---
var FormData = function(form, submitter) {
    this._data = [];
    if (form && form.elements) {
        var els = form.elements;
        for (var i = 0; i < els.length; i++) {
            var el = els[i];
            if (!el || __isFormControlDisabled(el) || __hasDatalistAncestor(el)) continue;
            var name = el.getAttribute ? el.getAttribute("name") : el.name;
            if (!name) continue;
            var tag = el.tagName;
            if (tag === "INPUT") {
                var t = (el.type || "text").toLowerCase();
                if (t === "submit" || t === "button" || t === "reset" || t === "image") continue;
                if (t === "file") {
                    var files = el.files || [];
                    if (files.length === 0) {
                        this._data.push([name, new File([], "", { type: "application/octet-stream" })]);
                    } else {
                        for (var fi = 0; fi < files.length; fi++) this._data.push([name, files[fi]]);
                    }
                    continue;
                }
                if (t === "checkbox" || t === "radio") {
                    if (!el.checked) continue;
                    var cv = el.getAttribute("value");
                    this._data.push([name, cv !== null ? String(cv) : "on"]);
                    continue;
                }
                this._data.push([name, String(el.value != null ? el.value : "")]);
            } else if (tag === "TEXTAREA") {
                this._data.push([name, String(el.value != null ? el.value : "")]);
            } else if (tag === "SELECT") {
                var opts = el.selectedOptions || [];
                for (var j = 0; j < opts.length; j++) {
                    if (!opts[j].disabled) this._data.push([name, String(opts[j].value != null ? opts[j].value : "")]);
                }
            }
        }
        if (submitter && !__isFormControlDisabled(submitter)) {
            var sname = submitter.getAttribute ? submitter.getAttribute("name") : submitter.name;
            if (sname) this._data.push([sname, String(submitter.value != null ? submitter.value : "")]);
        }
    }
};
FormData.prototype.append = function(name, value, filename) {
    var v = (value instanceof Blob) ? value : String(value);
    if (filename !== undefined && value instanceof Blob && !(value instanceof File)) {
        v = new File([value], String(filename), { type: value.type });
    }
    this._data.push([String(name), v]);
};
FormData.prototype.set = function(name, value, filename) {
    var k = String(name);
    var v = (value instanceof Blob) ? value : String(value);
    if (filename !== undefined && value instanceof Blob && !(value instanceof File)) {
        v = new File([value], String(filename), { type: value.type });
    }
    var replaced = false;
    var out = [];
    for (var i = 0; i < this._data.length; i++) {
        if (this._data[i][0] === k) {
            if (!replaced) { out.push([k, v]); replaced = true; }
        } else {
            out.push(this._data[i]);
        }
    }
    if (!replaced) out.push([k, v]);
    this._data = out;
};
FormData.prototype.get = function(name) { var k = String(name); for (var i = 0; i < this._data.length; i++) if (this._data[i][0] === k) return this._data[i][1]; return null; };
FormData.prototype.getAll = function(name) { var k = String(name), out = []; for (var i = 0; i < this._data.length; i++) if (this._data[i][0] === k) out.push(this._data[i][1]); return out; };
FormData.prototype.has = function(name) { return this.get(name) !== null; };
FormData.prototype.delete = function(name) { var k = String(name); this._data = this._data.filter(function(e) { return e[0] !== k; }); };
FormData.prototype.forEach = function(fn, thisArg) { for (var i = 0; i < this._data.length; i++) fn.call(thisArg, this._data[i][1], this._data[i][0], this); };
FormData.prototype.entries = function() {
    var d = this._data.slice(), i = 0;
    return {
        next: function() {
            if (i < d.length) {
                var pair = d[i++];
                return { value: [pair[0], pair[1]], done: false };
            }
            return { value: undefined, done: true };
        },
        [Symbol.iterator]: function() { return this; }
    };
};
FormData.prototype.keys = function() {
    var d = this._data.slice(), i = 0;
    return {
        next: function() { return i < d.length ? { value: d[i++][0], done: false } : { value: undefined, done: true }; },
        [Symbol.iterator]: function() { return this; }
    };
};
FormData.prototype.values = function() {
    var d = this._data.slice(), i = 0;
    return {
        next: function() { return i < d.length ? { value: d[i++][1], done: false } : { value: undefined, done: true }; },
        [Symbol.iterator]: function() { return this; }
    };
};
FormData.prototype[Symbol.iterator] = FormData.prototype.entries;

// --- Binary-safe Blob class ---
function __blobPartToBytes(p) {
    if (p == null) return new Uint8Array(0);
    if (p instanceof Blob) return typeof p._ensureBytes === "function" ? p._ensureBytes() : (p._bytes || new Uint8Array(0));
    if (p instanceof ArrayBuffer) return new Uint8Array(p);
    if (ArrayBuffer.isView(p)) return new Uint8Array(p.buffer, p.byteOffset, p.byteLength);
    var enc = new TextEncoder().encode(String(p));
    return enc instanceof Uint8Array ? enc : new Uint8Array(enc);
}
var Blob = function(parts, options) {
    this._parts = parts || [];
    this.type = (options && options.type) ? String(options.type).toLowerCase() : "";
    var chunks = [];
    var total = 0;
    for (var i = 0; i < this._parts.length; i++) {
        var b = __blobPartToBytes(this._parts[i]);
        chunks.push(b);
        total += b.byteLength;
    }
    var out = new Uint8Array(total);
    var off = 0;
    for (var j = 0; j < chunks.length; j++) {
        out.set(chunks[j], off);
        off += chunks[j].byteLength;
    }
    this._bytes = out;
    this.size = total;
};
Blob.prototype._ensureBytes = function() {
    if (this._bytes) return this._bytes;
    if (this._path && typeof __zippChosenBytes === "function") {
        this._bytes = new Uint8Array(__zippChosenBytes(this._path));
        return this._bytes;
    }
    return new Uint8Array(0);
};
Blob.prototype.arrayBuffer = function() { return Promise.resolve(this._ensureBytes().slice(0).buffer); };
Blob.prototype.bytes = function() { return Promise.resolve(this._ensureBytes().slice(0)); };
Blob.prototype.text = function() { return Promise.resolve(new TextDecoder().decode(this._ensureBytes())); };
Blob.prototype.slice = function(start, end, contentType) {
    var b = this._ensureBytes();
    var len = b.byteLength;
    var s = start === undefined ? 0 : (start < 0 ? Math.max(len + start, 0) : Math.min(start, len));
    var e = end === undefined ? len : (end < 0 ? Math.max(len + end, 0) : Math.min(end, len));
    var sliced = e > s ? b.slice(s, e) : new Uint8Array(0);
    return new Blob([sliced], { type: contentType === undefined ? "" : String(contentType) });
};
Blob.prototype.stream = function() {
    var bytes = this._ensureBytes();
    return new ReadableStream({
        start: function(c) {
            if (bytes && bytes.byteLength > 0) c.enqueue(bytes.slice(0));
            c.close();
        }
    });
};

// --- File: a Blob with a name. One picked in a file dialog (`_path`) reads
// its bytes from disk when asked: see `__zippChosenFile`.
var File = function(parts, name, options) {
    Blob.call(this, parts, options);
    this.name = String(name);
    this.lastModified = (options && options.lastModified) || Date.now();
    this.webkitRelativePath = "";
};
File.prototype = Object.create(Blob.prototype);
File.prototype.constructor = File;
File.prototype.arrayBuffer = function() {
    if (!this._path) return Blob.prototype.arrayBuffer.call(this);
    var path = this._path;
    return new Promise(function(resolve, reject) {
        try { resolve(__zippChosenBytes(path)); } catch (e) { reject(e); }
    });
};
File.prototype.bytes = function() {
    return this.arrayBuffer().then(function(buffer) { return new Uint8Array(buffer); });
};
File.prototype.text = function() {
    if (!this._path) return Blob.prototype.text.call(this);
    return this.bytes().then(function(bytes) { return new TextDecoder().decode(bytes); });
};

var FileReader = class FileReader extends EventTarget {
    constructor() {
        super();
        this.readyState = 0;
        this.result = null;
        this.error = null;
        this.onloadstart = null;
        this.onprogress = null;
        this.onload = null;
        this.onabort = null;
        this.onerror = null;
        this.onloadend = null;
    }
    abort() {
        if (this.readyState === 1) {
            this.readyState = 2;
            this.result = null;
            this.dispatchEvent(new ProgressEvent("abort"));
            this.dispatchEvent(new ProgressEvent("loadend"));
        }
    }
    _read(blob, mode, encoding) {
        if (!(blob instanceof Blob)) throw new TypeError("Failed to execute read on 'FileReader': parameter 1 is not of type 'Blob'.");
        var self = this;
        this.readyState = 1;
        this.result = null;
        this.error = null;
        this.dispatchEvent(new ProgressEvent("loadstart"));
        blob.bytes().then(function (u8) {
            if (self.readyState !== 1) return;
            var res;
            if (mode === "arraybuffer") {
                res = u8.slice(0).buffer;
            } else if (mode === "text") {
                res = new TextDecoder(encoding || "utf-8").decode(u8);
            } else if (mode === "binary") {
                var s = "";
                for (var i = 0; i < u8.length; i++) s += String.fromCharCode(u8[i]);
                res = s;
            } else if (mode === "dataurl") {
                var mime = blob.type || "application/octet-stream";
                res = "data:" + mime + ";base64," + __bytesToB64(u8);
            }
            self.result = res;
            self.readyState = 2;
            self.dispatchEvent(new ProgressEvent("progress", { loaded: u8.byteLength, total: u8.byteLength, lengthComputable: true }));
            self.dispatchEvent(new ProgressEvent("load", { loaded: u8.byteLength, total: u8.byteLength, lengthComputable: true }));
            self.dispatchEvent(new ProgressEvent("loadend", { loaded: u8.byteLength, total: u8.byteLength, lengthComputable: true }));
        }, function (err) {
            if (self.readyState !== 1) return;
            self.error = err;
            self.readyState = 2;
            self.dispatchEvent(new ProgressEvent("error"));
            self.dispatchEvent(new ProgressEvent("loadend"));
        });
    }
    readAsArrayBuffer(blob) { this._read(blob, "arraybuffer"); }
    readAsText(blob, encoding) { this._read(blob, "text", encoding); }
    readAsDataURL(blob) { this._read(blob, "dataurl"); }
    readAsBinaryString(blob) { this._read(blob, "binary"); }
};
FileReader.EMPTY = 0; FileReader.LOADING = 1; FileReader.DONE = 2;
FileReader.prototype.EMPTY = 0; FileReader.prototype.LOADING = 1; FileReader.prototype.DONE = 2;

function Option(text, value, defaultSelected, selected) {
    var opt = doc.createElement("option");
    if (text !== undefined) opt.textContent = String(text);
    if (value !== undefined) opt.setAttribute("value", String(value));
    if (defaultSelected) opt.setAttribute("selected", "");
    if (selected !== undefined) opt.selected = !!selected;
    return opt;
}

// --- matchMedia ---
// Evaluates a media query list against the real viewport. It used to answer
// `false` to everything, so an app branching in JS on `(max-width: 760px)`
// laid itself out as if no breakpoint ever matched, at every window size, and
// one asking `(prefers-color-scheme: dark)` always chose light — while the
// CSS, which Stylo evaluates properly, said otherwise.
//
// The host substitutes the OS colour scheme for the placeholder (the window
// gives Stylo the same answer); left unsubstituted it reads as light.
var __zippPrefersDark = __zippBoot ? !!__zippBoot.dark : ("__PREFERS_DARK__" === "true");
function __zippMediaMatches(list) {
    function px(v) {
        var m = /^(-?[\d.]+)(px|em|rem)?$/.exec(v.trim());
        if (!m) return NaN;
        return parseFloat(m[1]) * (m[2] === "em" || m[2] === "rem" ? 16 : 1);
    }
    function cmp(a, op, b) {
        return op === ">=" ? a >= b : op === "<=" ? a <= b : op === ">" ? a > b : op === "<" ? a < b : a === b;
    }
    function feature(f) {
        var w = window.innerWidth, h = window.innerHeight;
        // Range syntax: (width >= 600px), (400px < width), (400px <= width <= 900px)
        var r = /^([\w-]+|[\d.]+\w*)\s*(<=|>=|<|>|=)\s*([\w-]+|[\d.]+\w*)(?:\s*(<=|>=|<|>|=)\s*([\d.]+\w*))?$/.exec(f);
        if (r) {
            var dims = { width: w, height: h };
            if (r[1] in dims) return cmp(dims[r[1]], r[2], px(r[3]));
            if (r[3] in dims) {
                var flip = { "<": ">", ">": "<", "<=": ">=", ">=": "<=", "=": "=" };
                var ok = cmp(dims[r[3]], flip[r[2]], px(r[1]));
                return r[4] ? ok && cmp(dims[r[3]], r[4], px(r[5])) : ok;
            }
            return false;
        }
        var kv = f.split(":"), name = kv[0].trim(), val = kv.length > 1 ? kv.slice(1).join(":").trim() : null;
        switch (name) {
            case "width": return val !== null && w === px(val);
            case "min-width": return val !== null && w >= px(val);
            case "max-width": return val !== null && w <= px(val);
            case "height": return val !== null && h === px(val);
            case "min-height": return val !== null && h >= px(val);
            case "max-height": return val !== null && h <= px(val);
            case "orientation": return val === (h >= w ? "portrait" : "landscape");
            case "prefers-color-scheme": return val === (__zippPrefersDark ? "dark" : "light");
            case "prefers-reduced-motion": return val === null ? false : val === "no-preference";
            case "prefers-contrast": return val === "no-preference";
            case "hover": case "any-hover": return val === null || val === (navigator.maxTouchPoints > 0 ? "none" : "hover");
            case "pointer": case "any-pointer": return val === null || val === (navigator.maxTouchPoints > 0 ? "coarse" : "fine");
            case "color": return true;
            case "display-mode": return val === "browser";
            default: return false;
        }
    }
    function query(q) {
        q = q.trim().toLowerCase();
        if (!q) return true;
        var negate = false;
        if (/^not\s/.test(q)) { negate = true; q = q.slice(4); }
        q = q.replace(/^only\s+/, "");
        var parts = q.split(/\s+and\s+/), ok = true;
        for (var i = 0; i < parts.length && ok; i++) {
            var p = parts[i].trim();
            if (p === "all" || p === "screen") continue;
            if (p === "print" || p === "speech") { ok = false; continue; }
            var m = /^\((.*)\)$/.exec(p);
            ok = m ? feature(m[1].trim()) : false;
        }
        return negate ? !ok : ok;
    }
    var qs = list.split(",");
    for (var i = 0; i < qs.length; i++) if (query(qs[i])) return true;
    return false;
}

// `getComputedStyle(el)`: each property's value as the page was last laid
// out (the layout engine's, through the host), a value the script has since
// set inline in its place, and before any layout the property's initial
// value. It returned the inline style, so a property set only in a
// stylesheet read as nothing: motion libraries (GitHub's hero fades in with
// one) read `transform` and `position` from it and failed on `undefined`.
var __initialStyle = { transform: "none", opacity: "1", position: "static", visibility: "visible", "z-index": "auto",
    "pointer-events": "auto", "overflow-x": "visible", "overflow-y": "visible", overflow: "visible", "transition-duration": "0s",
    "animation-duration": "0s", "animation-name": "none", "box-sizing": "content-box", float: "none", "font-size": "16px",
    "line-height": "normal", "font-weight": "400", direction: "ltr", "writing-mode": "horizontal-tb", "will-change": "auto",
    "scroll-behavior": "auto", "transform-origin": "50% 50% 0px", "translate": "none", "scale": "none", "rotate": "none",
    "border-top-width": "0px", "border-right-width": "0px", "border-bottom-width": "0px", "border-left-width": "0px",
    "padding-top": "0px", "padding-right": "0px", "padding-bottom": "0px", "padding-left": "0px",
    "margin-top": "0px", "margin-right": "0px", "margin-bottom": "0px", "margin-left": "0px",
    "top": "auto", "right": "auto", "bottom": "auto", "left": "auto", "width": "auto", "height": "auto",
    "background-color": "rgba(0, 0, 0, 0)", color: "rgb(0, 0, 0)", "font-style": "normal", "text-align": "start" };
var __inlineDisplay = /^(a|abbr|b|bdi|bdo|br|cite|code|data|dfn|em|i|img|input|kbd|label|mark|q|s|samp|select|small|span|strong|sub|sup|svg|textarea|time|u|var|wbr|button)$/;
function __kebab(name) { return name.indexOf("--") === 0 ? name : String(name).replace(/[A-Z]/g, function (m) { return "-" + m.toLowerCase(); }); }
function __getComputedStyle(el, pseudo) {
    if (!el || el.nodeType !== 1) throw new TypeError("Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.");
    var isPseudo = !!(pseudo && String(pseudo).trim());
    function value(name) {
        name = __kebab(name);
        if (isPseudo) {
            if (name === "content") return "none";
            return __initialStyle[name] !== undefined ? __initialStyle[name] : "";
        }
        var v = "";
        try { v = __zippHostCall("computed_style", String(el.__zid), name); } catch (e) {}
        if (v) return v;
        var inline = el.style && typeof el.style.getPropertyValue === "function" ? el.style.getPropertyValue(name) : "";
        if (typeof inline === "string" && inline !== "") return inline;
        if (name === "display") return el.hasAttribute("hidden") ? "none" : __inlineDisplay.test(el.localName) ? "inline" : "block";
        return __initialStyle[name] !== undefined ? __initialStyle[name] : "";
    }
    var api = {
        getPropertyValue: value,
        getPropertyPriority: function () { return ""; },
        item: function () { return ""; },
        length: 0,
        parentRule: null,
        setProperty: function () { throw new DOMException("Failed to execute 'setProperty' on 'CSSStyleDeclaration': These styles are computed, and therefore read-only.", "NoModificationAllowedError"); },
        removeProperty: function () { throw new DOMException("Failed to execute 'removeProperty' on 'CSSStyleDeclaration': These styles are computed, and therefore read-only.", "NoModificationAllowedError"); },
    };
    return new Proxy(api, {
        get: function (t, k) {
            if (typeof k !== "string") return t[k];
            if (Object.prototype.hasOwnProperty.call(t, k)) return t[k];
            if (k === "cssText") return "";
            if (k === "cssFloat") return value("float");
            return value(k);
        },
        set: function () { return true; },
    });
}

var __mediaQueryLists = [];
function __mqlSyncReg(mql) {
    var hasChange = !!(mql._onchange || (mql.__et && mql.__et.change && mql.__et.change.length > 0));
    var idx = __mediaQueryLists.indexOf(mql);
    if (hasChange && idx < 0) {
        mql._lastMatches = __zippMediaMatches(mql.media);
        __mediaQueryLists.push(mql);
    } else if (!hasChange && idx >= 0) {
        __mediaQueryLists.splice(idx, 1);
    }
}
var MediaQueryListEvent = class MediaQueryListEvent extends Event {
    constructor(type, init) {
        super(type, init);
        init = init || {};
        this.media = init.media !== undefined ? String(init.media) : "";
        this.matches = !!init.matches;
    }
};
var MediaQueryList = class MediaQueryList extends EventTarget {
    constructor(query) {
        super();
        this.media = String(query);
        this._lastMatches = __zippMediaMatches(this.media);
        this._onchange = null;
    }
    get matches() { return __zippMediaMatches(this.media); }
    get onchange() { return this._onchange; }
    set onchange(fn) {
        this._onchange = typeof fn === "function" ? fn : null;
        __mqlSyncReg(this);
    }
    addEventListener(type, fn, opts) {
        super.addEventListener(type, fn, opts);
        if (String(type) === "change") __mqlSyncReg(this);
    }
    removeEventListener(type, fn, opts) {
        super.removeEventListener(type, fn, opts);
        if (String(type) === "change") __mqlSyncReg(this);
    }
    addListener(fn) { if (typeof fn === "function") this.addEventListener("change", fn); }
    removeListener(fn) { if (typeof fn === "function") this.removeEventListener("change", fn); }
};
function __zippNotifyMediaQueries() {
    var snap = __mediaQueryLists.slice();
    for (var i = 0; i < snap.length; i++) {
        var mql = snap[i];
        var next = __zippMediaMatches(mql.media);
        if (next !== mql._lastMatches) {
            mql._lastMatches = next;
            var ev = new MediaQueryListEvent("change", { media: mql.media, matches: next });
            try { mql.dispatchEvent(ev); } catch (e) {}
        }
    }
    __zippOnLayoutUpdated();
}

var __isSecureOrigin = (function () {
    var proto = String(__locUrl.protocol || "").toLowerCase();
    if (proto === "https:" || proto === "file:") return true;
    if (proto === "http:") {
        var h = String(__locUrl.hostname || "").toLowerCase();
        if (h === "localhost" || h.endsWith(".localhost") || h === "127.0.0.1" || h === "[::1]" || h === "::1" || h.indexOf("127.") === 0) return true;
    }
    return false;
})();

var __bootVw = (__zippBoot && __zippBoot.vw) || __VIEWPORT_W__;
var __bootVh = (__zippBoot && __zippBoot.vh) || __VIEWPORT_H__;
var window = {
    document:doc,
    get location() { return loc; },
    set location(v) { if (v != null) loc.assign(String(v)); },
    navigator:navigator, performance:performance,
    innerWidth:__bootVw, innerHeight:__bootVh, devicePixelRatio:1,
    outerWidth:__bootVw, outerHeight:__bootVh,
    scrollX:0, scrollY:0, pageXOffset:0, pageYOffset:0,
    screenX:0, screenY:0, screenLeft:0, screenTop:0,
    screen:{ width:__bootVw, height:__bootVh, availWidth:__bootVw, availHeight:__bootVh, colorDepth:24, pixelDepth:24, orientation:{type:"landscape-primary",angle:0} },
    MessageChannel:MessageChannel,
    MutationObserver:MutationObserver, Event:Event, CustomEvent:CustomEvent,
    UIEvent:UIEvent, MouseEvent:MouseEvent, PointerEvent:PointerEvent, WheelEvent:WheelEvent,
    DragEvent:DragEvent, KeyboardEvent:KeyboardEvent, FocusEvent:FocusEvent, InputEvent:InputEvent,
    CompositionEvent:CompositionEvent, TouchEvent:TouchEvent, ClipboardEvent:ClipboardEvent,
    ErrorEvent:ErrorEvent, MessageEvent:MessageEvent, ProgressEvent:ProgressEvent,
    PopStateEvent:PopStateEvent, HashChangeEvent:HashChangeEvent, PageTransitionEvent:PageTransitionEvent,
    StorageEvent:StorageEvent, SubmitEvent:SubmitEvent, AnimationEvent:AnimationEvent,
    TransitionEvent:TransitionEvent, PromiseRejectionEvent:PromiseRejectionEvent,
    Node:DOMNode, NodeFilter:NodeFilter,
    HTMLElement:HTMLElement, DocumentFragment:DocumentFragment,
    HTMLIFrameElement:HTMLIFrameElement, HTMLInputElement:HTMLInputElement,
    HTMLTextAreaElement:HTMLTextAreaElement, HTMLSelectElement:HTMLSelectElement,
    HTMLFormElement:HTMLFormElement, HTMLAnchorElement:HTMLAnchorElement,
    HTMLImageElement:HTMLImageElement, HTMLCanvasElement:HTMLCanvasElement,
    SVGElement:SVGElement, DOMException:DOMException,
    Promise:Promise, TypeError:TypeError, ReferenceError:ReferenceError, SyntaxError:SyntaxError, RangeError:RangeError, URIError:URIError,
    URLSearchParams:URLSearchParams, TextEncoder:TextEncoder, TextDecoder:TextDecoder,
    AbortController:AbortController,
    sessionStorage:sessionStorage, localStorage:localStorage,
    getComputedStyle:__getComputedStyle,
    requestAnimationFrame:function(fn){var id=++_rafId;if(typeof fn==="function"){__rafQueue.push([id,fn]);__rafPendingCount=__rafQueue.length;}return id;},
    cancelAnimationFrame:function(id){for(var i=0;i<__rafQueue.length;i++){if(__rafQueue[i][0]===id){__rafQueue.splice(i,1);__rafPendingCount=__rafQueue.length;return;}}if(__inRafBatch)__rafCancelled[id]=true;},
    // Queue timer callbacks for post-script execution (calling them synchronously
    // causes the IIFE dispatch loop to exit prematurely from deeply nested throws)
    setTimeout:function(fn,ms){return __zippSetTimer(fn,ms,Array.prototype.slice.call(arguments,2),false);},
    clearTimeout:function(id){__zippClearTimer(id);},
    setInterval:function(fn,ms){return __zippSetTimer(fn,ms,Array.prototype.slice.call(arguments,2),true);},
    clearInterval:function(id){__zippClearTimer(id);},
    matchMedia:function(q){return new MediaQueryList(q);},
    MediaQueryList:MediaQueryList, MediaQueryListEvent:MediaQueryListEvent,
    scrollTo:function(x, y){
        var nx = typeof x === "object" && x !== null ? (x.left !== undefined ? Number(x.left) : window.scrollX) : Number(x || 0);
        var ny = typeof x === "object" && x !== null ? (x.top !== undefined ? Number(x.top) : window.scrollY) : Number(y || 0);
        if (!isFinite(nx) || nx < 0) nx = 0;
        if (!isFinite(ny) || ny < 0) ny = 0;
        var changed = nx !== window.scrollX || ny !== window.scrollY;
        window.scrollX = window.pageXOffset = nx;
        window.scrollY = window.pageYOffset = ny;
        if (doc.documentElement) { doc.documentElement.scrollLeft = nx; doc.documentElement.scrollTop = ny; }
        if (changed) {
            try { window.dispatchEvent(new Event("scroll")); } catch (e) {}
            if (typeof __zippOnLayoutUpdated === "function") __zippOnLayoutUpdated();
        }
    },
    scroll:function(x, y){ window.scrollTo(x, y); },
    scrollBy:function(x, y){
        var dx = typeof x === "object" && x !== null ? Number(x.left || 0) : Number(x || 0);
        var dy = typeof x === "object" && x !== null ? Number(x.top || 0) : Number(y || 0);
        window.scrollTo((window.scrollX || 0) + dx, (window.scrollY || 0) + dy);
    },
    history:{
        state:null,
        pushState:function(s,t,u){this.state=s;__historyMove(u);this.length++;},
        replaceState:function(s,t,u){this.state=s;__historyMove(u);},
        back:function(){ try { __zippHostCall("history_go", "-1"); } catch(e) {} },
        forward:function(){ try { __zippHostCall("history_go", "1"); } catch(e) {} },
        go:function(n){ try { __zippHostCall("history_go", String(n == null ? 0 : Number(n) | 0)); } catch(e) {} },
        length:1
    },
    self:null, top:null, parent:null,
    getSelection:function(){return __selection;},
    Range:Range, Selection:Selection,
    DOMRect:DOMRect, DOMRectReadOnly:DOMRectReadOnly, DOMMatrix:DOMMatrix, DOMMatrixReadOnly:DOMMatrixReadOnly,
    // No cross-origin isolation (it is what SharedArrayBuffer waits on).
    crossOriginIsolated:false,
    ResizeObserver:ResizeObserver,
    IntersectionObserver:IntersectionObserver,
    // A microtask, as in a browser: after the current task, before the next.
    // It used to be queued with the posted messages, so it ran after timers
    // that were due, and after other tasks.
    queueMicrotask:function(fn){
        if(typeof fn!=="function") throw new TypeError("Failed to execute 'queueMicrotask': parameter 1 is not of type 'Function'.");
        __zippMicrotask(function(){ try{ fn(); }catch(e){ if (__isHostLimitErr(e)) throw e; console.error("Uncaught (in queueMicrotask) "+((e&&(e.stack||e.message))||e)); } });
    },
    btoa:__btoa, atob:__atob,
    // Open in a new tab by default (requires user gesture in the host);
    // `_self`/`_top`/`_parent` navigate the current tab.
    open:function(url, target){
        var dest = url ? String(url) : "about:blank";
        if(url) {
            try {
                var t = target == null ? "" : String(target).toLowerCase();
                if (t === "_self" || t === "_top" || t === "_parent") {
                    __zippHostCall("navigate", dest, "assign");
                    return window;
                } else {
                    __zippHostCall("open_tab", dest);
                }
            } catch(e) {}
        }
        var popup = {
            closed: false,
            opener: window,
            location: { href: dest, assign: function(u){ popup.location.href = String(u); }, replace: function(u){ popup.location.href = String(u); } },
            close: function(){ popup.closed = true; },
            focus: function(){},
            blur: function(){},
            postMessage: function(msg){ setTimeout(function(){ window.dispatchEvent(new MessageEvent("message", { data: msg, origin: loc.origin, source: popup })); }, 0); }
        };
        return popup;
    },
    close:function(){},
    postMessage:function(data, targetOrigin){
        var origin = __zippNormalizeTargetOrigin(targetOrigin);
        if (!__zippOriginMatchesSelf(origin)) return;
        setTimeout(function() {
            var ev = new MessageEvent("message", { data: data, origin: loc.origin, source: window });
            window.dispatchEvent(ev);
        }, 0);
    },
    alert:function(){}, confirm:function(){return false;}, prompt:function(){return null;},
    focus:function(){}, blur:function(){}, print:function(){},
    requestIdleCallback:function(fn, opts){
        var ms = (opts && typeof opts.timeout === "number" && opts.timeout >= 0) ? Math.min(opts.timeout, 16) : 16;
        return setTimeout(function(){ fn({timeRemaining:function(){return 50;},didTimeout:false}); }, ms);
    },
    cancelIdleCallback:function(id){ clearTimeout(id); },
    crypto:{
        getRandomValues:__randomFill,
        randomUUID:__randomUUID,
        subtle:__subtleCrypto
    },
    CryptoKey:CryptoKey,
    SubtleCrypto:SubtleCrypto,
    isSecureContext:__isSecureOrigin,
    structuredClone:function(v){
        if (typeof __zippClone !== "undefined") return __zippClone.decode(__zippClone.encode(v));
        return JSON.parse(JSON.stringify(v));
    },
    fetch:function(input, opts) {
        opts = opts || {};
        var isReq = input instanceof Request;
        var rawUrl = isReq ? input.url : (input && input.href ? input.href : String(input));
        var url = (rawUrl.indexOf("blob:") === 0 || rawUrl.indexOf("data:") === 0) ? rawUrl : __zippAbsoluteUrl(rawUrl);
        var method = String(opts.method || (isReq ? input.method : "GET")).toUpperCase();
        var body = opts.body !== undefined ? opts.body : (isReq ? input.body : null);
        var headers = opts.headers !== undefined ? opts.headers : (isReq ? input.headers : {});
        var hdrObj = {};
        if (headers) {
            if (typeof headers.forEach === "function") {
                headers.forEach(function(v, k) { hdrObj[String(k)] = String(v); });
            } else if (Array.isArray(headers)) {
                for (var hi = 0; hi < headers.length; hi++) {
                    if (headers[hi] && headers[hi].length >= 2) hdrObj[String(headers[hi][0])] = String(headers[hi][1]);
                }
            } else if (headers._headers) {
                for (var hk in headers._headers) hdrObj[hk] = String(headers._headers[hk]);
            } else if (typeof headers === "object") {
                for (var ok in headers) {
                    if (Object.prototype.hasOwnProperty.call(headers, ok)) hdrObj[ok] = String(headers[ok]);
                }
            }
        }
        var explicitCt = __headerNamed(headers, "content-type") || "";
        var encoded = __zippEncodeBody(body, explicitCt);
        var contentType = encoded.contentType;
        var bodyStr = encoded.body;
        var creds = opts.credentials || (isReq ? input.credentials : "");
        var credentials = creds === "omit" ? "omit" : (creds === "include" ? "include" : "same-origin");
        var redirectMode = opts.redirect || (isReq ? input.redirect : "") || "follow";
        var fetchMode = opts.mode || (isReq ? input.mode : "") || "cors";
        var cacheMode = opts.cache || (isReq ? input.cache : "") || "default";
        var optsJson = JSON.stringify({ redirect: redirectMode, mode: fetchMode, cache: cacheMode });
        var signal = opts.signal || (isReq ? input.signal : null);
        return new Promise(function(resolve, reject) {
            try {
                if (signal && signal.aborted) {
                    reject(signal.reason !== undefined ? signal.reason : new DOMException("The operation was aborted.", "AbortError"));
                    return;
                }
                if (method === "GET" && (url.indexOf("blob:") === 0 || url.indexOf("data:") === 0)) {
                    var info = JSON.parse(__zippHostCall("http_bytes", url, credentials));
                    if (__zippHostBytes.length < info.len) {
                        __zippHostBytes = new Uint8Array(Math.max(info.len, __zippHostBytes.length * 2));
                    }
                    __zippHostCall("take_bytes");
                    var rawBytes = __zippHostBytes.slice(0, info.len);
                    var bHeaders = new Headers(info.contentType ? { "content-type": info.contentType, "content-length": String(info.len) } : { "content-length": String(info.len) });
                    var resp = new Response(rawBytes, { status: info.status, statusText: info.ok ? "OK" : "Error", headers: bHeaders });
                    resp.url = url;
                    resolve(resp);
                    return;
                }
                var hdrJson = JSON.stringify(hdrObj);
                var reqStart = performance.now();
                if (typeof __zippHostCall === "function") {
                    var asyncRes = __zippHostCall("http_async", method, String(url), bodyStr, contentType, credentials, hdrJson, optsJson);
                    if (asyncRes && asyncRes.indexOf("ASYNC:") === 0) {
                        var rid = asyncRes.slice(6);
                        __zippPendingFetches[rid] = { resolve: resolve, reject: reject, url: String(url), credentials: credentials, signal: signal, startTime: reqStart };
                        if (signal && typeof signal.addEventListener === "function") {
                            signal.addEventListener("abort", function () {
                                var p = __zippPendingFetches[rid];
                                if (p) {
                                    delete __zippPendingFetches[rid];
                                    p.reject(signal.reason !== undefined ? signal.reason : new DOMException("The operation was aborted.", "AbortError"));
                                }
                            }, { once: true });
                        }
                        return;
                    }
                    if (asyncRes && asyncRes.indexOf("SYNC:") === 0) {
                        var syncParsed = JSON.parse(asyncRes.slice(5));
                        __recordPerfResource(String(url), reqStart, "fetch", syncParsed && syncParsed.body ? String(syncParsed.body).length : 0, syncParsed && syncParsed.status);
                        resolve(__zippBuildFetchResponse(syncParsed, String(url), credentials));
                        return;
                    }
                }
                var r;
                __zippCredentials = credentials;
                if (typeof __zippRequestHeaders !== "undefined") {
                    __zippRequestHeaders = hdrJson;
                }
                if (typeof http.request === "function") {
                    r = http.request(method, String(url), bodyStr, contentType);
                } else if (method === "POST") {
                    r = http.post(String(url), bodyStr, contentType);
                } else if (method === "PUT") {
                    r = http.put(String(url), bodyStr, contentType);
                } else if (method === "DELETE") {
                    r = http.delete(String(url));
                } else {
                    r = http.get(String(url));
                }
                __recordPerfResource(String(url), reqStart, "fetch", r && r.body ? String(r.body).length : 0, r && r.status);
                resolve(__zippBuildFetchResponse(r, String(url), credentials));
            } catch(e) {
                reject(e);
            }
        });
    },
    XMLHttpRequest:XMLHttpRequest,
    WeakRef:WeakRef, FinalizationRegistry:FinalizationRegistry,
    Proxy:Proxy, Reflect:Reflect,
    Headers:Headers, FormData:FormData, Blob:Blob, File:File, FileReader:FileReader, Option:Option, Response:Response, Request:Request,
    ReadableStream:ReadableStream, WritableStream:WritableStream, TransformStream:TransformStream,
    TextDecoderStream:TextDecoderStream, TextEncoderStream:TextEncoderStream, MessagePort:MessagePort,
    CSSStyleDeclaration:__CSSRuleStyle,
    CSSStyleSheet:CSSStyleSheet, CSSRule:CSSRule, CSSGroupingRule:CSSGroupingRule,
    CSSStyleRule:CSSStyleRule, CSSMediaRule:CSSMediaRule, CSSSupportsRule:CSSSupportsRule,
    CSSContainerRule:CSSContainerRule, CSSLayerBlockRule:CSSLayerBlockRule,
    CSSLayerStatementRule:CSSLayerStatementRule, CSSStartingStyleRule:CSSStartingStyleRule,
    CSSKeyframesRule:CSSKeyframesRule, CSSKeyframeRule:CSSKeyframeRule,
    CSSFontFaceRule:CSSFontFaceRule, CSSNestedDeclarations:CSSNestedDeclarations,
    CSSImportRule:CSSImportRule, CSSNamespaceRule:CSSNamespaceRule
};
window.self=window; window.top=window; window.parent=window;
window.origin = loc.origin;
window.URL = URL;

var __zippPendingFetches = {};
function __zippBuildFetchResponse(r, url, credentials) {
    var responseBody = r.body != null ? String(r.body) : "";
    var respHeaders = new Headers(r.headers || (r.contentType ? { "content-type": r.contentType } : {}));
    var finalUrl = r.url !== undefined ? String(r.url) : String(url);
    var bodyId = r.bodyId || 0;
    var cachedBytes = null;
    function loadBytes() {
        if (!cachedBytes) cachedBytes = __zippTakeFetchBodyBytes(bodyId, responseBody);
        return cachedBytes.slice(0);
    }
    var resp = new Response(responseBody, {
        status: r.status || 0,
        statusText: r.statusText !== undefined ? String(r.statusText) : (r.ok ? "OK" : "Error"),
        headers: respHeaders,
        url: finalUrl,
        redirected: !!r.redirected,
        type: r.type || "basic"
    });
    resp.ok = !!r.ok;
    resp._rawText = responseBody;
    resp._bytesProvider = loadBytes;
    return resp;
}
function __zippFetchComplete(reqId, ok, payload) {
    var key = String(reqId);
    var p = __zippPendingFetches[key];
    if (!p) return;
    delete __zippPendingFetches[key];
    if (p.isXhr) {
        if (!ok) {
            p.xhr._failResponse();
            return;
        }
        try {
            var xhrParsed = JSON.parse(payload);
            __recordPerfResource(p.url, p.startTime, "xmlhttprequest", xhrParsed && xhrParsed.body ? String(xhrParsed.body).length : 0, xhrParsed && xhrParsed.status);
            p.xhr._finishResponse(xhrParsed);
        } catch (e) {
            p.xhr._failResponse();
        }
        return;
    }
    if (p.signal && p.signal.aborted) return;
    if (!ok) {
        p.reject(new TypeError(String(payload || "Failed to fetch")));
        return;
    }
    try {
        var r = JSON.parse(payload);
        __recordPerfResource(p.url, p.startTime, "fetch", r && r.body ? String(r.body).length : 0, r && r.status);
        p.resolve(__zippBuildFetchResponse(r, p.url, p.credentials));
    } catch (e) {
        p.reject(e);
    }
}
Object.defineProperty(Document.prototype, "location", {
    configurable: true,
    enumerable: true,
    get: function () { return loc; },
    set: function (v) { if (v != null) loc.assign(String(v)); }
});

// `window` is the global object, as in a browser, so that `window.$ = jQuery`
// -- or `globalThis.X`, `self.X`, how every UMD bundle registers itself --
// defines a global the next script can name. It was a separate object, and a
// library loaded by one `<script>` was "not defined" in the next. The shim's
// window API moves onto the global object, and the names below that pointed
// at the old object (`self`, `globalThis`) point at it too.
(function () {
    var g = (function () { return this; })();
    if (!g || g === window) return;
    var keys = Object.getOwnPropertyNames(window);
    for (var i = 0; i < keys.length; i++) {
        var d = Object.getOwnPropertyDescriptor(window, keys[i]);
        try {
            if (d.get || d.set) Object.defineProperty(g, keys[i], d);
            else g[keys[i]] = d.value;
        } catch (e) {}
    }
    window = g;
})();
window.window = window; window.self = window; window.top = window; window.parent = window; window.frames = window;
function __zippSetFrameContext(hasParent, parentIsTop, referrer) {
    if (referrer) {
        try { doc.referrer = String(referrer); } catch (e) {}
    }
    if (!hasParent) return;
    var p = __zippMakeRemoteWindowProxy("parent");
    if (parentIsTop) {
        p.parent = p;
        p.top = p;
        window.parent = p;
        window.top = p;
    } else {
        var t = __zippMakeRemoteWindowProxy("top");
        p.parent = t;
        p.top = t;
        t.parent = t;
        t.top = t;
        window.parent = p;
        window.top = t;
    }
}
function __zippDispatchIframeLoad(flid) {
    var el = __nodesById[flid];
    if (!el || !el.isConnected) return false;
    var ev = new Event("load", { bubbles: false, cancelable: false });
    el.dispatchEvent(ev);
    return true;
}
function __zippFrameDeliver(sourceKind, sourceFlid, senderOrigin, payload) {
    var data = __zippPostDecode(payload);
    var src = null;
    if (sourceKind === "child") {
        var ifr = __nodesById[sourceFlid];
        if (ifr) src = ifr.contentWindow;
    } else if (sourceKind === "parent") {
        src = window.parent;
    } else if (sourceKind === "top") {
        src = window.top;
    }
    var ev = new MessageEvent("message", {
        data: data,
        origin: String(senderOrigin || "null"),
        source: src
    });
    window.dispatchEvent(ev);
    return true;
}
// The DOM's interfaces, on the window as in a browser (`window.HTMLElement`).
// Use a plain-object prototype chain (`Object.create(EventTarget.prototype)`)
// rather than an ES6 `class` prototype so `globalThis` property lookup and
// polyfill patching (ShadyDOM's `Window.prototype.__shady_native_*`) work.
function Window() {}
Window.prototype = Object.create(EventTarget.prototype);
Window.prototype.constructor = Window;
Window.prototype.addEventListener = function (t, fn, opts) { return doc.addEventListener(t, fn, opts); };
Window.prototype.removeEventListener = function (t, fn, opts) { return doc.removeEventListener(t, fn, opts); };
Window.prototype.dispatchEvent = function (ev) { return doc.dispatchEvent(ev); };
("abort animationend animationiteration animationstart beforeunload blur change click contextmenu dblclick " +
 "error focus hashchange input keydown keypress keyup load message messageerror mousedown mouseenter " +
 "mouseleave mousemove mouseout mouseover mouseup offline online pagehide pageshow pointercancel " +
 "pointerdown pointerlockchange pointerlockerror pointermove pointerup popstate rejectionhandled reset resize scroll select storage submit " +
 "transitionend unhandledrejection unload wheel").split(" ").forEach(function (type) {
    var key = "__winOn" + type;
    Object.defineProperty(Window.prototype, "on" + type, {
        configurable: true,
        get: function () { var h = this[key]; return h ? h.fn : null; },
        set: function (fn) {
            var old = this[key];
            if (old) { this.removeEventListener(type, old.listener); this[key] = null; }
            if (typeof fn !== "function") return;
            var target = this;
            var entry = { fn: fn, listener: function (ev) {
                var r = entry.fn.call(target, ev);
                if (r === false && ev && typeof ev.preventDefault === "function") ev.preventDefault();
                return r;
            } };
            Object.defineProperty(this, key, { value: entry, writable: true, configurable: true, enumerable: false });
            this.addEventListener(type, entry.listener);
        }
    });
});
try { Object.setPrototypeOf(window, Window.prototype); } catch (e) {}
if (typeof window.addEventListener !== "function") {
    window.addEventListener = Window.prototype.addEventListener;
    window.removeEventListener = Window.prototype.removeEventListener;
    window.dispatchEvent = Window.prototype.dispatchEvent;
}
var CSSStyleDeclaration = __CSSRuleStyle;
try { Object.setPrototypeOf(__styleProto, __CSSRuleStyle.prototype); } catch (e) {}
function StyleSheet() {}
function StyleSheetList() {}
StyleSheetList.prototype = Object.create(Array.prototype);
StyleSheetList.prototype.constructor = StyleSheetList;
StyleSheetList.prototype.item = __collectionItem;
function MediaList() {}
function CSSRuleList() {}
CSSRuleList.prototype = Object.create(Array.prototype);
CSSRuleList.prototype.constructor = CSSRuleList;
CSSRuleList.prototype.item = __collectionItem;
function DOMStringMap() {}
var __domInterfaces = { Window: Window, EventTarget: EventTarget, Node: DOMNode, Element: Element, CharacterData: CharacterData, Text: Text, CDATASection: CDATASection, Comment: Comment, ProcessingInstruction: ProcessingInstruction, DocumentType: DocumentType, Document: Document, HTMLDocument: Document, DOMImplementation: DOMImplementation, DOMTokenList: ClassList, DOMParser: DOMParser, XMLSerializer: XMLSerializer, XPathResult: XPathResult, AbortSignal: AbortSignal,
    NodeList: NodeList, HTMLCollection: HTMLCollection, NamedNodeMap: NamedNodeMap, Attr: Attr, DOMStringMap: DOMStringMap,
    Plugin: Plugin, PluginArray: PluginArray, MimeType: MimeType, MimeTypeArray: MimeTypeArray,
    XMLHttpRequestEventTarget: XMLHttpRequestEventTarget, XMLHttpRequestUpload: XMLHttpRequestUpload,
    CSSStyleDeclaration: CSSStyleDeclaration, CSSStyleSheet: CSSStyleSheet, StyleSheet: StyleSheet, StyleSheetList: StyleSheetList, MediaList: MediaList,
    CSSRule: CSSRule, CSSRuleList: CSSRuleList, CSSStyleRule: CSSStyleRule, CSSMediaRule: CSSMediaRule, CSSSupportsRule: CSSSupportsRule, CSSKeyframesRule: CSSKeyframesRule, CSSKeyframeRule: CSSKeyframeRule,
    DOMRect: DOMRect, DOMRectReadOnly: DOMRectReadOnly, DOMMatrix: DOMMatrix, DOMMatrixReadOnly: DOMMatrixReadOnly, DOMPoint: DOMPoint, DOMPointReadOnly: DOMPointReadOnly,
    AbortController: AbortController, BroadcastChannel: BroadcastChannel, CustomElementRegistry: CustomElementRegistry,
    customElements: customElements, SVGElement: SVGElement, ShadowRoot: ShadowRoot, ElementInternals: ElementInternals,
    CustomStateSet: CustomStateSet, TimeRanges: TimeRanges, MediaError: MediaError, TextTrackList: TextTrackList, TextTrack: TextTrack, FontFace: FontFace, FontFaceSet: FontFaceSet, Animation: Animation, KeyframeEffect: KeyframeEffect, DocumentTimeline: DocumentTimeline, CSS: CSS, PerformanceObserver: PerformanceObserver, HTMLElement: HTMLElement, HTMLAnchorElement: HTMLAnchorElement, HTMLAreaElement: HTMLAreaElement, HTMLMediaElement: HTMLMediaElement, HTMLAudioElement: HTMLAudioElement, HTMLVideoElement: HTMLVideoElement, HTMLBRElement: HTMLBRElement, HTMLBaseElement: HTMLBaseElement, HTMLBodyElement: HTMLBodyElement, HTMLButtonElement: HTMLButtonElement, HTMLCanvasElement: HTMLCanvasElement, HTMLDListElement: HTMLDListElement, HTMLDataElement: HTMLDataElement, HTMLDataListElement: HTMLDataListElement, HTMLDetailsElement: HTMLDetailsElement, HTMLDivElement: HTMLDivElement, HTMLEmbedElement: HTMLEmbedElement, HTMLFieldSetElement: HTMLFieldSetElement, HTMLHRElement: HTMLHRElement, HTMLHeadElement: HTMLHeadElement, HTMLHeadingElement: HTMLHeadingElement, HTMLHtmlElement: HTMLHtmlElement, HTMLIFrameElement: HTMLIFrameElement, HTMLImageElement: HTMLImageElement, HTMLInputElement: HTMLInputElement, HTMLLIElement: HTMLLIElement, HTMLLabelElement: HTMLLabelElement, HTMLLegendElement: HTMLLegendElement, HTMLLinkElement: HTMLLinkElement, HTMLMapElement: HTMLMapElement, HTMLMenuElement: HTMLMenuElement, HTMLMetaElement: HTMLMetaElement, HTMLMeterElement: HTMLMeterElement, HTMLModElement: HTMLModElement, HTMLOListElement: HTMLOListElement, HTMLObjectElement: HTMLObjectElement, HTMLOptGroupElement: HTMLOptGroupElement, HTMLOptionElement: HTMLOptionElement, HTMLOutputElement: HTMLOutputElement, HTMLParagraphElement: HTMLParagraphElement, HTMLPictureElement: HTMLPictureElement, HTMLPreElement: HTMLPreElement, HTMLProgressElement: HTMLProgressElement, HTMLQuoteElement: HTMLQuoteElement, HTMLScriptElement: HTMLScriptElement, HTMLSelectElement: HTMLSelectElement, HTMLSlotElement: HTMLSlotElement, HTMLSourceElement: HTMLSourceElement, HTMLSpanElement: HTMLSpanElement, HTMLStyleElement: HTMLStyleElement, HTMLTableCaptionElement: HTMLTableCaptionElement, HTMLTableCellElement: HTMLTableCellElement, HTMLTableColElement: HTMLTableColElement, HTMLTableElement: HTMLTableElement, HTMLTableRowElement: HTMLTableRowElement, HTMLTableSectionElement: HTMLTableSectionElement, HTMLTemplateElement: HTMLTemplateElement, HTMLTextAreaElement: HTMLTextAreaElement, HTMLTimeElement: HTMLTimeElement, HTMLTitleElement: HTMLTitleElement, HTMLTrackElement: HTMLTrackElement, HTMLUListElement: HTMLUListElement, HTMLUnknownElement: HTMLUnknownElement, HTMLDialogElement: HTMLDialogElement, HTMLFormElement: HTMLFormElement };
for (var __k in __domInterfaces) window[__k] = __domInterfaces[__k];
doc.defaultView=window;

var document = doc;
// `self` is the window: three.js drives its animation loop through
// `self.requestAnimationFrame`, and without a binding `self` threw.
var self = window;
var globalThis = window;
try {
    Object.defineProperty(window, "location", {
        configurable: true,
        enumerable: true,
        get: function () { return loc; },
        set: function (v) { if (v != null && v !== loc) loc.assign(String(v)); }
    });
} catch (e) {}

// Honor `<meta http-equiv="refresh" content="N; url=...">` (and HTTP `Refresh`
// header reflected by `viewers.rs`) after the initial DOM is seeded.
(function () {
    try {
        var metas = doc.getElementsByTagName("meta");
        for (var i = 0; i < metas.length; i++) {
            var eq = (metas[i].getAttribute("http-equiv") || "").trim().toLowerCase();
            if (eq !== "refresh") continue;
            var content = (metas[i].getAttribute("content") || "").trim();
            if (!content) continue;
            var m = content.match(/^(\d+(?:\.\d+)?)\s*(?:[;,]\s*(?:url\s*=\s*)?['"]?([^'"]+?)['"]?\s*)?$/i);
            if (!m) continue;
            var delaySec = parseFloat(m[1]);
            if (!isFinite(delaySec) || delaySec < 0) continue;
            var target = m[2] ? m[2].trim() : "";
            var delayMs = Math.min(delaySec * 1000, 60000);
            setTimeout(function () {
                if (target) loc.replace(target);
                else loc.reload();
            }, delayMs);
            break;
        }
    } catch (e) {}
})();

// Work around `zipp-vm` RegExp prototype-chain lookup quirk: when a RegExp's
// prototype is changed to another RegExp instance (as XRegExp 3.x does via
// `ha.prototype = RegExp(); ma.__proto__ = ha.prototype` in YouTube's Kevlar
// bundle), `source`/`flags`/flag getters read as `undefined`. Preserve them as
// own non-enumerable properties on both `Object.setPrototypeOf` and rewritten
// `lhs.__proto__ = rhs` assignments (`__zippSetProto`).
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

// HTML HostPromiseRejectionTracker callback (`set_promise_rejection_hook`):
// dispatches standard `unhandledrejection` / `rejectionhandled` events on
// `window` and logs unhandled rejections WITH `.stack` so stack traces aren't
// lost in the console.
var __NativePromiseRejectionEvent = PromiseRejectionEvent;
var __zippLogAllRejections = false;
function __zippOnPromiseRejection(kind, promise, reason) {
    var ev = new __NativePromiseRejectionEvent(kind, {
        promise: promise,
        reason: reason,
        cancelable: kind === "unhandledrejection"
    });
    try { window.dispatchEvent(ev); } catch (e) {}
    if (kind === "unhandledrejection" && (!ev.defaultPrevented || __zippLogAllRejections)) {
        var msg = (reason && typeof reason === "object" && reason.stack)
            ? String(reason.stack)
            : String(reason);
        env.log("error", "Uncaught (in promise) " + msg);
    }
}

// Tag compiled WebAssembly.Modules with a host blob URL so `worker.postMessage`
// can structured-clone compiled Wasm modules across Worker threads.
if (typeof WebAssembly === "object" && typeof WebAssembly.compile === "function") {
    var __origWasmCompile = WebAssembly.compile;
    var __origWasmCompileStreaming = WebAssembly.compileStreaming;
    var __storeWasmBytes = function (src) {
        try {
            var u8 = src instanceof Uint8Array ? src : (src instanceof ArrayBuffer ? new Uint8Array(src) : (ArrayBuffer.isView(src) ? new Uint8Array(src.buffer, src.byteOffset, src.byteLength) : null));
            if (!u8 || !u8.byteLength) return "";
            if (__zippHostBytes.length < u8.byteLength) {
                __zippHostBytes = new Uint8Array(Math.max(u8.byteLength, __zippHostBytes.length * 2));
            }
            __zippHostBytes.set(u8, 0);
            return __zippHostCall("blob_create", String(u8.byteLength), "application/wasm", String((loc && loc.origin) || "null"));
        } catch (e) { return ""; }
    };
    WebAssembly.compile = function (bytes) {
        var url = __storeWasmBytes(bytes);
        return __origWasmCompile.call(WebAssembly, bytes).then(function (mod) {
            if (url) { try { Object.defineProperty(mod, "__zippWasmBlobUrl", { value: url, configurable: true }); } catch (e) {} }
            return mod;
        });
    };
    if (typeof __origWasmCompileStreaming === "function") {
        WebAssembly.compileStreaming = function (source) {
            return Promise.resolve(source).then(function (resp) {
                return resp.arrayBuffer().then(function (ab) { return WebAssembly.compile(ab); });
            });
        };
    }
}

// Keep `window`'s API surface as configurable own properties on `globalThis`
// (installed by the `window -> g` copy above) instead of non-configurable
// top-level `var` declarations so polyfills like `web-animations-next-lite`,
// ShadyCSS, and Zone.js can cleanly `Object.defineProperty(window, "getComputedStyle", ...)`.
// The viewport is now this size (the host calls it: a new screen mode, a
// resized window): what the page reads of it, and a `resize` event.
function __zippViewportResized(w, h) {
    if (window.innerWidth === w && window.innerHeight === h) return;
    __zippLocalLayoutEpoch++;
    window.innerWidth = window.outerWidth = w;
    window.innerHeight = window.outerHeight = h;
    var s = window.screen;
    s.width = s.availWidth = w;
    s.height = s.availHeight = h;
    if (s.orientation) {
        s.orientation.type = h >= w ? "portrait-primary" : "landscape-primary";
    }
    var ev = new Event("resize");
    try { window.dispatchEvent(ev); } catch (e) {}
    if (typeof __zippNotifyMediaQueries === "function") { try { __zippNotifyMediaQueries(); } catch (e) {} }
    if (typeof __zippOnLayoutUpdated === "function") { try { __zippOnLayoutUpdated(); } catch (e) {} }
}
// The viewport scrolled to `(sx, sy)` (mouse wheel, keyboard, fragment jump,
// scrollbar): update `window.scrollX/Y` and `documentElement.scrollLeft/Top`,
// re-evaluate every `IntersectionObserver` against the new viewport rects, and
// dispatch a bubbling `scroll` event on `document` (reaching `window` too).
function __zippViewportScrolled(sx, sy) {
    __zippLocalLayoutEpoch++;
    sx = Number(sx) || 0;
    sy = Number(sy) || 0;
    window.scrollX = window.pageXOffset = sx;
    window.scrollY = window.pageYOffset = sy;
    if (doc.documentElement) {
        doc.documentElement._scrollLeft = sx;
        doc.documentElement._scrollTop = sy;
    }
    // Scrolling never changes element box sizes: skip `ResizeObserver` host
    // queries and evaluate only `IntersectionObserver` when observers exist.
    if (__intersectionObservers.length && typeof __zippDeliverIntersectionUpdates === "function") {
        try { __zippDeliverIntersectionUpdates(); } catch (e) {}
    }
    var ev = new Event("scroll", { bubbles: true, cancelable: false });
    try { doc.dispatchEvent(ev); } catch (e) {}
}
var __zippDesktopUA = navigator.userAgent;
var __zippDesktopPlatform = navigator.platform;
var __zippCustomUA = null;
var __zippCustomPlatform = null;
var __zippCustomVendor = null;
var __zippMobileUA = "Mozilla/5.0 (Linux; Android 16; Pixel 9a) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 Zipp/1.0";
function __zippSetUserAgent(ua, platform, vendor) {
    if (!ua) return;
    __zippCustomUA = String(ua);
    navigator.userAgent = __zippCustomUA;
    navigator.appVersion = __zippCustomUA.indexOf("Mozilla/") === 0 ? __zippCustomUA.slice(8) : __zippCustomUA;
    if (typeof platform === "string" && platform) {
        __zippCustomPlatform = platform;
        navigator.platform = platform;
    }
    if (typeof vendor === "string") {
        __zippCustomVendor = vendor;
        navigator.vendor = vendor;
    }
}
function __zippSetMobileMode(on) {
    navigator.maxTouchPoints = on ? 5 : 0;
    if (window.screen && window.screen.orientation) {
        window.screen.orientation.type = on ? "portrait-primary" : "landscape-primary";
    }
    if (on) {
        if (!("ontouchstart" in window)) window.ontouchstart = null;
        if (!__zippCustomUA) {
            navigator.userAgent = __zippMobileUA;
            navigator.platform = "Linux armv8l";
        }
    } else {
        try { delete window.ontouchstart; } catch (e) {}
        if (__zippCustomUA) {
            navigator.userAgent = __zippCustomUA;
            if (__zippCustomPlatform) navigator.platform = __zippCustomPlatform;
            if (__zippCustomVendor !== null) navigator.vendor = __zippCustomVendor;
        } else {
            navigator.userAgent = __zippDesktopUA === __zippMobileUA
                ? "Mozilla/5.0 (Windows NT " + "10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Zipp/1.0"
                : __zippDesktopUA;
            navigator.platform = __zippDesktopPlatform === "Linux armv8l" ? "Win32" : __zippDesktopPlatform;
        }
    }
}
// NOTE: Do NOT define setImmediate - it causes infinite recursion in React's scheduler.
// React will fall through to MessageChannel which has proper queue-draining.

// Intercept errors that React catches internally
var _origConsoleError = console.error;
var __reactErrors = [];
console.error = function(a,b,c,d) {
    var msg = "" + (a!==undefined?a:"") + (b!==undefined?" "+b:"") + (c!==undefined?" "+c:"") + (d!==undefined?" "+d:"");
    __reactErrors.push(msg);
    _origConsoleError(a,b,c,d);
};

// Global extraction
var __fl_doc_ref = doc;
// The style object's declarations as CSS text. React writes inline styles
// through the object (`el.style.width = …`, and `setProperty` for `--custom`
// properties), never through the attribute, so leaving this out of the
// serialised HTML silently dropped every inline style a component set — the
// project cards' `--project-accent` colour among them.
var __kebabCache = Object.create(null);
function __styleText(style) {
    var t = "";
    if (!style) return t;
    var imp = style._imp;
    for (var p in style) {
        if (typeof style[p] !== "string" || style[p] === "" || p === "cssText" || p.charCodeAt(0) === 95) continue;
        var prop = __kebabCache[p];
        if (prop === undefined) {
            prop = p === "cssFloat" ? "float" : (p.charCodeAt(0) === 45 && p.charCodeAt(1) === 45 ? p : p.replace(/[A-Z]/g, function (m) { return "-" + m.toLowerCase(); }));
            __kebabCache[p] = prop;
        }
        t += prop + ":" + style[p] + (imp && imp[p] ? " !important" : "") + ";";
    }
    return t;
}
function __elementStyleAttr(node) {
    if (!node) return "";
    if (node._style) {
        var obj = __styleText(node._style);
        if (obj) return obj;
    }
    return node._attributes && node._attributes.style ? String(node._attributes.style) : "";
}

var __svgTagCase = {
    lineargradient:"linearGradient", radialgradient:"radialGradient", clippath:"clipPath",
    textpath:"textPath", foreignobject:"foreignObject", fegaussianblur:"feGaussianBlur",
    feoffset:"feOffset", feblend:"feBlend", fecolormatrix:"feColorMatrix",
    fecomponenttransfer:"feComponentTransfer", fecomposite:"feComposite",
    fedropshadow:"feDropShadow", feflood:"feFlood", femerge:"feMerge",
    femergenode:"feMergeNode", femorphology:"feMorphology", feturbulence:"feTurbulence",
    fedisplacementmap:"feDisplacementMap", feconvolvematrix:"feConvolveMatrix",
    fediffuselighting:"feDiffuseLighting", fespecularlighting:"feSpecularLighting",
    fepointlight:"fePointLight", fespotlight:"feSpotLight", fedistantlight:"feDistantLight",
    feimage:"feImage", fetile:"feTile"
};
var __svgAttrCase = {
    viewbox:"viewBox", preserveaspectratio:"preserveAspectRatio",
    gradientunits:"gradientUnits", gradienttransform:"gradientTransform",
    patternunits:"patternUnits", patterntransform:"patternTransform",
    patterncontentunits:"patternContentUnits", clippathunits:"clipPathUnits",
    maskunits:"maskUnits", maskcontentunits:"maskContentUnits",
    filterunits:"filterUnits", primitiveunits:"primitiveUnits",
    spreadmethod:"spreadMethod", stddeviation:"stdDeviation",
    markerwidth:"markerWidth", markerheight:"markerHeight",
    markerunits:"markerUnits", refx:"refX", refy:"refY",
    textlength:"textLength", lengthadjust:"lengthAdjust", startoffset:"startOffset",
    basefrequency:"baseFrequency", numoctaves:"numOctaves",
    tablevalues:"tableValues", pathlength:"pathLength"
};
var __htmlVoidSet = {
    area:1, base:1, br:1, col:1, embed:1, hr:1, img:1, input:1,
    link:1, meta:1, param:1, source:1, track:1, wbr:1
};
function __serializeSvgChild(cn, inForeign) {
    if(!cn) return "";
    if(cn.nodeType===3) return cn._html ? (cn.data||"") : __eh(cn.data||"");
    if(cn.nodeType!==1) return "";
    var raw=(cn.localName||cn.tagName||"").toLowerCase();
    var ct=inForeign ? raw : (__svgTagCase[raw]||raw);
    var ca="";
    if(cn.id) ca+=" id=\""+__ea(cn.id)+"\"";
    if(cn.className) ca+=" class=\""+__ea(cn.className)+"\"";
    if (cn._attributes) {
        for(var ak in cn._attributes) {
            if(!ak || ak.charAt(0)===":") continue;
            var al=ak.toLowerCase();
            if(al==="id"||al==="class"||al==="style") continue;
            var mapped=inForeign ? ak : (__svgAttrCase[al]||ak);
            ca+=" "+mapped+"=\""+__ea(cn._attributes[ak])+"\"";
        }
    }
    var cst=__elementStyleAttr(cn);
    if(cst!==""&&cst!==";") ca+=" style=\""+__ea(cst)+"\"";
    // HTML integration points inside SVG (<foreignObject>, <desc>, <title>)
    // re-enter HTML insertion mode in HTML5 parsers: non-void HTML tags like
    // <div> MUST NOT be emitted self-closing (<div/>), or html5ever leaves
    // them open and swallows the closing </foreignObject></svg> and the rest
    // of the page.
    var isIntegration = !inForeign && (raw==="foreignobject" || raw==="desc" || raw==="title");
    var childForeign = isIntegration ? true : (raw==="svg" ? false : !!inForeign);
    var inner="";
    for(var i=0;i<cn.childNodes.length;i++) inner+=__serializeSvgChild(cn.childNodes[i], childForeign);
    if (inner==="") {
        if (isIntegration || (inForeign && !__htmlVoidSet[raw])) {
            return "<"+ct+ca+"></"+ct+">";
        }
        return "<"+ct+ca+"/>";
    }
    return "<"+ct+ca+">"+inner+"</"+ct+">";
}

// Scope CSS rules inside a ShadowRoot to `[data-zsr="<id>"]` (or a shared
// `[data-zss~="sK"]` token) so styles match `:host`, `:host(...)`,
// `:host-context(...)`, `::slotted(...)`, `::part(...)`, `:root`, `html`,
// `body`, and shadow descendants without leaking out onto the embedding page.
function __findMatchingParen(str, openIdx) {
    var depth = 0, q = "";
    for (var i = openIdx; i < str.length; i++) {
        var ch = str.charAt(i);
        if (q) { if (ch === "\\" && i + 1 < str.length) i++; else if (ch === q) q = ""; continue; }
        if (ch === '"' || ch === "'") { q = ch; continue; }
        if (ch === "(") depth++;
        else if (ch === ")") { depth--; if (depth === 0) return i; }
    }
    return -1;
}
function __isSimpleHostArg(inner) {
    if (!inner || !/^[.#:[]/.test(inner)) return false;
    var depth = 0, sq = 0, q = "";
    for (var i = 0; i < inner.length; i++) {
        var ch = inner.charAt(i);
        if (q) { if (ch === "\\" && i + 1 < inner.length) i++; else if (ch === q) q = ""; continue; }
        if (ch === '"' || ch === "'") { q = ch; continue; }
        if (ch === "(") depth++;
        else if (ch === ")" && depth > 0) depth--;
        else if (ch === "[") sq++;
        else if (ch === "]" && sq > 0) sq--;
        else if (depth === 0 && sq === 0 && /[\s,+~>]/.test(ch)) return false;
    }
    return true;
}
function __rewriteShadowPseudos(sel) {
    if (!sel || sel.indexOf("::") < 0) return sel;
    var out = "", i = 0, n = sel.length, q = "";
    while (i < n) {
        var ch = sel.charAt(i);
        if (q) {
            out += ch;
            if (ch === "\\" && i + 1 < n) out += sel.charAt(++i);
            else if (ch === q) q = "";
            i++;
            continue;
        }
        if (ch === '"' || ch === "'") { q = ch; out += ch; i++; continue; }
        if (ch === ":" && sel.charAt(i + 1) === ":") {
            var low = sel.slice(i, i + 10).toLowerCase();
            if (low === "::slotted(") {
                var end = __findMatchingParen(sel, i + 9);
                if (end > i + 9) {
                    var inner = sel.slice(i + 10, end).trim();
                    var prev = out.length ? out.charAt(out.length - 1) : "";
                    var needsSlot = !out || /[\s>+~,(]/.test(prev);
                    var target = (!inner || inner === "*") ? "*" : (":is(" + inner + ")");
                    out += (needsSlot ? "slot > " : " > ") + target;
                    i = end + 1;
                    continue;
                }
            } else if (low.slice(0, 7) === "::part(") {
                var end2 = __findMatchingParen(sel, i + 6);
                if (end2 > i + 6) {
                    var pRaw = sel.slice(i + 7, end2).trim();
                    var toks = pRaw ? pRaw.split(/\s+/) : [];
                    var pSel = "";
                    for (var pi = 0; pi < toks.length; pi++) {
                        if (toks[pi]) pSel += '[part~="' + toks[pi].replace(/\\/g, "\\\\").replace(/"/g, '\\"') + '"]';
                    }
                    if (pSel) {
                        var prev2 = out.length ? out.charAt(out.length - 1) : "";
                        var needsSpace = out.length > 0 && !/[\s>+~,(]/.test(prev2);
                        out += (needsSpace ? " " : "") + pSel;
                    }
                    i = end2 + 1;
                    continue;
                }
            }
        }
        out += ch;
        i++;
    }
    return out;
}
function __replaceMidHost(sel, scope) {
    var out = "", i = 0, n = sel.length, q = "", sq = 0, replaced = false;
    while (i < n) {
        var ch = sel.charAt(i);
        if (q) {
            out += ch;
            if (ch === "\\" && i + 1 < n) out += sel.charAt(++i);
            else if (ch === q) q = "";
            i++;
            continue;
        }
        if (ch === '"' || ch === "'") { q = ch; out += ch; i++; continue; }
        if (ch === "[") { sq++; out += ch; i++; continue; }
        if (ch === "]" && sq > 0) { sq--; out += ch; i++; continue; }
        if (sq === 0 && ch === ":" && sel.slice(i, i + 5).toLowerCase() === ":host") {
            var low14 = sel.slice(i, i + 14).toLowerCase();
            if (low14 === ":host-context(") {
                var ce = __findMatchingParen(sel, i + 13);
                if (ce > i + 13) {
                    var ctx = sel.slice(i + 14, ce).trim();
                    out += ":is(" + ctx + ") " + scope;
                    i = ce + 1;
                    replaced = true;
                    continue;
                }
            } else if (sel.charAt(i + 5) === "(") {
                var he = __findMatchingParen(sel, i + 5);
                if (he > i + 5) {
                    var hi = sel.slice(i + 6, he).trim();
                    out += __isSimpleHostArg(hi) ? (scope + hi) : (scope + ":is(" + hi + ")");
                    i = he + 1;
                    replaced = true;
                    continue;
                }
            } else {
                var nxt = sel.charAt(i + 5);
                if (!nxt || !/[a-zA-Z0-9_-]/.test(nxt)) {
                    out += scope;
                    i += 5;
                    replaced = true;
                    continue;
                }
            }
        }
        out += ch;
        i++;
    }
    return replaced ? out : null;
}
function __scopeShadowSelector(sel, scope) {
    sel = sel.trim();
    if (!sel) return sel;
    if (!scope) return __rewriteShadowPseudos(sel);
    if (sel.slice(0, 14).toLowerCase() === ":host-context(") {
        var cend = __findMatchingParen(sel, 13);
        if (cend > 13) {
            var ctx = sel.slice(14, cend).trim();
            var crest = sel.slice(cend + 1);
            var b1 = __rewriteShadowPseudos(":is(" + ctx + ") " + scope + crest);
            var b2 = __rewriteShadowPseudos(scope + ":is(" + ctx + ")" + crest);
            return b1 + "," + b2;
        }
    }
    if (sel.slice(0, 6).toLowerCase() === ":host(") {
        var end = __findMatchingParen(sel, 5);
        if (end > 5) {
            var inner = sel.slice(6, end).trim();
            var rest = sel.slice(end + 1);
            var hostSel = __isSimpleHostArg(inner) ? (scope + inner) : (scope + ":is(" + inner + ")");
            return __rewriteShadowPseudos(hostSel + rest);
        }
    }
    if (/^:host(?=$|[\s.:[#>,+~])/i.test(sel)) {
        return __rewriteShadowPseudos(sel.replace(/^:host/i, scope));
    }
    if (sel === ":root" || sel === "html" || sel === "body") return scope;
    if (/^(?:html|body|:root)(?=[\s.:[#>,+~])/.test(sel)) {
        return __rewriteShadowPseudos(sel.replace(/^(?:html|body|:root)/, scope));
    }
    if (sel.toLowerCase().indexOf(":host") >= 0) {
        var mid = __replaceMidHost(sel, scope);
        if (mid !== null) return __rewriteShadowPseudos(mid);
    }
    return scope + " " + __rewriteShadowPseudos(sel);
}
function __splitTopLevelCommas(str) {
    var parts = [], cur = "", depth = 0, sq = 0, q = "";
    for (var i = 0; i < str.length; i++) {
        var ch = str.charAt(i);
        if (q) { cur += ch; if (ch === "\\" && i + 1 < str.length) cur += str.charAt(++i); else if (ch === q) q = ""; continue; }
        if (ch === '"' || ch === "'") { q = ch; cur += ch; continue; }
        if (ch === "(") depth++; else if (ch === ")" && depth > 0) depth--;
        else if (ch === "[") sq++; else if (ch === "]" && sq > 0) sq--;
        else if (ch === "," && depth === 0 && sq === 0) { parts.push(cur); cur = ""; continue; }
        cur += ch;
    }
    if (cur.trim()) parts.push(cur);
    return parts;
}
function __rewriteNestedRuleBody(body, scope) {
    var low = body.toLowerCase();
    if (body.indexOf("{") < 0 || (low.indexOf("::part(") < 0 && low.indexOf("::slotted(") < 0 && low.indexOf(":host") < 0)) {
        return body;
    }
    var out = "", i = 0, n = body.length;
    while (i < n) {
        if (/\s/.test(body.charAt(i))) { out += body.charAt(i++); continue; }
        if (body.charAt(i) === "/" && body.charAt(i + 1) === "*") {
            var ce = body.indexOf("*/", i + 2);
            if (ce < 0) break;
            i = ce + 2;
            continue;
        }
        var start = i, q = "", paren = 0;
        while (i < n) {
            var c = body.charAt(i);
            if (q) { if (c === "\\" && i + 1 < n) i++; else if (c === q) q = ""; i++; continue; }
            if (c === "/" && body.charAt(i + 1) === "*") { var ce2 = body.indexOf("*/", i + 2); i = ce2 < 0 ? n : ce2 + 2; continue; }
            if (c === '"' || c === "'") { q = c; i++; continue; }
            if (c === "(") paren++; else if (c === ")" && paren > 0) paren--;
            if (paren === 0 && (c === "{" || c === ";")) break;
            i++;
        }
        var prelude = body.slice(start, i).trim();
        if (i >= n) { out += prelude; break; }
        if (body.charAt(i) === ";") { out += prelude + ";"; i++; continue; }
        var bStart = i + 1, depth = 1;
        i++;
        q = "";
        while (i < n && depth > 0) {
            var bc = body.charAt(i);
            if (q) { if (bc === "\\" && i + 1 < n) i++; else if (bc === q) q = ""; i++; continue; }
            if (bc === "/" && body.charAt(i + 1) === "*") { var ce3 = body.indexOf("*/", i + 2); i = ce3 < 0 ? n : ce3 + 2; continue; }
            if (bc === '"' || bc === "'") { q = bc; i++; continue; }
            if (bc === "{") depth++;
            else if (bc === "}") depth--;
            i++;
        }
        var inner = body.slice(bStart, i - 1);
        if (prelude.charAt(0) === "@") {
            out += prelude + "{" + __rewriteNestedRuleBody(inner, scope) + "}";
        } else {
            var sels = __splitTopLevelCommas(prelude);
            var rewritten = [];
            for (var s = 0; s < sels.length; s++) {
                var sp = sels[s].trim();
                if (scope && sp.toLowerCase().indexOf(":host") >= 0) {
                    var mid = __replaceMidHost(sp, scope);
                    if (mid !== null) sp = mid;
                }
                rewritten.push(__rewriteShadowPseudos(sp));
            }
            out += rewritten.join(",") + "{" + __rewriteNestedRuleBody(inner, scope) + "}";
        }
    }
    return out;
}
function __scopeShadowCss(css, scope) {
    if (!css) return "";
    if (!scope && css.toLowerCase().indexOf("::part(") < 0) return css;
    var out = "", i = 0, n = css.length;
    while (i < n) {
        // Preserve whitespace
        if (/\s/.test(css.charAt(i))) { out += css.charAt(i++); continue; }
        // Skip comments
        if (css.charAt(i) === "/" && css.charAt(i + 1) === "*") {
            var ce = css.indexOf("*/", i + 2);
            if (ce < 0) break;
            i = ce + 2;
            continue;
        }
        // Read prelude up to `{` or `;`
        var start = i, q = "", paren = 0;
        while (i < n) {
            var c = css.charAt(i);
            if (q) { if (c === "\\" && i + 1 < n) i++; else if (c === q) q = ""; i++; continue; }
            if (c === "/" && css.charAt(i + 1) === "*") { var ce2 = css.indexOf("*/", i + 2); i = ce2 < 0 ? n : ce2 + 2; continue; }
            if (c === '"' || c === "'") { q = c; i++; continue; }
            if (c === "(") paren++; else if (c === ")" && paren > 0) paren--;
            if (paren === 0 && (c === "{" || c === ";")) break;
            i++;
        }
        var prelude = css.slice(start, i).trim();
        if (i >= n) { out += prelude; break; }
        if (css.charAt(i) === ";") { out += prelude + ";"; i++; continue; }
        // Find matching `}` for block
        var bStart = i + 1, depth = 1;
        i++;
        q = "";
        while (i < n && depth > 0) {
            var bc = css.charAt(i);
            if (q) { if (bc === "\\" && i + 1 < n) i++; else if (bc === q) q = ""; i++; continue; }
            if (bc === "/" && css.charAt(i + 1) === "*") { var ce3 = css.indexOf("*/", i + 2); i = ce3 < 0 ? n : ce3 + 2; continue; }
            if (bc === '"' || bc === "'") { q = bc; i++; continue; }
            if (bc === "{") depth++;
            else if (bc === "}") depth--;
            i++;
        }
        var inner = css.slice(bStart, i - 1);
        if (prelude.charAt(0) === "@") {
            var at = prelude.toLowerCase();
            if (/^@(?:media|supports|layer|container|document)\b/.test(at)) {
                out += prelude + "{" + __scopeShadowCss(inner, scope) + "}";
            } else {
                out += prelude + "{" + inner + "}";
            }
        } else {
            var sels = __splitTopLevelCommas(prelude);
            var scoped = [];
            for (var s = 0; s < sels.length; s++) scoped.push(__scopeShadowSelector(sels[s], scope));
            out += scoped.join(",") + "{" + __rewriteNestedRuleBody(inner, scope) + "}";
        }
    }
    return out;
}

// Shadow DOM stylesheet deduplication registry. Identical shadow stylesheets
// across multiple custom-element instances (e.g. 50+ FAST/Fluent cards) are
// scoped once to `[data-zss~="sK"]` and emitted in a single `<style data-zipp-zss="1">`
// block in DFS pre-order so Stylo parses each unique sheet once instead of
// hundreds of times, while preserving exact cascade order and live patching.
var __zssIdByText = Object.create(null);
var __zssScopedById = Object.create(null);
var __zssNextId = 0;
var __zssEmittedRank = null;
function __zssGetId(txt) {
    if (!txt || !txt.trim()) return "";
    var id = __zssIdByText[txt];
    if (id === undefined) {
        id = "s" + (__zssNextId++);
        __zssIdByText[txt] = id;
    }
    return id;
}
function __zssGetScoped(id, txt) {
    var cached = __zssScopedById[id];
    if (cached === undefined) {
        cached = __scopeShadowCss(txt, '[data-zss~="' + id + '"]');
        __zssScopedById[id] = cached;
    }
    return cached;
}
function __sheetZssId(sheet) {
    if (!sheet) return "";
    if (sheet._zssId !== null && sheet._zssId !== undefined) return sheet._zssId;
    var txt = sheet._text || "";
    sheet._zssId = __zssGetId(txt);
    return sheet._zssId;
}
function __styleNodeCss(node) {
    if (node._sheet && node._sheet._dirty) return node._sheet._text || "";
    var t = "", kids = node._childNodes;
    for (var i = 0; i < kids.length; i++) {
        if (kids[i].nodeType === 3) t += kids[i].data || "";
    }
    return t;
}
function __styleNodeZssId(node) {
    var gen = (node._mutGen || 0) + ":" + (node._sheet && node._sheet._dirty ? __cssSheetMutGen : 0);
    if (node._zssCacheGen === gen) return node._zssCacheId;
    var txt = __styleNodeCss(node);
    var id = __zssGetId(txt);
    node._zssCacheGen = gen;
    node._zssCacheId = id;
    return id;
}
function __canHoistStyleNode(node) {
    if (!node || node.nodeType !== 1 || __tagOf(node) !== "style") return false;
    var a = node._attributes;
    if (a && (a.media || a.disabled !== undefined)) return false;
    if (node.disabled) return false;
    return true;
}
function __hostZssPlan(node) {
    var sr = node._shadowRoot;
    if (!sr || !__zssEmittedRank) return null;
    var sheets = sr.adoptedStyleSheets;
    var sLen = sheets ? sheets.length : 0;
    var lastRank = -1, inlineFrom = sLen, switchedInline = false;
    var tokens = [], hoistedStyles = null, sig = "";
    for (var si = 0; si < sLen; si++) {
        var sh = sheets[si];
        var sid = __sheetZssId(sh);
        if (!sid) continue;
        var rank = __zssEmittedRank[sid];
        if (!switchedInline && rank !== undefined && rank >= lastRank) {
            if (!tokens.length || tokens[tokens.length - 1] !== sid) tokens.push(sid);
            lastRank = rank;
            sig += "H" + sid + ",";
        } else {
            if (!switchedInline) { switchedInline = true; inlineFrom = si; }
            sig += "I" + sid + ",";
        }
    }
    var srKids = sr._childNodes;
    for (var ki = 0; ki < srKids.length; ki++) {
        var kc = srKids[ki];
        if (kc.nodeType !== 1 || __tagOf(kc) !== "style") continue;
        if (!__canHoistStyleNode(kc)) {
            switchedInline = true;
            sig += "S" + kc.__zid + ":I,";
            continue;
        }
        var ksid = __styleNodeZssId(kc);
        if (!ksid) continue;
        var krank = __zssEmittedRank[ksid];
        if (!switchedInline && krank !== undefined && krank >= lastRank) {
            if (!tokens.length || tokens[tokens.length - 1] !== ksid) tokens.push(ksid);
            lastRank = krank;
            if (!hoistedStyles) hoistedStyles = Object.create(null);
            hoistedStyles[kc.__zid] = true;
            sig += "S" + kc.__zid + ":H" + ksid + ",";
        } else {
            switchedInline = true;
            sig += "S" + kc.__zid + ":I" + ksid + ",";
        }
    }
    return { zss: tokens.join(" "), inlineAdoptedFrom: inlineFrom, hoistedStyles: hoistedStyles, sig: sig };
}
function __collectZss(root) {
    __zssEmittedRank = Object.create(null);
    var textById = Object.create(null);
    var discOrder = [];
    var discIdx = Object.create(null);
    var adj = Object.create(null);
    var inDeg = Object.create(null);
    var edgeSeen = Object.create(null);
    function ensureNode(id, txt) {
        if (!id) return;
        if (discIdx[id] === undefined) {
            discIdx[id] = discOrder.length;
            discOrder.push(id);
            textById[id] = txt;
            adj[id] = [];
            inDeg[id] = 0;
        }
    }
    function addEdge(u, v) {
        if (!u || !v || u === v) return;
        var key = u + "\u0001" + v;
        if (edgeSeen[key]) return;
        edgeSeen[key] = true;
        adj[u].push(v);
        inDeg[v] = (inDeg[v] || 0) + 1;
    }
    function walk(node, slotCtx) {
        if (!node || node.nodeType !== 1) return;
        var tag = __tagOf(node);
        if (tag === "svg" || tag === "template") return;
        if (node._shadowRoot) {
            var sr = node._shadowRoot;
            var prevId = "";
            var sheets = sr.adoptedStyleSheets;
            if (sheets && sheets.length) {
                for (var si = 0; si < sheets.length; si++) {
                    var sid = __sheetZssId(sheets[si]);
                    if (sid) {
                        ensureNode(sid, sheets[si]._text || "");
                        if (prevId && prevId !== sid) addEdge(prevId, sid);
                        prevId = sid;
                    }
                }
            }
            var srKids = sr._childNodes;
            for (var ki = 0; ki < srKids.length; ki++) {
                var kc = srKids[ki];
                if (__canHoistStyleNode(kc)) {
                    var ksid = __styleNodeZssId(kc);
                    if (ksid) {
                        ensureNode(ksid, __styleNodeCss(kc));
                        if (prevId && prevId !== ksid) addEdge(prevId, ksid);
                        prevId = ksid;
                    }
                }
            }
            var nextCtx = { host: node, scope: sr.__zid, prev: slotCtx };
            for (var ci = 0; ci < srKids.length; ci++) walk(srKids[ci], nextCtx);
            return;
        }
        if (tag === "slot" && slotCtx && slotCtx.host) {
            var assigned = __slotAssignedNodes(node, slotCtx.host);
            if (assigned.length) {
                for (var ai = 0; ai < assigned.length; ai++) walk(assigned[ai], slotCtx.prev);
                return;
            }
        }
        var kids = node._childNodes;
        for (var i = 0; i < kids.length; i++) walk(kids[i], slotCtx);
    }
    walk(root, null);
    if (!discOrder.length) return "";
    // Kahn's topological sort over within-host sheet ordering edges, breaking
    // ties by DFS discovery order so outer components precede inner ones while
    // every host's sheets remain monotonically ordered and dedup cleanly.
    var emitted = Object.create(null);
    var parts = [];
    var remaining = discOrder.length;
    while (remaining > 0) {
        var pick = "";
        for (var di = 0; di < discOrder.length; di++) {
            var cand = discOrder[di];
            if (!emitted[cand] && inDeg[cand] === 0) { pick = cand; break; }
        }
        if (!pick) {
            // Break any cycle deterministically by earliest DFS discovery order.
            for (var ci2 = 0; ci2 < discOrder.length; ci2++) {
                var cand2 = discOrder[ci2];
                if (!emitted[cand2]) { pick = cand2; break; }
            }
        }
        emitted[pick] = true;
        __zssEmittedRank[pick] = parts.length;
        parts.push(__zssGetScoped(pick, textById[pick]));
        remaining--;
        var outs = adj[pick];
        for (var oi = 0; oi < outs.length; oi++) {
            var nxt = outs[oi];
            if (inDeg[nxt] > 0) inDeg[nxt]--;
        }
    }
    return '<style data-zipp-zss="1">' + parts.join("\n") + "</style>";
}

function __slotAssignedNodes(slotEl, slotHost) {
    if (!slotHost || !slotHost._childNodes || !slotHost._childNodes.length) return [];
    var slotName = (slotEl.getAttribute && slotEl.getAttribute("name")) || "";
    var out = [];
    for (var i = 0; i < slotHost._childNodes.length; i++) {
        var c = slotHost._childNodes[i];
        if (c.nodeType !== 1 && c.nodeType !== 3) continue;
        var target = c.nodeType === 1 ? (c.getAttribute("slot") || "") : "";
        if (target === slotName) out.push(c);
    }
    return out;
}

function __renderChildren(node, slotHost) {
    if (!node) return [];
    if (node._shadowRoot) return node._shadowRoot.childNodes;
    if (node.nodeType === 1 && node.localName === "template") return [];
    if (slotHost && node.nodeType === 1 && node.localName === "slot") {
        var assigned = __slotAssignedNodes(node, slotHost);
        if (assigned.length) return assigned;
    }
    return node.childNodes;
}

var __SVG_SKIP_TAGS = { path:1,line:1,circle:1,polyline:1,polygon:1,rect:1,ellipse:1,g:1,defs:1,clippath:1,use:1,lineargradient:1,radialgradient:1,stop:1,tspan:1,marker:1,mask:1,pattern:1,filter:1,fegaussianblur:1,feoffset:1,feblend:1 };
var __VOID_HTML_TAGS = { area:1,base:1,br:1,col:1,embed:1,hr:1,img:1,input:1,link:1,meta:1,param:1,source:1,track:1,wbr:1 };
function __serializeNode(node, scopeId, slotHost, outerScopeId, remember) {
    var ctx = null;
    if (scopeId || slotHost) {
        var prev = outerScopeId ? { host: null, scope: outerScopeId, prev: null } : null;
        ctx = { host: slotHost || null, scope: scopeId || 0, prev: prev };
    }
    return __serializeNodeImpl(node, ctx, !!remember, false, 0, false, "");
}
function __serializeNodeImpl(node, slotCtx, remember, useZss, ancFlags, isHoistedStyle, bodyPrefix) {
    var scopeId = slotCtx ? slotCtx.scope : 0;
    var slotHost = slotCtx ? slotCtx.host : null;
    if(node.nodeType===3) {
        // Markup set through innerHTML goes out as markup. Otherwise <style>
        // and <script> are raw text, where escaping would turn `a > b` into
        // `a &gt; b`; everywhere else unescaped text re-parses as markup.
        if(node._html) return node.data||"";
        var ptag=node._parentNode&&node._parentNode.tagName?node._parentNode.tagName.toLowerCase():"";
        if(ptag==="style") {
            var cssRaw = node.data || "";
            return scopeId ? __scopeShadowCss(cssRaw, "[data-zsr=\""+scopeId+"\"]") : __scopeShadowCss(cssRaw, null);
        }
        return ptag==="script"?(node.data||""):__eh(node.data||"");
    }
    if(node.nodeType===8) return "";
    if(node.nodeType!==1) {
        var h="", ckids=node._childNodes;
        for(var i=0;i<ckids.length;i++) h+=__serializeNodeImpl(ckids[i], slotCtx, remember, useZss, ancFlags, false, "");
        return h;
    }
    var tag=(node.tagName||node.nodeName||"div").toLowerCase();
    var attrs = node._attributes;
    var st=__elementStyleAttr(node);
    // Serialize SVG elements recursively (including <text>, <g>, <defs>,
    // gradients, and clip paths) with proper XML camelCase tag/attribute names
    // for Rust-side usvg rendering. Preserve responsive `width="100%"` +
    // `viewBox` aspect ratios instead of forcing a 24px height.
    if(tag==="svg") {
        __keepNode(node);
        var rawW=node.getAttribute("width");
        var rawH=node.getAttribute("height");
        var vb=node.getAttribute("viewBox")||node.getAttribute("viewbox");
        var vbW=null, vbH=null;
        if(vb) {
            var vbp=String(vb).trim().split(/[\s,]+/);
            if(vbp.length===4) { vbW=vbp[2]; vbH=vbp[3]; }
        }
        var isPctW=rawW!==null&&String(rawW).indexOf("%")>=0;
        var isPctH=rawH!==null&&String(rawH).indexOf("%")>=0;
        // Concrete XML dimensions for usvg (using viewBox when width/height is
        // absent or percentage so usvg keeps the true aspect ratio).
        var xmlW=(rawW&&!isPctW)?rawW:(vbW||"24");
        var xmlH=(rawH&&!isPctH)?rawH:(vbH||"24");
        if(!vb) vb="0 0 "+xmlW+" "+xmlH;
        var svgChildren="", svgKids=node._childNodes;
        for(var i=0;i<svgKids.length;i++) svgChildren+=__serializeSvgChild(svgKids[i], false);
        var svgAttrs="";
        if(node._domId) svgAttrs+=" id=\""+__ea(node._domId)+"\"";
        if(node._className) svgAttrs+=" class=\""+__ea(node._className)+"\"";
        svgAttrs+=" xmlns=\"http://www.w3.org/2000/svg\"";
        svgAttrs+=" width=\""+__ea(xmlW)+"\" height=\""+__ea(xmlH)+"\" viewBox=\""+__ea(vb)+"\"";
        var hasFill=false;
        if(attrs) {
            for(var ak in attrs) {
                if(!ak || ak.charAt(0)===":") continue;
                var al=ak.toLowerCase();
                if(al==="id"||al==="class"||al==="style"||al==="xmlns"||al==="width"||al==="height"||al==="viewbox") continue;
                if(al==="fill") hasFill=true;
                var mapped=__svgAttrCase[al]||ak;
                svgAttrs+=" "+mapped+"=\""+__ea(attrs[ak])+"\"";
            }
        }
        if(!hasFill&&node.getAttribute("stroke")!==null) svgAttrs+=" fill=\"none\"";
        svgAttrs+=" data-flid=\""+node.__zid+"\"";
        // Only put width/height into inline style when explicitly declared on
        // the element as HTML attributes (never clobbering CSS class sizing or
        // inventing a 24px height on a responsive `width="100%"` chart).
        var svgStylePrefix="";
        if(rawW!==null) {
            var swCss=/^\d+(\.\d+)?$/.test(String(rawW))?(rawW+"px"):String(rawW);
            svgStylePrefix+="width:"+swCss+";";
        }
        if(rawH!==null) {
            var shCss=/^\d+(\.\d+)?$/.test(String(rawH))?(rawH+"px"):String(rawH);
            svgStylePrefix+="height:"+shCss+";";
        } else if(isPctW&&vbW&&vbH) {
            svgStylePrefix+="height:auto;aspect-ratio:"+vbW+"/"+vbH+";";
        }
        var svgStyle=svgStylePrefix+(st&&st!==";"?st:"");
        if(svgStyle) svgAttrs+=" style=\""+__ea(svgStyle)+"\"";
        var svgOut = "<svg"+svgAttrs+">"+svgChildren+"</svg>";
        if (remember) { node._drawnGen = __domMutations; node._rf = svgOut; }
        return svgOut;
    }
    // Skip SVG child elements (they're serialized inline above)
    if((node.namespaceURI && node.namespaceURI.indexOf("svg")>=0) || __SVG_SKIP_TAGS[tag]) return "";
    // HTML5 Adoption Agency splits nested `<a>` inside `<a>` (and closes open
    // `<button>` on nested `<button>`) when re-parsing serialized HTML, breaking
    // child CSS selectors and card layouts. Flatten nested interactive tags to
    // `<span>` while keeping their attributes and `data-flid` intact.
    var nestedInteractive = (tag === "a" && (ancFlags & 1)) ? 1 : ((tag === "button" && (ancFlags & 2)) ? 2 : 0);
    var emitTag = nestedInteractive ? "span" : tag;
    var r="<"+emitTag;
    var aSig = remember ? "" : null;
    if(node._domId) { var idS=String(node._domId); r+=" id=\""+__ea(idS)+"\""; if(remember) aSig+="id\u0001"+idS+"\u0002"; }
    if(node._className) { var clS=String(node._className); r+=" class=\""+__ea(clS)+"\""; if(remember) aSig+="class\u0001"+clS+"\u0002"; }
    // A field's value as script or the user left it, not the markup's: it is
    // what the rendered field shows. Before, a textarea filled by script (a
    // code editor's) rendered empty, and lost what was typed into it.
    var fieldValue=(tag==="input"||tag==="textarea")&&node._value!==undefined&&!/^file$/i.test((attrs&&attrs.type)||"");
    if(attrs){
        for(var k in attrs){
            if(k==="id"||k==="class"||k==="style") continue;
            if(k==="value"&&fieldValue&&tag==="input") continue;
            if(k==="checked"&&tag==="input"&&node._checked===false) continue;
            if(k==="selected"&&tag==="option"&&node._sel===false) continue;
            var av=String(attrs[k]);
            r+=" "+k+"=\""+__ea(av)+"\"";
            if(remember) aSig+=k+"\u0001"+av+"\u0002";
        }
    }
    if(fieldValue&&tag==="input") { var fv=String(node._value); r+=" value=\""+__ea(fv)+"\""; if(remember) aSig+="value\u0001"+fv+"\u0002"; }
    if(tag==="input"&&node._checked&&!(attrs&&Object.prototype.hasOwnProperty.call(attrs,"checked"))) { r+=" checked=\"checked\""; if(remember) aSig+="checked\u0001checked\u0002"; }
    if(tag==="option"&&node._sel===true&&!(attrs&&Object.prototype.hasOwnProperty.call(attrs,"selected"))) { r+=" selected=\"selected\""; if(remember) aSig+="selected\u0001selected\u0002"; }
    // One style attribute: the author's text, then the object's declarations,
    // which come later so a value JS changed wins.
    if(st!==""&&st!==";") { r+=" style=\""+__ea(st)+"\""; if(remember) aSig+="style\u0001"+st+"\u0002"; }
    __keepNode(node);
    var flidStr=String(node.__zid);
    r+=" data-flid=\""+flidStr+"\"";
    if(remember) aSig+="data-flid\u0001"+flidStr+"\u0002";
    var plan = null;
    if(node._shadowRoot) {
        var zsrStr=String(node._shadowRoot.__zid);
        r+=" data-zsr=\""+zsrStr+"\"";
        if(remember) aSig+="data-zsr\u0001"+zsrStr+"\u0002";
        if(useZss) {
            plan = __hostZssPlan(node);
            if(plan && plan.zss) {
                r+=" data-zss=\""+plan.zss+"\"";
                if(remember) aSig+="data-zss\u0001"+plan.zss+"\u0002";
            }
        }
    }
    if(nestedInteractive===1) { r+=" data-zipp-nested-a=\"1\""; if(remember) aSig+="data-zipp-nested-a\u00011\u0002"; }
    else if(nestedInteractive===2) { r+=" data-zipp-nested-button=\"1\""; if(remember) aSig+="data-zipp-nested-button\u00011\u0002"; }
    r+=">";
    if(bodyPrefix) r+=bodyPrefix;
    // A select shows its chosen option's label, written in as its text (followed
    // by its option children, matching original serialization).
    if(tag==="select") r+=__eh(__selectLabel(node));
    if(__VOID_HTML_TAGS[tag]) {
        if(remember) { node._drawnGen = __domMutations; node._ra = aSig; node._rk = ""; }
        return r;
    }
    // The parser drops one newline straight after <textarea>: keep a leading one.
    if(fieldValue&&tag==="textarea") {
        var taOut = r+(node._value.charAt(0)==="\n"?"\n":"")+__eh(node._value)+"</textarea>";
        if(remember) { node._drawnGen = __domMutations; node._rf = taOut; node._ra = undefined; node._rk = undefined; }
        return taOut;
    }
    var kSig = remember ? "" : null;
    var kidsToWalk, childCtx;
    var hoistedMap = null;
    if(node._shadowRoot) {
        var sr=node._shadowRoot;
        var childScope=sr.__zid;
        childCtx = { host: node, scope: childScope, prev: slotCtx };
        if(remember) kSig+="\u0004"+childScope;
        var sheets=sr.adoptedStyleSheets;
        var inlineFrom = plan ? plan.inlineAdoptedFrom : 0;
        hoistedMap = plan ? plan.hoistedStyles : null;
        if(remember) {
            if(plan) {
                kSig+="\u0008"+plan.sig;
            } else if(sheets&&sheets.length) {
                for(var ssi=0;ssi<sheets.length;ssi++) kSig+="\u0005"+__sheetZssId(sheets[ssi]);
            }
        }
        if(sheets&&sheets.length&&inlineFrom<sheets.length) {
            for(var si=inlineFrom;si<sheets.length;si++) {
                var cssText=(sheets[si]&&sheets[si]._text)||"";
                if(cssText) r+="<style>"+__scopeShadowCss(cssText, "[data-zsr=\""+childScope+"\"]")+"</style>";
            }
        }
        if(remember) {
            for(var li=0;li<node._childNodes.length;li++) {
                var lc=node._childNodes[li];
                if(lc.nodeType===1) kSig+="\u0006"+lc.__zid+"="+(lc.getAttribute("slot")||"");
                else if(lc.nodeType===3) kSig+="\u0007"+(lc.data||"");
            }
        }
        kidsToWalk=sr._childNodes;
    } else if(tag==="slot" && slotHost) {
        var assigned=__slotAssignedNodes(node, slotHost);
        if(assigned.length) {
            childCtx = slotCtx ? slotCtx.prev : null;
            kidsToWalk=assigned;
        } else {
            childCtx = slotCtx;
            kidsToWalk=node._childNodes;
        }
    } else if(tag==="template") {
        kidsToWalk=[]; childCtx = slotCtx;
    } else {
        kidsToWalk=node._childNodes; childCtx = slotCtx;
    }
    var wholeNode = tag === "style" || tag === "select";
    var childRemember = remember && !wholeNode;
    var nextAnc = ancFlags | (tag === "a" ? 1 : 0) | (tag === "button" ? 2 : 0);
    if (tag === "style" && isHoistedStyle) {
        // Hoisted into host's `data-zss` and `<style data-zipp-zss="1">`.
    } else if (tag === "style" && node._sheet && node._sheet._dirty) {
        var dirtyCss = node._sheet._text || "";
        r += scopeId ? __scopeShadowCss(dirtyCss, "[data-zsr=\""+scopeId+"\"]") : __scopeShadowCss(dirtyCss, null);
    } else {
        for(var ci=0;ci<kidsToWalk.length;ci++) {
            var kc=kidsToWalk[ci];
            if(remember && !wholeNode) {
                if(kc.nodeType===1) kSig+="\u0001"+kc.__zid;
                else if(kc.nodeType===3) kSig+=(kc._html?"\u0003":"\u0002")+(kc.data||"");
            }
            var kcHoisted = !!(hoistedMap && kc.nodeType === 1 && hoistedMap[kc.__zid]);
            r+=__serializeNodeImpl(kc, childCtx, childRemember, useZss, nextAnc, kcHoisted, "");
        }
    }
    r+="</"+emitTag+">";
    if(remember) {
        node._drawnGen = __domMutations;
        if(wholeNode) { node._rf = r; node._ra = undefined; node._rk = undefined; }
        else { node._ra = aSig; node._rk = kSig; node._rf = undefined; }
    }
    return r;
}

// Whether the page is drawn from the script's tree: once script filled
// `#root`, or once a canvas draws (its frames reach the element through the
// serialised tree's `data-flid`). Otherwise the page's own HTML is shown.
function __drawnFromScript() {
    var root = doc.getElementById("root");
    if(root && root.childNodes.length > 0) return true;
    // An app on this machine (a file: page) that changes the page its HTML
    // made -- a status line's text, a list it fills -- is drawn from the
    // script's tree from then on. Any web page whose script mutates connected
    // elements inside <body> or attaches listeners inside <body> likewise renders
    // its live DOM so interactive vanilla JS apps, media players, and dynamic
    // pages work seamlessly without breaking static server-rendered pages.
    if(__locUrl.protocol === "file:" && __domMutations !== __zippSeedMutations) return true;
    if(__bodyMutations > 0) return true;
    // A canvas drawing in the page -- not one kept off it to measure text or
    // test emoji, which many pages make and never show.
    if(typeof __zippCanvasContexts !== "undefined" && __zippCanvasContexts.some(function(c){return c.canvas && c.canvas.isConnected;})) return true;
    return false;
}

// The page as script left it, when that is what to show.
function __getRenderedHTML() {
    return __drawnFromScript() ? __renderWhole() : null;
}

// Dynamic <link rel="stylesheet"> and <style> elements currently in <head>,
// returned as JSON [["link", href], ["style", cssText], ...] so promoted fonts
// and Vite code-split route CSS reach Stylo both on initial load and after SPA
// client-side navigation.
function __getHeadVersion() { return __headVersion; }
function __getHeadExtras() {
    var out = [];
    if (doc.head) {
        var kids = doc.head.childNodes || [];
        for (var i = 0; i < kids.length; i++) {
            var c = kids[i];
            if (!c || c.nodeType !== 1) continue;
            if (c.tagName === "LINK") {
                var rel = (c.getAttribute("rel") || "").toLowerCase();
                if (rel.split(/\s+/).indexOf("stylesheet") >= 0) {
                    var href = c.getAttribute("href") || "";
                    var media = c.getAttribute("media") || "";
                    if (href) out.push(media ? ["link", href, media] : ["link", href]);
                }
            } else if (c.tagName === "STYLE") {
                var css = (c._sheet && c._sheet._dirty) ? c._sheet._text : (c.textContent || "");
                if (css.trim()) out.push(["style", __scopeShadowCss(css, null)]);
            }
        }
    }
    var adopted = doc._adoptedStyleSheets || doc.adoptedStyleSheets;
    if (Array.isArray(adopted)) {
        for (var j = 0; j < adopted.length; j++) {
            var sheet = adopted[j];
            var text = sheet && (sheet._text || sheet._cssText || (sheet.cssRules ? Array.prototype.map.call(sheet.cssRules, function (r) { return r.cssText || ""; }).join("\n") : ""));
            if (text && text.trim()) out.push(["style", __scopeShadowCss(text, null)]);
        }
    }
    return JSON.stringify(out);
}

// ---- Drawing the page in pieces -------------------------------------------
// Each element drawn remembers what it was drawn with: its attributes (`_ra`)
// and its children (`_rk`), or its whole markup (`_rf`) where it is drawn
// whole (an <svg>, a <textarea> showing its value). __zippRenderPatch
// compares the tree with that and says what changed, so the host changes
// those nodes in place. Moving a window is one attribute: re-parsing,
// restyling and laying out the whole page for it made dragging slow.

var __drawnBody = null;
var __drawnHtmlAttrs = "";

// <html>'s attributes, as the host applies them with a whole body: a theme
// kept there (`data-theme`, a `dark` class) changes nothing in the body.
function __htmlAttrs() {
    return typeof __getHtmlAttrList === "function" ? __getHtmlAttrList() : "";
}

// The body, all of it, remembered as drawn.
function __renderWhole() {
    var zssBlock = __collectZss(doc.body);
    var html = __serializeNodeImpl(doc.body, null, true, true, 0, false, zssBlock);
    __drawnBody = doc.body;
    __drawnHtmlAttrs = __htmlAttrs();
    return html;
}

function __tagOf(node) { return (node.tagName||node.nodeName||"div").toLowerCase(); }

function __drawnWhole(node, tag) {
    return tag === "svg" || tag === "select" || tag === "style" || (tag === "textarea" && node._value !== undefined);
}

// The attributes as __serializeNode writes them, as [name, value] pairs.
function __attrPairs(node, tag, useZss, ancFlags) {
    var out = [];
    if (node._domId) out.push(["id", String(node._domId)]);
    if (node._className) out.push(["class", String(node._className)]);
    var attrs = node._attributes;
    var fieldValue = (tag==="input"||tag==="textarea") && node._value!==undefined && !/^file$/i.test((attrs&&attrs.type)||"");
    if (attrs) {
        for (var k in attrs) {
            if (k==="id"||k==="class"||k==="style") continue;
            if (k==="value"&&fieldValue&&tag==="input") continue;
            if (k==="checked"&&tag==="input"&&node._checked===false) continue;
            if (k==="selected"&&tag==="option"&&node._sel===false) continue;
            out.push([k, String(attrs[k])]);
        }
    }
    if (fieldValue && tag==="input") out.push(["value", String(node._value)]);
    if (tag==="input" && node._checked && !(attrs && Object.prototype.hasOwnProperty.call(attrs, "checked"))) out.push(["checked", "checked"]);
    if (tag==="option" && node._sel===true && !(attrs && Object.prototype.hasOwnProperty.call(attrs, "selected"))) out.push(["selected", "selected"]);
    var st=__elementStyleAttr(node);
    if (st!==""&&st!==";") out.push(["style", st]);
    __keepNode(node);
    out.push(["data-flid", String(node.__zid)]);
    if (node._shadowRoot) {
        out.push(["data-zsr", String(node._shadowRoot.__zid)]);
        if (useZss) {
            var plan = __hostZssPlan(node);
            if (plan && plan.zss) out.push(["data-zss", plan.zss]);
        }
    }
    if (tag === "a" && (ancFlags & 1)) out.push(["data-zipp-nested-a", "1"]);
    else if (tag === "button" && (ancFlags & 2)) out.push(["data-zipp-nested-button", "1"]);
    return out;
}
function __attrSig(pairs) {
    var s = "";
    for (var i = 0; i < pairs.length; i++) s += pairs[i][0] + "\u0001" + pairs[i][1] + "\u0002";
    return s;
}
// The children (shadow root children when attached, assigned slot children for
// `<slot>` inside shadow DOM, else light DOM): elements by number, text by content.
function __kidsSig(node, slotHost, useZss) {
    var s = "";
    if (node._shadowRoot) {
        var sr = node._shadowRoot;
        s += "\u0004" + sr.__zid;
        var plan = useZss ? __hostZssPlan(node) : null;
        if (plan) {
            s += "\u0008" + plan.sig;
        } else if (sr.adoptedStyleSheets && sr.adoptedStyleSheets.length) {
            for (var si = 0; si < sr.adoptedStyleSheets.length; si++) {
                s += "\u0005" + __sheetZssId(sr.adoptedStyleSheets[si]);
            }
        }
        // Include light-DOM child ids so adding/removing slotted children invalidates.
        for (var li = 0; li < node._childNodes.length; li++) {
            var lc = node._childNodes[li];
            if (lc.nodeType === 1) s += "\u0006" + lc.__zid + "=" + (lc.getAttribute("slot") || "");
            else if (lc.nodeType === 3) s += "\u0007" + (lc.data || "");
        }
    }
    var kids = __renderChildren(node, slotHost);
    for (var i = 0; i < kids.length; i++) {
        var c = kids[i];
        if (c.nodeType === 1) s += "\u0001" + c.__zid;
        else if (c.nodeType === 3) s += (c._html ? "\u0003" : "\u0002") + (c.data || "");
    }
    return s;
}

// Its children drawn again, from their markup.
function __redrawKids(node, ops, slotCtx, useZss, ancFlags) {
    var h = "";
    var tag = __tagOf(node);
    var slotHost = slotCtx ? slotCtx.host : null;
    var childCtx = slotCtx;
    var hoistedMap = null;
    if (node._shadowRoot) {
        var sr = node._shadowRoot;
        var childScope = sr.__zid;
        childCtx = { host: node, scope: childScope, prev: slotCtx };
        var plan = useZss ? __hostZssPlan(node) : null;
        var inlineFrom = plan ? plan.inlineAdoptedFrom : 0;
        hoistedMap = plan ? plan.hoistedStyles : null;
        var sheets = sr.adoptedStyleSheets;
        if (sheets && sheets.length && inlineFrom < sheets.length) {
            for (var si = inlineFrom; si < sheets.length; si++) {
                var cssText = (sheets[si] && sheets[si]._text) || "";
                if (cssText) h += "<style>" + __scopeShadowCss(cssText, "[data-zsr=\"" + childScope + "\"]") + "</style>";
            }
        }
    } else if (tag === "slot" && slotHost && __slotAssignedNodes(node, slotHost).length) {
        childCtx = slotCtx ? slotCtx.prev : null;
    }
    var nextAnc = ancFlags | (tag === "a" ? 1 : 0) | (tag === "button" ? 2 : 0);
    var kids = __renderChildren(node, slotHost);
    if (!node._shadowRoot && tag !== "style" && tag !== "script" && tag !== "textarea"
        && tag !== "select" && tag !== "option" && tag !== "slot"
        && node.namespaceURI !== "http://www.w3.org/2000/svg") {
        var textOnly = true;
        var txt = "";
        for (var ti = 0; ti < kids.length; ti++) {
            var tc = kids[ti];
            if (tc.nodeType !== 3 || tc._html) { textOnly = false; break; }
            txt += tc.data || "";
        }
        if (textOnly) {
            ops.push(["t", node.__zid, txt]);
            node._rk = __kidsSig(node, slotHost, useZss);
            node._drawnGen = __domMutations;
            return;
        }
    }
    for (var i = 0; i < kids.length; i++) {
        var kc = kids[i];
        var kcHoisted = !!(hoistedMap && kc.nodeType === 1 && hoistedMap[kc.__zid]);
        h += __serializeNodeImpl(kc, childCtx, true, useZss, nextAnc, kcHoisted, "");
    }
    ops.push(["k", node.__zid, h]);
    node._rk = __kidsSig(node, slotHost, useZss);
    node._drawnGen = __domMutations;
}

// Bring a drawn element up to date with patches; false when it is drawn
// whole and changed, for its parent to draw its children again.
function __patchNode(node, ops, slotCtx, useZss, ancFlags, isHoistedStyle) {
    var slotMut = false;
    for (var sc = slotCtx; sc; sc = sc.prev) {
        if (sc.host && sc.host._mutGen && sc.host._mutGen > node._drawnGen) { slotMut = true; break; }
    }
    // O(1) subtree skip when no mutation has touched this node or any descendant
    // since it was last drawn (while still descending when Shadow DOM CSSOM sheets
    // or a shadow host's slotted light-DOM children mutated).
    if (
        node._drawnGen !== undefined
        && (!node._mutGen || node._mutGen <= node._drawnGen)
        && !(__shadowHostCount > 0 && __cssSheetMutGen > node._drawnGen)
        && !slotMut
    ) {
        return true;
    }
    var tag = __tagOf(node);
    if (__drawnWhole(node, tag)) {
        var nextWhole = __serializeNodeImpl(node, slotCtx, false, useZss, ancFlags, isHoistedStyle, "");
        if (node._rf === nextWhole) { node._drawnGen = __domMutations; return true; }
        return false;
    }
    var slotHost = slotCtx ? slotCtx.host : null;
    var pairs = __attrPairs(node, tag, useZss, ancFlags), a = __attrSig(pairs);
    if (a !== node._ra) { ops.push(["a", node.__zid, pairs]); node._ra = a; }
    if (__kidsSig(node, slotHost, useZss) !== node._rk) { __redrawKids(node, ops, slotCtx, useZss, ancFlags); return true; }
    var childCtx = slotCtx;
    var hoistedMap = null;
    if (node._shadowRoot) {
        childCtx = { host: node, scope: node._shadowRoot.__zid, prev: slotCtx };
        if (useZss) {
            var plan = __hostZssPlan(node);
            hoistedMap = plan ? plan.hoistedStyles : null;
        }
    } else if (tag === "slot" && slotHost && __slotAssignedNodes(node, slotHost).length) {
        childCtx = slotCtx ? slotCtx.prev : null;
    }
    var nextAnc = ancFlags | (tag === "a" ? 1 : 0) | (tag === "button" ? 2 : 0);
    var kids = __renderChildren(node, slotHost);
    for (var i = 0; i < kids.length; i++) {
        var c = kids[i];
        var cHoisted = !!(hoistedMap && c.nodeType === 1 && hoistedMap[c.__zid]);
        if (c.nodeType === 1 && !__patchNode(c, ops, childCtx, useZss, nextAnc, cHoisted)) {
            __redrawKids(node, ops, slotCtx, useZss, ancFlags);
            return true;
        }
    }
    node._drawnGen = __domMutations;
    return true;
}

function __htmlAttrPairs() {
    var el = doc.documentElement;
    if (!el) return [];
    var out = [["class", String(el.className || "")]];
    var raw = el._attributes;
    if (raw) {
        var keys = Object.keys(raw).sort();
        for (var i = 0; i < keys.length; i++) {
            var k = keys[i];
            if (k === "class" || k === "style") continue;
            out.push([k, String(raw[k])]);
        }
    }
    return out;
}

// What to draw: null for nothing, a JSON list of patches
// (["a", flid, [[name, value], ...]] an element's attributes, ["k", flid,
// html] its children, ["t", flid, text] a single plain text child, or
// ["r", 0, [[name, value], ...]] <html> root attributes), or the whole body's
// markup the first time, or when the body's own attributes or children changed.
function __zippRenderPatch() {
    if (__nodeCount >= __sweepAt) __sweepNodes();
    if (!__drawnFromScript()) return null;
    var body = doc.body;
    if (__drawnBody !== body || body._ra === undefined) return __renderWhole();
    if (__attrSig(__attrPairs(body, "body", true, 0)) !== body._ra || __kidsSig(body, null, true) !== body._rk) return __renderWhole();
    var ops = [];
    var curHtmlAttrs = __htmlAttrs();
    if (curHtmlAttrs !== __drawnHtmlAttrs) {
        ops.push(["r", 0, __htmlAttrPairs()]);
    }
    var kids = __renderChildren(body, null);
    var bodyCtx = body._shadowRoot ? { host: body, scope: body._shadowRoot.__zid, prev: null } : null;
    var bodyPlan = (body._shadowRoot && __zssEmittedRank) ? __hostZssPlan(body) : null;
    var bodyHoisted = bodyPlan ? bodyPlan.hoistedStyles : null;
    for (var i = 0; i < kids.length; i++) {
        var c = kids[i];
        var cHoisted = !!(bodyHoisted && c.nodeType === 1 && bodyHoisted[c.__zid]);
        if (c.nodeType === 1 && !__patchNode(c, ops, bodyCtx, true, 0, cHoisted)) return __renderWhole();
    }
    if (!ops.length) return null;
    if (ops.length > 400) return __renderWhole();
    __drawnHtmlAttrs = curHtmlAttrs;
    return JSON.stringify(ops);
}

// Return a JSON string mapping JS node IDs to their event types.
// Format: { "nid": ["click","mousedown",...], ... }
// Used by the Rust event bridge to know which nodes have handlers.
// Listeners attached directly on a ShadowRoot are merged onto its host element's
// flid so pointer/keyboard events inside Shadow DOM reach the ShadowRoot.
function __getEventMap() {
    var map = {};
    for (var nid in __eventHandlers) {
        var targetId = nid;
        if (__shadowRootsById[nid] && __shadowRootsById[nid].host) {
            targetId = String(__shadowRootsById[nid].host.__zid);
        }
        var types = map[targetId] || [];
        var byType = __eventHandlers[nid];
        for (var t in byType) {
            if (byType[t] && byType[t].length > 0 && types.indexOf(t) < 0) types.push(t);
        }
        if (types.length > 0) map[targetId] = types;
    }
    var docTypes = [];
    var docByType = __eventHandlers[doc.__zid];
    if (docByType) {
        for (var dt in docByType) {
            if (docByType[dt] && docByType[dt].length > 0) docTypes.push(dt);
        }
    }
    map.doc = docTypes;
    return JSON.stringify(map);
}
