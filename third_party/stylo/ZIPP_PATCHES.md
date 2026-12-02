# stylo 0.14.0, patched for zipp-browser

This is the `stylo` 0.14.0 crate from crates.io, unchanged except as listed
here. The workspace uses it through `[patch.crates-io]` in the root
`Cargo.toml`. To move to a newer stylo, drop this directory and the patch
entry once upstream carries the same behaviour (it does from about 0.15 on,
except for the `normal` difference noted below).

## `device/servo.rs`: `Device::is_dark_color_scheme`

Upstream 0.14 hard-wired this to `false` for servo builds, so `light-dark()`
always resolved to its light colour and dark system colours (`Canvas`,
`CanvasText`, ...) were never used: a page styled with
`color-scheme: light dark` stayed light in dark mode.

It now follows upstream's later logic: a scheme supporting only one of light
and dark uses that one; one supporting both follows the user's preference.
Unlike upstream, `normal` (neither) stays light, as in Chrome.

## Container queries outside Gecko

Upstream 0.14 parsed `@container` rules (`stylesheets/rule_parser.rs`), the
container-relative lengths `cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax`
(`values/specified/length.rs`) and the `container` shorthand
(`properties/shorthands.toml`, `properties/shorthands.rs`) only in Gecko
builds, although `container-type` and `container-name` were available to servo
behind `layout.container-queries.enabled`. A servo embedder could make an
element a container and then use nothing that depends on it.

All of them now follow that one pref (`container_queries_enabled()` in
`stylesheets/container_rule.rs`); Gecko builds are unchanged. Evaluating them
was already engine-neutral: it asks the embedder for a container's size
through `TElement::query_container_size`, which zipp-dom answers from layout.

## `servo/media_features.rs`: the rest of the media features

Upstream 0.14's servo build knew five media features -- `width`, `scan`,
`resolution`, the device pixel ratio and `prefers-color-scheme` -- so a query
naming any other (`height`, `orientation`, `aspect-ratio`, `hover`, `pointer`,
`prefers-reduced-motion`, `forced-colors`...) failed to parse and its rules
were dropped. GitHub hides its card labels inside `@media (hover:hover)`, and
they showed.

The rest of Media Queries 4 and 5 are there now, answered as a desktop
browser with a mouse answers them: viewport size and shape, fine pointer
that hovers, sRGB, no preference for reduced motion, contrast or data, no
forced or inverted colours, scripting enabled. Most of the names are not
among servo's static atoms, so `MEDIA_FEATURES` is built on first use (a
`LazyLock`), and `queries/feature_expression.rs` takes it as a slice.

## `parallel.rs`: `STYLE_THREAD_STACK_SIZE_KB`

Raised the Servo style worker thread stack size default from `512` KB to `4096` KB
so complex deeply-nested Shadow DOM / Tailwind / SoftN business apps do not
overflow `StyleThread#N` stacks on Windows.

## Round 2 CSS Parity Patches (Selectors, Units, Typography, Masking & Backgrounds)

- **`servo/selector_parser.rs` & `data.rs`**: Enabled `:has()` (`parse_has() -> true`) and
  `:nth-child(An+B of S)` (`parse_nth_child_of() -> true`); aliased
  `::-webkit-input-placeholder` and `::-moz-placeholder` to `PseudoElement::Placeholder`
  and promoted `PseudoElement::Placeholder` to an eager pseudo (`EAGER_PSEUDO_COUNT = 5`).
- **`device/servo.rs`**: Fixed `calc_line_height` for `LineHeight::Normal` to
  return `font.font_size.computed_size() * 1.2` instead of `0px` (fixing `lh`/`rlh` units).
- **`servo/media_features.rs`**: Marked `device-width`, `device-height`, and
  `device-aspect-ratio` with `FeatureFlags::VIEWPORT_DEPENDENT`.
- **`values/specified/box.rs` & `style_adjuster.rs`**: Enabled `-webkit-box`,
  `-webkit-inline-box`, `display: flow-root`, and `adjust_for_webkit_line_clamp` on Servo.
- **`values/specified/text.rs`**: Enabled `word-break: break-word` on Servo.
- **`properties/longhands.toml`, `shorthands.toml`, `shorthands.rs`, `properties.mako.rs`, `values/{generics,specified}/font.rs`**:
  Enabled `-webkit-line-clamp`, `-moz-box-orient` / `-webkit-box-orient`,
  `accent-color`, `appearance`, `font-feature-settings`, `font-variant-numeric`,
  `-webkit-text-fill-color`, `-webkit-text-stroke-color`, `-webkit-text-stroke-width`,
  `-webkit-text-stroke`, `text-underline-offset`, `text-decoration-thickness`,
  `background-attachment: local`, `background-clip: text`, `background-blend-mode`,
  and full CSS Masking Level 1 (`mask`, `mask-position`, `mask-position-x/y`,
  `mask-repeat`, `mask-size`, `mask-mode`, `mask-clip`, `mask-origin`, `mask-composite`)
  on Servo builds (updating `size_of_test!(ComputedValues, 232)`).

## `servo/selector_parser.rs`: `ServoElementSnapshot` state-only snapshots

`ServoElementSnapshot::get_attr` and `any_attr_ignore_ns` previously called
`self.attrs.as_ref().unwrap()`, panicking when a state-only snapshot (created
by `snapshot_state_and` on focus/hover/active changes, leaving `attrs: None`)
was queried by `StylesheetInvalidationSet::invalidation_kind_for` via
`snapshot.id_attr()`. Both methods now return `None` / `false` safely when
`self.attrs` is `None`.

## Guard unstyled `ElementData` during style invalidation

`zipp-dom` pre-initializes `ElementData` (with `styles.primary == None`) on
newly created nodes before their first style traversal. Previously,
`ElementData::invalidate_style_if_needed`, `should_process_descendants`,
`invalidation::stylesheets::invalidate_position_try`, and
`invalidation::viewport_units::invalidate_recursively` assumed `Some(data)`
implied `data.has_styles()`, panicking at `ElementStyles::primary().unwrap()`
when progressive DOM updates mutated attributes or invalidated across newly
inserted unstyled elements. All four entry points now guard on `data.has_styles()`
(matching `StylesheetInvalidationSet::process_invalidations_in_subtree`).
