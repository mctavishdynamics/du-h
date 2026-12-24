# Theme

## Description

The one visual theme that the desktop and web clients share, as values by role. Screens name roles and repeat no value. Every value is an author default; the user gave none.

## Character

A precise instrument for keeping files safe: neutral, dense and quiet surfaces, where colour is spent almost only on evidence and on problems. It reads like a well-kept ledger, not a consumer photo cloud. It leaves out decorative gradients, illustrations in working views, celebratory animation and any single green success mark. Its restraint comes from fewer elements on a screen and quiet healthy rows, never from taller rows, extra padding or fainter text.

## Colours

```
light:
  background: #F7F7F5
  surface: #FFFFFF
  surfaceSunken: #EFEFEC
  border: #D9D9D4
  textPrimary: #1C1C1A
  textSecondary: #5E5E58
  accent: #2F5BD3
dark:
  background: #161615
  surface: #1E1E1C
  surfaceSunken: #121211
  border: #34342F
  textPrimary: #ECECE8
  textSecondary: #A3A39B
  accent: #7A9BF0
evidence:
  light:
    pending: #80510E
    stored: #6B7280
    committed: #2F5BD3
    recoverable: #0B7577
    verified: #2E7D32
    backedUp: #4E6E2E
    preview: #7C6BB0
  dark:
    pending: #E0A44A
    stored: #A0A7B4
    committed: #7A9BF0
    recoverable: #3DBCBE
    verified: #6CC070
    backedUp: #9DC270
    preview: #AB9BDC
problem:
  light:
    failure: #B71C1C
    securityWarning: #8E24AA
  dark:
    failure: #F1807C
    securityWarning: #D58BE6
```

## Type

```
uiFont: Inter, bundled with the clients
monoFont: JetBrains Mono, for identifiers, digests and sizes in details
basePixels: 13
smallPixels: 12
titlePixels: 15
headingPixels: 20
```

## Spacing

```
unitPixels: 4
listRowPixels: 32
compactRowPixels: 28
gridTilePixels: 168
sidebarPixels: 240
previewPanelPixels: 360
```

## Shape

```
radiusPixels: 6
focusRingPixels: 2
```

## Depth

Flat surfaces separated by borders. Only what floats over the content casts a soft shadow, which is a menu, a dialog, the preview overlay, the message at the foot, the transfer tray and a drawer.

## Control States

- Hover tints the surface by a few percent; pressed tints it more.
- Focus shows a ring of the focus ring width in the accent colour, always visible for keyboard focus.
- Disabled controls keep their layout at reduced contrast and say why in a tooltip, unless the reason already stands on the screen.

## Motion

```
durationMs: 120
overlayDurationMs: 150
easing: ease-out
reducedMotion: All transitions become instant when the system asks for reduced motion.
```

## Contrast

Text and evidence marks meet WCAG 2.2 AA contrast on their surfaces in both colour schemes, also on a selected row. The light and dark values of evidence and problems meet it. Evidence is never shown by colour alone.
