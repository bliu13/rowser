# 9. UI design language: internal design tokens, Fluent-inspired reference

**Status:** accepted

## Context

The iced frontend (`crates/shell-iced`) initially styled widgets with
hardcoded magic numbers — `size(14)`, `Padding::new(6.0).horizontal(14.0)`,
`spacing(8)` scattered across `ui.rs`. That is the classic drift path:
every new widget invents its own spacing, the UI stops looking consistent,
and a future theme switch means hunting literals through widget code.

Three mechanisms were considered for adopting a design language:

1. **Third-party iced theme crate** (e.g. `iced-fluent-theme`,
    `native-theme`, `iced_modern_theme`). Surveyed on crates.io: all are
    low-adoption, mostly single-maintainer, and none is dominant enough to
    adopt blindly. Pulling one in contradicts the project's audited,
    minimal-dependency posture (ADR-0002, ADR-0007).
2. **Internal design tokens.** A small module of named constants (spacing
    scale, radii, typography sizes) plus a palette-mode seam. Zero new
    dependencies; fully reviewable; the tokens _are_ the design language.
3. **Codifying an external design system wholesale** (Material You, Fluent,
    Apple HIG). Useful as a _reference_ for values, but adopting one
    verbatim means importing its dependency graph or a large port.

The reference question is separate from the mechanism: the layout already
follows browser convention (tab strip on top, unified toolbar beneath,
viewport below), which needs no design language — only the _skin_ (spacing,
radii, colour) does.

## Decision

- **Mechanism: internal design tokens** in `crates/shell-iced/src/theme.rs`.
  No theme crate dependency. The tokens are layout constants only — colours
  stay delegated to iced's built-in palettes, so every palette renders the
  same geometry.
- **Centralization: preference lives with the feature table.** The colour
  preference (`ThemePreference`: system/dark/light) is declared in
  `browser-config` beside the feature table — appearance is a user
  setting, so it belongs with the other user-configurable declarations.
  `theme.rs` is the single place that maps that preference onto iced's
  palettes and fixes the window geometry; widget code references tokens
  only.
- **Reference: Fluent-inspired skin.** Generous padding, modest corner
  radii, one accent colour. Chosen because it is the best-documented public
  design system, iced's own default palettes are Fluent-flavoured, and it
  suits a dense browser UI without Material's dynamic-colour machinery.
- **Theme seam: `ThemePreference` → `iced_theme()`.** Switching modes is a
  config change, not a widget refactor; persisting a user choice or
  following the OS live later is a change to the preference resolution,
  not to widget code.
- **Spacing scale is a 4 pt base** (`XS`=4, `SM`=8, `MD`=12, `LG`=16,
  `XL`=20). Every gap and padding in the UI is a multiple of it.
- **Token values live in `theme.rs` only.** Widget code references tokens;
  literals in widget files are a review red flag.

## Consequences

- **Buys:** consistent look; a theme switch is one config value; new widgets
  have an obvious vocabulary; zero dependency cost; the whole design
  language is one readable file an auditor can review; appearance settings
  live with the other user settings instead of scattered in UI code.
- **Costs:** we maintain the token values ourselves; a rich design system
  (elevation, motion, dynamic colour) is out of scope until real rendering
  lands and asks for it.
- **HDR / wide-gamut colour:** deferred. iced 0.14 renders through
  tiny-skia/wgpu in sRGB; HDR colour management is an engine-level concern
  that lands with the Servo adapter, not the shell.

## Reconsideration triggers

- A mature, well-maintained iced theme crate appears (sustained adoption,
  active maintenance) and we want a richer skin than tokens provide.
- The engine adapter lands and needs real colour management (HDR,
  wide-gamut), which may require custom palette work beyond the
  `ThemePreference` mapping.
- The UI grows a design surface (menus, dialogs, panels) where iced's
  built-in styles stop being sufficient and custom container styling
  (radii tokens) becomes load-bearing.
