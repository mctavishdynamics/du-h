# Theme

## Description

The one visual theme that the desktop and web clients share, as values by role. Screens name roles and repeat no value. The owner chose the look from mockups; the values follow the last of them.

## Character

A piece of professional equipment: one middle grey without a hue, a light gradient on what can be pressed, and thin lit edges. What is raised can be pressed, what is sunk is chosen or takes input, and what is flat is information. A press and a choice sink a little and never dramatically. There is one scheme for day and night. Colour is spent on problems alone, so that one is seen at once. It leaves out illustrations in working views, celebratory animation and any single green success mark.

## Colours

```
surfaces:
  seam: #3B3B3B, the dark line between panels
  panel: #626262, for columns, details and pages
  stripe: #5F5F5F, for every second row
  stage: #6B6B6B, behind a preview and its tiles
  hover: #6A6A6A
  bar: from #6B6B6B down to #5B5B5B
  heading: from #6D6D6D down to #636363
  strip: from #404040 down to #535353, behind the tabs
sunk:
  chosen: from #444444 down to #4A4A4A
  way: #565656, for a folder on the way to the open one
  well: #4B4B4B, for a field
keys:
  face: from #CECECE down to #AAAAAA
  faceHover: from #DCDCDC down to #B7B7B7
  main: from #F6F6F6 down to #D2D2D2, for the one primary action
  edge: #383838
  ink: #161616
  dangerInk: #7A0C0C
text:
  primary: #FFFFFF
  soft: #F6F6F6, for secondary text on every surface
  dim: #DEDEDE, for labels on the panel and its stripes only
  mark: #CDCDCD, for icons at rest
evidence: All six marks are drawn in the text colours, and told apart by their shapes. A mark that is pending or failed has the colour of its problem.
problem:
  pending: #FFC65C
  failure: #FFB8B0
  securityWarning: #ECBDF8
  use: A problem colour fills a mark or a lamp anywhere, and colours words only in a sunk well. On other surfaces the words are white, beside a lamp in the colour.
```

## Type

```
uiFont: Inter, bundled with the clients
monoFont: JetBrains Mono, for identifiers, digests and sizes in details
basePixels: 13
smallPixels: 12
titlePixels: 14
headingPixels: 18
```

## Spacing

```
edgePixels: 12
gapPixels: 8
halfGapPixels: 4
controlPixels: 28
barPixels: 44
headingRowPixels: 28
listRowPixels: 24
gridTilePixels: 176
columnPixels: 236
detailsPanelPixels: 300
columnsHeightPixels: 282, and at most 45 percent of the height
rule: There are no other measures. Each scales with the text size, and what stands beside each other shares its height and its edges.
```

## Shape

```
radiusPixels: 4
tabRadiusPixels: 12
focusRingPixels: 2
nested: A shape inside a round one has the radius of the outer one less the gap between them, so that the gap is even all round.
```

## Depth

Panels meet at a dark seam and have a lit upper edge. A key has a lit upper edge and a short shadow. Only what floats over the content casts a soft shadow, such as a menu, a dialog, the look into a tab and the message at the foot.

## Lamps

- A selected row is sunk and has a short lit edge at its left, 3 pixels wide. A folder on the way has the same edge, dimmer and without a glow. Selected neighbours read as one block.
- Each tab has a small round lamp before its name, lit in the open one.
- While items are selected by touch, each has a round lamp before it.
- A lamp in a problem colour stands before a problem.

## Tabs

- The open tab is of one piece with the panel above it and joins it with inner curves of the tab radius. Its left curve fills the edge of the window. It ends 4 pixels above the lower edge of the window.
- A tab under the pointer or the keyboard shows a shape of its own that does not touch the panel, with 6 pixels on every side and a radius of 6 pixels.
- A name takes the same width bold and plain, so that no tab moves.

## Control States

- Hover lightens a surface or a key a little; pressed sinks it.
- Focus shows a white ring of the focus ring width, inside a row and around a key, always visible for keyboard focus.
- Disabled controls keep their layout at reduced contrast and say why in a tooltip, unless the reason already stands on the screen.

## Motion

```
durationMs: 120
easing: ease-out
reducedMotion: All transitions become instant when the system asks for reduced motion.
```

## Contrast

- Text meets WCAG 2.2 AA contrast on its surface, also on a selected row. Marks, lamps, lit edges and the faces of keys have at least 3 to 1. Nothing is shown by colour alone.
- When the system asks for more contrast, surfaces get darker, text and icons white and edges lighter.
- When the system forces its own colours, every state is drawn with
- them: selection, open tab, lamps, progress, edges of panels and
- focus.
