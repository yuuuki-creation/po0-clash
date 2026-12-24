# iOS Measurements

Values in this file were measured on the Xcode 27 / iOS 27 simulator (a 402×874 pt iPhone viewport unless stated).
"Match iOS" means match these measurements, not an impression of iOS. Items marked "Deliberate deviation" are product
decisions, not defects.

Sizes are pt on the iOS side and dp on the FlClash side. This file records what iOS measures and where FlClash
deliberately differs; FlClash's own behaviour is in the code and in `.agents/architecture.md` (App Bar Actions, Popup
Motion, Bottom Sheet Motion), `.agents/liquid-glass.md` and `.agents/surfaces.md`.

## Alerts (UIAlertController)

- The frame is 320 wide with a continuous corner radius of 34. Title is 17 Semibold, body is 15 Regular
  (secondaryLabel), both left-aligned. Text margins are 30 left and right, 22 top; title to body 7.33, body to buttons
  20.33, buttons to bottom 16. With a text field, title to field is 16 and field to buttons is 20.
- Buttons are 48 high capsules with 16 side and bottom margins and 8 between them. The preferred button is a systemBlue
  solid fill with white Semibold text; the others are a tertiarySystemFill gray with 17 Medium text; destructive text is
  red (systemRed light FF383C, dark FF4245). Without a preferred button all are gray. Two buttons sit side by side
  (cancel on the left); three, or two that do not fit, stack, and cancel moves to the bottom. Text field: 48 high
  capsule, no stroke, 15 inset left and right.
- Animation: the whole block (glass and content) uses one critically damped spring (mass 1, stiffness 522.35, damping
  45.71, perceptual duration 0.275 s, duration 0.404 s) for opacity 0→1 and scale 1.2→1. Dismissal only fades out
  without scaling. The glass opacity stays 1 throughout; it does not "gradually appear".
- Scrim: about 20% in light and 48% in dark. Press: pressing anywhere on the alert grows the whole block by 4 pt over
  320 (about 1.25%), and dragging past the edge stretches it about 3 pt. The pressed button does not grow itself; its
  fill fades to about 40%.
- Deliberate deviations: a `hasFields` alert shows no character counter, since a 0/32 counter looked bad; a title
  centered beside a trailing widget uses `_CenteredTitle` rather than an invisible twin button, because
  `find.byTooltip` would find two.
- Remaining differences (not changed): iOS's dark default button is brighter (about 1BACFF) where FlClash uses primary;
  `EntryDialog` with a key (two inputs) still uses outlined floating labels.

## Alert and menu material and edge

- The light alert and the menu share one material. Shader-field fit: light tint alpha 0.55, saturation 2.0, brightness
  1.1, contrast 0 (rmse 2). In dark, iOS keeps hue and chroma, pushes white down to 131 and lifts black to 32; the fit
  is surfaceContainerHighest alpha .63, saturation 1.75, brightness 1.8, contrast -.53 (on pure black 18→32 against
  iOS 32, rmse 4.1). FlClash computes contrast from the average brightness of the whole panel, not per pixel.
- Frosting: the alert is a single Gaussian with sigma about 13 (FlClash blur 16 matches a measured 14); the menu is
  sigma 10-13.5, with no sharp component like the dock's.
- Shadow: menu and alert share one wide shadow, alpha 0.118, blur 29, offset down 8, times 1.5 in dark (shared
  `menuShadows`).
- Button and input fill: a non-default button is glass shifted by a constant 30/255 toward black or white, about 13%
  black or white (`glassFillOf`).
- Edge (pixels taken along the normal from 3x screenshots): in dark, a thin line sits outside the glass by about 0.67
  pt, darkest on the sides and faintest top and bottom. The highlight is added light, not an overlay of white: on
  black, dark gray and light gray backgrounds the same material adds a roughly constant amount (about +55/255 dark,
  +42/255 light). It is strongest at the midpoints of the top and bottom edges and decays along the perimeter (.65 at
  the start of the corner, .38 at 45 degrees, .17 on the side at y=R, .07 at 1.5R, about 0 further down). In depth it
  is 1/.70/.47 within the first 1 pt, then a tail of about 4 pt.
- Rejected: drawing the rim's depth bands as strokes. Impeller draws a stroke thinner than 1 physical pixel as 1 px
  wide with alpha times min(1, 2w), which carries 73% / 20% too much energy at 1x / 2x, and accumulated strokes show
  ±6 level banding, so the bands are even-odd ring fills. The rim follows the true superellipse path because the
  shader's circular-arc corners differ from the clip by a few tenths of a dp at the corner ends.
- Deliberate deviation: dialog and menu edges are kept calmer than a single-point measurement suggests. Edge
  brightness follows the current `LiquidGlassRim`; do not strengthen it from a single measurement.

## Bar button menu open and return (droplet)

FlClash's current opening behaviour is in architecture.md, "Popup Motion"; this section adds the measurements and
tuning.

- Opening: the main spring is k400, zeta 0.754 (omega 20), reaching 1 at about 200 ms, peaking at 1.028 and settling at
  about 0.45 s. The base plate P scales as a whole from an 18 pt circle (0.41 x the button) at the button center, with
  height W→H. Its center travels toward the menu center, with an extra y sink of about (23 + 0.124 x center distance) x
  riseAndFall(98 ms, 3.3). Corner radius r = min(H/2, R(t)), where R(t) = final + 0.48W x spring(k324, zeta 0.75,
  delayed about 70 ms); it starts as a capsule and squares up, undershooting about 3%. The button droplet B shrinks
  from 44 to 11 (25%), its center travels 1/4 of the way to the menu center, and it joins P in a smooth union. Content
  uses o = p and blur 4(1-p); the whole menu also gets a gaussianBlur bulge 0→1.89 (about 69 ms)→0.
- Return: in a single CASDFLayer the plate P and the droplet B are always a smooth union (pear-shaped) and never
  separate. The main spring is zeta 0.80, omega 12.83 (k about 165), starting about 1 frame after release; content
  blurs out over 80-100 ms and the visible motion lasts about 0.55 s. P shrinks to a circle whose longest side is about
  18 pt (height H→W, corner radius 32→W/2); its center follows the main spring toward the button while y first sinks
  away from the button (peak at about 72 ms, magnitude about 0.42 x center distance, capped near 45). B starts at
  "button→1/4 of the way to the menu center, 25% size" and floats above its home position in y (peak at about 176 ms,
  about 0.25 x center distance, capped at 19). Returning from a fully open menu differs from iOS by under 10 ms at every
  point (iOS starts about 50 ms after the finger lifts; FlClash does not copy that).
- Deliberate deviation: the iOS menu covers its button, while the FlClash menu opens beside the button (bottom edge
  overlap 8). Copying the sink would separate P from B, so the sink is halved and the merge radius is 28 (ramped from 0
  over the first 50 ms to avoid a bulge on the first frame). The return lasts 500 ms and a selection takes effect only
  after the return settles. The glyph is drawn only on B and fades out by p = 0.25; the enlarged glyph copy iOS draws is
  not drawn (it is not visible in recordings either). The opening lasts 450 ms rather than waiting for the spring to
  settle fully: an early handoff would make the card scale rise again on the last undershoot, and held screenshots
  would be retaken every frame.
- Pitfalls: tracing the goo outline with fewer than the full ray count leaves a polyline at the neck, so only the
  standard tier's coarse outline uses 64 rays. The merge radius has to drop to 0, and the blur return to the button's,
  inside the last part of the absorb, or the handoff jumps. Retaking a bar glass screenshot on every frame while search
  collapses is an existing cost; the bar must not get a hold.
- Unexplained: recordings of the content look blurrier than the layer values and only clear at about 270 ms.

## Menu state display (UIMenu)

- `UIAction.state=.on`: the check mark is at the start of the row, left of the icon. When any item is checked, all rows
  indent to leave the check column; with none checked there is no column (rows shift left and right). `subtitle` is
  small gray text under the label. `.displayInline` groups add a divider and spacing between groups, and a group can
  carry a small gray title. A single-selection submenu (`.singleSelection`) shows only the icon, title and arrow on its
  parent row, not the current value. `preferredElementSize=.medium` gives a top row of compact icon-plus-small-text
  buttons; `.on` is a gray plate, with no check mark.
- Submenu: the iOS parent menu scales to about 0.97 (anchored top right) with content about 50% opaque and sharp, and
  the child card has the same width as the parent. Closing with a submenu open shrinks only the submenu back to the
  button and the parent menu disappears at once (FlClash does this already).
- Deliberate deviation: the check mark stays at the end of the row, because leaving a column empty for rows with
  icons looked unattractive. The parent menu still uses a 20% scrim / 0.95 / 1.12 x rather than 50% / 0.97 / same
  width; not changed.

## Glass button (UIButton .glass()) edge and dock at rest

- The top bar back button (44 circle) and the right-hand button pair measure the same as a standalone glass UIButton.
  The highlight depth profile matches the alert (1/.69/.38, then a tail of about 4 pt). In dark the top peak is +42/255
  (FlClash +51); in light on an 808080 background it is +29. On a straight edge the top edge is uniform (unlike the
  alert's decay along the perimeter), and it decays faster at the round ends, relative to the top: .85 at 80 degrees,
  .40 at 60, .15 at 45, .10 at 30, about 0 at 20. The dark line lies outside the boundary; in dark there is none on the
  top and bottom and the sides are 36 lower than the bottom; in light the top is -12 and the sides -50. The Prominent
  (tinted) highlight is about half (dark +18, light +27).
- In FlClash's styles with a line, the bare background shows inside the line band; otherwise the highlight would be
  twice as wide.
- Dock at rest (measured): the shadow is only below, -3/255 at 1-4 pt, -2 to 7, -1 to 10; fitted BoxShadow 1.3% / blur
  3.8 / (0, 6.5). Frosting is a mix of about 28% sharp (sigma <= 0.5) and 72% at sigma about 15.6. Bar color in light:
  white tint alpha 0.524, saturation 1.97, contrast 0; in dark (with the theme tint) alpha 0.604, saturation 1.63,
  brightness 2.0, contrast -0.31. The selected platter is a colorMatrix of the bar.
- Adopted: the shadow, the dark top and bottom lines off, and two-part frosting (`LiquidGlassStyle.haze` / `hazeBlur`;
  pill blur 0, haze 0.72 at 15.6). For the border only "highlight proportional to n.y^2" was adopted (not on the lens
  path). Rejected (do not propose again without new reasons): bar tint, unselected icon color, the iOS platter (the
  theme platter stays), selected icon vibrancy (primary stays), dark rim 0.25, the |n.x|^3 line, and a line outside the
  boundary.

## Dock long-press lens

- Displacement is outward along the normal and uniform around the ring: 0 at the edge, about 4.3 pt at 5.5 pt, flat to
  about 7.5 pt, then falling, 0 at the center. Dispersion R-B is about 6 pt at the top and bottom edges, dropping to
  about 3.8 pt at 6 pt, about 3.7 pt at the two ends, and fading out over 7-10 pt. The direction is (n.y, n.x), the
  opposite sign to the old shader's tangent (-n.y, n.x).
- In dark, the lens interior and the selected content are both multiplied by about 1.33 (bar 45→60; icon (6,151,255)
  →(39,184,255)); light is unchanged. The shadow is only below and at the sides: below it peaks at -14/255 about 6 pt
  under the edge and ends at 14 pt, and at the sides it ends within 5 pt; approximated by BoxShadow 0.055 / blur 5 /
  (0, 8), times 3 in dark. A resting tab bar on a white page has almost no shadow (1-3/255); FlClash's `dockShadows` is
  5-7%. That is a difference in the resting state and is kept.

## Segmented control (UISegmentedControl)

Measured on the iOS 27 simulator (24A5380i, iPhone 17 Pro, 402 pt) in two passes. The first built `UISegmentedControl`s
of three segments, dumped their view and layer trees and sampled the presentation layer of the selection each frame
after `selectedSegmentIndex` changed. The second drove a 362 pt control with real touches (XCUITest
`press(forDuration:thenDragTo:withVelocity:thenHoldForDuration:)`), sampling the lens's presentation layer and the
touch position each frame at 60 Hz, screenshotting during the hold and dumping the view tree. Only the iOS 27 runtime
was installed, so nothing here was compared with iOS 26, and 120 Hz was not sampled.

- Height 32, ends fully round (corner 16, continuous). The segments share the width equally; the selection is
  inset 2 on every side, so 28 tall with corner 14. Fitted to its labels, a control of Day, Week and Month is 3 × 58
  wide and one of Connections, HTTP and DNS 3 × 97: the widest label, 38.7 and 76.3 wide, plus about 20.
- Labels are 13 pt, SF `.SFUI-RegularG3`; the chosen one `.SFUI-MediumG3`. Both are the primary label color, black in
  light and white in dark: the selection is told by weight and by the lens, not by color.
- The track over a white page reads 238, 238, 239 and over a black page 28, 28, 31: systemFill's rgb(118, 118, 128) at
  12% in light and 24% in dark. The resting selection reads 255 in light and 90, 90, 95 in dark, with no shadow.
- The selection is a `_UILiquidLensView`. At rest its background is a plain fill, the same white; lifted, it is a clear
  glass lens (`ClearGlassView`: a displacement map under a gaussian blur) with a shadow of 0.06 black, blur 3 and
  offset (0, 7). The resting fill fades out as 1 − (1 + ωt)e^(−ωt) with ω about 21.8 s⁻¹, gone by 0.33 s.
- Moving to another segment slides the lens with a spring that fits the sampled positions to 0.28 pt rms: stiffness
  240.25, damping 26.35, mass 1 (ω 15.5 s⁻¹, damping ratio 0.85). It overshoots by 0.72 pt of a 116 pt travel
  (0.6%) at about 0.4 s and is within 0.5 pt of rest at about 0.57 s. The label weight changes with it.

Touch, measured on a 362 × 32 control whose resting selection is 116 × 28:

- A press on the chosen segment lifts the lens at once, before any movement: its bounds grow from 116 × 28 to
  140 × 44, 12 outward on each side across and 8 along the height, the center unchanged (the layer's transform stays
  identity). The lens then stands 6 above and below the control and 10 past its ends. The grow and the fall back on
  release are one critically damped spring, stiffness about 600, damping about 48 (ω 24.5 s⁻¹, rms 0.06 pt), done in
  about 0.25 s. The shadow is the one above and the corners stay a capsule. Nothing under the lens is magnified: the
  pixel size of the chosen label is the same lifted and resting.
- Inside the lens the labels are drawn in the chosen weight (a `_UIPortalView`, with the labels beneath the lens cut
  out), so a lens over two labels makes both medium. The lens refracts at its edge.
- Only a press on the chosen segment starts a drag. The lens center follows the finger across with a spring of
  stiffness 460 to 600 and damping 38 to 48 (the finger's path is sampled sparsely, rms 3.7 pt) and does not follow it
  vertically: a finger 3.5 heights below the track leaves the lens on the track's middle line. The center stops at
  most about 10 past the end segments' centers.
- Stretch and squash follow the lens's speed, the area staying within 6% (height ≈ 44 · (140 / width)^1.07). At
  120 pt/s the width is +2%, the height −2.5%. At about 1200 pt/s it peaks at 164 × 35.7 (+17%, −19%) a few frames
  after the speed peaks, rebounds to 118 × 51 (−15%, +17%) as the lens stops, and is back at 140 × 44 by about 0.7 s. A
  second-order filter on the speed (ω about 12 s⁻¹, damping ratio 0.1 to 0.2) fits to 3.6 pt rms: an approximation,
  not the formula.
- Release chooses the segment the finger is over, with no regard to speed: a 1500 pt/s flick released short of the
  boundary stays, a slow drag released past it moves on, and a release below the track uses the finger's x.
- A press on another segment does not lift the lens. That label fades to 0.2 (critically damped, ω about 13 s⁻¹, about
  0.45 s), and nothing moves until the finger lifts: then the choice changes (the weight at once), and the lens lifts,
  slides there stretching (Day to Month peaks at 162 wide), runs 8 past it and settles in about 1.2 s. Its leading
  edge fits one spring of stiffness 254 and damping 25, the slide spring above; the trailing edge is slower and less
  damped (about 78 and 12.5, rms 6.4), which is the stretch.
- Light over a white page: the lifted lens's inside reads 226 over the track's 238, with a bright iridescent rim. Dark
  over black: the inside reads 27 over the track's 28, so only the thin rim shows, and the shadow is invisible.
- Pitfalls: the chosen-weight copy of the labels inside the lens is drawn by a painter, so a screen reader and a test
  find each label once. On `ultra` the pane that bends the labels uses refraction 8, dispersion 1.5 and rim blur 1,
  where the dock's 14, 3.6 and 2.5 smear a line of text into a blot at this height; those three were fitted by eye
  against the simulator's drag screenshot, not measured.
- Deliberate deviations: (1) the control is 44 tall with a 4 inset and 15 pt labels (the thumb 36 tall), where iOS is
  32, 2 and 13: the size the theme page's switchers had before they became iOS's, kept at the user's word on 12-09;
  the lengths measured under a finger are scaled by 1.286 as above; (2) the track is the raised surface and the
  resting thumb `primary` with `onPrimary` labels, as the app's own switcher was before, not iOS's measured grays;
  (3) the stretch is one spring on the center's speed, which reproduces the peaks (+17% and −19% at 1200 pt/s, and the
  squash on stopping) to about 5 pt of width, not iOS's two edges with different springs, so a tap's slide does not
  run 8 pt past its target and its trailing edge does not lag; (4) not measured and FlClash's own: the distance beyond
  which a slide lifts the lens (fitted on three traces), and a drag starting at the press rather than after the touch
  slop; (5) the glass lens shows the track at its own lightness, where iOS's reads 226 over the track's 238 in light:
  the shadow shows neither through the lens's center, as that read as dirt on a phone, nor at its rim, where reading it
  drew speckles; and the thin colored arcs iOS draws along an empty lens's rim are left out, as the glass's dispersion
  parts colors only where something lies under it, here the corners of the track's edges, which read as blotches;
  (6) in dark the lens brightens what it shows by a third, as the dock's does, where
  iOS's reads 27 over the track's 28. How a colored fill and its label cross-fade is FlClash's own: iOS's fill is white
  and its labels one color.

## Tab bar layout

- Measured on iPhone viewports 390, 402 and 440 pt wide with a UITabBarController, and on a standalone
  UITabBar swept from 300 to 480 pt wide, dumping view frames. The bar is 62 high and 21 from the screen's sides and
  bottom at every width, the 34 pt home indicator inset included; its items stand 4 in from its ends and are 54 high.
  Two or three items take 86 each and center the bar (188 and 274 wide); four and five fill the width.
- An item centers its symbol (18 pt Medium, large scale) 24 below the bar's top and sets its 10 pt title, Medium and
  Semibold when selected, in a 12 high frame 39 below the top. A title never shrinks: a long one widens its item at
  its neighbours' expense and truncates at the tail once wider than its lens less 22.
- The resting lens is the selected item's frame, symmetric about the item's center; the layout does not depend on
  which item is selected. Fitted to the whole sweep (17 locales' titles and 36 sets of equal titles, 300 to 480 in
  half points) within 0.001 pt, for four and five items, with span the bar less 4 at each end: each item wants a
  room of its title plus 12, at least 54. While the span is less than the rooms plus 78 (five items) or 82 (four),
  the items split the span by title: the cells take the span less 20 in proportion to their rooms (an equal cut
  once the rooms no longer fit) and each lens is its cell plus 20, so neighbours overlap by 20. Past that the lenses
  are even, each the span plus `(n-1)·8.25` over n for five items (`40/3` for four with titles of 42 or less, `28/3`
  for four with longer ones), and at least the widest title plus 34 (five) or 40 (four); four short titles keep the
  lens at least 94. Where that even lens would overlap its neighbours by more than 20 (five) or 22 (four), the items
  split by title again with an overlap of 22 or 28. So Chinese titles stay equal at every width (77 at 402, 84 on a
  64 pitch at 390), while English ones are unequal until the bar is wide enough: Dashboard, Proxies, Requests,
  Profiles and Tools take 96.3, 82.8, 87.4, 82.8 and 82.8 on a 402 screen (Tools' room at its floor of 54),
  and are equal again at 440 (87.7). The five-item lens drops by about 10 where a sweep crosses into the even
  branch: 85.3 to 75.9 between 397.5 and 398 for Chinese, and the Dashboard lens 98.7 to 87.7 at 414 for English.
- Deliberate deviations: a title that does not fit shrinks to 9 dp and then ellipsizes behind a tooltip; three or fewer items stay
  even, the bar not widening for a long title; four items stop at 360 wide; five items stop at 398, the row of the
  widest iPhone (440), and center in a wider window such as a narrow desktop one, where a bar filling the row would grow
  its lens with it (the standalone sweep grows linearly to 480, which puts the lens near 118 at 600); the selected title
  keeps Medium, its color alone marking it; and the bottom margin is at least the system bar's inset, since on Android
  that can be a three-button bar.

## Top bar button inset

- Measured on iOS 27 at 375, 390, 402, 420 and 440 pt (UINavigationController over an insetGrouped table, dumped view
  frames and 3x screenshots): the 44 pt glass of a bar button ends at the bar's `layoutMargins`, 16 at 375/390/402
  and 20 at 420/440, the same as the table's inner inset at every width and not its card margin; at 400-402 iOS sets
  the card 20 from the edge and the button 16.

## Top bar button symbols and bar button reveal

- Symbols: a bar button is `textStyle=body, weight=Medium, scale=Large`. Line widths: plus/xmark about 1.95 pt,
  magnifier ring about 1.85, filter and share about 1.65-1.7, trash outline 1.6 with inner line 1.2. The plus is about
  16.5 pt long. The ellipsis dots are 4.0 in diameter with centers 7.8 apart (total width about 19.7).
- Deliberate deviations: bar glyphs drawn filled use a 2.2 dp line, slightly heavier than iOS's, so "too thin"
  only shows on solid dots; the vertical three dots are kept (iOS is horizontal), as changing direction was not
  requested.
- Reveal (second measurement round): the p spring is 0.416 s / bounce 0.25, starting 0.03 s after the first frame of
  the transition. The whole button has opacity p, scale 1.2-0.2p around its center and blur 10(1-p); on exit use 1-p.
  A shared slot (both pages have a button at the same position) is the same glass container with no frame or corner
  morph: the icons swap in with opacity q, scale 0.2+0.8q and blur 10(1-q), and the container pulses with scale =
  1 + 0.2 x (up(t) - down(t - lag)) (up 0.292 s / bounce 0.5, down 0.416 s lagging about 0.13 s; peak about 1.22,
  trough about 0.965). Identical icons do not pulse. The back button stays across pages 1→2→3; only root↔page 1 reveals
  or hides the whole button.
- Title: on an ordinary push or pop the title moves with the card (parallax -0.3W on exit), is clipped by the card edge,
  and neither fades nor blurs; on zoom the two titles stay at their end positions and cross-fade (about 0.33 s). Layer
  order: page < bar background < title < glass buttons. During an interactive drag back the buttons of both pages stay
  put and only reveal or hide after the gesture commits.
- Deliberate deviation: when a push is popped midway iOS resets the buttons and title abruptly; FlClash redirects
  smoothly. The pill width change (a 2↔1 grouping, where one persistent pill widens on the 0.416 / 0.25 spring with
  its right edge fixed) is not implemented in FlClash.
- Pitfalls: a ticker of an off-screen page muted by TickerMode freezes the fade-out near 0, so with TickerMode off the
  animation completes directly and p <= 0 does not expose semantics. `OverlayPortalController.hide/show` cannot be
  called during build. An `IgnorePointer` in the overlay must rebuild with the motion via `ListenableBuilder`. For the
  side covered by a zoom, `shown` must use `!hasCome(secondary)` rather than status (a deferred push makes status go
  forward while the value is still 0, and the two buttons would each cross-fade). A kept-alive off-screen tab page has
  an all-zero matrix, so lifting must skip non-finite or empty rects, otherwise the glass `_place` throws NaN every
  frame. "Born in the overlay" is not achievable (OverlayPortal lays out the slot before the overlay child); the only
  thing done is to skip `retakeSnapshot()` on lifting when the slot paints transparent.
- Push inside a sheet: iOS is identical to a full-screen push (same spring, lower page -0.301W, dim 0.1), with the card
  corner equal to the sheet's own corner (about 38 pt for both large and medium top corners); the small grabber belongs
  to the sheet and does not move with the page. Deliberate deviation: pinned lifted buttons were reported as very
  unstable while a sheet changes height, so `PagedSheetRoute.computeBarItems` returns lifted:false (buttons move with
  the page) and the grabber is drawn once by the sheet. Do not pin buttons in a sheet again. Wrapping a PagedSheet in
  `LookupBoundary` plus `Overlay.wrap` blocks `Material.of` / `View.of` and was abandoned.

## Top bar scroll edge

- Default (automatic) and `.hard` are pixel-identical, and the Settings app is the same: from the top of the screen to
  the bottom of the bar (116 pt = status bar 62 + bar 54) is a uniform frosted band with sigma about 9-10 pt (black to
  white edge 10%→90% spans about 24 pt). Its color is 85% page background plus 15% blurred content (linear mix, error
  <= 1/255, no saturation boost; light is white, dark is black, and Settings uses grouped gray 243,243,247). At the
  bottom of the band is a 0.67 pt hairline (light about -12/255, dark about +25/255), with content sharp immediately
  below it. `.soft` (must be set explicitly) has no hard edge, with the blur and fade transitioning from the top of the
  screen to about 110 pt.
- Deliberate deviation: after reviewing the iOS look, the direction of matching it was rejected; FlClash does not draw
  the blurred band.

## Sheet (UISheetPresentationController)

FlClash's current behaviour is in architecture.md, "Bottom Sheet Motion"; this section adds the measurements.

- Detents: medium top at 415 (459 from the bottom, about 56.5% of the 812 usable height, about FlClash's 9/16); large
  top at 62. From iOS 26, medium is a floating card inset 8 pt on the left, right and bottom; large is edge to edge, and
  the page behind no longer scales.
- Spring: nominal mass 3 / stiffness 1000 / damping 500, but the measured trajectory is critically damped with omega
  about 18.25, the same for programmatic detent changes and release settle-back. When thrown toward a target, velocity
  is inherited and zeta is about 0.8 (overshoot about 1.7%); away from the target, velocity is zeroed. Keyboard: medium
  rises to the large geometry with the keyboard spring (stiffness 555, critical); a custom 300 pt detent lifts as a
  whole by the keyboard height.
- Keyboard and navigation inside a sheet (keyboard 329 tall, top at 545; frame-by-frame screen recordings). While the
  keyboard rises or falls on its own, the sheet bottom sits on the keyboard top within 1 pt on every frame: medium goes
  415→62, and a single custom detent lifts by about 315 (300 pt: 545→230). A push from the focused page resigns the
  field within 30 ms. With medium/large, the sheet jumps 62→415 between two frames, and the keyboard does not fall: it
  stays at 545 and slides out sideways with the outgoing page for about 0.17 s. With a single content-sized custom
  detent re-resolved by `invalidateDetents` inside `animateChanges` alongside the push, the keyboard is gone on the
  first frame, and the sheet runs one spring (about 0.45 s) from the keyboard-lifted top straight to the new page's
  detent. It is monotonic in either direction: 373→219 for 150→640, 230→449 for 300→400, 135→641 for 400→200. While it
  rises, the page bottom runs ahead of the card bottom and exposes up to about 150 pt of empty card. Without
  `animateChanges`, it jumps in one frame.
- Back and swipe with the keyboard. A pop back to a page whose field had focus restores that focus. The sheet jumps to
  the keyboard-lifted geometry in one frame, the page is laid out to the final keyboard top at once, and the keyboard
  rises into the sheet's opaque bottom for about 0.33 s. A pop from a focused page to a page without a field slides the
  keyboard out sideways with the outgoing page, and the sheet springs 62→415 in about 0.35 s. During an interactive
  edge swipe, the keyboard slides with the page under the finger and the sheet top follows the swipe progress. A
  cancelled swipe keeps the focus and the keyboard, but the sheet drops to 415 for one frame and springs back to 62 over
  about 0.5 s. iPad formSheet (834×1210): the keyboard lifts the card 550→52 with its bottom on the keyboard top
  (870). A push drops it back to 551 in one frame, with the keyboard gone on the same frame. A pop jumps it back up in
  one frame, and the keyboard settles in about 0.1 s.
- Sheet over sheet with the keyboard: presenting resigns the lower sheet's field, and the lower sheet falls with the
  keyboard (bottom on the keyboard top) to medium while the upper sheet rises to coincide. Dismissing the upper sheet
  restores the focus, and the lower sheet rises with the keyboard.
- Dragging while the keyboard leaves: a pan that starts about 50 ms into the keyboard's fall does not move the sheet
  until the keyboard is off screen (about 0.18 s). The sheet keeps falling with the keyboard (232→365) while the finger
  moves up about 50 pt. Only after that does it follow the finger 1:1, and the finger travel made during the fall is
  dropped. Without a keyboard, the same pan follows 1:1 from the first frame.
- Release projection uses `DecelerationRate.fast`; at zero velocity the sheet dismisses only when past half of medium.
  A 1000 pt/s downward drag of 85 pt springs back, and a 1500 pt/s drag of 96 pt dismisses. Content handoff: dragging
  up on medium grows the sheet 1:1, and after large the same gesture scrolls content; when the content is already
  scrolled, dragging down only scrolls it back to the top and then springs back.
- Above the top detent: a full-height (.large) sheet does not move. For a non-full-height top detent, dragging up
  stretches the layout height with the UIScrollView rubber band r = (1 - 1/(0.55x/D + 1)) x D, with D = min(100, 778 -
  top detent value) (c90→77.8, c95→38.9, c98→15.56). On release it uses the same critical spring k = 333.33, initial
  velocity 0, with the bottom edge fixed. On a scroll view, dragging up only scrolls the content.
- Dim: black, light 0.2 and dark 0.48, the same for all detents; a sheet over a sheet adds a 0.6x layer. The medium
  floating card is visually 386×451 with scale 0.9602, top corners about 52, bottom corners 36.5, glass material. Large
  has top corners 62 (pre-scale) and an opaque bottom color (white in light, #1C1C1E in dark). During a medium↔large
  change, H, scale, the inset 8(1-p), the top corner 54+8p and the background alpha = p all follow one linear progress.
  Presenting has no scale and no fade-in.
- Sheet over sheet: the lower sheet shrinks only when both are large (scale 0.9204, top fixed, the upper sheet 10 pt
  lower); medium over medium shrinks the lower to coincide with the upper; other combinations leave the lower one
  still. Deliberate deviation: in FlClash a large-over-large stack stands 10 higher than on iOS.
- Growing from a bar button: only an explicit `preferredTransition = .zoom(sourceBarButtonItem:)` morphs from the button
  glass (zeta 0.8, omega about 15.9); a popover sourceItem has no effect, and this is not the default.
- Deliberate deviation: iOS's "Liquid Glass deformation" (growing on press, deforming when stretched) is not copied.

## Search

FlClash's current behaviour is in architecture.md, "App Bar Actions". Measurements:

- On an iPhone with a tab bar (UIKit `.integratedButton`; SwiftUI `.searchable` takes the same form once active), the
  top bar button group turns in place into a search field spanning the top bar; the back button, small title and other
  buttons hide and the large title row stays below. The field is at x=16, 44 high, a capsule; on the right is a 44×44
  glass round ✕ with 12 spacing and a 16 right margin; inside the field the magnifier is 20 at x+12, text is 17 body,
  and the clear button is 20. Without a tab bar search is at the bottom: once active the whole navigation bar hides and
  the field rises above the keyboard with a ✕. `Tab(role: .search)` sits in the tab bar by default; the split-off round
  button is the prominent search tab, which must be chosen explicitly. iPad: the button expands in place into a 280×44
  field with a 10 right margin, neighbouring buttons stay on the left if they fit (spacing 16), and there is no ✕.
- Press and stickiness: pressing the field makes the whole field swell about 4.5%, the gap to the ✕ shrinks to about 5
  pt and a sticky neck forms between them (thinnest about 14 pt). Pressing the ✕ swells it to about 1.38x and sticks to
  the field; releasing it more than 50 pt away still triggers cancel. On expansion the ✕ grows from the right end of the
  field; on collapse it retracts into the field. The clear button's solid circle is about 17.3 pt in diameter, with its
  center 24.5 pt from the right end of the field; the magnifier is also label black, and only the placeholder text is
  gray.
- Expand and collapse timeline (from the tap, +-30 ms): on expansion the magnifier and back button vanish on that frame,
  the title fades out over about 80 ms, the button group first collapses the search slot, and about 90 ms later the
  field grows out of the remaining group; the geometry peaks 0.245 s after that, overshooting about 3%, and the field
  content fades in from blur starting at about 110 ms. On collapse the content clears within about 30 ms, pauses about
  80 ms, the field shrinks into the narrowed group (about 0.15 s), the group grows back to its original width over 0.25-
  0.34 s, the magnifier fades back in only at 0.54-0.71 s, the whole group swells about +16 dp by the ElasticPress
  formula, and it is still at about 0.74 s. On a pushed page the left segment of the field shrinks back into the back
  button and the ✕ turns back into the button group on collapse.
- Collapse of a standalone search button (not in a group): on an iPhone root page the ✕ vanishes on that frame, the
  field slides right and fades out within 0.12 s, and the button reassembles from a droplet at "button→1/4 of the way to
  the field center, 25% size" (x follows the main spring k165 zeta 0.8, overshooting its home position by about 0.71 of
  the travel, still at about 0.6 s). On a pushed page the field retracts into the back button and the droplet is
  "pinched out" from the right end. On iPad the field deforms into the button (k241 zeta 0.77), bulges +20% at the
  center at 0.51 s, and is still at about 0.68 s.
- Slowing down does not work: neither `-UIAnimationDragCoefficient` nor the window `layer.speed` slows the navigation
  bar glass morph; for finer timing, record more takes.
- Remaining difference: the magnifier is still the `InputDecorator` default `onSurfaceVariant` (71), where iOS
  measures gray level 3.
- Deliberate deviations: (1) segments join while the previous one is still decelerating and do not pause as iOS does
  (about 0.55 s to rest on collapse, about 0.22 s on expand), because following iOS's segments felt stop-and-go; (2) the
  field also stretches with a drag (in iOS a 40 pt vertical drag does not move the field); (3) on phone pushed pages
  without a tab bar (requests, logs, connections, DNS, access control and others) search is uniformly a persistent
  bottom control and the navigation bar does not hide (iOS hides the whole bar when active); access control already has
  a status strip at the bottom, so its search returns to a top bar button (`Scaffold.searchInBar`), leaving only one
  floating item at the bottom; (4) on collapse the field first shrinks to the size of the button group before the
  spring has 0.2 left, then fades out within the same capsule (so that a field wider than the group does not leave a
  ghost outline when fading).

## Pointer hover (iPad, button group)

- A capsule highlight appears under the pointed button: 36 pt high (group height 44, 4 above and below), as wide as the
  button itself; about 8% black in light and about 8% white in dark. The glyph does not change, the group does not
  swell, and the pointer does not morph.
- The highlight does not follow the pointer within a button; on crossing into the next button it slides there (the width
  transitions at the same time) with a spring of k about 2350 and zeta about 0.95, in place in about 120 ms. Entering
  fades in in place and leaving fades out in place, with no scaling, perceived at about 365-400 ms.
- Pitfall: the hover highlight reads the buttons' live positions at paint time. One that snapshotted them at entry
  ended up on the search slot when the group moved while search collapsed.
- List cells, grid cells and gray/filled UIButton show no visible change under an iPadOS 27 pointer.

## List/grid cell and UIButton press

- An insetGrouped list cell and a grid cell using the listGroupedCell background: pressing replaces the fill with
  systemGray4 (light 255→209,209,214; dark 28,28,30→58,58,60), appearing instantly. In a scroll view the highlight shows
  only about 160-200 ms after press (delaysContentTouches 150 ms); a quick 60 ms tap never lights, pressing then
  dragging at once does not light, and starting to scroll after holding extinguishes it at once. Release fades out over
  0.30 s on the CA default curve (0.25, 0.1, 0.25, 1) = `Curves.ease`; shouldHighlight without selection goes out at
  once.
- UIButton (not in a scroll view): a quick tap lights immediately, release takes about 0.25 s easeInOut, no scaling. In
  light, opacity x 0.75; in dark it gets brighter instead: filled 0,145,255→51,167,255 (about 20% toward white), gray
  fill alpha .32→.354. A UIButton in a scroll view follows the cell rule (lights after about 165 ms).
- Deliberate deviation: the measured cell behaviour is a systemGray4 replacement, while FlClash uses an onSurface 10%
  state layer ("press = 10% state layer"), plus a 4% hover on desktop pointers.

## Inset grouped list

Measured from `UITableView(style: .insetGrouped)` with `UIListContentConfiguration` cells (`cell`, `subtitleCell`,
`valueCell`) and `titleForHeader`/`titleForFooter`, on iPhone viewports 375, 390, 402, 414 and 440 pt wide,
iPad viewports 744 and 1032 pt wide, and in a table narrowed to a set width inside the
window. Text positions are label frames; UIKit sets a label `font.lineHeight` tall (body 20.29, subheadline 17.90,
footnote 15.51), so baselines are compared, not boxes.

- Width rule: the card stands 16 in at 375 and 390 wide and 20 in from 400 up (402, 414, 440, every iPad width,
  portrait, landscape and split); it never narrows to the readable width. Text, separators and the accessory keep 16
  inside the card up to 402 wide and 20 from 404 up. A sheet or a narrowed table follows its own width, not the
  screen's; interior containers on iPad keep 16.
- Corner: `UIView.cornerConfiguration` is `.fixed(26)` on every device and at every text size, continuous.
- Rows: one line 53.0 (body baseline 32.54 from the top), two lines 69.33 (title baseline 31.88, subtitle baseline
  50.33). An icon's center sits 12 past the text inset and the text moves to 40 past it; SF Symbol `wifi` is
  24.67×17.67 in a 28.67×22 frame. A value (`valueCell`) is body regular on the title's baseline, 8.33 before the
  chevron.
- Accessories end at the outer margin: the chevron's visible 7×12 ends 20.67 in from the card's edge at 402, a switch's
  63×28 track 20 in. The separator is a 1/3 pt hairline at the row's bottom, from the text start to the inner inset
  before the card's edge.
- Header: 38 tall above the first card, title baseline 10.46 above the card. Footer: first baseline 20.13 below the
  card, footnote lines about 15.9 apart; a titled header after a footer has its baseline 37.74 below the footer's
  baseline (one line; 69.74 below the first of three lines) where it would be 52.21 below a bare card. A section with
  neither header nor footer starts 35 below the card before it; an untitled section after a footer starts 27.87 below
  the footer's baseline.
- Dynamic Type: margins and corner stay put, rows grow with their text (XXXL body 23: one line 60, two lines 84, icon
  text at 63.67; AX-XL: 79 and 122). Header and footer text from `titleForHeader`/`titleForFooter` does not scale.
- Match check, FlClash against iOS at 402×874 with SF Pro: card, one-line row height, text and icon x match exactly;
  baselines are within 0.38 (one line), 0.12 (header), 0.28 (footer) and 0.10 (a titled header after a one-line
  footer, 37.84); the chevron ends at 20.50, the picker at 20.44, the switch track at 19.70, the checkbox at 19.83.
- A line glyph's ink inset, 2.25 grid units, is the median of the glyphs the app leads rows with: 24 of 30 lie between
  1.8 and 2.7 and the widest is 4.0.
- Deliberate deviation: an untitled section after a footer starts 7.45 closer than iOS. UIKit sizes a header by the
  footer before it, which a sliver list cannot compose; FlClash matches the common case, a titled header after a
  footer.
- Deliberate deviation: a footer of several lines keeps `footnote`'s 18 line height (about 15.9 in UIKit), the
  Typography rule every footnote follows, so a three-line footer is 4.1 taller.
- Deliberate deviation: the switch is the Material 52×32 track; only its end is aligned to iOS's.
- Deliberate deviation: the separator is the hairline `list_row_separator.dart` snaps to whole device pixels (2 px at
  3x, at 52.5) rather than iOS's single pixel at 52.0.
- Deliberate deviation: FlClash scales headers and footers with the text scale.
- Deliberate deviation: a two-line row is 62, not 69.33: 10 above and below a title and subtitle stacked with no
  overlap. FlClash has no 29 pt icon plate to fill the height, and its subtitles are mostly a short status, so the
  iOS row reads loose.
- Deliberate deviation: a detail (connection, request, DNS query, outbound IP, log) sets its list a step smaller under
  `ListTextScope(scale: ListTextScale.compact)`: titles and values subheadline 15, subtitles footnote 13, headers
  subheadline semibold 15, with the same paddings, so its rows stand 51 and 58. Its rows carry dense values such as
  addresses, hops and headers, which crowd at body. iOS has no such page, so its spacing is FlClash's own, set with
  that design rather than measured: a value stands at least 24 from its key (`_valueGap` in `lib/widgets/record.dart`);
  the head's well is 40 on a phone and 48 on desktop, with the line under its name at the list's subtitle size
  (`DetailHeader`); the head stands 16 above the tabs on a phone and 20 on desktop, and the tabs 20 above the first
  section (`_clearance` in `lib/features/connection/detail_tabs.dart`); a `FigureCard` figure is headline 17. The tabs
  are `SegmentedControl`s, 32 tall with 13 labels (Segmented control above).
- Deliberate deviation: desktop uses the same sizes, at the iPad rule (20/20).
- iOS's own symbols are about 24.7 wide, so their ink starts at the inset and is centered 12 past it; FlClash's line
  glyphs draw 15 to 20 wide on a 24 grid, so the row aligns their ink edge with the inset, as it does the trailing
  chevron's, and the text moves in with it, keeping its gap from the ink. A row's first and last visible edges therefore
  sit the same distance from the card's edge whatever stands first.

## Outline disclosure (group unfold and fold)

Measured from a `UICollectionView` list (`.insetGrouped` and `.plain` appearances) whose parent rows carry
`UICellAccessory.outlineDisclosure`, both with the parent as a section header outside the card
(`headerMode .firstItemInSection`, style `.header`) and as a row inside the card (style `.cell`), with groups of 6 and
40 children; the animations were read from the `CASpringAnimation`s on the layers and filmed at 60 fps. For comparison
SwiftUI's `DisclosureGroup` and `Section(isExpanded:)` (`.sidebar`) were measured the same way.

- One spring drives every part: mass 1, stiffness 631.65, damping 50.27, critically damped (response 0.25 s, bounce
  0); the `CASpringAnimation` lasts 0.367 s, where it is within a thousandth of its target. The motion starts on
  touch-up and the next frame already moves.
- The children move as one rigid block from behind the parent, clipped at the parent's bottom edge, so the block's
  bottom shows first. They neither fade, stagger nor scale. The block travels its on-screen extent: a group of 6 moves
  312 (6 × 52), a group of 40 moves 728, from the parent to the bottom of the screen. The card's bottom corners move
  with the block.
- What follows the group moves with the same spring by the group's full height (2080 for 40 rows).
- The chevron turns 90° on the same spring, from pointing at the label to pointing down. In the in-card variant the
  parent's bottom corners and its separator animate with it.
- Folding runs the same spring toward 0; it is not the unfold played backwards. A tap during the motion turns it
  around from where it stands at the speed it had (additive animations). A second tap within about 160 ms of the
  first is ignored; from about 260 ms on it reverses.
- SwiftUI differs: `DisclosureGroup` and `Section(isExpanded:)` fade their rows in place while what follows slides over
  them, on a spring of stiffness 438.65, damping 41.89 (response 0.3). In `.insetGrouped`, `Section(isExpanded:)` has
  no control to fold it.
- Deliberate deviation: what follows a group moves with the block's bottom, by the group's on-screen extent, not by
  its full height. For a group taller than the screen the content below leaves the screen slower than in UIKit; a
  sliver list knows the full height only once it has laid out every row.
- Deliberate deviation: every tap reverses the motion, including one within 160 ms of the last.
- Deliberate deviation: the proxy page's header squares its bottom corners when the group settles open instead of
  animating them; while the group moves, the card behind the rows reaches up behind the header's rounded corners, so
  no gap shows.

## Navigation push/pop and zoom transitions

Read from the UIKit settings objects `_UIFluidNavigationTransitionsDomain` and `UIKit._UIZoomTransitionSettingsDomain`,
sampled per frame with `UIUpdateLink`, matching the settings values within 1e-5. Page geometry does not use a
CAAnimation; it is a spring inside the UIKit process, with initial velocity = retargetImpulse x stiffness.

- Push/pop: critically damped, response 0.30, impulse 0.02 → v0 8.773 (FlClash uses 9, a difference of at most 0.4%).
  The lower page moves -0.301W; dimming is black 0.1 x coverage; the shadow is black 0.04 constant, sigma 12, offset (0,
  -3). Deliberate deviation: FlClash does not draw the push shadow in dark, because iOS dark pages are black and the
  shadow is invisible.
- Interactive back (push): starts only at >= 30 pt from the press point; the follow spring is zeta 0.85 / 0.08; the
  overscroll rubber band is rb(d) = (1 - 1/(0.55d/D + 1)) x D with D = 0.5W; the release decision is T/W + 0.35 x v >=
  0.4665 (v is the last-sample velocity in W/s; at rest about 47% is needed to go back); toward the end at > 1.5 W/s the
  velocity is multiplied by 4.25 and only used for the release spring; the release spring is 0.85/0.30.
- Zoom interactive dismiss: starts after 10 pt, only toward the end or downward with an off-axis angle of at most about
  22 degrees (anything with an upward component never starts); the drag uses L = 0.6 x the axis length, scale = 1 - 0.4
  x prog around the start point and follows the finger, with 1.0/0.2 on the first update and 0.85/0.08 afterward; the
  decision is d + 0.1 x v >= 150 pt; the dismiss morph p is 1.0/0.40, chasing the current tile position with 0.42/0.80
  and 0.45/0.82; cancel is 1/0.25. During a zoom drag the bar buttons cross-fade by progress (upper page max(0, 1 -
  prog/0.6), lower page max(0, (prog - 0.4)/0.6)).
- Zoom curves: opening zoomIn is critically damped 0.34, impulse 0.016 → v0 5.464; closing zoomOut is zeta 0.92 (bounce
  0.08) 0.34, starting from rest.
- Zoom composition: the card background interpolates from the source background to the target background by q; target
  page opacity min(1, q/0.65); the source snapshot is top-aligned and fills the width, and for a cell source its opacity
  is min(1, (1-q)/0.65); the shadow is black 0.4q, sigma 3→40, dy -3→10, and does not show through the inside of a
  translucent card; the lower page content scales 8.624% x q and darkens 0.15q; width is lerped, and corner and height
  are in page space when opening and in screen space when closing.
- Pitfalls: a zoom route must be a `ModalRoute`, since `HeroController` is offstage on the first frame. Draw both the
  page and the source row as snapshots with opacity added: Impeller folds that opacity into a single image draw, so
  the transition costs one render pass a frame where drawing them live took two in the first 160 ms. The drag-back
  follower keeps a resident ticker; `animateWith` resets every frame and stays at t=0. The "page space vs screen
  space" reversal of the opening height and corner is not reproduced, because reversing it would jump.
- Known gaps (not fixed): the drag-back Listener wraps the whole page, so a horizontal scroll inside the content (the
  editor's TwoDimensionalScrollable) wins first, whereas in iOS a screen-edge drag takes priority over content; the
  editor line-number gutter selects the whole line on press. In tests a single-frame `pump(duration)` does not advance a
  ticker; call `pump()` first.

## Text selection and edit menu (iOS 27.0 24A5380i, 402 pt iPhone viewport)

- Edit menu `_UIEditMenuListView` (Liquid Glass): a capsule 44 high with corner radius 22 and no arrow; width = 4 + the
  cells, and on overflow a 36 dp trailing chevron is added (a 36×36 circle filled (116,116,128,.08) with 4 dp inner
  padding). Cells: SF 15 Regular, text padded 16 left and right (cell = text + 32), the first cell 4 from the capsule
  edge; text only, no icons; the divider is 1×18 (y 13..31, (60,60,67,.12)), with none next to the chevron. Only items
  that fit completely are placed, with a limit of 370 (screen width - 32) minus the chevron. Tapping the chevron does
  not page: the capsule morphs into a context menu card (250×350 / 6 rows, top-aligned with the capsule), reaching full
  size in about 0.2 s and settling at 0.45 s; rows are 42 dp, 17 Regular, with a leading icon.
- Animation: opening is scale 0.2→1 + opacity 0→1 with a spring k522.9 c38.87 (zeta .85), settling at 0.405 s, with the
  pivot on the side near the text; closing is k372.9 c32.83, visually gone in 0.12-0.15 s. Dragging a handle hides the
  menu for 0.25 s from when it starts moving, and it springs back at the new position 0.1 s after the finger lifts.
  Position: the menu top = row bottom + 15, or its bottom = row top - 15; if the row center is in the upper half of the
  safe area the menu goes below (boundary about 451); horizontally it is centered on the selection and clamped to a 16
  margin.
- Select and Select All do not swap the items of the menu that is up: it closes, and a new one opens for the selection.
  On a `UITextView` (iOS 27, five runs) the close starts 40-80 ms after the finger lifts, and the new menu starts its
  usual opening 200-270 ms, typically 250, after that. FlClash does the same on touch; desktop select-all only
  closes the menu.
- Press: a held item lights a capsule as wide as its cell and 36 high, filled (241,241,247) in light, and the whole bar
  swells about its center until its longer side is 16 pt longer (202.7×44 → 218.7×47.5, a lone Copy 76×44 → 92×53.3),
  the highlight and labels with it; the item does not scale on its own. The swell starts about 80 ms after the touch
  lands, so a shorter tap shows none, and follows a spring of about k405 zeta .63 (peak +17.3). A finger dragged 90 pt
  below pulls the bar only 0.6 pt, and letting go springs it back, 1.2 pt under its rest width on the way. The card the
  chevron unfolds does not swell under a press. As the highlight appears, the dividers beside the lit item are hidden
  and the whole glass brightens: over a gray page of 128 it goes from about 194 to 207, over one of 40 from about 153
  to 168, +11 to +15 along the bar and up to +18 next to the finger.
- Deliberate deviations: the press swell starts at touch down, so a short tap swells in full too, and the bar can be
  pulled about 1 pt. A solid menu does not brighten under a press.
- Glass: the UIKit layer parameters (light blur 5, white x 1.03 ...) cannot be filled directly into FlClash's glass
  fields, so the edit menu's style is a fit, with a body error of at most 5/255. Not matched: the elliptical refraction
  iOS has at the two ends of the capsule.
- Selection is rgba(0, 84.2, 165.8, alpha), light alpha .20, dark .35, with square corners. The caret is 2 wide with no
  rounding and line-height tall, (66.3, 107.1, 242.2), blinking with a 1.0 s period (500 ms solid, 150 ms fade-out, 200
  ms off, 150 ms fade-in), restarting on typing. During a long-press drag a blue floating cursor follows the finger
  and a gray ghost snaps to the insertion point.
- Handles: the bar is 2 wide and line-height tall; the ball is 16.5 in diameter, color (20, 111, 225) in both light and
  dark, appearing without animation; hit area: 34 below the ball center and 25 left and right.
- Magnifier: 115×85, corner radius 42.5 (continuous), 1.25x; its center is 75 dp above the row center and does not
  follow the finger's y; horizontally it follows the finger with a spring k about 506 c about 37.8, with left >= 8 and
  right <= 386. It appears after a 0.5 s long press, morphing from the 2×22 cursor rect, reaching 115 at 0.35 s, a peak
  of 123.5 at 0.5 s, and back to 115 at 0.9 s (zeta about .6); closing starts 45 ms after lifting and is gone in .23 s.
- Gestures: a single tap places the cursor without a menu; tapping an existing cursor toggles the menu; tapping
  elsewhere
  moves the cursor and closes the menu; a double tap selects a word with handles and the menu; a triple tap selects a
  paragraph; tapping inside the selection toggles the menu; a long press shows the magnifier and the floating cursor,
  and releasing places the cursor without a menu. Long press on an empty field: iOS shows the magnifier even for an
  empty UITextField, Android does not for an empty EditText (Flutter shows it on long press, still different).
- Deliberate deviation: the capsule keeps 4 dp at each end (width = 8 + the cells), and the pressed highlight stays
  inside it, 2 in from its cell at each side and 32 high where iOS fills the cell at 36, with the same color as a pressed
  PopupMenu row; the expanded card has 8 inner padding, 16 row corners and a 24 card corner. Editor menu anchor: the
  cursor rect, a single-line selected segment, or the whole row for multiple lines.
- Menu ownership: `EditMenuRoute` (`edit_menu.dart`) only runs an item when tapped and does not close itself; the
  selection owner decides whether to close it, to update `items` / `selection` (a ValueListenable), or to replace it
  with one that `follows`, like Flutter's toolbar model. Each route has its own listenables, so that a closing menu
  leaves with the items it had. `SelectableRegion` answers select-all with a new menu widget, so `TextSelectionMenu`
  remembers the pick by owner.

## Foreground notification banner

- Geometry: on iPhone, inset 8 left and right, 386 wide, top 62.7 (about 12 below the Dynamic Island), and 66 high for a
  single-line title plus a single-line body; on iPad a fixed 556 wide, centered, top y=8. The corner is a superellipse
  fit of r about 27.5, n about 2.5.
- Material: 10 pt stripes are about 28% sharp, the same structure as the dock's pill; the top and bottom edges each have a bright edge of about 1.7 pt.
- Entry: it widens from the Dynamic Island and drops; the width spring is zeta 0.74 omega 7.5 and the vertical spring
  zeta 0.62 omega 11, settling in about 1.1 s; exit takes about 0.15 s.
- Dwell and queue: each stays 7.3 s, one at a time; when others are queued the current one shows only about 3.3 s before
  hiding and the next enters about 0.05 s later; this is independent of threadIdentifier.
- Deliberate deviation: FlClash's dwell and queueing differ from iOS by product decision; the glass details are in
  `.agents/liquid-glass.md`, banner section.

## Home screen edit mode (iOS 27.0 24A5380i, widgets and icons)

Read out of the home screen itself in the simulator: the jiggle from the animations `SBIconView` builds, the delays
and the make-way spring from `SBHIconEditingSettings`, the strengths and the lift from the running icon manager, and
the spring a duration and damping ratio stand for from the `CASpringAnimation` UIKit makes of them. The simulator
neither runs the jiggle nor starts a drag from a synthetic touch, so none of this was filmed: the lifted preview, which
the drag service draws in its own process, and the drop were not measured at all.

- Jiggle: three endless back-and-forth animations with a random start within the first second, each half eased
  (0.36, 0, 0.63, 1), which is a sine: a turn of ±0.03 rad with a 0.128 s half (0.256 s a cycle), a shift along x of
  ±0.4 pt with a 0.134 s half, and one along y of ±0.4 pt with a 0.142 s half. All three scale by a strength: 1 for an
  app icon, 0.5 for a small widget (164 pt square), 0.25 for a medium (349 x 164) and a large one.
- Pickup: a long press of 0.5 s enters edit mode; in edit mode a touch lifts what it rests on after 0.1 s, and one that
  moves first scrolls. The home screen scales the lifted icon or widget by 1.1 on top of UIKit's own lift.
- Make way: the others wait 0.15 s after the dragged one comes to hang over a new place, then move on a spring given as
  0.67 s at a damping ratio of 0.85, which UIKit turns into mass 1, stiffness 168.21, damping 22.05 (settled in
  0.71 s). Several moving together take 0.67 to 0.85 s each. A page turns after 1 s at the edge.
- Badges: the remove badge grows from 0.01 on a spring of mass 1, stiffness 619.6, damping 44.8 (ratio 0.9, settled in
  0.36 s) and leaves on the same one; the Edit and Done buttons scale from 0.01 and fade in 0.2 s, ease in and out.
- FlClash rounds the three jiggle cycles to 20, 19 and 18 a loop of 5.12 s, so the loop repeats without a jump.
- Deliberate deviations: the lift grows a card by 1.1 but by no more than 16 pt a side, about what a medium widget
  gains, since a card can be a whole row wide; a card a row wide in two columns jiggles at half strength again, a size
  iOS has no widget for; a mouse or trackpad drags at once, as desktop lists do; a card let go before the others made
  way lands where it hung rather than where it came from; the held card stays still and the lift keeps its own 0.2 s
  ease, both unmeasured.
