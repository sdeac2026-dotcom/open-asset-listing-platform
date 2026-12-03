# ADR-006: Zero-build frontend

**Status**: Accepted
**Context**: The trading terminal must work across every screen size,
load fast, remain auditable (no build pipeline in the delivery chain),
and stay operable by a small team (NFR-14 portability; §14.3 one-day
onboarding for a new engineer).

**Decision**: The frontend is dependency-free ES modules + one
stylesheet + one HTML document, served by the same binary that serves
the API. `js/autofit.js` implements screen detection and auto-fit:
breakpoint classification (mobile/tablet/laptop/desktop/ultrawide),
`data-layout` attribute + CSS custom properties, mobile tab navigation,
touch-target enforcement, orientation/visualViewport handling, and
`oalp:layoutchange` events for panels that must re-render (chart).

**Consequences**:
- No node_modules, no bundler, no framework lock-in; the whole UI is
  readable in one sitting.
- The chart is a hand-rolled canvas component (DPR-aware, crosshair,
  live updates from the trades stream).
- WCAG-conscious: aria roles on live regions, focus-visible outlines,
  contrast tokens, reduced-motion respect.

