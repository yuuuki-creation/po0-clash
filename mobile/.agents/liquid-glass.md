# Liquid Glass

Read this only when changing the glass: the panes, their capture, the shader or which surfaces wear it.

`ThemeProps.liquidGlass` picks a `LiquidGlassMode`, `none` by default, and reaches widgets as `LiquidGlassScope`, on for
`standard` and `ultra` with that `LiquidGlassQuality`, from `PrismApp`'s `liquidGlass`. With it on, `Scaffold`
passes `glass` to the bar's `TonalButtonTheme`,
which puts a `LiquidGlass` pane behind each button through `ButtonStyle.backgroundBuilder` and one behind a
`TonalButtonGroup`; the navigation dock's bar and lifted lens become panes as well, and so do a `GooSurface`, which
holds the bar's search and a docked search,
the cards of a `PopupMenu`, and an `AlertDialog`. The dashboard's buttons, the start button among them, keep their
fills: each pane would add its area to a capture retaken whenever the dashboard redraws, which it does often, and the
start button's morph alone retook one every frame it moved. Each still swells on its own under `ElasticPress`, and a
`ConnectedButtonGroup` paints the button pressed last over the neighbours it swells past. A `Switch`, which
every switch in the app is, is a pane only while held and while its thumb crosses to a value it was not dragged to,
such as one a tap on the switch or on its row set: the thumb lifts out past the solid track and turns into a clear lens
over it, as iOS's does, and lets go 0.2 s after the change, as LiquidGlassKit's replica of the iOS 26 switch does.
`plugins/prism_ui/lib/liquid_glass.dart` holds the rest:

- A `LiquidGlassHost` over the app (`plugins/prism_ui/lib/liquid_glass_capture.dart`) draws its panes
  without reading the backdrop. As the frame is composited, before its children, it redraws onto one small image what
  each pane under it would read: the layers painted before the pane, within its reach, shrunk as far as a sigma of the
  pane's frost still spans two of the image's pixels, and never past eight screen pixels to one, with that frost
  blurred in by the engine. A pane without frost, the dock's lens, keeps the screen's resolution.
  A pane with a `haze` takes a second slot in the same image, shrunk and blurred for its far wider `hazeBlur`, and
  mixes the two.
  Each pane paints the shader over its part of that image as an ordinary paint, one read a sample where its frost is
  even. No pane ends the frame's render pass or copies the surface, and the glass never trails the content by a frame.
  A pane outside any host draws only its tint and rim.
- `ultra` draws all of the glass below. `standard` leaves out what costs most for least: a haze becomes the whole frost,
  so the dock takes one shrunken slot in place of a sharp one at the screen's resolution, and its text no longer shows
  faintly through; a lens's rim parts no colors; and the lifted lens's copy goes unwarped, tinted with the light its
  pane would add. The host applies the style changes to every pane it draws, the dock the rest. A popup's drop of glass
  traces its outline (`gooPairOutline`) on 64 rays to 0.15 dp rather than 128 to 0.05, at half the cost and a few pixels
  off along its neck at density 3. A config saved with `standard` before `ultra` existed moves to `ultra` once
  (`Migration.upgradeVersion` 2), since that was its look. On the SwiftShader emulator (1080×2400 at density 420, ms a
  frame over glass off, median of three alternating runs), `ultra` and `standard` add 11.6 and 7.5 scrolling under the
  bar and the dock, 34.5 and 16.5 dragging the lens, 10.1 and 9.0 opening and closing a menu, 20.4 and 16.0 scrolling
  under it, 15.8 and 10.9 under the docked search, 12.1 and 7.5 flipping a switch and 26.5 and 23.4 opening and closing
  an alert. Of the lens's extra 18, the warped copy takes 13, the rim blur's taps 11 and the parted colors 7, which
  overlap; the haze adds 3 to 5 wherever content moves under the dock or the docked search and 8 under the lens. Nothing
  else is worth leaving to `ultra`: the contrast and frost taps, the line and the highlight each cost under a
  millisecond in every scene, and the rim blur and the shadows of the lens, menus and alerts 1 to 3.5 ms for 14 to
  81/255 of change. What `standard` still adds is the shader drawing each pane, about as dear there with one sample as
  with all of it, and a capture of 2.5 to 4.7 ms each frame content moves under a pane; an alert also fades through an
  offscreen layer (6.5 ms).
- A pane over one painted before it in the same root reads a second image, a level up, with the first drawn in as
  glass, unless both stand in one `LiquidGlassGroup`: as iOS's GlassEffectContainer keeps glass from sampling glass,
  the later one there reads what lies under the first, on the same level. Over means within 2.5 sigmas of its frost
  and as far as it bends, where a pane takes under 1% of what it reads, rather than the 3 sigmas and 2 dp its slot
  holds: the bar's buttons stand 8 dp apart, inside the slot of the overflow button, which went up a level and cost a
  second image every frame content moved under the bar. A pane's
  root is the host or its nearest ancestor that draws offscreen: as a backdrop filter would there, it
  sees only that ancestor's content, without the ancestor's own effect, and replaces what it covers. A
  `LiquidGlassFade` is no root: as Core Animation fades a layer, its panes still read what lies behind it and fade with
  the rest. A level keeps its image while what it drew, the same pictures under the same transforms, clips and
  effects, stays the same, so a still screen redraws its glass without a capture and content scrolling under glass
  captures once a frame. Within an image each band of slots that blur alike keeps its pixels the same way, copied
  from the last image rather than drawn and blurred again, and a slot without frost is a band of its own: dragging
  the lens redraws only its copy's slot, not the dock's haze or the buttons' frost. Not on Skia: an image there keeps
  what it was drawn from as long as it lives, so each capture copied from the last would hold every one before it,
  and memory grows by a capture a frame. A pane gives up its capture, picture and shader both, once it lies out of
  the host's reach or leaves the tree, as under a route that covers it, which keeps it alive while it is not drawn: the
  shader holds the image it last sampled. The dark line along the rim darkens the blurred capture there rather than the
  sharp backdrop, a pixel or two wide.
- A capture holds still while what it shows moves by part of one of its pixels. Impeller blurs a sigma over about
  5.7 pixels from a copy shrunk to what the layer covers, so a band clears all of its rect before its slots draw: when
  it covered only its content, a slot growing or shrinking by a pixel as its pane moved, or one cut off by the screen's
  edge, shrank that copy by other than half, and at density 3 the docked search's standard frost jumped by 1.5/255 every
  1.3 dp it moved. Each picture also lands on a whole pixel of the capture, as text rounds each line to one: otherwise a
  list under the glass moving by part of a pixel jumps its lines one at a time while their rows glide, and the frost
  shimmers every frame (up to 3.6/255 at density 2); rounded, it steps once a pixel of the capture, by under 0.7.
- Measured on an Android emulator rendering in software (SwiftShader, 1080×2400 at density 420), as raster-thread time a
  frame counting the captures that FrameTiming's raster span leaves out, median of three runs, each capture against
  none in a run of its own: scrolling Tools takes 43 ms with none, 6 more with a sigma over one pixel of the capture and
  11 over three; scrolling the dashboard 64, 9 and 19; switching to Proxies 34, 15 and 25; opening a menu 42, 9 and 13;
  closing it 41, 1 and 3; dragging the dock's lens 39, 38 and 42. One pixel adds about half what three do while
  content scrolls, and about as much while a page switches, where the capture's size is not what costs, or while the
  lens moves, which both capture at full resolution. Three was measured before a menu's capture was held to eight
  screen pixels to one, and two, which glass uses, has not been timed. Reading the backdrop under each pane
  instead adds 27 to 61 ms to the same frames. A software renderer weighs passes and texture reads unlike a
  phone's GPU, so the figures rank the captures rather than price them. On a Snapdragon 888 phone (Vulkan, 120 Hz) they
  do not carry over: a trial that drew every band of a capture in one blur pass cut an alert's offscreen passes from
  about 14 to 4 yet saved only 0.35 ms of waiting before the frame started, with raster time, dropped frames and GPU
  work unchanged. What costs there is shading the panes: GPU work (busy share times clock) is about 145 on a still
  page without glass and 375 to 404 with an alert open, of which the alert's pane takes about 110 and its shadow 39.
  A still screen draws no frames.
- Rendered under `flutter test --enable-impeller` at density 3, against a capture with a sigma over three pixels, one
  pixel blurs text under the dark dock into blocks that set 16% of its pixels apart side by side (CIEDE2000 above 2),
  and two sets 0.5% apart. Reading a coarse capture through a bicubic filter barely helps: the blocks are in the
  capture.
- Where a pane's frost is uneven, as along a rim that softens, the shader reads what the capture does not hold as the
  engine's Gaussian, in device pixels, on a Vogel disc of 16 taps up to a sigma of 2 pixels, 32 up to 3.5 and 64
  past it, so no taps lie further apart than 64 leave them at the widest; rendered at density 2.625 the lens moves by
  at most 12/255 on a few pixels from 64 taps throughout.
- The shader works a pane's rim out only where it reaches. `liquidGlassInner` gives the rectangle deeper in than the
  bevel and all the rim draws (the highlight and its tail, the line, the parted colors, the shine's bands), where
  every one of those sums comes to nothing; a pixel inside it takes its sample, tint, contrast and glow by the same
  sums and skips the rest, so a frame is what it was, bit for bit. A lens bends to its middle and a shaded end fades
  without end, so they have no such rectangle; goo takes its first pill. On a
  Snapdragon 888 phone a frame with an alert open takes 17 to 23 of about 375 units less GPU work (busy share times
  clock), a still page 3 to 4 of about 200, and the slowest tenth of the frames of an alert's entry finish 0.5 to
  1.7 ms sooner.
- Glass builds no pipelines ahead of use. A warm-up that rendered panes offscreen once the first frame landed was
  dropped: after an install, with no pipeline cache on disk, it compiled on the raster thread just as the app was first
  used, to spare the first menu and lens only a few pipelines.
- A pane is a rounded rectangle, each corner with its own radius, or the pills of a `GooSurface`.
- Without Impeller's shader filters (Skia on the Intel macOS build and under plain `flutter test`) a pane frosts from
  its capture: blur, saturation, brightness, tint, and a rim, with no refraction; the tint is not thickened there, as it
  is where a pane has no capture, since the capture holds the blur. `flutter test --enable-impeller` runs the shader, so
  `toImage` shows the real glass.
- A popup grows out of its anchor on a platter (`AnchoredPopupRoute`). On glass the platter is a `LiquidGlassPane`
  easing from the button's `regular` glass to the thicker `menu` glass, and the menu's cards stand `bare` while it
  shows, opening and returning, so one pane bends the backdrop at a time. The platter takes the `menu` glass's frost
  from the start and, as the cards do, paints with a `hold` over all it may sweep: the host captures that once and
  keeps it while the pane moves inside, its frost neither grows nor falls by a tenth, as a folding sub menu's glass
  does, and the page holds still, so a menu opening and closing each capture twice rather than every frame.
  On the SwiftShader emulator that cut a menu's frames from 17 render passes to 12.4, against 11.1 without glass, but
  saved time only within noise: what glass still adds there, about half again a frame, is the shader over the
  growing platter. Every pane casts its shadow after itself, over its capture rather than in it: a shadow moving with a
  held pane would renew the capture, and a lens, which reads past its edge, drew speckles and pale arcs from its own.
  `GooSurface` alone draws its shadows before its pane: no caller gives it both glass and shadows, and one that did
  would have to move them after it. Once the returning platter is inside its button, the glass eases back to the button's frost so
  the last frame is the button itself; a falling frost would renew the capture each tenth, about a dozen times, so the
  pane holds one taken at the button's frost (`holdFrost`) and the shader frosts past it until the two meet. Skia has
  no shader to frost past a capture and renews it as before. The anchor's snapshot is taken under
  `LiquidGlass.withoutPanes`: offscreen a pane has no backdrop and would come out a flat tint. A menu opened at a point fades out under the layer a `LiquidGlassFade`
  pushes, so its glass keeps reading the page as it goes.
- The edit menu of a touch selection fades under a `LiquidGlassFade`, as a plain `Opacity` would be a root with nothing
  to read until fully opaque, and its color jumped there. It holds over all it will cover under `steadyFrost`, and both
  keep its haze as well, so it captures once as it opens and not at all as it is pressed or closes. The hold reaches
  past all a press may swell the bar to.
- An alert on glass takes the `alert` glass, the `menu` glass frosted wider, under the `AlertDialog`'s surface, which it lays
  out itself. Its route fades it under a
  `LiquidGlassFade`, so the glass keeps its full blur and fades with the text, as UIKit fades an alert and its glass
  on one layer. Its scrim is a `LiquidGlassVeil`, which the host leaves out of the capture of a pane above it where it
  lies evenly over all the slot shows, under no effect or narrower clip, with nothing drawn over it before the pane:
  the shader lays its color over what the samples come to, the same as blurring it in, since an even color blurs to
  itself. The glass holds its capture over all a press may cover (`hold`), and keeps its frost at 16 dp of the screen
  as it grows in from 1.2 times its size and swells under a press (`steadyFrost`), where it would have frosted up to a
  fifth more while the alert is all but clear, so it captures once as it opens, rather than every frame its scrim
  fades and its size moves, and not at all as it is pressed or closes. Its shadow lies over its capture, as every
  pane's does, which leaves its rim's outermost pixels up to 15/255 lighter and the rest within 2/255 of before. On
  the SwiftShader emulator, median of three alternating runs, that took opening and closing an alert from 45.2 to 42.2
  ms a frame and pressing it from 44.4 to 41.4, in either tier within half a millisecond. Its plain buttons and fields
  fill with `glassFillOf`, black or in dark mode white at 13%: iOS 27 shifts them from the glass under them by about
  30/255, darker or lighter, a blend Flutter has no mode for, which 13% meets over the glass an alert shows on a page.
  Its route dims by `alertScrim`, iOS's fifth in light mode and near half in dark mode, not Material's third, so the
  glass reads the backdrop iOS's reads; under Material's a light alert came out grey. Measured against UIKit over the
  same page, the title sits 21 dp down, a message 6 dp under it and a field 16, the buttons 20 under either; plain
  button labels take the medium weight, and a light message takes `onSurfaceVariant` at 85%, as light as iOS's vibrant
  secondary label. UIKit sets a title with no message centred in the body weight, so an alert with fields
  (`hasFields`) does too, with room for a trailing control's width kept on both sides to hold the title on the alert's
  centre. A destructive action takes `ColorScheme.destructive`, iOS's systemRed: Material's `error` read dull in light
  mode and pink at tone 80 on dark glass.
- A press anywhere on an alert swells the whole alert, glass and content, as UIKit swells it, measured at 4 pt on its
  320 width, and a drag past its edges stretches it about 3 pt; the button under the finger does not swell, it fades
  its fill to 40%, or a dark default button's to 50%, while a dark plain button keeps its fill. `ElasticPress` takes
  the swell and the pull in dp and finds the surface through `panelOf`, since the `AlertDialog` inside spans the screen
  around it.
- The `menu` and `alert` glass follow iOS 27's menus and alerts as the simulator showed them over solid, striped and
  split grounds, keeping the scheme's tint: in light mode the glass passes the backdrop at 45%, doubled in saturation
  and a tenth brighter, within 2/255 of iOS; in dark mode iOS keeps each colour's hue and chroma while it compresses
  white to mid grey and lifts black to 32/255, which the shader matches over solid grounds, within 4/255 and 11 at
  worst, by thickening the scheme's highest container over a light backdrop. The dark fit weighs black and dark grey
  most, the grounds a dark page puts behind it. That `contrast` reads the whole pane's backdrop, not each pixel, so
  over half black, half white the white half shows lighter than iOS's. It reads five points, each as four taps a frost
  sigma apart so that a glyph passing under one does not flicker the tint, but once under a haze or a frost of 8 dp
  or more, which blur a glyph past flickering. iOS frosts an alert at a sigma of about 13 dp
  and a menu at 10 to 13, with no sharp share like the dock's.
- The `menu` glass leaves its rim to a `LiquidGlassRim`, which alerts, menu cards and the platter as it lands draw
  around their panes: the line on the canvas outside the pane, and the highlight in the pane's shader, band by band
  and turn by turn as the fallback draws it in nine even-odd rings, within 12/255 of those. It is shaded unlike the
  bars' rim: as iOS 27 draws it around both, measured in the simulator, the dark
  line lies just outside the glass, darkest along the sides, and the highlight is light added to the glass, brightest
  at the middle of the top and bottom, about half as bright where a corner begins, a fifth where it ends and gone
  down the sides, fading over about 5 dp inward; a menu's line is lighter than an alert's. A menu, glass or solid,
  and a glass alert cast iOS 27's shadow (`menuShadows`) as measured over white below, above and beside them: a
  single wide one set 8 dp down, half again as dark in dark mode. Two blurs of different widths read as a band around
  the card.
- The optics bend with a circular bevel whose width and depth shrink to fit a small pane, so the rim shows the content
  squeezed and mirrored. The materials are iOS 27's as codenameone/CodenameOne#5906 fitted them (`pill` for the dock,
  `regular` for buttons): the backdrop passes through as `offset + scale * saturated backdrop`, the tint at
  `1 - scale` carrying the offset; a dark line takes the outermost pixels because UIKit draws it just outside the
  bounds, on the dock as faint all around as iOS draws it along the top and bottom, since the darker sides iOS draws
  read as brackets on a pale page; a highlight lights the top and bottom, fading over 1.3 dp and, as iOS 27's tab bar
  fades it around its rounded ends, with the square of the normal's upward part; the lifted lens keeps a narrower band.
  Buttons (`regular`, `tinted`) take the rim of iOS 27's glass and bar buttons, measured in the simulator: the line
  darkens toward the sides with the cube of the normal's sideways part, from nothing along a dark button's top and
  bottom, and the highlight fades over 1.2 dp with a sixth of it in a tail to 4.5 dp, dims round the ends far faster
  than the tab bar's, and is partly added as light, so it lifts a pale button as iOS does.
  The line and the highlight keep to the superellipse the pane is clipped to, which the shader traces after the
  engine's `round_superellipse_param.cc`: the circles the optics bend by lie up to half a dp outside it where a long
  side runs into its end, and a line on them breaks there. A test holds the traced curve to the engine's path.
  In dark mode the tint is
  the scheme's `surfaceContainerHighest` at iOS's alpha: iOS's mid grey lifts a dark page into a grey haze. The tint
  thickens over content much darker than it, or with a negative `contrast` much lighter.
- A banner (`BannerHost`, `plugins/prism_ui/lib/banner.dart`, which `PrismApp` mounts) takes the `banner` glass,
  fitted to iOS 27's notification banner in the simulator: it lets a 10 dp stripe through at about a quarter of the
  contrast it passes a solid ground at, the share the `pill` keeps sharp, so it takes the pill's haze, under a tint with
  no `contrast`, since iOS's banner passes the backdrop's lightness through where the buttons' glass thickens over it.
  Over black and white it fills at 131 and 252 in light mode and 29 and 177 in dark mode, against iOS's 131.5, 252, 31
  and 180; iOS's dark banner lifts mid grey further than a tint can. Its rim is the buttons'. A success, warning or
  error banner tints it with the level's container colour at 80%, as a solid banner fills with that colour: the fill
  alone tells the levels apart.
- The `pill`'s frost, line and shadow follow iOS 27's tab bar at rest, measured in the simulator over solid fills and a
  black and white split: 28% of the backdrop shows sharp and 72% through a blur of 15.6 dp, so a stripe under the bar
  spreads over its neighbours; iOS mixes the two brighter toward white, as if it blurred in linear light, which the
  engine's blur cannot. Dark mode draws no line, as iOS draws none along a dark bar's top and bottom. iOS's glass bars
  cast 1.3% black blurred 3.8 dp and dropped 6.5 dp, shading only below and by 3/255 at most in both modes; the glass
  dock, docked search and foot bar leave it out, as it cost 1 to 4 ms a frame on the SwiftShader emulator, and the
  solid dock keeps its wider shadow. The sharp part needs no blur pass of its own, but it is captured at the screen's
  resolution, which is what the haze costs. Its colors are deliberately not iOS's: iOS's
  bar takes no `contrast`, its selection platter is a color matrix of the bar and its icons are vibrant, where the
  dock keeps the theme's.
- The dock and its lens follow UIKit's tab bar as codenameone/CodenameOne#5906 measured it frame by frame: 86 dp a
  destination, a resting lens 8 dp wider, a lift of 16 dp that magnifies what lies inside the lens by 16%, and springs
  taken from the capture; the lens's stretch and squash are a fit to its deformation tables. The lift stays up until it
  has risen fully and the lens has arrived, so a tap pops it all the way, and `ElasticPress` likewise finishes a tap's
  swell on the bar's press spring before it bounces back. The destinations stand on the lifted lens, as iOS draws
  them, so it bends only the bar; what lies inside it is copied, tinted and magnified, into an offscreen layer where
  a second clear pane warps it toward the rim on its own, as liquid_prism read UIKit's displacement inputs on iOS 27.
  The lens follows what iOS 27 shows of it over ramp and line backdrops in the simulator: it reads outward along its
  normal all around, by nothing at the rim and 4.3 dp a 5.5 dp bevel in, easing off toward its middle, so a band
  rings it with what lies right under its rim, drawn out; red and blue part by up to 6.5 dp along its top and bottom
  and about 3.9 dp around its ends, across the band's outer 7 dp. In dark mode both panes brighten what they show by
  a third, as iOS does, and the lens casts a soft shadow 8 dp down. A press lights the bar through `LiquidGlass.glow`:
  a wash over the whole pane, brightest at the finger, that spreads out as it fades. A `pressed` pane, as a glass
  button's or a `TonalButtonGroup`'s is, hears the pointer on what it wraps and lights from the finger the same way.
- A pointer swells the dock to 40% of a press, as iPadOS lifts a bar under its pointer, and a button under
  `TonalButtonTheme` the same way through `ElasticHover`. No Material state layer goes over those buttons: a hover only
  lifts one and a key's focus only rings it. A `TonalButtonGroup` of several also marks the button under the pointer at
  8%, as the dock marks its destination. A hover neither lights the glass nor flows a pane into its neighbors; only a
  press does, so `ElasticPress.liftOf` reads the press alone.
