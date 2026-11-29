# Apple's practices, all of them

Every design practice Apple states or demonstrates for app UI on **macOS, iOS and iPadOS**, in one place: principles and interaction craft, layout and type, color and materials, icons, motion, input, accessibility and writing, every component, every pattern, the system surfaces, and the numbers (HIG, WWDC, community measurements of iOS 26, and AppKit measured live). watchOS, tvOS, visionOS, CarPlay, games and technology integrations (Apple Pay, HealthKit, Siri…) are out of scope.

How it relates to the other references: `apple-craft.md` explains *why* a surface looks expensive or cheap (edges, shadows, material) and maps it to our engine; `apple-evidence.md` holds the primary-source evidence behind that; `layout-type.md`, `appearance.md`, `touches.md` and `effects.md` hold Stencil's measured tables and house recipes. This file is the catalogue: what Apple asks for, rule by rule. It is Apple's guidance, not Stencil policy — §0 distils it, §18 lists where Stencil currently departs from it.

**Reading the bullets.** Each bullet is one practice: **the rule in bold**, then the detail. A platform tag marks platform-specific rules: `[mac]`, `[iOS]`, `[iPad]`, `[iOS/iPad]`; untagged rules apply everywhere. Each subsection opens with a `Source:` line (HIG pages, fetched 2026-11-28; Liquid Glass revision of 2025-12). Facts from elsewhere carry their own tag: **[WWDC NNN @mm:ss]** (transcript timestamps can run up to ~25 s early), **[Runtime: macOS 27.x]** (measured live with AppKit), **[Community]** (outside measurement, with the iOS version), **[HIG archive]** (a web.archive.org snapshot of an older HIG page), **[API]** (Apple developer documentation). `#### Specs` tables hold the numbers; `#### Gaps` say what could not be established.

## Contents

- **0. The system behind the practices** — the ~40 rules every chapter applies
- **1. Interaction craft (WWDC)** — fluid interfaces, springs, design principles, writing, discoverability, navigation, iPad, pointer, keyboard, Mac adaptation, type, symbols, Liquid Glass, haptics, sound, pickers and menus, buttons
- **2. Platforms and principles** — design principles; designing for macOS, iOS, iPadOS, iPhone Duo; branding
- **3. Layout, spacing and typography** — hierarchy, adaptability, safe areas, size classes, device dimensions; text styles, Dynamic Type tables, tracking tables, legibility
- **4. Color, dark mode and materials** — system and dynamic colors, Liquid Glass color, Dark Mode, Liquid Glass and standard materials, vibrancy
- **5. Icons, symbols and images** — SF Symbols, interface icons and standard icon meanings, images, app icons
- **6. Motion** — principles, symbol effects, Liquid Glass motion
- **7. Input and interaction** — pointer (macOS and iPad effects), gestures, keyboards and the full shortcut tables, virtual keyboards, focus and selection, Apple Pencil, Mac Catalyst
- **8. Accessibility, inclusion, writing** — target sizes, contrast, VoiceOver, inclusion, right-to-left, UX writing
- **9. Buttons, menus and toolbars** — buttons, pop-up and pull-down buttons, menus, context, edit and Dock menus, the menu bar item by item, toolbars, share sheet, quick actions
- **10. Windows and presentation** — windows, sheets, alerts, action sheets, popovers, panels, scroll views, page controls
- **11. Navigation and organization** — sidebars, tab bars, tab views, split views, lists and tables, outlines, columns, collections, disclosure, boxes, labels, path controls, status bars, search fields, token fields
- **12. Controls and forms** — text fields, combo boxes, pickers, segmented controls, sliders, steppers, toggles, color and image wells
- **13. Status and data display** — progress, gauges, ratings, charts, text, image and web views
- **14. Patterns** — feedback, loading, launching, onboarding, modality, undo, drag and drop, entering data, search, settings, help, files, full screen, multitasking, accounts, notifications, sharing, haptics, printing, ratings, privacy
- **15. System surfaces and AI** — notifications, Live Activities, widgets, controls, App Shortcuts, generative AI, machine-learning results, audio and video
- **16. iPhone and iPad metrics** — screens and safe areas, bars, margins, lists, search, sheets, alerts, controls, keyboard
- **17. Measured AppKit metrics and timings** — timings, menus, tables, controls, layout, presentation, system colors, measured on macOS 27
- **18. Where Stencil departs from this** — a review list

## 0. The system behind the practices

Read across all chapters and the same few dozen rules keep returning. They are the operating system under every component page; when a case isn't covered, these decide it.

### Structure and hierarchy
- **Content first; controls float above it.** Liquid Glass forms a separate functional layer for navigation and controls; never use it in the content layer, never stack glass on glass, and separate controls from content with a scroll edge effect rather than a solid or semi-opaque band (§3, §4, §10).
- **Hierarchy through layout and grouping, not decoration.** Remove custom bar backgrounds and borders; group with space, alignment and container shapes; put the most important content at the top and leading edge (§2, §3, [WWDC25 356](https://developer.apple.com/videos/play/wwdc2025/356/)).
- **One primary action, ranked by style, not size.** One or two prominent buttons per view at most; options of equal standing share a size; the primary role responds to Return and is never destructive (§9).
- **Never disable navigation; explain emptiness instead.** Tab bar items are never hidden or disabled; sidebars stay at two levels; every hidden pane has several ways back (toolbar button + menu command + shortcut) (§11).
- **Same functionality at every size.** Lay out by size class and available space, never by device or orientation; only how much is visible changes (a tab bar becomes a sidebar) (§3, §11).
- **Keep critical things away from edges people can't see.** On Mac nothing critical sits at the bottom of a window or sidebar (windows get dragged partly off-screen); on iPhone nothing fixed sits in the home indicator's zone (§3, §11, §16).

### Commands and input
- **Every command lives in the menu bar** [mac], in the standard menus and order (App, File, Edit, Format, View, Window, Help), with the standard shortcuts; the menu bar shows unavailable items disabled, context menus hide them (§7, §9).
- **More than one way to do everything.** Gestures mirror buttons, keyboard mirrors pointer, menus mirror toolbars; custom gestures only when necessary and never redefining standard ones (§7, §1).
- **Respond immediately, stay interruptible.** A press shows on touch-down; motion never blocks input; a gesture can be redirected mid-flight; throws land where projected momentum points ([WWDC18 803](https://developer.apple.com/videos/play/wwdc2018/803/), §1).
- **Targets have a floor.** 44×44 pt default, 28×28 minimum on iOS/iPadOS; 28×28 default, 20×20 minimum on macOS; ~12 pt around bezeled controls, ~24 pt around unbezeled ones (§8).
- **The right control for the job.** macOS: checkbox for a single setting, radio buttons for 2–5 exclusive choices, a pop-up button beyond ~5, a switch only for emphasized or group settings; iOS: switches only in list rows; segmented controls ≤5 segments on iPhone, text or images but not both; a pull-down needs ≥3 items (§9, §12).
- **Keyboard focus is for content.** Text fields, search fields and list items take focus (ring for fields, whole-row highlight for lists); buttons, sliders and toggles are reached through Full Keyboard Access, not app-added focus (§7).

### Presentation and flow
- **One modal at a time.** Never stack modals or show two alerts; one sheet, popover or alert at a time; on Mac a sheet blocks only its parent window; confirm before a dismissal that loses content (§10, §14).
- **Undo beats confirmation.** Label undo with its result ("Undo Typing"), allow unlimited undos, show the result; confirm only what can't be undone, and style as destructive only destruction people didn't explicitly choose (§9, §14).
- **The best loading finishes before anyone notices.** Show something immediately, make progress determinate when the duration is known, never morph a spinner into a bar, and say what's happening in specific words (§13, §14, §15).
- **Feedback in proportion to significance.** Quiet in-place changes for routine results, alerts only for what people need to know now; haptics paired with a visible change and used for their documented meanings (§14, [WWDC17 813](https://developer.apple.com/videos/play/wwdc2017/813/)).
- **Settings live in one place** [mac]: the App menu item and ⌘, open a settings window titled after the current pane, with a fixed toolbar, dimmed minimize/zoom, reopening on the last pane; never a settings button in a toolbar; never duplicate system settings (§14).
- **Teach through the interface, once.** Explain a gesture only if it's used repeatedly, and only once; prefer visible cues (a grabber, clipped content, a knob); tips ≤3 steps, at most about once a day; onboarding brief, tutorials optional and never shown again once skipped (§1, §14).

### Visual language
- **Color means something or it isn't there.** Use it sparingly, for primary actions, status and selection; on glass, color the background of the one primary action, never symbols or text, never several controls; every custom color has light, dark and increased-contrast variants (§4).
- **Contrast floors.** ≥4.5:1 for text up to 17 pt, ≥3:1 at 18 pt or bold; custom colors aim for 7:1; text must survive 200% scaling (iOS) (§8).
- **Text sizes.** Default/minimum 13/10 pt on macOS, 17/11 pt on iOS/iPadOS; hierarchy by weight at the same size (macOS Headline and Body are both 13); avoid light weights; tight leading only in height-limited rows of one or two lines (§3).
- **Symbols match text.** SF Symbol weight matches the adjacent text weight; scale adjusts emphasis; the container picks outline (toolbars) or fill (tab bars); familiar icons for familiar actions (§5).
- **Geometry is derived.** Fixed, capsule or concentric radii (inner = outer − padding, with a fallback); small macOS controls stay rounded rectangles, large ones become capsules (§3, §1).
- **Motion is brief, purposeful and cancellable.** Avoid motion on frequent interactions; symbol effects carry fixed meanings (bounce = an action happened, pulse/breathe = ongoing, replace = a state change); Reduce Motion swaps travel for fades and drops depth and blur (§6, §8).

### Words
- **Buttons are verbs; menus are title case; more input means an ellipsis.** "Add to Cart", "Rename…"; tooltips start with a verb, don't repeat the control's name, ≤60–75 characters, sentence case, no period (§8, §9, §14).
- **Errors are instructions next to the problem.** "Choose a password with at least 8 characters", beside the field, validated at the right moment (email on leaving the field, new user names before leaving); never "we" (§8, §12).
- **Specific beats generic.** Status text names the work ("Summarizing key themes from your notes"), alert buttons name the outcome ("Keep Subscription", not "Cancel/Confirm"), AI output is labeled and correctable (§1, §15).

### Accessibility and adaptivity
- **Every element has a label; nothing relies on color alone.** Support VoiceOver, Dynamic Type (iOS), Reduce Motion, Reduce Transparency (frostier glass), Increase Contrast (black/white elements with contrasting borders), and right-to-left mirroring with its exceptions (never reverse the digits of a number; don't flip photos, logos, universal signs, real-world objects or controls that point to an actual direction) (§8).
- **Respect system state.** Light/dark, accent color, Focus modes and interruption levels; never duplicate a system setting inside the app (§4, §14, §15).

## 1. Interaction craft (WWDC)

These are the principles behind Apple's "feel" that the HIG states only in a line, taken from Apple design sessions with timestamps. They cover motion and gesture physics, writing, discoverability, navigation, iPad/Mac adaptation, type, symbols, sound and haptics. The practices that matter most:
- **Respond instantly** and let every gesture be interrupted and redirected mid-flight.
- **Track the finger one-to-one** and hand release velocity to a spring, projecting momentum to choose where things land.
- **Default to springs with no bounce;** add overshoot only when a gesture carries momentum.
- **Keep spatial paths symmetric and behaviors consistent** across the app.
- **Write short, specific, human labels,** and teach gestures through visible cues instead of explanations.

### Designing Fluid Interfaces (WWDC18 803)
Source: [WWDC18 803 Designing Fluid Interfaces](https://developer.apple.com/videos/play/wwdc2018/803/) · [slides PDF](https://devstreaming-cdn.apple.com/videos/wwdc/2018/803lpnlacvg2jsndx/803/803_designing_fluid_interfaces.pdf)

#### Principles
- **Respond instantly to every interaction.** People are "really, really sensitive to latency"; any lag adds mental burden and the tool stops feeling like an extension of you. The slides demo 10 ms, 50 ms, 100 ms and 200 ms of lag. [WWDC18 803 @5:33](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Look for delays everywhere, not just in swipes.** Taps, presses and every interaction must respond instantly; watch for latencies and timers that creep in during design. [WWDC18 803 @6:23](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Allow constant redirection and interruption.** People change their minds mid-motion; the iPhone X home gesture is "fully redirectable" across its two axes (home vertically, apps horizontally), so you can head home, peek at multitasking and change course. [WWDC18 803 @6:49](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Let thought and gesture happen in parallel.** A non-redirectable design forces think → decide → gesture → release; a redirectable one is "way faster than thinking before doing", because it is one gesture, not several. [WWDC18 803 @8:32](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Make new gestures discoverable along the path of existing ones, and let people layer gestures.** Examples: swipe home then page the Home Screen mid-flight; interrupt a launching app to go to multitasking; throw back a wrong app; interact with an app while it is still launching. [WWDC18 803 @8:57](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Detect changes in motion from the motion itself, not timers.** The multitasking pause is detected from the spike in finger acceleration ("the faster you stop, the faster we can detect it"); waiting for low velocity over time was too slow. [WWDC18 803 @10:37](https://developer.apple.com/videos/play/wwdc2018/803/) · [@11:02](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Maintain spatial consistency: things leave and return along symmetric paths.** It matches object-permanence memory; a pushed view slides in from the right and leaves to the right, which also tells people they can drag it back that way. [WWDC18 803 @11:52](https://developer.apple.com/videos/play/wwdc2018/803/) · [@12:44](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Don't send an element out along a different path than it came in, unless you mean sent somewhere.** Sliding in from the right and dismissing downward "feels disconnected and confusing". [WWDC18 803 @13:09](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Hint in the direction of the gesture.** The intermediate state should grow from the initial toward the final state; Control Center modules grow "up and out towards your finger" as you press, then pop open. [WWDC18 803 @13:36](https://developer.apple.com/videos/play/wwdc2018/803/) · [@14:01](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Keep touch interactions lightweight but amplify their output.** A short input becomes a big result: build an inertial profile from position, velocity, speed and force, and extend it (scrolling preserves the flick's momentum; swipe-home needs little screen time). [WWDC18 803 @14:26](https://developer.apple.com/videos/play/wwdc2018/803/) · [@15:17](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Respond satisfyingly to taps too, not only swipes.** The response signals that the interface understood you. [WWDC18 803 @16:36](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Rubber-band at boundaries instead of stopping dead.** Hard stops feel "harsh and disconcerting", and people can't tell a frozen phone from one at the edge of the content. [WWDC18 803 @17:01](https://developer.apple.com/videos/play/wwdc2018/803/) · [@17:27](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Hand off smoothly when tracking passes from one object to another.** Dragging up the Dock and then the app: both move in smooth curves, with no moment where one hits a wall and the other takes over. [WWDC18 803 @17:53](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Design smooth frames of motion: "it's not just about framerate. It's what's in the frames."** Too much change between adjacent frames strobes; 60 fps allows faster movement than 30 fps without strobing. [WWDC18 803 @18:44](https://developer.apple.com/videos/play/wwdc2018/803/) · [@19:34](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Encode motion within each frame with motion blur or motion stretching.** The app-launch icon stretches elastically toward the app on open and the other way on close. [WWDC18 803 @19:59](https://developer.apple.com/videos/play/wwdc2018/803/) · [@20:26](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Work with behavior rather than animation.** Treat motion as a conversation between the person and the object, not a prescribed curve. Give conceptually heavier things more mass (app cards) than light ones (photos). [WWDC18 803 @20:53](https://developer.apple.com/videos/play/wwdc2018/803/) · [@21:20](https://developer.apple.com/videos/play/wwdc2018/803/)

#### Dynamic motion
- **Replace call-and-response timed animations with continuous, always-running behaviors.** In a fluid interface control shifts to the person, and the designer's job becomes designing how motion behaves in concert with the interaction. [WWDC18 803 @24:04](https://developer.apple.com/videos/play/wwdc2018/803/) · [@24:30](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Keep motion seamless: unbroken position curves, no sudden changes of direction, even when new behaviors (friction) join.** [WWDC18 803 @26:37](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Draw on physical-world behavior for believability, not literal simulation.** "Believable" is "the most important thing". [WWDC18 803 @27:53](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Preserve momentum on release and use consistent friction.** Scroll content coasts to a stop with constant friction, which makes it "predictable, and very easy to master". [WWDC18 803 @28:45](https://developer.apple.com/videos/play/wwdc2018/803/) · [@29:11](https://developer.apple.com/videos/play/wwdc2018/803/)
- **End motion imperceptibly.** No discernible stop moment, so content always feels ready to be grabbed again; "You don't have to wait for anything to finish." [WWDC18 803 @29:11](https://developer.apple.com/videos/play/wwdc2018/803/) · [@29:36](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Use elasticity to return things to rest.** App open/close and the post-rubber-band pull-back both use an elastic behavior pulling the value to its target. [WWDC18 803 @30:51](https://developer.apple.com/videos/play/wwdc2018/803/) · [@31:18](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Model elastic behavior as a spring pulling the current value toward a target.** Mass (inertia, overshoot), stiffness (force) and damping (friction) stay behind the scenes. [WWDC18 803 @31:44](https://developer.apple.com/videos/play/wwdc2018/803/) · [@32:40](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Tune springs with two designer-facing values: damping and response.** Damping runs from 100% (no overshoot) to 0% (oscillates forever); response sets how quickly the value tries to reach the target. Technical names: "damping ratio and frequency response". [WWDC18 803 @34:22](https://developer.apple.com/videos/play/wwdc2018/803/) · [@35:12](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Avoid the word "duration" for elastic behaviors.** The spring is always moving and ready to retarget. [WWDC18 803 @34:47](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Start at 100% damping.** Devices are tools; "A spring doesn't need to overshoot," and smooth motion doesn't distract from the task. [WWDC18 803 @36:03](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Reward a gesture's momentum with a little overshoot.** Without it, motion after a momentum gesture "can often feel broken or unsatisfying". Music: tapping the mini player opens Now Playing at 100% damping (a tap has no momentum); swipe-to-dismiss uses 80% damping. [WWDC18 803 @36:28](https://developer.apple.com/videos/play/wwdc2018/803/) · [@37:22](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Use bounce as a functional hint.** The cover-sheet Flashlight bounces on a light tap, teaching that a firmer press activates it (it requires an intentional gesture so it doesn't turn on by accident). [WWDC18 803 @37:48](https://developer.apple.com/videos/play/wwdc2018/803/) · [@38:13](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Extend behaviors beyond motion into light, color, sound and haptics.** Pairing motion with sound and haptics turns scrolling into a tactile interface. [WWDC18 803 @38:38](https://developer.apple.com/videos/play/wwdc2018/803/) · [@39:04](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Stay in character: treat behaviors as one family.** Flick scrolling and tap-status-bar-to-top use different behaviors but should feel the same; once people learn one behavior they pick up others, "because we learn through repetition". [WWDC18 803 @39:54](https://developer.apple.com/videos/play/wwdc2018/803/) · [@40:45](https://developer.apple.com/videos/play/wwdc2018/803/)
- **For swipes and throws, read intent from the motion and pick the endpoint it implies.** The FaceTime PiP has four invisible corner endpoints; choosing the nearest by position alone forces a drag past halfway and ignores flicks. [WWDC18 803 @41:35](https://developer.apple.com/videos/play/wwdc2018/803/) · [@43:17](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Project momentum with scrolling's deceleration and send the object to the endpoint nearest the projection.** The projected position is never shown; it reuses people's learned sense of how far scrolled content travels. [WWDC18 803 @44:35](https://developer.apple.com/videos/play/wwdc2018/803/) · [@45:27](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Projection formula (slides): `project(v, r) = (v / 1000) × r / (1 − r)`, where `r = UIScrollView.DecelerationRate.normal`; projected = value + project(velocity).** Its slide code comment: "distance travelled after decelerating to zero velocity at a constant rate", and is then used to retarget the spring. [WWDC18 803 @46:19](https://developer.apple.com/videos/play/wwdc2018/803/) · [slides](https://devstreaming-cdn.apple.com/videos/wwdc/2018/803lpnlacvg2jsndx/803/803_designing_fluid_interfaces.pdf)
- **Project scale and rotation too, not just position.** [WWDC18 803 @47:11](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Make bounciness purposeful and balance character with utility.** [WWDC18 803 @48:01](https://developer.apple.com/videos/play/wwdc2018/803/)

#### Gestures
- **Highlight a button immediately on touch-down, but confirm only on touch-up.** [WWDC18 803 @50:07](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Add an extra margin around the tap area.** It makes taps comfortable and avoids accidental cancellation when the touch drifts. [WWDC18 803 @50:32](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Let people cancel by dragging out, and re-arm by dragging back.** Lifting outside cancels; returning re-highlights and allows the tap. [WWDC18 803 @50:57](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Start a swipe only after hysteresis: "usually 10 points in iOS."** That is also the moment to lock its direction (horizontal vs vertical). [iOS] [WWDC18 803 @51:49](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Keep the grab point: preserve the touch's position relative to the content and never snap the content's center to the finger.** [WWDC18 803 @52:15](https://developer.apple.com/videos/play/wwdc2018/803/)
- **On release, use the touch history (velocity), not the last position.** That transfers the motion into the content fluidly. [WWDC18 803 @52:15](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Track one-to-one while dragging.** It is a core iOS principle; people notice instantly when content stops tracking, and that break itself signals the end of the content. [WWDC18 803 @52:40](https://developer.apple.com/videos/play/wwdc2018/803/) · [@53:05](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Give continuous feedback throughout every interaction.** The Flashlight button scales with touch pressure, confirming the press and teaching that harder pressing activates it. [WWDC18 803 @53:30](https://developer.apple.com/videos/play/wwdc2018/803/) · [@53:55](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Avoid recognizers that fire only at the end of a gesture (e.g. `UISwipeGestureRecognizer`).** Use raw touches or continuous recognizers that expose position, velocity, pressure and touch size. [iOS] [WWDC18 803 @54:22](https://developer.apple.com/videos/play/wwdc2018/803/) · [@54:47](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Detect competing gestures in parallel from the start, then cancel the others once intent is clear.** Waiting for the final gesture adds delay (example: Contacts press-to-preview vs scroll). [WWDC18 803 @55:12](https://developer.apple.com/videos/play/wwdc2018/803/) · [@55:39](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Avoid double-tap where you can: it delays every single tap.** In Photos, double-tap-to-zoom delays tap-to-show-chrome by "about half a second". [WWDC18 803 @56:04](https://developer.apple.com/videos/play/wwdc2018/803/) · [@56:32](https://developer.apple.com/videos/play/wwdc2018/803/)

#### Teaching and process
- **Teach hidden gestures with portable visual cues.** Clip a scrolling list at the bottom edge to show there is more, use a page indicator for paged content, and a grabber for sliding panes. [WWDC18 803 @57:50](https://developer.apple.com/videos/play/wwdc2018/803/) · [@58:15](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Elevate interactive elements onto a separate plane.** The switch knob floats above the track to read as grabbable. [WWDC18 803 @58:40](https://developer.apple.com/videos/play/wwdc2018/803/) · [@59:05](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Make the discrete animation match the gesture so one teaches the other.** Safari's close button slides the tab left, hinting that you can swipe it left yourself. [WWDC18 803 @59:30](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Use explicit explanations sparingly.** Only explain a gesture that is used repeatedly in many places, explain it once up front, then reinforce it; never explain intermittently used gestures, because people won't remember. [WWDC18 803 @59:55](https://developer.apple.com/videos/play/wwdc2018/803/) · [@60:20](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Let people discover the interface through play.** Prototype, watch how you and others fiddle with it, and reinforce what they find. [WWDC18 803 @60:45](https://developer.apple.com/videos/play/wwdc2018/803/) · [@61:10](https://developer.apple.com/videos/play/wwdc2018/803/)
- **Design interaction together with visuals, and build interactive demos.** "The interactive demo we think is really worth a million static designs"; it also sets the goal for implementation. [WWDC18 803 @62:02](https://developer.apple.com/videos/play/wwdc2018/803/)

### Animate with springs (WWDC23 10158)
Source: [WWDC23 10158 Animate with springs](https://developer.apple.com/videos/play/wwdc2023/10158/) · [SwiftUI `Spring.init(duration:bounce:)`](https://developer.apple.com/documentation/swiftui/spring/init(duration:bounce:))

- **Keep both position and velocity continuous.** A jump in either feels unnatural; a toggle knob that starts or stops with a velocity jump "doesn't feel right". [WWDC23 10158 @1:48](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@2:14](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Be cautious with linear animation.** Reserve it for specialized cases such as a repeating spinner; for movement it is non-physical and feels out of place. [WWDC23 10158 @3:58](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Use springs whenever an animation may start from a gesture.** Ease-in-out can't take an initial velocity, so a thrown object "jerks to a halt" as the gesture ends; springs pick up the gesture's velocity. Springs are the only animation type that keeps continuity both from rest and from a velocity. [WWDC23 10158 @4:51](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@5:48](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Don't equate springs with bounce.** Non-bouncy springs are used "all over iOS"; what matters is the gradual, believable approach to rest. [WWDC23 10158 @6:15](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@6:41](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Let properties finish at different times, and stagger them on purpose.** Physical objects don't stop in sync; the iOS app launch combines different springs with different start and end times. [WWDC23 10158 @7:36](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@8:05](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Configure springs by duration and bounce, the parameters Apple adopted across its design and engineering.** Mass, stiffness and damping are unintuitive for UI. [WWDC23 10158 @9:24](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@9:51](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Know the three shapes: bounce > 0 bouncy (overshoots), 0 smooth (critically damped, long tail), < 0 flattened (overdamped).** Bounce is a percentage: up to 100% for bouncy, 0 to −100% for flattened; in code −1.0…1.0. [WWDC23 10158 @10:18](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@18:39](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **At bounce 100% the spring is an undamped cosine and the duration equals its period.** For very bouncy springs `duration` is the period of oscillation; otherwise it is "approximately equal to the settling duration" ([Spring docs](https://developer.apple.com/documentation/swiftui/spring/init(duration:bounce:))). [WWDC23 10158 @12:07](https://developer.apple.com/videos/play/wwdc2023/10158/) · [docs](https://developer.apple.com/documentation/swiftui/spring/init(duration:bounce:))
- **Retarget mid-flight, keeping the current velocity.** An interrupted spring uses its velocity at retarget time as the initial velocity toward the new target, so interruptions feel smooth. [WWDC23 10158 @14:42](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Use flattened (negative-bounce) springs to model decaying velocity like a scroll view's.** [WWDC23 10158 @16:00](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Never gate user-facing changes on the settling duration.** It is unpredictable; `duration` is a "perceptual duration" chosen to stay stable as the other parameters change. SwiftUI completion handlers use the perceptual duration. [WWDC23 10158 @16:26](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@16:51](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@17:16](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **A spring is SwiftUI's default animation: plain `withAnimation` uses one.** [WWDC23 10158 @17:16](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Start from the presets (`.smooth`, `.snappy`, `.bouncy`) and tune them for the context.** Change the duration (`.snappy(duration: 0.4)`) or add relative extra bounce. Docs: [smooth](https://developer.apple.com/documentation/swiftui/animation/smooth) has "no bounce", [snappy](https://developer.apple.com/documentation/swiftui/animation/snappy) a "small amount of bounce", [bouncy](https://developer.apple.com/documentation/swiftui/animation/bouncy) a "higher amount of bounce". Preset values: see touches.md (smooth .5/0, snappy .5/.15, bouncy .5/.3). [WWDC23 10158 @17:45](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@18:13](https://developer.apple.com/videos/play/wwdc2023/10158/) · [docs](https://developer.apple.com/documentation/swiftui/animation/snappy)
- **Use the same duration/bounce parameters in UIKit and Core Animation.** [WWDC23 10158 @18:39](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Conversion (the video page's Code tab, snippet "19:26 - Spring Parameter Conversion", not the transcript): mass = 1; stiffness = (2π ÷ duration)²; damping for bounce ≥ 0 is printed "1 − 4π × bounce ÷ duration", and for bounce < 0 "4π ÷ (duration + 4π × bounce)".** The bounce ≥ 0 line evaluates as (1 − bounce) × 4π ÷ duration, which matches the 25.1 and 21.4 damping figures in touches.md. [WWDC23 10158 @19:26](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Choose the duration for pacing first, then the bounce for character.** [WWDC23 10158 @20:25](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Read bounce qualitatively.** 0 is smooth and gradual, ~15% is "brisk" but not yet bouncy, ~30% is noticeably bouncy. "Be cautious about using values higher than around 0.4", which feel exaggerated for UI. [WWDC23 10158 @20:50](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@21:17](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **When unsure, use bounce 0 (the default).** Add bounce for playfulness or physicality, e.g. at the end of a gesture. [WWDC23 10158 @21:17](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@21:45](https://developer.apple.com/videos/play/wwdc2023/10158/)
- **Keep spring values consistent with the app's character (serious or playful, relaxed or fast-paced).** [WWDC23 10158 @21:45](https://developer.apple.com/videos/play/wwdc2023/10158/) · [@22:10](https://developer.apple.com/videos/play/wwdc2023/10158/)

### Essential Design Principles (WWDC17 802)
Source: [WWDC17 802 Essential Design Principles](https://developer.apple.com/videos/play/wwdc2017/802/)

- **Make every screen answer the wayfinding questions.** "Where am I? Where can I go? What will I find when I get there? What's nearby? And how do I get out?" Without these answers people feel lost. [WWDC17 802 @9:28](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Use system navigation chrome as the wayfinding system.** Nav-bar title and selected tab say where you are; tab bar and content say where you can go and what's nearby; simple, recognizable tab glyphs with understandable labels say what's there; the back button is the exit route and names the area you're in. [WWDC17 802 @9:54](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Audit the app one screen at a time against those questions.** If a screen doesn't answer them clearly, "there is some work to be done." [WWDC17 802 @10:20](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Make wayfinding more specific the deeper people go, and always provide a clear exit.** Good systems list general locations, add detail inside each, highlight the current location relative to others, and offer a way back to somewhere familiar to start over. [WWDC17 802 @8:36](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Provide all four kinds of feedback: status, completion, warning, error.** Feedback must be "clear, immediate, and understandable." [WWDC17 802 @12:26](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Show status clearly and directly, repeating it where a mistake would be costly.** A car shows the gear twice. Camera uses three cues for recording: red dot, running timecode, record-button state. Mail's unread dots and Calendar's declined markers help people prioritize. [WWDC17 802 @13:17](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Give every action some form of confirmation feedback.** Lock sound, mark-unread and delete animations: discreet and non-invasive, "but they're hard to ignore." It can be more obvious when the moment calls for it (Apple Pay animation plus sound). Automatic actions especially need it, like a car's doors auto-locking. [WWDC17 802 @16:18](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Warn in advance about likely errors.** Use status indicators, messages, sounds, or all of them. [WWDC17 802 @16:18](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Prevent errors before reporting them: use inline form validation.** Real-time feedback on which values will be accepted lets people correct course before they hit an error later. [WWDC17 802 @17:09](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Infer what people meant and do something reasonable instead of throwing an error.** Things 3 turns the nonexistent "June 31" into July 1, with no alert or warning. [WWDC17 802 @17:34](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Design interactions over time, not as static screens.** Feedback answers "What can I do? What just happened? What is currently happening? And what will happen in the future?" Treat it as a conversation with the user. [WWDC17 802 @18:25](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Test by explaining: have a first-time user think aloud, explain the app to them, then compare what you said with what the UI says.** What you had to say fills gaps the design leaves. [WWDC17 802 @19:16](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Keep controls and key information clearly visible.** Usability goes up greatly when controls and information can be seen; feedback no one sees doesn't matter. [WWDC17 802 @20:06](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Surface key status at higher levels; don't remove it just to look cleaner.** Removing Mail's badges would cut clutter but force people to open each message. [WWDC17 802 @21:23](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Don't hide primary navigation in a hamburger menu.** With Clock's tabs in a hamburger, people couldn't see what else the app offers. [WWDC17 802 @21:49](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Weigh visibility against density.** Densely packed interfaces can overwhelm and slow decisions, especially for new users. [WWDC17 802 @21:49](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Represent similar features in similar ways; inconsistency undermines usability.** This covers symbols, terms, and where and how controls are arranged (brake left, accelerator right). [WWDC17 802 @22:41](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Follow platform conventions: iconography, terminology, navigation schemes, common workflows.** People's expectations come mostly from other apps on the platform. [WWDC17 802 @24:23](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Use the platform's glyph, not your cross-platform or web one.** On iOS, share is the box-with-up-arrow "sharrow." Reusing another platform's share glyph for cross-platform consistency is "a perfectly rational and reasonable thing to do, but it is not the right call." [WWDC17 802 @25:14](https://developer.apple.com/videos/play/wwdc2017/802/) · [@24:49](https://developer.apple.com/videos/play/wwdc2017/802/) · [@25:39](https://developer.apple.com/videos/play/wwdc2017/802/) [iOS]
- **Be consistent unless you have a very strong justification not to.** Do try new ideas, but inconsistent icons and labels trip people up. [WWDC17 802 @26:05](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Keep the app internally consistent.** Give glyphs one visual style, and limit fonts, sizes, and colors. Matching parts convey integrity and deliberate choices; "Being consistent takes self-control and restraint." [WWDC17 802 @26:30](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Match people's mental model (system model plus interaction model).** A system that matches feels intuitive; one that breaks expectations feels unintuitive. [WWDC17 802 @31:34](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Don't make something look familiar but behave differently.** The "Morty faucet" looked normal but worked differently. Labels and small changes to form are remedies that get overlooked. [WWDC17 802 @33:41](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Change an existing app's mental model only for proven, clear wins.** Changes to long-lived products are always hard to adjust to. Never change "just for the sake of it"; test until your change is objectively better, then push through. [WWDC17 802 @34:31](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Place controls near the objects they affect (proximity).** Closeness implies a connection and is ergonomic: the control is within reach where interest is highest. [WWDC17 802 @35:48](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Group related controls and separate unlike ones.** Grouping shows relationships and gives a design structure (shade switch kept apart from light switches; Keynote's toolbar placement; Sketch's clustered tools). [WWDC17 802 @37:31](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Rely on proximity and grouping more as the interface gets bigger.** It matters most on Mac, but still holds on iPad and iPhone. [WWDC17 802 @38:50](https://developer.apple.com/videos/play/wwdc2017/802/) [mac]
- **Map controls to what they affect, in motion and in arrangement.** An up/down control for a shade; switch order mirrors the light layout. If a control needs a label, the mapping is unclear: a telltale sign, and a poor fix because reading is slow and doesn't build memory. [WWDC17 802 @39:40](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Match the control's geometry to the property.** Horizontal slider for a horizontal property; a dial for rotation, not a slider or stepper. [WWDC17 802 @40:55](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Prefer direct manipulation: the best mapping is the most direct.** Pointer on macOS, gestures on iOS: more straightforward, intuitive, and precise. [WWDC17 802 @40:55](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Make affordances obvious with minimal cues.** Sliders afford dragging, dials rotating, buttons tapping or clicking. Rounded corners can be enough to signal a button; a knob's subtle shadow signals it moves independently of the track. [WWDC17 802 @44:44](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Use animation to signal affordance.** Weather's content nudges up when tapped, hinting that it scrolls. [WWDC17 802 @45:35](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Make it clear what is interactive.** Otherwise people try unsupported interactions and confuse controls with non-interactive objects. [WWDC17 802 @46:00](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Use progressive disclosure: simple first, complexity hidden, one decision at a time.** Earlier choices can make later options irrelevant, so don't show those. [WWDC17 802 @47:41](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Apply the 80/20 rule: surface the most useful 20% and hide the other 80%.** Beware: disclosure can bury functionality people would have wanted. [WWDC17 802 @48:58](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Model it on the print dialog: show only printer, copies, and page range; keep the rest one click away.** This lowers the chance novices change settings they don't understand, while experts reveal what they need. [WWDC17 802 @50:14](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Use reflectional symmetry for balance and translational symmetry for order.** Center key elements on a median line and counterbalance the rest (Weather, Camera, Clock, Phone). Repeat like elements at an even cadence (Clock's city list). [WWDC17 802 @54:54](https://developer.apple.com/videos/play/wwdc2017/802/)
- **Don't overdo any principle.** "Too much feedback is annoying. Too much visibility is distracting. Too much progressive disclosure can make work flows inefficient." Weigh each by platform, screen size, use case, and user experience level. [WWDC17 802 @57:29](https://developer.apple.com/videos/play/wwdc2017/802/)

### The Qualities of Great Design (WWDC18 801)
Source: [WWDC18 801 The Qualities of Great Design](https://developer.apple.com/videos/play/wwdc2018/801/)

- **Make nothing random; every detail should be considered.** "If something is quality, it implies that there is nothing random about it." Great designs are organized and show a thought process, and people can see that. [WWDC18 801 @8:14](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Sweat the little things; inconsistency in small details reads as poor craft.** For example, panel gaps of uneven width. [WWDC18 801 @9:31](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Never make people feel uncomfortable, dumb, or inconvenienced.** Quality means not painful in any way: mentally, physically, or emotionally. [WWDC18 801 @4:47](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Keep the UI in the background so concentration goes to the task.** The interaction should be "obvious, and blatantly unspoken, and just completely in the background." [WWDC18 801 @5:12](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Design for others' experience, not your own taste.** Take yourself out of the equation and make it good for as many people as possible, or for the target audience. [WWDC18 801 @12:06](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Don't neglect secondary surfaces such as Settings; intentions are felt.** A rushed settings UI hurts how people feel about the whole app. [WWDC18 801 @18:07](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Earn trust by keeping the promise on every touchpoint.** App Store screenshots, description, review replies, and the UI all communicate quality. Don't label yourself "quality"; it has to be earned. [WWDC18 801 @20:40](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Keep apps simple: don't try to do more than needed, and do it really well.** [WWDC18 801 @23:14](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Make infrequently used apps instantly understandable through familiar navigation and gestures.** "Launch the app, I totally get it, and I can get the task done." [WWDC18 801 @24:31](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Don't let the app distract or burden people.** Mental energy belongs to real life; out-of-place elements break focus. [WWDC18 801 @24:57](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Polish until things line up exactly as intended, including how they feel.** Swipe animations should track the swipe gesture precisely. [WWDC18 801 @26:43](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Teach through active discovery, not tooltips or pointing arrows.** People remember what they discover themselves. Front-loading instruction robs them of curiosity, and tooltips mostly reassure the designer. [WWDC18 801 @28:24](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Design to be timeless and durable, not trendy.** It should still be good after 5 years and memorable after 10. [WWDC18 801 @31:24](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Aim for a substantial positive effect on people's lives.** [WWDC18 801 @32:14](https://developer.apple.com/videos/play/wwdc2018/801/)
- **When words fail, critique shape by drawing exaggerated caricatures.** This helps others see a subtle flaw the way you see it. [WWDC18 801 @36:06](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Never assume a design works: prototype and test it in context with real people.** Answer "why is this good?" with evidence. [WWDC18 801 @38:15](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Put the solution in front of users and add only what they need.** "If we need to do more, we'll do more." The best small decisions take a long time to reach, and adding people won't speed that up. [WWDC18 801 @40:23](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Accept, sort, and prioritize feedback without defensiveness.** You develop blind spots after using your own work; trusted fresh eyes catch them. [WWDC18 801 @42:07](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Know what you don't know; be modest.** Your habits and opinions are not always correct, nor the only ones. [WWDC18 801 @43:47](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Ask skeptical questions from other perspectives.** Will it work for someone in a wheelchair? For someone who has never used the app? For someone coming from a PC to a Mac? [WWDC18 801 @45:03](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Set expectations for how you communicate when a team forms.** Share goals and priorities up front. [WWDC18 801 @46:20](https://developer.apple.com/videos/play/wwdc2018/801/)
- **Make a great design seem effortless and recede from consciousness.** "You're not at all aware of an interface which has been well designed." [WWDC18 801 @49:45](https://developer.apple.com/videos/play/wwdc2018/801/)

### Intentional Design (WWDC18 802)
Source: [WWDC18 802 Intentional Design](https://developer.apple.com/videos/play/wwdc2018/802/)

- **Aim for "simple" and "natural": comfort and confidence without having to learn.** A simple app feels like an extension of what people know and flows from what they expect. [WWDC18 802 @1:49](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Radically simplify based on context of use.** Consider where, when, and in what state people launch the app (jetlagged, lost), then remove UI so they can focus on their need. iTranslate Converse is essentially one big hold-to-talk button that a stranger can use cold. [WWDC18 802 @6:05](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Keep few interactive elements during the core activity, away from the grip area.** Vanido's only control sits top-left, so you can hold the phone like a mic without accidentally exiting. [WWDC18 802 @8:31](https://developer.apple.com/videos/play/wwdc2018/802/) [iOS]
- **Remove UI with care.** Radical removal is risky and can be jarring if done wrong; reduce the risk by orienting around what people really want. [WWDC18 802 @8:57](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Dig past superficial needs to the real problem (deep understanding).** Surface needs often mask deeper ones; solving them may not solve the person's problem. [WWDC18 802 @9:22](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Remove choices that cause inertia.** Streaks Workout asks for movements once, then a single tap with a duration starts a workout; the app picks sequence and reps. "Each step… requires a choice." [WWDC18 802 @12:23](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Drop a literal metaphor when its constraints add work.** A literal deck of cards meant four suits capped the movements and people had to remember a suit-to-movement mapping. Keep the spirit (randomness, surprise) instead. [WWDC18 802 @14:58](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Make personas and journeys feel like real people, or they mislead.** Artificial, corny artifacts don't build shared empathy. [WWDC18 802 @16:38](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Use extreme focus: design for a specific, intimately known edge user.** The Rollaboard served pilots (≈0.1% of 1% of travelers) and became the default for everyone. An edge case can make the design more coherent, simpler, and reach more people. [WWDC18 802 @21:47](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Make it personal, with personality built for specific people.** Carrot Weather's voice channels the developer's family. Spicy copy is memorable in the right context. [WWDC18 802 @25:39](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Let people dial down a strong personality.** Carrot offers a personality slider from the default toward less or more edge. [WWDC18 802 @26:31](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Personality only works on top of a solid app.** Key information stays super readable and well organized, with simple navigation; edgy text "would be less funny… if the app didn't work." [WWDC18 802 @26:56](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Question patterns you apply on autopilot.** Internalized patterns make you efficient and consistent but stop you from noticing new problems and asking "why does this thing need to be this way?" [WWDC18 802 @29:06](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Don't name a tab "Home".** It's overly broad, generic, "a copout": it avoids deciding and masks what the app does. "Home" fits browsers and Finder but not an app's tab bar. [WWDC18 802 @32:06](https://developer.apple.com/videos/play/wwdc2018/802/) [iOS/iPad]
- **Make tab bar icons and labels as direct as possible; the tab bar is a high-level map of the app.** Directness limits what each tab holds and creates predictability, so people don't hunt to learn what the app does. [WWDC18 802 @31:15](https://developer.apple.com/videos/play/wwdc2018/802/) [iOS/iPad]
- **Communicate directly by drawing on what people already know from the platform and the world.** Indirect labels feel safe but "mask utility." [WWDC18 802 @33:22](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Respect a metaphor's physical properties.** Tinycards: cards have dimension, a periodic pulse invites interaction, and a tap flips to the second side. Done well, people become immersed and forget the UI. [WWDC18 802 @34:13](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Once people are immersed, you can extend the metaphor to surprise and delight.** Gorogoa's cards tear off and stitch themselves into scenes. [WWDC18 802 @35:30](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Bend a metaphor only when it extends utility, value, or delight.** That's why a Home tab fails. [WWDC18 802 @36:47](https://developer.apple.com/videos/play/wwdc2018/802/)
- **Slow down and challenge the obvious.** Intent means switching off the automatic part of your brain so decisions become conscious. [WWDC18 802 @38:31](https://developer.apple.com/videos/play/wwdc2018/802/)

### Writing Great Alerts (WWDC17 813)
Source: [WWDC17 813 Writing Great Alerts](https://developer.apple.com/videos/play/wwdc2017/813/)

- **First ask whether you should use an alert at all.** [WWDC17 813 @0:46](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Use alerts for three things: correcting errors, requesting access to user data, and announcing major updates.** For access requests, use the system format and explain concisely what data is requested and how it will be used. [WWDC17 813 @1:12](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Announce updates judiciously and sparingly.** Only for problems that merit immediate attention, such as critical security fixes, or features that truly benefit people; not every update merits an alert. [WWDC17 813 @1:37](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Don't use alerts for non-essential content; they are disruptive by design.** Ask "do people really need to know this, and do they need to know this now?" Unless the answer is a resounding yes, don't interrupt. [WWDC17 813 @2:02](https://developer.apple.com/videos/play/wwdc2017/813/) · [@2:29](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Keep alerts lightweight: no lengthy content, no long lists of choices.** They exist for quick, informed decisions. Alerts are not settings or multiple-choice questions; leave those to larger UI. [WWDC17 813 @2:54](https://developer.apple.com/videos/play/wwdc2017/813/)
- **If an alert fills most of the viewport, cut it down or move tasks to larger elements.** [WWDC17 813 @3:45](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Don't expose technical data in alerts, especially error codes.** Alerts are not diagnostic tools. [WWDC17 813 @3:45](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Don't use alerts to fix preventable problems.** State rules (such as password rules) on the main screen and disallow invalid input, rather than alerting afterward. [WWDC17 813 @4:11](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Don't duplicate the tasks of other UI elements.** [WWDC17 813 @4:40](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Title: state the main point in one sentence or less.** [WWDC17 813 @5:30](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Message: add brief extra information only if needed, such as the cause of the error or the reason for the request.** [WWDC17 813 @5:30](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Offer actions that are easy to understand and perform.** [WWDC17 813 @5:30](https://developer.apple.com/videos/play/wwdc2017/813/)
- **If an action leads outside the app or to another state, take people there.** Don't leave it to the Back button, the Home button, or the main screen. [WWDC17 813 @5:56](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Make the alert understandable from the title and buttons alone, without the message.** [WWDC17 813 @5:56](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Answer three questions: what happened, why people are seeing this, and how to proceed.** [WWDC17 813 @6:21](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Be specific (name the file) and avoid vague, tentative instructions with several possible outcomes.** Replace "No / Yes" with clear actions people understand without rereading the message. [WWDC17 813 @6:47](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Always check the finished alert for ambiguity, even when it follows the guidelines.** "Cancel download?" with buttons "Cancel / OK" is confusing. Rephrase the title, name the file, and repeat the outcome in the button labels. [WWDC17 813 @8:02](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Avoid platitudes, jargon, and filler.** [WWDC17 813 @9:21](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Use correct formatting, spelling, and punctuation.** [WWDC17 813 @9:46](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Match the editorial voice to your audience.** [WWDC17 813 @9:46](https://developer.apple.com/videos/play/wwdc2017/813/)
- **Review every alert in the app.** Remove the ones you don't need and make the rest work harder. [WWDC17 813 @10:36](https://developer.apple.com/videos/play/wwdc2017/813/)

### Writing for interfaces (WWDC22 10037)
Source: [WWDC22 10037 Writing for interfaces](https://developer.apple.com/videos/play/wwdc2022/10037/)

- **Make writing part of design from the start, not filler added later.** "The earlier you make writing a part of the process of designing your app, the better the experience will be"; writing includes words, their structure, timing, and the feeling they create. [WWDC22 10037 @1:54](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Use PACE: Purpose, Anticipation, Context, Empathy.** Pace = natural flow: "knowing what to say, how to say it, and when." [WWDC22 10037 @2:20](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Find the single most important thing someone needs to know on each screen.** That is the screen's purpose; convey it through information hierarchy (the order of elements); put it at the top, e.g. "Share Your Name and Photo with Friends." [WWDC22 10037 @3:12](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Make headers and buttons clear on their own.** People don't read screen text in order; supporting text can be smaller. [WWDC22 10037 @3:38](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Know what to leave out.** Keep, cut, or move ideas based on purpose; an oversized secondary button (Emergency call) wrongly implies it's required. [WWDC22 10037 @4:04](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Let imagery carry what it already says; aim for simplicity.** Revised screen: headline just "Temperature", thermometer image shows it's hot, one sentence, button just "Emergency". [WWDC22 10037 @4:56](https://developer.apple.com/videos/play/wwdc2022/10037/) · [@4:31](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Tell people why a feature exists.** "It's not a secret!" Intro screens state the benefit ("Reducing screen time is one of the best things you can do before bed"). [WWDC22 10037 @5:21](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Give every screen and every flow a purpose.** Defining the flow's purpose and each step's keeps screens brief and removes unnecessary steps; welcome people in and teach what they need at the start. [WWDC22 10037 @5:50](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Represent your app's values in the text, even at a space cost.** Apple gives privacy info real space because privacy is a core value. [WWDC22 10037 @6:46](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Set expectations at the end of a flow when it isn't done yet.** "Almost Ready … card activation may take a few minutes," expect a notification. [WWDC22 10037 @7:11](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **When stuck on wording, go back to the screen's purpose.** [WWDC22 10037 @7:11](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Treat the UI as a conversation and anticipate the likely choice.** Clock's sheet puts "Change Next Alarm Only" first because that's what people usually mean. [WWDC22 10037 @7:40](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Develop voice first, then vary tone.** Ask what your app would and would not say; consider the audience's vocabulary (game vs bank vs kids). [WWDC22 10037 @8:58](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Keep a list of commonly used terms.** Shapes a voice reusable on website, emails, other communication. [WWDC22 10037 @9:24](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Match tone to what people are going through.** Calm, clear tone in stressful moments ("It looks like you've taken a hard fall" / "I'm okay"); one consistent voice, tone changes by situation. [WWDC22 10037 @9:24](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Use exclamation points rarely.** OK for celebrations (a 35‑day Move streak); "they can look silly when they're frequent." [WWDC22 10037 @9:51](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Always answer "what comes next?"** Anticipate the next question or action (Breathe: "Now inhale…"; Maps: "8 minutes to Home … traffic is light"). [WWDC22 10037 @10:17](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Write for the person's real-world context outside the app.** Quiet home vs busy airport, driving or cooking vs full attention; mid‑activity show one large clearly labeled button ("Record Outdoor Walk"), more detail once they stop. [WWDC22 10037 @11:36](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Place instructions where the eye already is.** Panorama text sits right below the arrow "because that's where you're looking." [WWDC22 10037 @12:30](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Use alerts to confirm an action or make a choice; they are interruptions.** Show them in context (location permission at app open) and say how the permission will be used. [WWDC22 10037 @12:56](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Phrase destructive alerts as a specific question with matching buttons.** "Remove iPhone?" → Remove / Cancel; destructive button red on the left, Cancel on the right dismissing with no action. [WWDC22 10037 @13:24](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Don't use "Cancel" where it's ambiguous.** Wrong: "Confirm Cancellation" with Cancel/Confirm; right: "Cancel Platinum Subscription?" with Cancel Subscription / Keep Subscription and a brief body; avoid vague phrases like "this plan". [WWDC22 10037 @13:51](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Label alert buttons with the specific action, never Yes/No.** Reading only the buttons should make the choice clear. [WWDC22 10037 @15:12](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Error messages must say what went wrong and how to fix it.** Wrong: "Oops! you can't do that", raw error code, "Sorry, bad input", redundant Okay/Cancel; right: name the problem, give the fix, primary button goes to the fix ("Add Payment Method"), secondary "Not Now". [WWDC22 10037 @15:38](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Use interjections and apologies sparingly.** "oops!"/"uh-oh" can sound patronizing; "please"/"sorry" can sound insincere. [WWDC22 10037 @15:38](https://developer.apple.com/videos/play/wwdc2022/10037/) · [@16:05](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Make empty states useful: say what's missing and how content will appear.** Podcasts: "No Saved Episodes … Save episodes you want to listen to later, and they'll show up here"; whimsical idioms ("Nothing strike your fancy?") may not translate and give no guidance. [WWDC22 10037 @16:31](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Write for everyone in simple, plain language.** Idioms and humor can be misunderstood or not translate; some phrases exclude people. [WWDC22 10037 @17:49](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Let layout adapt to localization.** Text grows/shrinks, some scripts need more vertical space (Thai), text wraps to more lines (Dutch), RTL (Hebrew); weekday abbreviations are 1 letter in US English, 2 in Catalan, none in Arabic. [WWDC22 10037 @18:41](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Give every element thoughtful, descriptive accessibility text, including symbols, graphs, images.** For VoiceOver users, labels "will be some people's entire experience"; describe intention as well as appearance ("as if sharing a secret"). [WWDC22 10037 @20:31](https://developer.apple.com/videos/play/wwdc2022/10037/) · [@20:58](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Avoid unnecessary gender references.** Describe Memoji as "person", not "man"/"woman". [WWDC22 10037 @21:23](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Review and update your app's language often.** Language evolves; so should your words. [WWDC22 10037 @21:51](https://developer.apple.com/videos/play/wwdc2022/10037/)
- **Read your writing out loud.** It should sound conversational, like talking to a friend; catches repetition, grammar mistakes, typos. [WWDC22 10037 @22:47](https://developer.apple.com/videos/play/wwdc2022/10037/)

### Add personality to your app through UX writing (WWDC24 10140)
Source: [WWDC24 10140 Add personality to your app through UX writing](https://developer.apple.com/videos/play/wwdc2024/10140/)

- **Treat voice as the constant and tone as the variable.** Voice = brand and values in words, the things that don't change; tone = how voice adapts to the situation. [WWDC24 10140 @1:28](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Apple's voice: clarity, simplicity, friendliness, helpfulness.** Keeping these in mind makes Apple UI "feels distinctly Apple". [WWDC24 10140 @1:28](https://developer.apple.com/videos/play/wwdc2024/10140/) · [@1:55](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Keep screens focused on what people need to know.** Pairing screen: friendly greeting ("Good morning"), one clear sentence, a learn-more text link, a button reusing the sentence's verb ("Start Pairing"); not technical or dry. [WWDC24 10140 @1:55](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Keep button verbs consistent with the body text.** "pair" in the sentence → "Start Pairing" on the button. [WWDC24 10140 @2:50](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Celebrate accomplishments; exclamation marks only when the moment earns it.** 100th workout: "Don't stop now!" — "fun, but it's not too much". [WWDC24 10140 @3:19](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **For serious news, be direct and give all the data.** "High heart rate" headline; sentence with exact values (120 BPM, 10 minutes, 9:59 AM) so people can decide what to do. [WWDC24 10140 @3:45](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Define your voice by imagining the app as a person.** Write adjectives on sticky notes, group similar ones into themes; 2–3 themes become the voice (investment app: smart, motivating; kids savings app: kind, fun, encouraging); keep outliers as reference. [WWDC24 10140 @6:21](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **First write down what your app does and who it's for.** [WWDC24 10140 @5:30](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Use the welcome screen to showcase voice.** Apple pattern: friendly "Welcome", three bullet features each with a clear, simple heading ("Market Data") and a helpful detail line. [WWDC24 10140 @9:25](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Rewrite generic copy toward specific, voice-matching copy.** "Save your money" → "Customize your long-term investment strategy" (active verb, specific outcome, audience); for kids → "save up to buy something you want". [WWDC24 10140 @11:06](https://developer.apple.com/videos/play/wwdc2024/10140/) · [@10:16](https://developer.apple.com/videos/play/wwdc2024/10140/) · [@12:01](https://developer.apple.com/videos/play/wwdc2024/10140/) · [@13:18](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Modulate tone by dialing voice qualities up or down, never fully off.** Simplicity and friendliness pull against each other; e.g. award: friendliness + clarity up ("Three cheers!"), helpfulness down. [WWDC24 10140 @15:05](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **When someone is blocked, turn helpfulness and clarity up, friendliness down.** "Cellular Data is Turned Off." / "Turn on cellular data or use Wi‑Fi to access data." — tell exactly what to do "and then gets out of the way"; repetition is fine when clarity is paramount. [WWDC24 10140 @16:53](https://developer.apple.com/videos/play/wwdc2024/10140/) · [@17:21](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **For a new-feature intro, headline is the feature name; friendliness via relatable examples.** "Work Focus" plus concrete use cases; simplicity may give a bit. [WWDC24 10140 @17:47](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Some qualities are always on.** E.g. "smartness" isn't dialed. [WWDC24 10140 @18:43](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Tone in four steps.** Pick four voice qualities, place them on a spectrum, decide the balance for the situation, write. [WWDC24 10140 @19:10](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Never trade usefulness for personality.** Look for special moments where personality can shine. [WWDC24 10140 @19:35](https://developer.apple.com/videos/play/wwdc2024/10140/)
- **Read aloud; avoid jargon; write inclusively.** Ask "Does this sound like the best version of your app?"; jargon makes people feel left out. [WWDC24 10140 @20:00](https://developer.apple.com/videos/play/wwdc2024/10140/)

### Make a big impact with small writing changes (WWDC25 404)
Source: [WWDC25 404 Make a big impact with small writing changes](https://developer.apple.com/videos/play/wwdc2025/404/)

- **Simplify.** It's Apple writers' most frequent advice; "your app doesn't have a minimum word count", don't fill empty space. [WWDC25 404 @0:07](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Remove filler adverbs and adjectives.** "Simply enter your license plate number to quickly pay" → "Enter your license plate number to pay for parking"; fillers make assumptions about context. [WWDC25 404 @1:51](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Keep a descriptive word only when it clarifies behavior.** "Feed your pets when you’re away" gains "automatically" — "automatically" names the differentiating feature; ask "Does each word add value?" [WWDC25 404 @3:11](https://developer.apple.com/videos/play/wwdc2025/404/) · [@4:01](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Cut interjections and pleasantries that add no meaning.** "Uh oh"/"oops"/"oh no" in errors sound unserious; "We're sorry" in an alert sounds insincere and distracts from the purpose. [WWDC25 404 @4:01](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Don't minimize or punctuate away a problem.** "10 short minutes!" makes light of it; avoid unnecessary punctuation as filler. [WWDC25 404 @5:19](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Avoid repetition; merge restated ideas.** "We're running late… won't make it on time… in 10 minutes" → headline "Delivery delayed 10 minutes"; "UX writing is all about economy of language." [WWDC25 404 @6:11](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Lead with the why.** "To do or get one thing, first do another thing": "Keep your streak going by solving today's crossword"; "To get reservation updates, enter your phone number." Works for errors, notifications, tips. [WWDC25 404 @7:02](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Keep a word list of terms to use, terms to avoid, and a definition.** E.g. use "alias", not Handle/User Name/Title ("The player’s in-game name, shown to other players, Not used to sign in."); start any time, one word at a time. [WWDC25 404 @9:12](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Use the same term everywhere.** "Choose your alias", "Find an alias", "A player with the alias…" — never "user name"/"player name". [WWDC25 404 @11:23](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Use the Apple Style Guide when unsure of a term.** [WWDC25 404 @12:39](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Use the same button name for the same action.** Repeated "Next" across a flow builds trust through consistency; add button labels to the word list. [WWDC25 404 @13:58](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Headline instructs; description adds new info (the why), not a restatement.** "Find a quiet place…" / "Too much background noise can cause inaccurate results". [WWDC25 404 @14:24](https://developer.apple.com/videos/play/wwdc2025/404/)
- **Read your writing out loud to catch filler and repetition.** [WWDC25 404 @15:18](https://developer.apple.com/videos/play/wwdc2025/404/)

### Discoverable design (WWDC21 10126)
Source: [WWDC21 10126 Discoverable design](https://developer.apple.com/videos/play/wwdc2021/10126/)

- **People should know what they can do, and how, before touching anything.** Definition of a discoverable interface. [WWDC21 10126 @0:37](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Don't rely on onboarding tutorials.** People skip them and won't remember; the interface must stand on its own — learning by doing beats instructions. [WWDC21 10126 @1:31](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Five fundamentals.** Rank features, use familiar words/symbols as visual cues, hint at gestures, group content by behavior, convey control over personalized content. [WWDC21 10126 @2:22](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Make essential features immediately visible; non-essential may take navigation.** Rank features by importance from the user's view ("About Us" is low). [WWDC21 10126 @3:12](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Avoid the hamburger menu.** When closed, people don't know what's inside; prefer a tab bar showing top features. [WWDC21 10126 @4:27](https://developer.apple.com/videos/play/wwdc2021/10126/) [iOS]
- **Don't hide features for minimalism.** "The most minimal user interfaces might not be usable or simple"; hidden features go unfound or forgotten. [WWDC21 10126 @5:21](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Don't cram too many tabs.** Six tabs shrinks tap areas and adds complexity. [WWDC21 10126 @5:46](https://developer.apple.com/videos/play/wwdc2021/10126/) [iOS]
- **Put features front and center if they are the app's main point or used frequently.** Put them in the tab bar, aligning reachability with frequency. [WWDC21 10126 @6:12](https://developer.apple.com/videos/play/wwdc2021/10126/) [iOS]
- **Place by frequency.** Prominent create button at top of its list; search at top (less reachable is OK for less frequent use); rarely changed preferences behind a profile icon (an extra tap is fine). [WWDC21 10126 @7:07](https://developer.apple.com/videos/play/wwdc2021/10126/) [iOS]
- **Know your audience to decide what to spell out.** General-audience apps have little tolerance for learning; give in-use visual cues instead of multi-step onboarding. [WWDC21 10126 @8:24](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Rely on familiar real-world and platform knowledge.** Back chevron top-left needs no extra cue; unique designs need words or on-screen elements. [WWDC21 10126 @9:15](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Label icons; even recognizable ones are vague.** Book icon? camera = photo, scan, QR? Label it ("New"). [WWDC21 10126 @10:06](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Solve the blank page problem with example inputs.** Suggest search types (ingredients, places, friends). [WWDC21 10126 @10:57](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Teach in context with animation, state, and haptics.** Camera outline guides framing, shutter disabled with an explanation until valid, outline changes and haptic marks the moment — info when relevant, not upfront. [WWDC21 10126 @11:50](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Use the platform's accepted gestures; mimic real life for new ones.** Standard: Tap, Swipe, Long Press, Pan, Pinch, Rotate — expected to work the same everywhere; custom gestures suit games/immersive apps. [WWDC21 10126 @13:07](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Beware conflicting gesture expectations.** Double tap = like (social) vs zoom (Photos/Maps); show a visible Like button, double tap as shortcut. [WWDC21 10126 @14:26](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Gestures are shortcuts, not replacements.** Always provide a clearly legible primary way to do the same action. [WWDC21 10126 @14:52](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Keep an explicit back button even with swipe-to-dismiss.** [WWDC21 10126 @15:44](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Make transitions move in the gesture's direction.** Tapping back triggers a slide-down that hints swipe down works. [WWDC21 10126 @15:44](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Show peeking neighbors to hint horizontal swiping.** [WWDC21 10126 @16:10](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Organize content by people's behavior and motivation, not by raw attributes.** Ingredient categories don't scale; restaurants / friends match how people discover toast. [WWDC21 10126 @17:52](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Add a personalized section for large catalogs.** Not needing search is a sign content is discoverable. [WWDC21 10126 @20:03](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Make categories visible at a glance.** Group into sections with header titles; an unsorted wall of equal items overwhelms. [WWDC21 10126 @21:20](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Invite explicit feedback with clear consequences.** Heart read as "favorite"; iOS can only un-love after love; thumbs up/down still ambiguous; "Suggest toast like this" / "less" states the effect. [WWDC21 10126 @22:37](https://developer.apple.com/videos/play/wwdc2021/10126/) · [@23:27](https://developer.apple.com/videos/play/wwdc2021/10126/) · [@24:47](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Disclose implicit inputs behind recommendations.** "Because you added avocado toast." [WWDC21 10126 @25:13](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Let people edit recommendations easily — not behind "More Options".** Inline text button "edit suggestion" → "Suggest Less…"/"Stop Suggesting…" with the same thumbs-down icon as elsewhere; descriptive labels, icons reinforce. [WWDC21 10126 @27:52](https://developer.apple.com/videos/play/wwdc2021/10126/)
- **Prototype, show people, iterate.** "Great design requires trial and error." [WWDC21 10126 @30:01](https://developer.apple.com/videos/play/wwdc2021/10126/)

### Make features discoverable with TipKit (WWDC23 10229)
Source: [WWDC23 10229 Make features discoverable with TipKit](https://developer.apple.com/videos/play/wwdc2023/10229/)

- **Use tips to teach a new feature, reveal a hidden one, or show a faster way.** [WWDC23 10229 @0:52](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Title = direct action phrase naming the feature; message = memorable benefit or instruction.** So people know why and can do it alone later. [WWDC23 10229 @1:48](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Tips must be actionable, instructional, easy to remember.** Not for promotions, error messages, improvements needing no action, or anything too complicated to read in the moment. [WWDC23 10229 @2:15](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Add an icon tied to the feature, app tint color.** E.g. star for favoriting. [WWDC23 10229 @3:08](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Optional action button to settings, or link to more resources.** [WWDC23 10229 @3:36](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Popover tip points at an element without changing the screen; inline tip reflows UI so nothing is blocked.** Place either close to the relevant element. [WWDC23 10229 @4:02](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Show tips only to people who'd benefit, never in the way.** Not to those who already found the feature or rarely use the app; avoid spammy/irrelevant education. [WWDC23 10229 @5:22](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Let people discover organically before nudging.** E.g. after visiting the view 3 times in the past 5 days. [WWDC23 10229 @6:39](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Never show multiple tips at once; pace them.** E.g. one per 24 h (`.daily`) or 60 min (`.hourly`); `.immediate` only when education is truly needed now. [WWDC23 10229 @9:18](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Dismiss a tip once the person performs the action or ignores it.** Invalidate on `.userPerformedAction`; cap with `.maxDisplayCount` (e.g. 5). [WWDC23 10229 @11:01](https://developer.apple.com/videos/play/wwdc2023/10229/)
- **Don't re-teach on another device.** Sync tip status via iCloud when features are identical. [WWDC23 10229 @11:52](https://developer.apple.com/videos/play/wwdc2023/10229/)

### Explore navigation design for iOS (WWDC22 10001)
Source: [WWDC22 10001 Explore navigation design for iOS](https://developer.apple.com/videos/play/wwdc2022/10001/)

- **Navigation should give enough familiarity that it goes unnoticed.** Deviating from expectations feels hard to use. [WWDC22 10001 @0:26](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Tab bar = top-level content reflecting an already-clear information hierarchy.** Sections meaningful and descriptive. [WWDC22 10001 @1:49](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Tabs should tell what the app does via concise labels.** [WWDC22 10001 @2:39](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Balance functionality across tabs; don't overload the first.** Unrelated features on one tab force scrolling and mental parsing. [WWDC22 10001 @3:04](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Do a few things really well; derive tabs from why people use the app.** Each tab self-contained (Places tab holds only place content). [WWDC22 10001 @5:15](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Avoid a catch-all Home tab duplicating functionality.** Duplicated actions confuse and disrupt hierarchy; duplicating content organized differently is fine. [WWDC22 10001 @8:21](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Never force someone to change tabs automatically.** Tab-jumping from a view element is "jarring and disorienting". [WWDC22 10001 @10:30](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Keep the tab bar persistent; never hide it during push navigation.** Preserves state in each tab across hierarchies. [WWDC22 10001 @10:30](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Use clear, concise tab labels representative of the content.** [WWDC22 10001 @11:20](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Push (slide right→left) to drill into hierarchy; modal for a self-contained task.** Content gets more specific with fewer options as you push. [WWDC22 10001 @13:06](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Back button shows the previous screen's title.** Nav bar titles orient people. [WWDC22 10001 @15:48](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **A disclosure chevron always means push.** Any other transition breaks the UI's promise. [WWDC22 10001 @16:16](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Flip push direction for RTL languages.** [WWDC22 10001 @16:41](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Push for frequently toggled or long-dwell workflows.** Messages chats push; modals would add friction. [WWDC22 10001 @17:08](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Present modals from the bottom, covering the tab bar, to enforce focus.** [WWDC22 10001 @18:49](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Use modals for simple tasks, multi-step tasks, or full-screen content.** [WWDC22 10001 @19:17](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Modal nav bar: title, bold affirmative-verb preferred action on the right, Cancel on the left.** Disable the preferred action until required input exists. [WWDC22 10001 @21:03](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Confirm Cancel only if data was entered.** Otherwise dismiss immediately. [WWDC22 10001 @21:53](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Use the close "X" only for minimal-interaction, no-input modals.** With input, labeled actions avoid "what happens if I tap close?" [WWDC22 10001 @22:18](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]
- **Limit modals over modals.** Allowed for self-contained sub-workflows. [WWDC22 10001 @23:10](https://developer.apple.com/videos/play/wwdc2022/10001/) [iOS]

### Designed for iPad (WWDC20 10206)
Source: [WWDC20 10206 Designed for iPad](https://developer.apple.com/videos/play/wwdc2020/10206/)

- **Design an iPad app for what's unique to iPad, not as halfway between Mac and iPhone.** The Mac has the biggest screens and most precise input; iPhone is quick access on the go via Multi-Touch; "Just because the iPad is in the middle, that doesn't mean it's just halfway." [iPad] [WWDC20 10206 @0:55](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Flatten your app's navigation.** "Avoid big full-screen transitions in favor of updating part of the screen at a time"; Photos replaced full-screen slides (leaving empty space) with a sidebar so switching sections is one tap. [iPad] [WWDC20 10206 @2:42](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Keep navigation and content visible together so drop targets are already on screen.** With the sidebar visible, albums are ready as drop targets as soon as a drag starts. [iPad] [WWDC20 10206 @3:35](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Show more content; tune density.** Files switched to significantly smaller icons that are still big enough to see, read and tap, showing "almost 300% as many"; iPadOS 13 Files showed only 12 icons. "As long as your text is readable, you should see if you can show more on screen." [iPad] [WWDC20 10206 @4:54](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Keep people in context instead of overlaying.** File renaming moved inline so neighbouring names stay usable as reference; "wherever you have an overlay or you're blocking out part of the screen, see if you can keep people in context." [iPad] [WWDC20 10206 @6:10](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Use popovers only when the arrow gives useful context.** A Calendar event popover shows where the event sits in the day (good); a popover pointing at a "Calendars" button gives no context, so it moved to the same level as the events with results shown instantly. [iPad] [WWDC20 10206 @6:36](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Audit modal sheets and popovers; put controls at the same level when possible.** Ask whether they give useful context or block other parts of the app. [iPad] [WWDC20 10206 @7:29](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Use modals even less on Mac; use them on compact devices when room is short.** Macs have bigger screens and windows; on iPhone don't squeeze multiple pieces of UI onto one screen—modals remain a great choice there to focus on one piece of content. [WWDC20 10206 @7:55](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Go deep with immersive layouts where the device "becomes" the content.** Photos editing puts controls on the left and right edges for two-handed holding and never covers the photo; Music Now Playing takes the whole display. [iPad] [WWDC20 10206 @8:48](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Start with Multi-Touch: big friendly tap targets and fast fluid gestures.** Make the touch experience great before adding other inputs. [iPad] [WWDC20 10206 @10:08](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Add keyboard shortcuts for all common actions; when on the fence, add it.** Shortcuts help heavy users without getting in anyone else's way, and translate to Mac via Catalyst. [iPad] [WWDC20 10206 @10:33](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Extend pointer support to custom controls.** Built-in controls already support the trackpad. [iPad] [WWDC20 10206 @10:58](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Support Scribble in custom text controls.** System text controls get it free; people expect it to work in every app. [iPad] [WWDC20 10206 @11:25](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Support modifier keys combined with touch and trackpad.** Safari: Command-tap opens in new tab, Option-tap downloads, Ctrl-tap shows options; support standard Option-drag to copy and Shift-tap to select a group. [iPad] [WWDC20 10206 @12:16](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Combine inputs into one interaction.** E.g. Loom: touch a dial to pick the frame while drawing with Pencil. [iPad] [WWDC20 10206 @13:10](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Always stay responsive, even while animating.** Menus can be scrubbed in a single gesture while still animating in; never make people wait for an animation to finish before acting. [WWDC20 10206 @13:37](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Let non-conflicting gestures pass through dismissal.** A tap outside a menu only dismisses it, but starting a scroll outside dismisses the menu and scrolls the content underneath in one gesture. [WWDC20 10206 @14:28](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **When always responsive, animations give context instead of getting in the way.** Complaints of slow animations come from having to wait for them. [WWDC20 10206 @15:21](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Replace sparse tab bars with a sidebar on large displays.** Home went from tab → popover → room → switch to one tap per room, plus drag to reorder. [iPad] [WWDC20 10206 @15:46](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Sidebar: support Edit mode, drag-to-add shortcuts, spring-loaded folders, collapsible groups.** [iPad] [WWDC20 10206 @16:39](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Sidebar can tuck away via a toggle and return as an overlay by left-edge swipe; the overlay re-hides as soon as you interact with content.** Tapping the toggle again restores it without overlay behavior. [iPad] [WWDC20 10206 @17:32](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Switch the sidebar to overlay automatically in portrait and in Split View multitasking.** Ensures enough horizontal space for content. [iPad] [WWDC20 10206 @17:58](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Three-column layouts on all iPads: swipe from left for the third column; keep pulling for the next.** Collapses back to two columns when done. [iPad] [WWDC20 10206 @18:49](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Put existing tabs at the top of the sidebar as the tab-bar equivalent.** Whatever is there reads as the most important places. [iPad] [WWDC20 10206 @21:59](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Keep the tab bar in compact width and on iPhone, with the same top-level items as the sidebar.** The sidebar is only for regular width. [iOS/iPad] [WWDC20 10206 @21:59](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Below primary navigation, add long lists of user-generated content nested under collapsible headers.** E.g. albums, playlists; two routes to the same content is "totally fine"—treat items as shortcuts. [iPad] [WWDC20 10206 @22:25](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Resist surfacing your entire app in the sidebar.** If it needs lots of scrolling and expanding, it no longer serves as a quick jumping-off point. [iPad] [WWDC20 10206 @23:18](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Put add buttons at the bottom of each user-configurable sidebar section.** Creates content inline where it's used. [iPad] [WWDC20 10206 @23:45](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **For hierarchical apps, put top-level items at top and shortcuts below; browse deep hierarchy in the content area, not the sidebar.** [iPad] [WWDC20 10206 @24:10](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Don't use sidebars in compact width; convert to tab bars or table rows. Don't mix sidebars and tab bars in the same view.** They're two presentations of the same content; mixing confuses navigation. [iOS/iPad] [WWDC20 10206 @24:37](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Use outlined glyphs in the sidebar; keep filled glyphs for the tab bar.** [iOS/iPad] [WWDC20 10206 @25:29](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Support drag into sidebar folders and drag onto the sidebar to create a shortcut.** [iPad] [WWDC20 10206 @25:55](https://developer.apple.com/videos/play/wwdc2020/10206/)
- **Default to placing toolbar buttons at the top on iPad; move them to the bottom in compact width.** Often possible for one-, two- and three-button toolbars. [iPad] [WWDC20 10206 @26:47](https://developer.apple.com/videos/play/wwdc2020/10206/)

### Elevate the design of your iPad app (WWDC25 208)
Source: [WWDC25 208 Elevate the design of your iPad app](https://developer.apple.com/videos/play/wwdc2025/208/)

- **Use a sidebar for apps with numerous sub-views or deeply nested content.** Mail lists all mailboxes and accounts, exposing hierarchy at the top level and flattening navigation. [iPad] [WWDC25 208 @1:26](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Let the sidebar morph into a tab bar and back; let people choose.** The tab bar is more compact so the app shows more content and feels more immersive. [iPad] [WWDC25 208 @2:22](https://developer.apple.com/videos/play/wwdc2025/208/)
- **If unsure, start with a tab bar.** It can morph into a sidebar as the app scales over time. [iPad] [WWDC25 208 @2:47](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Treat orientation and floating windows as width changes; make navigation reflow to any width.** A sidebar can morph to a tab bar in portrait; apps without tab bars collapse columns. [iPad] [WWDC25 208 @2:47](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Make layout changes on resize non-destructive.** "Resizing an app should not permanently alter its layout. Be opportunistic about reverting back to the starting state." [iPad] [WWDC25 208 @3:42](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Extend content beneath the toolbar and sidebar with the scroll edge effect.** Especially valuable in small floating windows; you can see which row scrolled and by how much. [iPad] [WWDC25 208 @4:08](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Wrap your toolbar around the window controls so they sit inline on its leading edge.** Existing controls shift right to avoid occlusion. [iPad] [WWDC25 208 @5:27](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Don't rely on the compatibility placement above the toolbar.** It reserves a permanent safe area that wastes room; wrapping reclaims space for content without enlarging the window. [iPad] [WWDC25 208 @5:53](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Open each document in its own window; don't "Open in Place".** Replacing the one window's document clears prior context; additive windows persist until closed. [iPad] [WWDC25 208 @7:16](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Give every window a unique, descriptive name such as the document title.** The app menu lists open windows, useless if names are generic. [iPad] [WWDC25 208 @7:45](https://developer.apple.com/videos/play/wwdc2025/208/)
- **The pointer tracks input 1:1; it no longer magnetizes or rubber-bands to targets.** iPadOS 26 replaces the circular pointer with a precise shape. [iPad] [WWDC25 208 @8:40](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Hover feedback is a Liquid Glass highlight platter over the hovered button, not the pointer morphing.** In multi-button glass clusters the highlight quickly catches up to the pointer when the target changes; test your app for unexpected results. [iPad] [WWDC25 208 @9:07](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Menu bar order: app menu, system default menus, then custom menus.** Revealed by moving the pointer to the top edge or swiping down. [iPad] [WWDC25 208 @10:28](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Populate each menu with every action that relates to its name.** [iPad] [WWDC25 208 @10:54](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Order menu items by frequency of use, not alphabetically; group related actions into sections; move secondary actions into a submenu when long.** [WWDC25 208 @11:21](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Give each menu item a symbol matching how it appears in the app, and keyboard shortcuts for the most common actions.** The menu becomes a mental map of the app. [WWDC25 208 @11:21](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Populate the View menu with your tabs (with shortcuts) and the sidebar toggle.** [WWDC25 208 @11:47](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Never hide menu items by context; dim them when not actionable.** Items stay in place; hiding forces people to rescan since they lose spatial memory. [WWDC25 208 @12:38](https://developer.apple.com/videos/play/wwdc2025/208/)
- **Never hide whole menus, even if nothing inside is actionable.** Intermittently vanishing menus make the menu bar unpredictable. [WWDC25 208 @13:30](https://developer.apple.com/videos/play/wwdc2025/208/)

### What's new in iPad app design (WWDC22 10009)
Source: [WWDC22 10009 What's new in iPad app design](https://developer.apple.com/videos/play/wwdc2022/10009/)

- **Leading toolbar section holds navigation (back, sidebar) plus the left-aligned title and document menu.** [iPad] [WWDC22 10009 @1:42](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Elevate the most common workflows to the center section for one-tap access, but don't overpack.** Pages puts insert actions there. [iPad] [WWDC22 10009 @2:08](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Enable toolbar customization if you have many items or advanced features; only the center section is customizable.** Navigation and must-have items outside it stay fixed. [iPad] [WWDC22 10009 @2:33](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Group related toolbar actions; groups collapse to one button (e.g. +) when space runs out.** Wide items can collapse to a compact glyph at small sizes. [iPad] [WWDC22 10009 @3:00](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Trailing section: inspector buttons, always-visible items, optional overflow button for hidden items and customization.** [iPad] [WWDC22 10009 @3:25](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Put important items in the trailing section.** On shrink, center items overflow first; at smallest only leading and trailing remain. [iPad] [WWDC22 10009 @3:50](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Document apps: use the title document menu for whole-document actions.** Standard: Duplicate, Rename, Move, Export, Print, plus custom; sending content out goes in Share; content edits go in toolbar/edit menus. [iPad] [WWDC22 10009 @4:41](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Support both edit-menu styles: horizontal scrolling for touch, vertical full list for pointer.** [iPad] [WWDC22 10009 @6:01](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Never remove Cut, Copy, Paste from edit menus; place custom actions next to related system actions.** [iPad] [WWDC22 10009 @6:27](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Offer edit menus on any editable content, including canvas objects.** [iPad] [WWDC22 10009 @6:53](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Expose find and replace in the overflow menu and via system keyboard shortcuts.** [iPad] [WWDC22 10009 @7:46](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Use browser-style back/forward navigation for complex hierarchies with frequent jumps; keep only navigation buttons left of the title.** Not needed for flat apps like Photos where the sidebar reaches everything in one tap. [iPad] [WWDC22 10009 @8:36](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Put search top-right in the nav bar only when it filters content on the same screen; app-wide search belongs in a search tab.** Suggestions can show recents, recommendations and filters. [iPad] [WWDC22 10009 @9:27](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Band selection and Command/Shift multi-select shouldn't enter editing mode.** Act via secondary click (pointer) or long press (touch) context menu. [iPad] [WWDC22 10009 @10:48](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Offer context menus in empty areas to create new items** (new folder, paste event). [iPad] [WWDC22 10009 @11:42](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Support keyboard focus with arrow keys and Tab; band selection; multi-item context menus.** [iPad] [WWDC22 10009 @12:08](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **On iPhone use submenus only when really needed (vertical, extra tap); on iPad use them freely in context menus—they open horizontally.** [iOS/iPad] [WWDC22 10009 @13:02](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Use pop-up buttons in lists to replace navigation pushes in popovers and modals.** Change in place and stay in context. [iPad] [WWDC22 10009 @13:57](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Use pop-up buttons only for well-defined option sets; a binary choice is a switch; options needing controls don't belong in a menu.** For occasional extra controls add a "Custom" option that reveals them; explain options beneath the button. [iPad] [WWDC22 10009 @14:23](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **Use multi-column tables to show more about a list, not as a spreadsheet; show only the most important columns and swap via sort.** [iPad] [WWDC22 10009 @15:45](https://developer.apple.com/videos/play/wwdc2022/10009/)
- **In compact width, tables become single-column lists; move secondary-column data into a second line in each row; sort via a toolbar button.** [iPad] [WWDC22 10009 @16:37](https://developer.apple.com/videos/play/wwdc2022/10009/)

### Design for the iPadOS pointer (WWDC20 10640)
Source: [WWDC20 10640 Design for the iPadOS pointer](https://developer.apple.com/videos/play/wwdc2020/10640/)

- **Match pointer precision to the interface precision ("Adaptive Precision").** A pixel-precise arrow over touch-sized controls causes misclicks between or beside buttons. [iPad] [WWDC20 10640 @3:06](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **The default pointer is a fingertip-sized circle; it snaps to and morphs into the shape of the button it targets.** The shape change signals reduced precision and makes the target unambiguous. [iPad] [WWDC20 10640 @3:32](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Highlight controls, don't obscure them: the pointer moves behind the icon/label.** Shows the icon's true intended color and brightness. [iPad] [WWDC20 10640 @4:22](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Over text, the pointer becomes a beam matching line height, snapped per line vertically, pixel-precise horizontally.** It can never sit ambiguously between lines; precision can differ per axis. [iPad] [WWDC20 10640 @6:12](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Apply adaptive precision to custom quantized views.** Calendar day view snaps the pointer to 15-minute intervals so drags start where expected, instead of showing distracting divider lines or hover states. [iPad] [WWDC20 10640 @7:05](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Snapping triggers when the invisible model pointer reaches the edge of the button's hit area, using generous touch padding.** The true position stays at the edge, shown via parallax, so movement stays proportional to trackpad input. [iPad] [WWDC20 10640 @8:50](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Recenter the pointer on the control when the finger lifts.** Prevents finger roll on click from slipping off the edge. [iPad] [WWDC20 10640 @9:43](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Auto-hide the pointer after a short delay.** A persistent pointer nudges people to keep using the trackpad instead of moving fluidly to touch or Pencil. [iPad] [WWDC20 10640 @10:11](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Design for switching between and simultaneous use of pointer and touch.** E.g. pick up an icon with the pointer and swipe pages with the other hand. [iPad] [WWDC20 10640 @10:38](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Use the Mac acceleration curve plus inertia for long distances.** Stronger acceleration or speed would hurt control; inertia lets one flick cross the screen. [iPad] [WWDC20 10640 @11:04](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Magnetism: on lift, project the inertial landing point, scan in circles up to a fixed radius, and move to the nearest snappable target in the swipe direction.** Ideally unnoticed; all snapping controls get it free. [iPad] [WWDC20 10640 @12:50](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Highlight effect: for small controls without a background; default for bar buttons and tab bars.** Pointer becomes a lighter background behind the control; content scales up with gentle parallax and a light layer; on click all three layers scale down to center. [iPad] [WWDC20 10640 @14:58](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Lift effect: for medium elements that already have a background (app icons, Control Center modules).** Pointer disappears behind; element scales up, gets a shadow, a specular highlight on top, and radiosity color bleed around it. [iPad] [WWDC20 10640 @15:24](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **The Lift specular light marks the true pointer position and scales with element size.** Bigger and brighter on large elements, small or invisible on small ones; automatic. [iPad] [WWDC20 10640 @16:46](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Hover effect: for large objects that would look bad if the pointer morphed.** Pointer keeps its shape on top; the object scales, gains a shadow, a tint, or a combination. [iPad] [WWDC20 10640 @17:11](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Try the Automatic effect first.** The system picks by type, location, size and shape, and rules may evolve. [iPad] [WWDC20 10640 @17:38](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Stay consistent with neighbours over the automatic choice.** A backgrounded bookmark button among Highlight toolbar buttons should also use Highlight. [iPad] [WWDC20 10640 @18:35](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Give grouped objects a consistent highlight size; use 37 pt height for toolbar-sized buttons.** [iPad] [WWDC20 10640 @19:03](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Avoid Highlight around rectangular objects; mix effects where it helps.** Segmented control: unselected segments Highlight, selected segment Lift. [iPad] [WWDC20 10640 @19:31](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Size hit regions comfortably: about 12 pt padding around bezeled elements, about 24 pt around unbezeled.** Too small demands precision; too large makes escaping sticky. [iPad] [WWDC20 10640 @19:57](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Leave no gaps between adjacent hit regions.** Gaps make the pointer morph back to a circle between targets, an unnecessary animation. [iPad] [WWDC20 10640 @20:26](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Put Lift elements above surrounding layers so their enlarged shadow isn't clipped.** [iPad] [WWDC20 10640 @20:53](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Provide size and the correct corner radius for Highlight/Lift if the shape is circular or not 8 pt.** Default assumed radius is 8 pt; otherwise it renders wrong. [iPad] [WWDC20 10640 @21:18](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Don't use a Hover shadow without scaling; use tint for objects you don't want to scale.** Tint is a light or dark material per appearance. [iPad] [WWDC20 10640 @21:45](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Never enable snapping without a custom pointer shape.** Snapping pulls the pointer to the object center (like the I-beam), useful for small handles. [iPad] [WWDC20 10640 @22:41](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Pointer material adapts to the background for contrast without drawing attention; lightens over buttons for label legibility, scales down and darkens on click.** System-provided. [iPad] [WWDC20 10640 @24:32](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Two transformation types: circle→rounded rect (buttons, I-beam bar, status pill, grabber) and circle→arbitrary shape (crosshair for precision, triangles for drag direction or modifier).** Use the matching API for each. [iPad] [WWDC20 10640 @25:54](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Keep custom pointer shapes simple and instantly understandable.** E.g. Keynote's arrow pair for handle drag direction. [iPad] [WWDC20 10640 @28:08](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Use solid fills; if strokes are needed, make them heavy.** Pointer color keeps changing and thin strokes become illegible. [iPad] [WWDC20 10640 @28:34](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Size custom shapes to visually balance the default 19 pt circle; enlarge narrow shapes.** Crosshair example is 24 pt; too small gets lost, big size differences make the morph jarring. [iPad] [WWDC20 10640 @29:02](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Communicate intent directly: show the tool's working tip, not a tool glyph.** Marker tip (not a pen glyph) implies selection height and I-beam behaviors and morphs cleanly. [iPad] [WWDC20 10640 @29:55](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Match the anchor point to intent, but prefer centered anchors.** Directional shapes force off-center morphs; use a target shape instead of an eyedropper. [iPad] [WWDC20 10640 @30:23](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Apply standard pointer behaviors to custom UI; give similar functions similar pointers.** Custom nav bar buttons without highlight look broken. [iPad] [WWDC20 10640 @31:41](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Don't create decorative custom pointers.** People notice pointer changes and expect them to be useful. [iPad] [WWDC20 10640 @32:10](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Use pointer precision for finer selection: character-level text selection immediately; direct column-divider resize.** Avoids an imprecise select-first step. [iPad] [WWDC20 10640 @33:30](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Don't change layout, increase density, or add pointer-only features.** Use precision to make existing functionality quicker. [iPad] [WWDC20 10640 @34:47](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Add Lift to finger-sized adjacent pickers and Hover to large items like calendar events to show interactivity and disambiguate overlaps.** [iPad] [WWDC20 10640 @35:13](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Use hover as intent: reveal hidden bars when the pointer moves over them; reveal auto-hidden controls on movement.** E.g. Books toolbars, media playback. [iPad] [WWDC20 10640 @36:36](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **With a pointer, click-and-drag starts drag-and-drop or drag-select instantly—no press-and-hold.** Scrolling has its own gesture. [iPad] [WWDC20 10640 @37:05](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **One finger = point/click, three = system; apps may use two-finger gestures, mirroring touch gestures.** [iPad] [WWDC20 10640 @37:57](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Apply trackpad gestures to the view under the pointer, anchoring zoom/rotate at the pointer.** [iPad] [WWDC20 10640 @38:26](https://developer.apple.com/videos/play/wwdc2020/10640/)
- **Secondary click immediately shows context menus, accelerating what needed a long press.** Consider other accelerated actions in custom UI. [iPad] [WWDC20 10640 @39:45](https://developer.apple.com/videos/play/wwdc2020/10640/)

### Focus on iPad keyboard navigation (WWDC21 10260)
Source: [WWDC21 10260 Focus on iPad keyboard navigation](https://developer.apple.com/videos/play/wwdc2021/10260/)

- **Tab moves between significant areas; arrows move within an area; Return selects on iPadOS, Space on Mac Catalyst.** [iPad] [WWDC21 10260 @0:09](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Don't make every element keyboard-navigable; focus text input, lists and collection views.** Leave buttons, segmented controls and switches to Full Keyboard Access. [iPad] [WWDC21 10260 @1:27](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Opt collection/table views in with `allowsFocus`.** Text fields, text views and sidebars are automatic (sidebars default true). [iPad] [WWDC21 10260 @4:03](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Halo effect (like the macOS focus ring) must outline the content shape, e.g. matching rounded corners.** Default on Catalyst; `UIFocusHaloEffect`. [iPad] [WWDC21 10260 @4:57](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Layer the halo correctly: above the image, below badges.** Use referenceView/containerView only when inferred appearance is wrong, e.g. clipping superviews. [iPad] [WWDC21 10260 @6:13](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Cells get a halo only with fully opaque content like an image; otherwise focused cells highlight: tint-color background, contrast-adjusted foreground.** [iPad] [WWDC21 10260 @6:38](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Selection follows focus in sidebars; turn it off for cells whose selection is disruptive.** E.g. pushing in the same column or presenting an alert ("New Album"). [iPad] [WWDC21 10260 @8:21](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Arrows move only within a focus group; Tab cycles groups in a tab loop.** [iPad] [WWDC21 10260 @10:33](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Returning to a group focuses its primary item, remembering the last focused item.** Priorities: ignored, previously focused, prioritized (e.g. selected cell), currently focused; raise others, never lower system priority. [iPad] [WWDC21 10260 @11:28](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Tab order follows reading order (leading→trailing, top→bottom), layout and visibility—no fixed order.** Wrap a sidebar column in a parent focus group so its search field and lists stay contiguous. [iPad] [WWDC21 10260 @14:29](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Avoid calling becomeFirstResponder, especially in response to focus updates.** Responder and focus are synced, so it yanks focus disruptively. [iPad] [WWDC21 10260 @18:26](https://developer.apple.com/videos/play/wwdc2021/10260/)
- **Don't claim Tab/arrow key commands; remap them, or set `wantsPriorityOverSystemBehavior` only if keyboard navigation isn't broken.** [iPad] [WWDC21 10260 @18:51](https://developer.apple.com/videos/play/wwdc2021/10260/)

### Designing iPad Apps for Mac (WWDC19 809)
Source: [WWDC19 809 Designing iPad Apps for Mac](https://developer.apple.com/videos/play/wwdc2019/809/)

- **Support multitasking, drag and drop, Auto Layout and multiple windows first.** Mac windows resize arbitrarily; "We expect just about everything on Mac to be draggable and droppable"; documents open in their own windows. [mac] [WWDC19 809 @1:50](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Mac allows smaller controls and higher density thanks to precise pointers; iOS needs larger targets.** [mac] [WWDC19 809 @3:34](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Provide non-gesture alternatives for any gesture-only action.** Some Macs lack Multi-Touch; e.g. pull-to-refresh → menu, context menu or toolbar button. [mac] [WWDC19 809 @4:26](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Ergonomic edge placement (bottom/sides for grip) has no benefit on Mac.** Every screen area is equally reachable. [mac] [WWDC19 809 @4:51](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Ensure glyphs and text are crisp on 1x non-Retina displays.** [mac] [WWDC19 809 @5:17](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Consider a sidebar instead of tabs; show subsections inline to flatten hierarchy and allow customization.** Sidebars hold many grouped, labeled options; four bare tabs alone waste space. [mac] [WWDC19 809 @7:26](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Sidebars show locations or collections, not documents/content directly.** [mac] [WWDC19 809 @8:44](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Keep the sidebar translucent; no solid colors, images or patterns.** Translucency disappears when the window is inactive, telling people which window has key focus. [mac] [WWDC19 809 @9:10](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Use the system selection color, not a custom or tint color, and vibrant template images, not full-color ones unless necessary.** [mac] [WWDC19 809 @9:35](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Put controls in a toolbar for a top-down flow; avoid bottom-edge actions.** Window bottoms can be dragged offscreen or under the Dock. [mac] [WWDC19 809 @10:01](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Toolbar contents don't change by area; disable only when nothing is selected to act on.** Actions relevant only to specific areas don't belong there. [mac] [WWDC19 809 @10:51](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Use an action menu for contextual actions that change with view/selection; be selective, it's not a catchall.** [mac] [WWDC19 809 @11:16](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Use readable content margins, multiple columns and split views on wide windows.** Blown-up iPhone layouts look bad, worse full-screen on Mac; fixing Mac layout surfaces iPad issues too. [mac] [WWDC19 809 @12:34](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Mac baseline font is 13 pt vs iOS 17 pt; Catalyst scales content to 77% (13/17).** Mock up at 77%. [mac] [WWDC19 809 @13:26](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Bump up small text styles (footnote, caption 1/2) for Mac legibility; even Mac mini size is often too small.** No Dynamic Type on Mac; Large is used, scaled 77%. [mac] [WWDC19 809 @14:44](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Keep Mac interfaces neutral; don't colorize content areas or bar backgrounds.** Many windows side by side would feel fragmented; UI shouldn't compete with content. [mac] [WWDC19 809 @15:34](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Respect the user's highlight color and the desktop showing through translucency.** Custom highlight colors confuse. [mac] [WWDC19 809 @16:25](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Pinch/rotate on Mac center on the cursor, not the touch midpoint.** Tap → mouse-down, long press → hold, pan/swipe → drag; edge swipes don't map. [mac] [WWDC19 809 @18:08](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Use hover to reveal information without changing selection.** E.g. Stocks chart rollover replaces press. [mac] [WWDC19 809 @19:24](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Give Mac icons unique silhouettes and pixel-hint the smallest sizes (16 px in Finder at 1x).** [mac] [WWDC19 809 @21:05](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Add contextual menus to every object with its most common actions.** [mac] [WWDC19 809 @22:21](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Context menus: few options, succinct verb labels (often one word), most important first, related grouped with separators, submenus for length.** [WWDC19 809 @23:12](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Every action in the app must be available from the menu bar.** Discoverable, shortcut-assignable, accessible to Full Keyboard Access users. [mac] [WWDC19 809 @24:54](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Use standard menus (App, File, Edit, Format, View, Window, Help); add custom menus per key object type or per workflow.** Mail: Mailbox and Message; Keynote: Arrange. [mac] [WWDC19 809 @25:20](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Menu bar structure is stable: never add/remove commands after launch; disable instead.** Disabled items teach location and that an action is currently impossible. [mac] [WWDC19 809 @27:05](https://developer.apple.com/videos/play/wwdc2019/809/)
- **Assign shortcuts to common commands, always following standard precedent.** [WWDC19 809 @27:55](https://developer.apple.com/videos/play/wwdc2019/809/)

### Adopt the new look of macOS (WWDC20 10104)
Source: [WWDC20 10104 Adopt the new look of macOS](https://developer.apple.com/videos/play/wwdc2020/10104/)

- **Use full-height sidebars: NSSplitViewController with sidebar behavior plus fullSizeContentView.** Opt out only if the sidebar is usually collapsed or the toolbar is crowded. [mac] [WWDC20 10104 @1:45](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Sidebar icons default to the accent color; choose tint per meaning.** Monochrome de-emphasizes secondary groups; preferredColor yields to a custom accent (teal folders clash with red); fixedColor never changes (VIP yellow star). [mac] [WWDC20 10104 @3:55](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Toolbars have no visible material; they blend uniformly with window content.** [mac] [WWDC20 10104 @5:13](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Unified is the standard toolbar style: larger controls, bold icons, inline title at the leading edge next to the sidebar.** [mac] [WWDC20 10104 @5:42](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Unified compact: regular-size controls, shorter toolbar, optional inline title; use when focus is on content and the toolbar is sparse.** [mac] [WWDC20 10104 @6:36](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Preference style centers uniformly sized selectable icons for settings windows.** Free with NSTabViewController toolbar tab style. [mac] [WWDC20 10104 @7:03](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Expanded style: title above toolbar; use for long titles or heavily populated toolbars.** [mac] [WWDC20 10104 @7:28](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Toolbar controls are borderless until hover; text controls keep a stroke border to separate empty draggable areas.** [mac] [WWDC20 10104 @8:23](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Let AppKit measure toolbar items; drop min/maxSize to avoid clipping larger controls.** [mac] [WWDC20 10104 @9:16](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Show secondary info (e.g. unread count) as a window subtitle.** Below the title in unified; beside it in expanded. [mac] [WWDC20 10104 @9:44](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Back/forward belong at the title's leading edge, marked navigational, and can't be moved elsewhere.** [mac] [WWDC20 10104 @10:10](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Search collapses to a button in narrow windows and expands on click, so it's always available.** `NSSearchToolbarItem`. [mac] [WWDC20 10104 @10:35](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Align toolbar items with split-view sections; dividers run full-height and items follow on resize.** Gives controls context about what they act on; `NSTrackingSeparatorToolbarItem`. [mac] [WWDC20 10104 @12:20](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **No toolbar divider by default; a shadow appears only when content scrolls under it.** Scroll view must fill its section; override per split item or window via titlebarSeparatorStyle. [mac] [WWDC20 10104 @14:15](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Custom accent color applies only when the system preference is Multicolor; draw with named system colors, not hard-coded accent.** Covers controls, selections, sidebar icons, menus, focus rings; give a Dark Mode shade. [mac] [WWDC20 10104 @16:27](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Use the standard large control size for single calls to action (onboarding) instead of custom buttons.** Available for buttons, pop-ups, pull-downs, segmented controls, text and search fields; used by unified toolbars and alerts. [mac] [WWDC20 10104 @18:13](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Slider tick marks sit inline on the track; baseline-align labels to sliders.** [mac] [WWDC20 10104 @19:31](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Inset table style: horizontal padding around cells, vertical padding at top/bottom rows, slightly taller default rows, wider multicolumn spacing.** [mac] [WWDC20 10104 @20:26](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Table style resolves: sidebar → sourceList; bordered scroll view → fullWidth; otherwise inset.** [mac] [WWDC20 10104 @21:18](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Use macOS text styles centered on the 13 pt body size; they aren't Dynamic Type.** [mac] [WWDC20 10104 @22:11](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Use SF Symbols paired with typography; unified toolbar icons are 13 pt, medium weight, large scale.** Toolbars auto-configure symbols. [mac] [WWDC20 10104 @23:29](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Sidebar labels and symbols scale with the three user sidebar sizes in System Preferences.** [mac] [WWDC20 10104 @23:59](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Provide an accessibility description for symbols; baseline-align symbol images to adjacent labels.** Symbol alignment rect spans baseline to cap height. [mac] [WWDC20 10104 @24:25](https://developer.apple.com/videos/play/wwdc2020/10104/)
- **Display symbols via NSImageView, never as layer contents.** Layer contents lose context (display scale) and blur. [mac] [WWDC20 10104 @26:32](https://developer.apple.com/videos/play/wwdc2020/10104/)

### Get started with Dynamic Type (WWDC24 10074)
Source: [WWDC24 10074 Get started with Dynamic Type](https://developer.apple.com/videos/play/wwdc2024/10074/)

- **Support Dynamic Type; it's "essential".** Many people customize text size, and a dynamic UI also works across any screen size, orientation and platform. [WWDC24 10074 @0:33](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Know the range: 7 default sizes plus 5 accessibility sizes.** Default is Large; changes take effect immediately, and the size can be changed live from Control Center. [iOS/iPad] [WWDC24 10074 @1:26](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Grow every subview to fit larger content, and let content scroll past the display.** At accessibility sizes, content can extend beyond the screen as long as all of it can be read by scrolling. [WWDC24 10074 @1:53](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Use built-in text styles rather than fixed fonts.** Body is for comfortable multi-line reading and headline sets a heading apart; styles scale while "retain the visual hierarchy of your content". [WWDC24 10074 @3:15](https://developer.apple.com/videos/play/wwdc2024/10074/) · [@3:41](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **In UIKit, set `adjustsFontForContentSizeCategory = true` and `preferredFont(forTextStyle:)`, with `numberOfLines = 0`.** That lets text take as many lines as it needs, so it isn't truncated. [WWDC24 10074 @4:06](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Find truncated text and text clipped by fixed-frame containers.** These are the main Dynamic Type failures; check every size with Xcode Previews → Dynamic Type Variants, debugger overrides, or an accessibility audit. [WWDC24 10074 @4:32](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Build accessibility audits into UI tests.** That catches Dynamic Type regressions (clipped text, missing labels, low contrast) on every iteration. [WWDC24 10074 @14:46](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Switch horizontal layouts to vertical at accessibility sizes.** Example: Contacts poster options move from an HStack to a VStack, so each cell gets the full width, while the default and smaller sizes keep the original layout. [WWDC24 10074 @6:16](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Drive the axis switch from `dynamicTypeSize.isAccessibilitySize` (`AnyLayout`) or `isAccessibilityCategory` + `UIStackView.axis`.** In UIKit, observe `UIContentSizeCategory.didChangeNotification` to update the axis while the app runs. [WWDC24 10074 @7:12](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Scale essential content and leave decorative images alone.** Settings icons stay the same size while their labels grow; balance icon scale against the space it takes from the text. [WWDC24 10074 @8:57](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **When an image doesn't scale, wrap the text under it.** That uses the most available space; get it with List rows, an image interpolated into Text, or an `NSTextAttachment`. [WWDC24 10074 @9:23](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Remove purely decorative views at the largest sizes only in rare cases.** Never lose functionality or essential content when you do. [WWDC24 10074 @9:49](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Scale images that carry text or key iconography.** SF Symbols resize automatically; for asset images use `@ScaledMetric` on the width or height, and in UIKit use `UIImage.SymbolConfiguration(textStyle:)`. [WWDC24 10074 @10:45](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Don't grow persistent bars with text size; offer the Large Content Viewer.** A tab bar under 10% of screen height would take almost a quarter of it if it scaled. Keep the content the main focus: touch and hold shows the enlarged label and icon, and people can slide between items and lift to select. [iOS/iPad] [WWDC24 10074 @12:10](https://developer.apple.com/videos/play/wwdc2024/10074/)
- **Adopt the Large Content Viewer in custom bars.** System bars already support it; use `accessibilityShowsLargeContentViewer` or `UILargeContentViewerItem` with `UILargeContentViewerInteraction`, and give its gesture priority through `gestureRecognizerForExclusionRelationship`. [iOS/iPad] [WWDC24 10074 @13:01](https://developer.apple.com/videos/play/wwdc2024/10074/)

### The details of UI typography (WWDC20 10175)
Source: [WWDC20 10175 The details of UI typography](https://developer.apple.com/videos/play/wwdc2020/10175/)

- **Care about legibility at every size; size changes have subtle consequences.** Optical sizes are key to understanding legibility. [WWDC20 10175 @0:28](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **SF Text is for sizes below 20 pt and SF Display for 20 pt and above.** Text has looser letter spacing and slightly different vertical proportions, so it looks a little bigger and more legible at the same point size. [WWDC20 10175 @1:47](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Smaller type needs more space between letters, sturdier thin strokes and open gaps.** The eye has to tell letters apart, and small gaps fill in with ink or pixels (e.g. the dot of the "i" is placed so it isn't confused with "l"). [WWDC20 10175 @3:58](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Optical sizes balance legibility with aesthetics so the design feels consistent across scales.** Most single-master fonts perform best around one size only. [WWDC20 10175 @4:51](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **With system variable fonts, stick to the predefined instances.** Axis sliders are optional; "it's usually best to keep to these predefined instances". [WWDC20 10175 @7:53](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **In design tools, keep the optical-size slider in sync with the point size.** Set it yourself if the app doesn't, and clamp to the nearest value when the size is out of range; on older OSes fall back to separate SF Text/Display. In code this happens automatically, including for custom fonts with an opsz axis. [WWDC20 10175 @8:18](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Pair optical sizes with size-specific tracking.** Without tracking, the switch from Text to Display at 20 pt would make a larger line nearly the same length as a smaller one; Apple publishes per-size tracking tables in Apple Design Resources. [WWDC20 10175 @10:54](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Variable SF Pro has no hard break: it moves from Text to Display between 17 and 28 pt.** Apply the updated tracking values in that range in design comps. [WWDC20 10175 @11:20](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Don't confuse kerning with tracking.** Kerning is a type designer's pair-specific micro-correction you shouldn't need to change; tracking adds space across text. [WWDC20 10175 @10:03](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **To fit a string, use the tracking API, not the kerning API.** Tracking is semantically correct and lets the OS break up ligatures that would otherwise "breaks the rhythm of the word". [WWDC20 10175 @12:11](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Prefer automatic tightening (the tight tracking table) for strings that must fit; otherwise let them truncate.** The system only tightens within a legible range ("there is such a thing as too much tracking") and applies size-specific tracking for you. [WWDC20 10175 @12:38](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Third-party fonts can embed tracking tables.** They are applied when the font also has a STAT table, and on older OSes through the CTFont optical size attribute. [WWDC20 10175 @13:03](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Line height includes leading, so changing one changes the other.** Most UI components already define both; you usually don't need to touch them. [WWDC20 10175 @14:19](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Use more leading for scripts with tall ascenders and descenders.** The system automatically adds leading for Arabic and similar locales. [WWDC20 10175 @14:47](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Build hierarchy with text styles (weight + size + leading).** They give "a clear hierarchy and enough stylistic range to cover most UI needs", and using system APIs picks up yearly improvements. [WWDC20 10175 @16:03](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Use emphasized text styles when size alone can't show hierarchy.** Apply the bold symbolic trait; depending on the style the result is medium, semibold, bold or heavy (e.g. emphasized title1 = SF Pro Bold, and the Mail large title is emphasized largeTitle). [WWDC20 10175 @16:59](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Use tight leading for dense, constrained UI and loose leading for long reading.** On iOS and macOS each is ±2 pt (watchOS ±1): body is 22 pt line height, tight 20, loose 24, and 20 is "too tight for such a long paragraph". [WWDC20 10175 @18:46](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Apply Rounded / Serif / Mono designs to text styles.** Changing the design keeps size, weight and line height; in SwiftUI, pass the design when constructing the font. [WWDC20 10175 @21:28](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **On the web, use `system-ui`, `ui-rounded`, `ui-serif` and `ui-monospace`.** They replace the old `-apple-system` font family. [WWDC20 10175 @21:56](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Use text styles on macOS too.** Their sizes are optimized to match macOS control sizes; there is no Dynamic Type on Mac. [mac] [WWDC20 10175 @21:56](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Catalyst: "Scale Interface to Match iPad" renders iOS sizes at 77%; "Optimize Interface for Mac" uses Mac text-style sizes.** [mac] [WWDC20 10175 @22:50](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Each text style scales differently with Dynamic Type.** Match that behavior when you scale custom fonts. [iOS/iPad] [WWDC20 10175 @24:11](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Support Dynamic Type with custom brand fonts: use `UIFontMetrics(forTextStyle:).scaledFont`, or `.custom(_:size:relativeTo:)` (body by default since iOS 14).** Use `fixedSize` only for text that truly must not scale. [iOS/iPad] [WWDC20 10175 @25:06](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Scale spacing and padding with text too.** Use `UIFontMetrics.scaledValue` or `@ScaledMetric`, so padding grows with the text instead of staying fixed. [iOS/iPad] [WWDC20 10175 @27:44](https://developer.apple.com/videos/play/wwdc2020/10175/)
- **Override default tracking or leading only in exceptional cases.** Custom tracking must be size-specific, because tracking that works small won't look good large. [WWDC20 10175 @29:32](https://developer.apple.com/videos/play/wwdc2020/10175/)

### Animate symbols in your app (WWDC23 10258)
Source: [WWDC23 10258 Animate symbols in your app](https://developer.apple.com/videos/play/wwdc2023/10258/)

- **There are seven universal symbol effects: Bounce, Pulse, Variable Color, Scale, Appear, Disappear, Replace.** They work on any symbol, including custom ones. [WWDC23 10258 @0:57](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Usually leave direction unspecified.** The frameworks pick the most appropriate one (e.g. a bounce up or down). [WWDC23 10258 @2:23](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Each effect has one of four behaviors: discrete, indefinite, transition, content transition.** Bounce plays once (discrete); Scale persists until removed (indefinite); Appear/Disappear are transitions; Replace is a content transition. [WWDC23 10258 @3:40](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Use an indefinite Variable Color (`.iterative.reversing`) for ongoing activity like connecting to a network.** [WWDC23 10258 @5:30](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **End indefinite effects when the activity ends.** Gate them with `isActive` (or `removeSymbolEffect`), so the animation stops once connected instead of playing forever. [WWDC23 10258 @6:25](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Trigger discrete effects from events.** In SwiftUI, a changing `value` fires them; a preferred repeat count can be set (e.g. bounce twice). [WWDC23 10258 @7:19](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Pulse and Variable Color can also play once.** They switch to discrete behavior when applied in a non-repeating way. [WWDC23 10258 @8:39](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Animate symbol swaps (e.g. play ↔ pause) with Replace through `.contentTransition(.symbolEffect(.replace))` / `setSymbolImage`.** [WWDC23 10258 @9:07](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Choose how a symbol hides by its effect on layout.** An indefinite Disappear keeps the view in place and doesn't affect layout; a transition (`.transition(.symbolEffect(.disappear))` or `.automatic`) adds or removes the view, so surrounding layout reflows. [WWDC23 10258 @10:33](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Bring toolbars to life with symbol effects on `UIBarButtonItem`.** [iOS/iPad] [WWDC23 10258 @13:20](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Some controls animate symbols by default (e.g. UISlider bounces its end images when the thumb hits the end).** Toggle this with `isSymbolAnimationEnabled`. [iOS/iPad] [WWDC23 10258 @13:47](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **SwiftUI `symbolEffect` propagates to child views.** Use `symbolEffectsRemoved` to opt a view out. [WWDC23 10258 @14:14](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Set an initial state (scaled up, hidden) without animation.** Use a transaction with animations disabled, or `animated: false`. [WWDC23 10258 @14:42](https://developer.apple.com/videos/play/wwdc2023/10258/)
- **Crossfade variable-value changes (volume, Wi-Fi strength) automatically.** This is automatic in SwiftUI; in UIKit/AppKit use the automatic symbol content transition. [WWDC23 10258 @15:33](https://developer.apple.com/videos/play/wwdc2023/10258/)

### What's new in SF Symbols 5 (WWDC23 10197)
Source: [WWDC23 10197 What's new in SF Symbols 5](https://developer.apple.com/videos/play/wwdc2023/10197/)

- **Animation presets work on all symbols, at every scale and in every rendering mode (Monochrome, Hierarchical, Palette, Multicolor).** [WWDC23 10197 @2:10](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Keep symbol layers in the correct order.** Layer order determines how color is applied and how the symbol animates. [WWDC23 10197 @2:35](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Animate By Layer by default; use Whole Symbol when all parts should move together.** By Layer animates one layer at a time for "clear and precise movements". [WWDC23 10197 @2:35](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Symbols move through middle, front and back planes for depth.** The front looks larger and the back smaller, and direction (up/down, down/up, off-screen) drives the motion. [WWDC23 10197 @3:29](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Use Appear when a symbol enters the interface and Disappear when it is removed.** Disappear gives feedback that something was deleted or removed. [WWDC23 10197 @4:48](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Bounce gives feedback that an interaction succeeded or an action happened, or adds energy.** It is a fast, elastic movement. Example: sun.max bounces when the brightness slider reaches its maximum. [WWDC23 10197 @5:16](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Scale up briefly to acknowledge an interaction; scale down and back to read as a press.** Scaling down mimics a physical button and adds a tactile feel. [WWDC23 10197 @6:34](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Use a persistent Scale-up for focus on hover.** The scaled state persists while hovered and moves to the next item when focus moves. [WWDC23 10197 @7:30](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Choose Bounce when an action occurred or needs to take place; choose Scale for focus or selection feedback.** Scale is stateful and persists until removed. [WWDC23 10197 @7:56](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Use Pulse (opacity) for ongoing activity, ideally on only the meaningful layer.** Example: pulse just the screen in the screen-sharing symbol until the FaceTime call ends. [WWDC23 10197 @8:21](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Variable Color Cumulative suits a symbol "enabling a wireless connection"; Iterative suits one "searching for available networks".** Cumulative keeps earlier layers highlighted, while Iterative highlights one layer at a time; Reversing loops until interrupted (e.g. Wi-Fi in the menu bar). [WWDC23 10197 @10:05](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Use Replace to show a state change or a shift in function.** Down/Up suits input-driven swaps; Up/Up suggests forward progression. [WWDC23 10197 @10:55](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **A replaced symbol should show the next available action.** Play becomes pause; selecting text swaps undo/redo/paste for cut/copy. [WWDC23 10197 @12:15](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Balance attention-grabbing animation against function.** Don't let it overwhelm: "always aim to prioritize functionality and keep your intended goal in mind". [WWDC23 10197 @13:09](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Draw custom symbols as closed whole shapes with offset paths as erase layers.** Annotate them Draw/Erase; without erase layers, symbols "lose depth and liveliness when in motion". [WWDC23 10197 @14:24](https://developer.apple.com/videos/play/wwdc2023/10197/)
- **Review existing custom symbols before animating them.** Their paths may need adjusting to move well. [WWDC23 10197 @17:07](https://developer.apple.com/videos/play/wwdc2023/10197/)

### Get to know the new design system (WWDC25 356)
Source: [WWDC25 356 Get to know the new design system](https://developer.apple.com/videos/play/wwdc2025/356/)

- **Design every element, from the tiniest control to the largest surface, in relation to the whole.** [WWDC25 356 @2:18](https://developer.apple.com/videos/play/wwdc2025/356/)
- **System colors are retuned for Liquid Glass across Light, Dark and Increased Contrast.** The aim is better hue differentiation. [WWDC25 356 @2:18](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Typography is bolder and left-aligned in key moments like alerts and onboarding.** This improves readability. [WWDC25 356 @2:45](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Make shapes concentric.** Align radii and margins around a shared center so shapes nest; UI curvature echoes the hardware bezel. [WWDC25 356 @3:10](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Center views mathematically when it makes sense, and offset them subtly when it doesn't.** This preserves optical balance. [WWDC25 356 @3:10](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Build with three shape types.** Fixed shapes have a constant radius, capsules use a radius of half the height, and concentric shapes use parent radius minus padding. [WWDC25 356 @3:37](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Use capsules for touch layouts, but only for standout actions in dense desktop UI.** Capsules appear in sliders, switches, bars, buttons and grouped table corners. [WWDC25 356 @4:04](https://developer.apple.com/videos/play/wwdc2025/356/)
- **On macOS, Mini, Small and Medium controls stay rounded rectangles; Large and the new X-Large use capsules.** Use the small sizes for dense layouts like inspectors and X-Large for emphasis in spacious areas, mixing them to build hierarchy. [mac] [WWDC25 356 @4:04](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Your own design language must harmonize with Liquid Glass.** It should be "playing in the same music key" and use the three shape types, not clash. [WWDC25 356 @4:29](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Fix corners that feel "too pinched or flared", especially in nested containers like artwork in a card.** Make the inner shape concentric so the system computes the inner radius. [WWDC25 356 @5:19](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Near the screen edge on phone, use a capsule with extra margin.** [iOS] [WWDC25 356 @5:44](https://developer.apple.com/videos/play/wwdc2025/356/)
- **On iPad and Mac, use a concentric shape aligned to the window edge.** [iPad] [mac] [WWDC25 356 @5:44](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Give components used both nested and alone a concentric shape with a fallback radius.** The fallback applies when the component stands alone. [WWDC25 356 @5:44](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Liquid Glass is a functional layer floating above content.** UI supports interaction where needed and stays unobtrusive otherwise, "without ever stealing focus". [WWDC25 356 @6:10](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Anchor presented surfaces to their source.** Action sheets now spring from the tapped control instead of the screen bottom; set the source so the system knows the relationship. [WWDC25 356 @6:37](https://developer.apple.com/videos/play/wwdc2025/356/)
- **On custom controls, apply the material to the control itself, not its inner views.** [WWDC25 356 @7:03](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Pair glass with a dimming layer for tasks that interrupt the flow (modal); skip the dimming for parallel tasks.** Interrupting tasks need centered attention, while glass alone separates parallel ones. [WWDC25 356 @7:29](https://developer.apple.com/videos/play/wwdc2025/356/)
- **When a sheet is dragged up into deeper engagement, the glass recedes.** It becomes more opaque and grows slightly. [WWDC25 356 @7:58](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Remove custom backgrounds and borders from bar buttons.** Express hierarchy through layout and grouping, not decoration. [WWDC25 356 @8:25](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Group bar items with the grouping API.** Grouped items share a background automatically. [WWDC25 356 @8:51](https://developer.apple.com/videos/play/wwdc2025/356/)
- **If a bar is crowded, remove the unnecessary and move secondary actions into a More menu.** [WWDC25 356 @9:17](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Group bar items by function and frequency.** [WWDC25 356 @9:17](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Never group a symbol with text (e.g. "Select" + share).** They read as one button; give text buttons their own containers. [WWDC25 356 @9:17](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Keep the primary action (Done) separate and tinted.** It is often a blue checkmark on iOS/iPadOS and a prominent text button on macOS. [WWDC25 356 @9:46](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Put Search in a dedicated tab at the bottom when content isn't visible upfront.** [iOS] [WWDC25 356 @10:14](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Use tab bar accessory views only for persistent features (e.g. playback).** Never put screen-specific actions there, like a checkout button. [iOS] [WWDC25 356 @10:14](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Glass controls need separation from content.** They sit on a system material, not directly on content, or contrast suffers. [WWDC25 356 @10:40](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Use scroll edge effects instead of hard dividers, and only where floating UI overlaps content.** They aren't decorative and don't block or darken. [WWDC25 356 @11:06](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Never mix or stack soft and hard edge effects.** Soft is the default (mostly iOS/iPadOS) and suits glass buttons and inputs. Hard is mostly macOS: an opaque boundary for interactive text, controls without backgrounds, and pinned table headers. [WWDC25 356 @11:32](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Use one scroll edge effect per view.** In split views each pane can have its own, but keep their heights consistent. [iPad] [mac] [WWDC25 356 @11:59](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Sidebars are inset glass; let content flow behind them.** Background extension effects suit hero images and tinted backgrounds; keep text and controls above them to avoid distortion. [iPad] [mac] [WWDC25 356 @12:25](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Scroll views extend under the sidebar by default (carousels glide through).** Background extension can be applied per view. [iPad] [mac] [WWDC25 356 @12:54](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Preserve continuity across devices and window resizes.** People continue the task rather than start over; design the app's anatomy once. [WWDC25 356 @13:22](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Keep intentionally grouped content together as the layout adapts.** [WWDC25 356 @14:43](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Use the same symbols across devices; use a text label when no clear symbol exists.** For example, a pencil or checkmark is ambiguous for Select or Edit. [WWDC25 356 @15:10](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Add symbols to menus where they help recognition.** For related actions (several copy variants), use the symbol once on the first item and let text differentiate; check the HIG Icons page's preferred glyphs. [WWDC25 356 @15:38](https://developer.apple.com/videos/play/wwdc2025/356/)
- **Give components a shared anatomy and the same core interactions across platforms.** For example, a macOS popup menu and an iOS context menu both have a selection indicator, icon, label and accessory; tab bars, segmented controls and sidebars signal selection and state the same way. [WWDC25 356 @16:28](https://developer.apple.com/videos/play/wwdc2025/356/)

### Meet Liquid Glass (WWDC25 219)
Source: [WWDC25 219 Meet Liquid Glass](https://developer.apple.com/videos/play/wwdc2025/219/)

- **Use rounded, floating forms that nest into the device's curves and feel friendly to fingers.** [WWDC25 219 @1:33](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Glass separates layers through lensing (bending light), not scattering.** Content shows through while controls stay distinguishable. [WWDC25 219 @1:58](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Glass materializes in and out by modulating lensing, not by fading.** [WWDC25 219 @2:51](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Glass responds to touch instantly, flexing and lighting up, with gel-like motion that tracks the interaction.** [WWDC25 219 @3:41](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Lift elements into glass only while they're being interacted with.** The resting state stays quiet; e.g. a slider thumb becomes a lens over the value. [WWDC25 219 @4:10](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Morph controls between app states on one floating plane.** That makes transitions between sections feel continuous. [WWDC25 219 @4:38](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Menus pop open from their button in place.** That keeps content where the person tapped and makes the relationship direct. [WWDC25 219 @5:05](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Glass adapts to what's behind it.** Shadows strengthen over text, tint and dynamic range shift to keep buttons legible, and larger glass reads as thicker, with deeper shadows and stronger lensing. [WWDC25 219 @6:27](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Glass controls nest into window corners, keeping concentricity.** [iPad] [mac] [WWDC25 219 @7:48](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Sidebar and tab bar are one navigation element that scales with the canvas.** [iPad] [mac] [WWDC25 219 @8:14](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Scroll edge effects dissolve content under glass and switch to subtle dimming over dark content.** [WWDC25 219 @9:07](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Use the hard edge style under pinned accessory views such as column headers.** It is applied uniformly over the toolbar plus accessory for extra separation. [WWDC25 219 @9:33](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Press feedback glows from under the fingertip and spreads to nearby glass.** [WWDC25 219 @11:47](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Glass recedes when the window loses focus.** [iPad] [mac] [WWDC25 219 @12:14](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Reserve glass for the navigation layer floating above content.** Never make content (e.g. a table view) glass; it "muddy the hierarchy". [WWDC25 219 @12:41](https://developer.apple.com/videos/play/wwdc2025/219/) · [@13:07](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Avoid glass on glass.** For elements on top of glass, use fills, transparency and vibrancy so they read as a thin overlay. [WWDC25 219 @13:07](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Never mix the Regular and Clear variants.** Regular is the default: adaptive, any size, over any content. [WWDC25 219 @13:34](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Use Clear only when all three conditions hold.** It must sit over media-rich content, the content must tolerate a dimming layer, and what sits on it must be bold and bright. Clear needs that dimming (localized dimming for small elements). [WWDC25 219 @14:00](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Small glass (nav and tab bars) flips light/dark with the background; large glass (menus, sidebars) never flips.** Flipping a large surface would distract; symbols on glass flip with it. [WWDC25 219 @14:54](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Tint selectively, only to emphasize primary elements and actions (e.g. a red "View Bag").** Use the built-in tinting, not solid opaque fills, because fills break the glass. [WWDC25 219 @15:47](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Don't tint everything, or nothing stands out.** Put brand color in the content layer. [WWDC25 219 @17:12](https://developer.apple.com/videos/play/wwdc2025/219/)
- **In steady states (e.g. first launch), avoid content intersecting glass.** Reposition or scale the content instead. [WWDC25 219 @17:40](https://developer.apple.com/videos/play/wwdc2025/219/)
- **Honor accessibility settings, which glass does automatically.** Reduce Transparency makes it frostier; Increase Contrast makes it black or white with a border; Reduce Motion lowers effects and disables elasticity. [WWDC25 219 @18:06](https://developer.apple.com/videos/play/wwdc2025/219/)

### Designing Audio-Haptic Experiences (WWDC19 810)
Source: [WWDC19 810 Designing Audio-Haptic Experiences](https://developer.apple.com/videos/play/wwdc2019/810/)

- **Sync haptics to sound: that pairing is the "audio-haptic experience."** The Taptic Engine plays low frequencies you feel but can't hear. Its output is synchronized to the speaker so the two land as one sensation. [iOS] [WWDC19 810 @1:43](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Know the two haptic event types: transient and continuous.** A transient is a single cycle, "momentary," and feels like "an impact, or a strike, or a tap." A continuous event extends over time, and you set its duration. [WWDC19 810 @3:49](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Shape every event with two dimensions: intensity and sharpness.** Intensity sets amplitude. Low sharpness feels "round or soft." High sharpness feels "precise, mechanical, and crisp." [WWDC19 810 @18:20](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Use low sharpness on continuous haptics for organic, rumble-like feel; high sharpness for precise, mechanical feel.** [WWDC19 810 @18:45](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Follow three guiding principles: causality, harmony, utility.** Apple uses them "throughout the work that we do." [WWDC19 810 @5:06](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Causality: make it obvious what caused the feedback.** "For feedback to be useful, it must be obvious what caused it." Think of a foot kicking a ball: the sound and feel follow directly from the impact. [WWDC19 810 @5:58](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Derive feedback from the interacting objects' materials, the action's dynamics, and the environment.** What matters: the shoe and ball materials, a hard vs soft kick, the stadium's acoustics. A mismatched sound "doesn't really work." [WWDC19 810 @6:24](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Ask what the interaction would sound and feel like if the thing you touch were a physical object.** [WWDC19 810 @6:49](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Match the emotional character of the sound to the moment.** For Apple Pay, one rejected candidate was "too happy and frivolous" and another "too harsh." The winner is "not too serious, and it's clearly a confirmation." [WWDC19 810 @7:39](https://developer.apple.com/videos/play/wwdc2019/810/) · [@8:07](https://developer.apple.com/videos/play/wwdc2019/810/) · [@8:33](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Don't just copy the sound's waveform into the haptic; simpler often works better.** For Apple Pay, two simple taps beat a mimic of the sound's waveform. [iOS] [WWDC19 810 @8:33](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Treat sound and haptics as two instruments in one composition: they can play different parts, but "they do have to play in the same tempo."** [WWDC19 810 @8:33](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Harmony: "things should feel the way they look, the way they sound."** In the real world the senses agree naturally. In software every output is added by hand, so you have to design that agreement deliberately. [WWDC19 810 @9:23](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Scale feedback to the physics: modulate sound amplitude and haptic intensity by impact velocity.** For a ball hitting the screen edge, use a short, precise sound and a transient with high sharpness. [WWDC19 810 @10:39](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Synchronize visuals, audio, and haptics exactly: "that's where the magic happens."** Any latency between the visual and the other feedback breaks the illusion: it's "clearly broken." [WWDC19 810 @11:05](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Match feedback to an element's size, energy, and pace.** A large object should sound and feel different from a tiny dot. A pulsing, attention-seeking dot calls for different feedback than a calm, heartbeat-like one. "Design feedback that tells a consistent and unified story." [WWDC19 810 @12:22](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Scale feedback to the physical size of the control, and snap the animation to the sound and haptics.** The crown example used a sharp transient scaled down to the crown's size. The motion team then made the animation snap in time with the detents. [WWDC19 810 @13:38](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Draw sound inspiration from real mechanisms that match the device's character.** For the crown, the team recorded mechanical watches and bicycle hubs. [WWDC19 810 @14:06](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Utility: add audio and haptics only where they "provide clear value." "Use moderation. Don't add sound and haptics just because you can."** [WWDC19 810 @15:23](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Put feedback only on the most significant interaction; leave minor ones silent.** "It is often a good idea not to add sound in haptics." [WWDC19 810 @16:39](https://developer.apple.com/videos/play/wwdc2019/810/)
- **List the candidate spots for feedback, then keep only those that enhance the experience or communicate something important.** Resist adding more: "it will overwhelm people, and it will diminish the value of what's really important." [WWDC19 810 @17:04](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Pair a sharp transient with a sharp-attack sound (e.g. a chime), and a smooth sound with a continuous haptic that ramps up and down.** [WWDC19 810 @19:37](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Treat these pairings as guidelines, not rules: experiment with order and timing.** For the alarm, the haptic ramps up, cuts off, and the sound answers it. That "action-reaction" builds anticipation. [WWDC19 810 @20:04](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Expect the first of several back-to-back taps to go unfelt ("ghost haptics"), and use it as a primer.** People report four taps as three. For important alerts, a leading tap "wake up the skin" so the main pattern is clearly felt. [WWDC19 810 @20:55](https://developer.apple.com/videos/play/wwdc2019/810/) · [@21:52](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Make similar cues distinct in the haptic channel when the audio alone barely differs.** In the left/right navigation cues, harmony produced identical haptics. Doubling the strikes on one side created "true contrast." [WWDC19 810 @23:11](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Design sound, haptics, and visuals "hand-in-hand."** Animators should collaborate with sound and interaction designers, and vice versa. [WWDC19 810 @24:28](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Test feedback on first use and again after "100 times more"; remove anything that overwhelms or isn't useful.** [WWDC19 810 @24:53](https://developer.apple.com/videos/play/wwdc2019/810/)
- **Prototype and experiment.** "You may just come across something amazing, by trying something new." [WWDC19 810 @25:19](https://developer.apple.com/videos/play/wwdc2019/810/)

### Designing Sound (WWDC17 803)
Source: [WWDC17 803 Designing Sound](https://developer.apple.com/videos/play/wwdc2017/803/)

- **Use sound for context, early warning, and quick confirmation.** Examples: church bells tell time and place, screeching brakes warn without sight, a seatbelt click confirms without a second look. [WWDC17 803 @4:03](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Treat sound as part of design, alongside how a product looks, works, and feels.** It is "a universal language," helps people understand interactions, and gives devices a voice. [WWDC17 803 @5:25](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Avoid generic "look at me" sounds that force people to look at the screen.** A default alert that says nothing about its source or meaning is "It's not a very intelligent way of communicating." [WWDC17 803 @6:41](https://developer.apple.com/videos/play/wwdc2017/803/)
- **If your app relies on notifications, create its own notification sound.** The default sound is "a missed opportunity" to convey your app's identity. [iOS] [WWDC17 803 @7:06](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Make the sound evoke its message without being literal.** Dark Sky's rain alert isn't a raindrop recording but "has this liquid quality." It is recognizable, friendly rather than jarring, and simple and clean. [WWDC17 803 @7:56](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Before designing, answer three questions: what is the app's essence, what emotion should the sound evoke, and how does it match the app's aesthetics?** A functional, simple-looking app gets a sound that is "simple and to the point." [WWDC17 803 @9:40](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Start from recorded sources tied to the subject, then subtract the harsh parts.** For Toast Modern, a characterful but harsh recording was rejected for daily use. The toaster-eject sound was removed, leaving the timer and chime. [WWDC17 803 @11:20](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Expect exploration to overturn your first assumption.** "First we have to make mistakes to come up with something great." [WWDC17 803 @13:03](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Design for where the sound is heard.** The Messages sound has to cut through pockets, busy streets, and airports. It is clean and simple, and kept neutral because a message "can mean anything." [iOS] [WWDC17 803 @15:36](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Make sounds seem to come from the device itself.** Watch sounds were recorded from the actual case materials (stainless steel, aluminum, gold), so what you feel, see, and hear form one experience. [WWDC17 803 @17:22](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Make a notification sound distinguishable, matched to the app's design, unobtrusive and repeatable, and clear without being abrasive.** Test it by living with it on your phone for about a week: "If after a week you still like the sound, it's probably a pretty good one." [WWDC17 803 @19:09](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Don't give every interaction a sound: find "the right balance between no sound and too much."** UI sounds include keyboard, scrolling, button presses, taps, swipes, and transitions. [WWDC17 803 @20:35](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Vary keyboard sounds by key so typing sounds lively rather than static.** The space bar, modifier keys, and backspace have their own sounds. [iOS] [WWDC17 803 @21:52](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Lower the volume slightly as typing speeds up.** "Even these little things make a difference." [iOS] [WWDC17 803 @22:17](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Simulate a physical button with a precisely synced haptic tap plus a very subtle, quiet click sound.** The iPhone 7 Home button doesn't move. Its click comes from the Taptic Engine plus sound, offered in selectable variants. [iOS] [WWDC17 803 @23:34](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Remember that sound changes how a haptic feels.** The same tap paired with a sharp sound feels sharp and precise. Paired with a softer sound, it feels "less sharp and less precise." [WWDC17 803 @24:27](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Give transition sounds depth, movement, and direction.** Shape the sound's envelope like an object passing by. Use two distinct sounds so people know whether they moved forward or backward, and match the UI's aesthetic. [WWDC17 803 @24:53](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Use UI sounds sparingly and keep them much quieter than notification sounds.** The phone is already in the person's hand, so UI sounds are only "a very subtle layer." [WWDC17 803 @26:10](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Plan for sound from the start of a project.** Ask whether the app will send frequent notifications, whether sound can carry branding, how the UI could benefit from audio, and how the app would make sense with no graphical UI. [WWDC17 803 @26:37](https://developer.apple.com/videos/play/wwdc2017/803/)
- **"Silence is golden": the absence of sound matters as much as sound.** Imagine an overloaded Maps. Only games warrant a full sound world: "we don't want every app to sound like a game." [WWDC17 803 @27:53](https://developer.apple.com/videos/play/wwdc2017/803/)
- **If you add UI sounds, let people turn them off.** Otherwise people flip the ringer switch or delete your app. [WWDC17 803 @29:11](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Keep notification sounds short, because music ducks for their whole duration.** Ask whether the sound "get in the way of the user" [iOS] [WWDC17 803 @29:37](https://developer.apple.com/videos/play/wwdc2017/803/) · [@30:02](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Sync sound to haptics and animation precisely; shifts as small as 10 ms make a difference.** Experiment until you find the right timing. [WWDC17 803 @30:28](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Clean up sound files: trim leading silence, remove background noise, and fade out instead of truncating.** A truncated ending "sounds very unnatural." GarageBand's region trim, fade automation, and denoise preset can handle this. [WWDC17 803 @31:19](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Filter out low frequencies the iPhone speaker can't reproduce; it makes the sound clearer.** [iOS] [WWDC17 803 @32:37](https://developer.apple.com/videos/play/wwdc2017/803/)
- **Test on every playback device, including iPhone, iPad, and headphones.** [WWDC17 803 @33:03](https://developer.apple.com/videos/play/wwdc2017/803/)
- **After prototyping, bring in experts.** A sound designer shapes the overall concept and the sounds. A sound engineer cleans them up for everyday use. [WWDC17 803 @33:28](https://developer.apple.com/videos/play/wwdc2017/803/)

### What's New in iOS Design (WWDC19 808)
Source: [WWDC19 808 What's New in iOS Design](https://developer.apple.com/videos/play/wwdc2019/808/)

- **Support Dark Mode in every app.** "In general, all of your apps should support Dark Mode." People who set their device to dark expect your app to follow. [iOS] [WWDC19 808 @1:26](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use a pure black base background in iOS Dark Mode.** It gives maximum contrast and blends with the hardware bezel so the UI feels more expansive. [iOS] [WWDC19 808 @1:26](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Integrate with the system design system (colors, fonts, glyphs) so your app feels familiar and understandable.** Its goals: stay familiar, be internally consistent, express hierarchy through color, give accessibility (bold text, increased contrast) equal footing, and stay simple to implement. [iOS] [WWDC19 808 @1:51](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Name colors by purpose (semantic colors), not by value.** Semantic colors are dynamic, so one name covers both appearances instead of two hand-synced palettes. [WWDC19 808 @4:26](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Express hierarchy with label levels.** Primary label is for titles, secondary for subtitles, tertiary for placeholder text, quaternary for disabled text. [iOS] [WWDC19 808 @5:19](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Structure backgrounds as system, secondary, and tertiary, with a parallel set for grouped tables.** System background is pure white in Light and pure black in Dark. [iOS] [WWDC19 808 @5:44](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Don't invert colors for dark; think of "the lights as having been dimmed."** Table rows are lighter than their background in both modes. The palette keeps contrast while apps look similar across modes. [WWDC19 808 @6:10](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use semi-transparent fill and separator colors so they contrast against varying backgrounds.** [WWDC19 808 @6:37](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use the six opaque grays where transparency would misbehave.** Overlapping translucent grid lines create optical illusions, and translucent overlapping elements look "disabled or broken." [iOS] [WWDC19 808 @7:02](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use the dynamic system tint colors.** Each has a high-contrast variant for Increase Contrast. Tints get lighter in Dark Mode and darker in Light Mode. [iOS] [WWDC19 808 @7:53](https://developer.apple.com/videos/play/wwdc2019/808/)
- **If you choose a custom tint, check it in both modes with a contrast calculator, and aim for 4.5:1 or higher.** A color that works in Light can fail in Dark, and vice versa. You can define slightly different colors per mode. [WWDC19 808 @8:18](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Make custom colors dynamic and adjust them per mode.** Perceived color depends on the background, so tune values to keep them looking alike and contrasting enough in both modes. [WWDC19 808 @9:08](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Layer with base and elevated backgrounds.** Drop shadows separate light layers well but work poorly in dark. Background apps use the darker base values, and foreground interfaces use the lighter elevated values. [iOS/iPad] [WWDC19 808 @9:35](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Let elevation follow presentation.** Contacts uses base on its own and elevated when shown modally. Slide Over is elevated over a base app. Both Split View apps are elevated so they contrast with the divider. Sheets dim the content behind them and cast a shadow. [iOS/iPad] [WWDC19 808 @10:26](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Check designs in the elevated state; some dark colors stop contrasting there.** Semi-opaque fills and separators adapt gracefully between base and elevated. [iOS] [WWDC19 808 @11:41](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Choose a material by how much separation it needs: thick, regular, thin, or ultra-thin.** Regular is the default and works in most cases. Use thick for content needing more contrast, and thin or ultra-thin for lighter interactions with simpler content. [iOS] [WWDC19 808 @12:06](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use vibrancy, not solid colors, for labels, fills, and separators on materials.** Solid colors "can get really muddy" and hurt legibility. Vibrancy keeps contrast whatever the background. [WWDC19 808 @13:24](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use system controls instead of rebuilding them.** Recreating UIKit controls is costly, hard to get right, and offers "very little upside." [iOS] [WWDC19 808 @14:15](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Draw necessary custom controls (e.g. a rating indicator) with the system palette, so you don't need separate Light and Dark treatments.** [WWDC19 808 @14:42](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Draw large-title navigation bars with no background or shadow so the title connects with its content.** The background and shadow fade back in once content scrolls under the bar. Standard bars can be styled to match, as in Settings. [iOS] [WWDC19 808 @15:08](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Don't use the transparent bar when content is tucked underneath, or in dense UIs with many controls next to the content.** There the shadow's clear delineation helps. [iOS] [WWDC19 808 @15:59](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use SF Symbols, designed to match San Francisco.** Symbols can be typed inline with text, carry baselines for vertical alignment, come in small, medium, and large scales, and come in nine weights. They scale with Dynamic Type and get bolder with Bold Text. [WWDC19 808 @16:49](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Make custom symbols from the SVG template so they get the same benefits.** [WWDC19 808 @18:32](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use the card-style sheet by default.** Its peek of the UI behind reminds people of the task they left. A full-screen sheet "can sometimes" make them forget. [iOS] [WWDC19 808 @19:23](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Let people dismiss cards by swiping down anywhere; this supports one-handed use on large phones.** When content is scrolled, a swipe first scrolls back to the top, then dismisses. Pulling from the card's top edge always dismisses. [iOS] [WWDC19 808 @19:48](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Prevent swipe-to-dismiss when content uses vertical swipes or a decision is mandatory.** In that case the card bounces back, and you can show an action sheet asking how to proceed. [iOS] [WWDC19 808 @20:41](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Keep buttons on modal cards.** They show that the modal can close, are needed for accessibility, serve people who don't know or want the gesture, and are easier when content is scrolled. Paired negative and affirmative actions at the top show the choices. [iOS] [WWDC19 808 @21:07](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Use full-screen presentation for immersive tasks such as photo editing or markup, to maximize space and minimize distraction.** [iOS] [WWDC19 808 @21:57](https://developer.apple.com/videos/play/wwdc2019/808/)
- **"Modals are for switching modes."** Don't use them for the animation or look. Use a child view to continue a task (Calendar event details). Use a modal for a distinct new workflow (creating or editing an event). [WWDC19 808 @22:23](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Make context menus action-focused and available on every device via touch and hold.** Unlike Peek and Pop, actions appear immediately. 3D Touch only makes the menu appear faster. [iOS/iPad] [WWDC19 808 @23:40](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Compose a context menu as a list of commands plus an optional preview of the affected item, as a reminder of what the commands will act on.** [WWDC19 808 @24:05](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Let layout adapt to device and orientation, and show the menu directly above its object or as close as possible.** Preview and menu stack in iPhone portrait, and on iPad when there are three commands or fewer. Otherwise they sit side by side. [iOS/iPad] [WWDC19 808 @24:32](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Put the most frequently used commands at the top, and group related ones (cut, copy, paste) with separators.** Submenus can hold secondary options. [WWDC19 808 @24:58](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Give menu items glyphs to speed scanning, and label destructive actions in red.** [WWDC19 808 @25:23](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Try to add context menus to every object, as on macOS where every object is expected to have one.** [WWDC19 808 @25:48](https://developer.apple.com/videos/play/wwdc2019/808/)
- **Keep every context-menu action available elsewhere in the main interface; people might not think to open the menu.** [WWDC19 808 @26:14](https://developer.apple.com/videos/play/wwdc2019/808/)

### Design with iOS pickers, menus and actions (WWDC20 10205)
Source: [WWDC20 10205 Design with iOS pickers, menus and actions](https://developer.apple.com/videos/play/wwdc2020/10205/)

- **Prefer button menus to action sheets and popovers for choices.** Those older surfaces dim the background (a heavy transition on iPad), use oversized rows for short labels, can't make selections, and often make your finger cross the screen. [iOS/iPad] [WWDC20 10205 @0:58](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Show menus right next to the tap point with a fast, light transition and no background dimming.** Items are compact but easily tappable, wrap to multiple lines, and support actions, selection, and navigation. [iOS/iPad] [WWDC20 10205 @1:23](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Build menu items with the label on the left and an optional icon (SF Symbol or custom) on the right.** Add a title to explain the choice, and separators for hierarchy. [iOS/iPad] [WWDC20 10205 @2:16](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Support both interactions: press-drag-release, and tap then tap.** [iOS/iPad] [WWDC20 10205 @2:43](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Don't add a Cancel item to menus; tapping outside dismisses with no changes.** Let the menu focus "only on the actions to move forwards." [iOS/iPad] [WWDC20 10205 @3:08](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Respect accessibility settings in menus: VoiceOver, Increase Contrast, Reduce Motion, and larger text.** [WWDC20 10205 @3:33](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Use menus for disambiguation.** Start from a clear action with clear intent, then ask a more specific question: Photos Add asks what to add, Notes asks what kind of image, video Done asks how to save. [iOS/iPad] [WWDC20 10205 @3:58](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Use menus for navigation.** Touch and hold Back (in Safari or any navigation stack) to list previous pages. [iOS/iPad] [WWDC20 10205 @4:48](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Use menus for selection, with check marks on the selected items (e.g. a Sort button).** [WWDC20 10205 @4:48](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Collect secondary actions in a "More" button menu so the view focuses on content.** These actions aren't important enough to be prominent but still need easy access. Files moved its scattered iOS 13 actions into a menu. [iOS/iPad] [WWDC20 10205 @5:16](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Don't hide every action in a menu.** That puts primary actions behind an extra tap and hides what the view can do. Balance primary vs secondary: Messages keeps Compose prominent. [WWDC20 10205 @6:08](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Offer secondary options on an alternate gesture.** In Safari, tapping the tabs button manages tabs, and touch and hold shows related actions. [iOS/iPad] [WWDC20 10205 @6:36](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Add friction to destructive actions: confirm them, with the confirm control in a different place from the delete control.** Deleting from a menu shows an action sheet at the bottom. The finger travel "serves as enough friction." [iOS/iPad] [WWDC20 10205 @7:27](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Keep using action sheets on iPhone and popovers on iPad to confirm destructive actions, not menus.** Example: save or delete when canceling a Mail draft. A menu makes accidental deletion "far too easy." [iOS/iPad] [WWDC20 10205 @7:53](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Model iOS menus on Mac menus to ease translating an app between iPad and Mac.** [iPad] [WWDC20 10205 @8:19](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Use the calendar-style date picker and the typed time picker instead of wheels.** You can swipe between months and tap the month to jump to a month or year. They work with touch, pencil, keyboard, and cursor. [iOS/iPad] [WWDC20 10205 @9:39](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Show pickers inline when you can; otherwise use the compact style.** Compact shows the date in the key color on a light platter, and tapping it opens the picker in a modal (e.g. in table rows, as in Contacts). [iOS/iPad] [WWDC20 10205 @10:56](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Confirm compact picker changes by tapping outside; there's no Done button.** People can change the value as many times as they like before closing. [iOS/iPad] [WWDC20 10205 @11:50](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Use the system color picker.** It offers grid, spectrum, RGB, and an eyedropper with a magnifier. The current color shows bottom-left, and saved palettes are shared across apps. It matches the Mac. [iOS/iPad] [WWDC20 10205 @12:42](https://developer.apple.com/videos/play/wwdc2020/10205/)
- **Prefer system components for speed, lightness, accessibility, and localization, so the app feels native.** [WWDC20 10205 @14:01](https://developer.apple.com/videos/play/wwdc2020/10205/)

### The Life of a Button (WWDC18 804)
Source: [WWDC18 804 The Life of a Button](https://developer.apple.com/videos/play/wwdc2018/804/)

- **Use standard controls thoughtfully, decide deliberately when to build a custom one, and if you do, design its interaction all the way through.** [WWDC18 804 @1:23](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Get the most important interaction right first; "the rest will flow from it."** Requesting toast is the first impression, and if it fails nothing else matters. [WWDC18 804 @3:31](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Treat buttons as indirect controllers of action: the result happens elsewhere.** Direct manipulation can feel more fun. Indirect controls can be "clearer and more powerful because of their separation." Design the button and its result separately, but connected. [WWDC18 804 @4:50](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Give feedback ("how you let people know what your app is doing") in two ways: tell people (text, icons) or show people (visual, audio, or haptic change over time).** [WWDC18 804 @6:06](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Apply feedback to all three phases of an interaction, not just completion: before, during, and after the press.** [WWDC18 804 @6:56](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Before the touch, establish perceived affordance.** Glass doesn't say it's tappable. People know what's interactive only from prior iOS experience and the current context. [WWDC18 804 @7:46](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Label buttons with an unambiguous verb phrase in people's terms, not the internal model's terms.** "Toast" is both a verb and a noun, so the label became "Make Toast," not the internal "request toast." An icon is unclear for first-time use in an unfamiliar context. [WWDC18 804 @9:05](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Signal "this is a button" through context and prior experience: shape, rendering, or consistently used text color.** For an app opened about once a day, use standard iOS button shapes rather than something new. [iOS] [WWDC18 804 @9:56](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Show what a button relates to through its location, its grouping with other controls, and its proximity to the objects it affects.** [WWDC18 804 @10:47](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Test mockups on a real device in the real context of use** (e.g. a Keynote mock held in the bedroom in the morning). [WWDC18 804 @11:12](https://developer.apple.com/videos/play/wwdc2018/804/)
- **During the touch, give feedforward: show what is happening now and hint at what will happen.** It's what makes interactions feel fluid and responsive (3D Touch, pinch, slide). [WWDC18 804 @12:08](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Make the hit area larger than the visual size when needed, especially for very small controls, and confirm contact so people know they hit it.** [WWDC18 804 @13:28](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Highlight instantly on touch down; don't fade or grow slowly.** Slow touch-down animation "can make things feel unresponsive." Gradual response suits only continuous input like 3D Touch pressure. If you animate, "do it very quickly." [WWDC18 804 @13:57](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Confirm the touch with a sound, haptic, or visual change.** The highlight also shows that the button is enabled and works. [WWDC18 804 @14:22](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Optionally connect the button's feedforward to a preview of the result, but judge whether it's too much.** Showing toast start to appear on touch was tried and rejected. [WWDC18 804 @14:47](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Let people change their mind mid-press.** Dragging outside the button cancels, and dragging back in re-arms it with the same feedforward. A fluid interaction stays "undecided" until lift-off, as with paging. [WWDC18 804 @15:12](https://developer.apple.com/videos/play/wwdc2018/804/)
- **After release, give feedback for both the button and the action's result, and connect the two so people understand what happened.** [WWDC18 804 @16:29](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Decide the release timing.** Choose whether the unhighlight is immediate or slightly delayed "so that even fast taps can be seen." If the button supports double tap, the confirmation may need to wait. [WWDC18 804 @16:54](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Combine telling and showing for results.** Persistent text keeps state visible if people missed the animation, while the animation (e.g. the toaster icon starting) shows the change. [WWDC18 804 @17:46](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Don't swap a button in place for its opposite action when the two look alike.** "Stop toasting" replacing "Make toast" was unclear. Use a separate stop control, and avoid a red that's "too much." [WWDC18 804 @18:37](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Try options to find what's too little and too much: "The only way I can really know if an animation is appropriate or not is to try it."** [WWDC18 804 @19:58](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Involve sound design early, not as a last-minute click.** [WWDC18 804 @20:48](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Silence is often the right choice in software.** When sound is useful, take cues from real-world analogs to give UI sounds meaning. [WWDC18 804 @22:58](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Decide on sound from the app's category, its users and their expectations, and its context of use.** [WWDC18 804 @23:23](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Give a button sound two clicks, one on press and one on lift-off; it's "much more satisfying."** [WWDC18 804 @26:26](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Prefer a recognizable, friendly sound over a harsh or metallic one, ideally with a built-in tonal confirmation** "like … a checkmark telling you your action succeeded." [WWDC18 804 @26:51](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Don't loop sound through long waits.** Skip a continuous sound or a periodic timer sound during the process, and spend sound on the important moment: a clean, simple notification when it's done. [WWDC18 804 @28:12](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Listen to all of an app's sounds together so they "family well together"; they are "the voice of our app."** [WWDC18 804 @29:29](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Design with the four building blocks of sound: timbre, frequency, duration, loudness.** Timbre comes from material, shape, and how the sound is played; this app chose friendly, not harsh or metallic. [WWDC18 804 @29:54](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Use pitch to imply size: higher sounds read as small objects, lower as large ones.** [WWDC18 804 @31:11](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Match duration to frequency of use.** A button pressed many times in a row needs a very short, subtle sound. One pressed rarely can be longer and more elaborate. [WWDC18 804 @32:05](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Keep UI sounds quiet, a "subtle layer."** Reserve loudness for ringtones and alarms that must not be missed. Missing a keyboard click in noise is fine. [WWDC18 804 @32:30](https://developer.apple.com/videos/play/wwdc2018/804/)
- **Design details even when they seem obvious; take real-world inspiration without copying it one-to-one; combine animation, haptics, and sound into one experience; learn by trying.** [WWDC18 804 @34:11](https://developer.apple.com/videos/play/wwdc2018/804/)

### Size Classes and Core Components (WWDC17 812)
Source: [WWDC17 812 Size Classes and Core Components](https://developer.apple.com/videos/play/wwdc2017/812/)

- **Build on three things: size classes, Dynamic Type, and standard UI elements.** [iOS/iPad] [WWDC17 812 @0:47](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Design for two size classes per axis, compact and regular, applied to both width and height, so layouts adapt to screen size.** Narrow widths (iPhone) are compact, and wide widths (iPad) are regular. [iOS/iPad] [WWDC17 812 @1:13](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Expect regular width on a Plus phone in landscape (so it can use Split View), and compact width and height on smaller phones in landscape (shorter bars).** [iOS] [WWDC17 812 @2:04](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Use UIKit margins, standard or generous on wider screens, and readability margins to limit line length on large screens.** Edge-to-edge lines are too long for the eye to return to the next line. [iOS/iPad] [WWDC17 812 @2:29](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Let readability width scale with text size: smaller text gets narrower measures, larger text longer ones.** [WWDC17 812 @2:54](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Use Dynamic Type text styles so text scales to each person's comfort without breaking layout.** This supports accessibility sizes and localization: line height adjusts to character height. [WWDC17 812 @3:19](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Use two to three text styles per screen.** Title weights moved from light to regular this year. [iOS] [WWDC17 812 @4:11](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Pick text styles by their descriptive names.** Body is for large bodies of text and is the system default. Build hierarchy from it with smaller, larger, or bolder styles. [WWDC17 812 @4:38](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Make custom fonts dynamic, assigning per-style point sizes so text stays optically the same size across differently proportioned fonts.** [WWDC17 812 @5:03](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Use standard UI elements for familiar tasks, and spend design effort on what makes your app unique.** Table views scale with Dynamic Type and inherit readability margins, swipe actions, and edit mode. [iOS/iPad] [WWDC17 812 @5:30](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Map iPhone drill-down to iPad Split View: master on the left, detail on the right.** The detail is the page you'd drill into on iPhone. [iPad] [WWDC17 812 @6:20](https://developer.apple.com/videos/play/wwdc2017/812/)
- **Keep iPad layouts at the same hierarchy as iPhone, with the same standard navigation, toolbars, and tab bars.** In multitasking the app switches between compact and regular with width, so consistency matters. [iPad] [WWDC17 812 @6:47](https://developer.apple.com/videos/play/wwdc2017/812/)

#### Gaps
- **WWDC20 10640 (pointer):** no number for how much the Lift hover effect scales an element, and no value for the magnetism search radius.
- **WWDC20 10104 (new look of macOS):** no toolbar height, sidebar width, row height, control-size heights or corner radii. It describes them only relatively (e.g. inset table rows are "slightly taller").
- **Conflicting pointer behavior:** WWDC25 208 says the iPadOS 26 pointer no longer snaps or magnetizes to targets, which reverses the WWDC20 10640 behavior. Both are kept as stated, each under its own year.


## 2. Platforms and principles

Apple's eight design principles (Purpose, Agency, Responsibility, Familiarity, Flexibility, Simplicity, Craft, Delight) are the tie-breakers behind every other rule; each platform page then states what a device is for and which capabilities apps must use. What matters most: stay out of the way and let people recover from mistakes; build on familiar, consistent patterns; give each platform equal care (Mac = dense, windowed, menu-bar, keyboard; iPhone = few controls, reachable bottom; iPad = large display, mixed input); and let branding defer to content.

### Design principles
Source: [Design principles](https://developer.apple.com/design/human-interface-guidelines/design-principles)

- **Purpose — "Make something meaningful."** Identify what matters most to the people you design for and make those things great.
- **Create value.** At every stage ask what the product is for and whether the design serves that purpose.
- **Keep focused.** Prioritize the most important features, aligned with how people want to use the app, and make them truly great; a clear use is more effective.
- **Find new ways to solve the problem.** Investigate existing solutions and avoid re-creating them; define what sets the product apart and reflect it in the design.
- **Agency — "Let people do things their own way."** Give freedom to act, keep people informed, make recovery easy.
- **Stay out of the way.** Get people directly to the task or content; the best designs are unobtrusive and present when needed.
- **Give people the freedom to explore.** Don't lock people into flows or modes; when a guided flow is necessary, make it easy to skip or escape.
- **Help people recover from mistakes.** Make actions reversible and previous states reachable; "Recovering from the unexpected shouldn't cost people their time or work."
- **Responsibility — "Act in people's best interest."** Earn trust by prioritizing safety and privacy and being transparent.
- **Be fully transparent about what your product does and why.** Make intentions clear from the first interaction; give a clear rationale when asking permission; say what data you collect and how it's used.
- **Keep people's information safe.** Collect only what the product needs; anticipate misuse and put protections in place.
- **Familiarity — "Build on what people know."** Ground the experience in established physical and digital patterns, applied consistently.
- **Use concepts that people know.** Draw on real-world and other-software knowledge.
- **Keep visuals and interactions consistent.** Once a behavior or appearance is established for an element, apply it everywhere.
- **Provide clear feedback.** Show when controls are available, indicate when content changes, and use system patterns for alerts and choices.
- **Flexibility — "Adapt to diverse contexts and needs."** Support as many devices, interaction types and perspectives as possible.
- **Design for everyone.** Treat accessibility as a priority from the start; design inclusively.
- **Preserve a person's context.** Keep content and controls in consistent, predictable positions across platforms and configurations; use natural animations to ease transitions.
- **Consider a variety of input methods.** Design for voice, touch, keyboard and more.
- **Approach every platform with intention.** Give each supported platform the same level of care so the software feels at home everywhere.
- **Simplicity — "Be clear and direct."** Remove the unnecessary; every element earns its place.
- **Include just what's necessary.** "Simplicity isn't minimalism": keep important things close, let the rest fall away.
- **Be concise.** Choose exactly the words needed to convey a concept or label a control.
- **Establish hierarchy.** Prioritize recognizable controls and a consistent structure so people know where they are and what comes next.
- **Craft — "Care about every detail."**
- **Quality sets the tone.** Be deliberate: stunning visuals, smooth animations, precise wording, thoughtful audio.
- **Experiment and iterate.** Prototype early, discard what doesn't work, test in real-world settings for durability, reliability, performance.
- **Maintain your craft.** "Shipping isn't the finish line": keep current with platform capabilities and patterns.
- **Delight — "Make it human."** Choose the emotions right for the experience and deliver them satisfyingly.
- **Identify the emotion you want to inspire.** E.g. fitness energizes, meditation calms, a game thrills; let that shape the design.
- **Create defining moments.** From a button press to an error message, each moment can add character.
- **Don't mistake delight for decoration.** Delight must not get in the way of the core task; balance practical touch vs whimsy.
- **Consider the whole.** Delight is the sum of freedom to act, safety to explore, familiar metaphors and flexible transitions.

### Designing for macOS
Source: [Designing for macOS](https://developer.apple.com/design/human-interface-guidelines/designing-for-macos)

- **Display: large, high-resolution, often extended.** People add displays, including iPad via Sidecar. [mac]
- **Ergonomics: stationary use on a desk.** On a Mac with a touch display people reach forward, so touch is for "brief, intentional interactions rather than sustained work." [mac]
- **Inputs: keyboard and pointing device first.** Plus trackpad gestures, touch display, Siri, Voice Control, game controllers. [mac]
- **Interactions span minutes to hours; many apps open at once.** Expect smooth transitions between active and inactive states when switching apps. [mac]
- **Integrate system features:** the menu bar, file management, full screen, Dock menus. [mac]
- **Leverage large displays to show more content in fewer nested levels with less modality.** Keep a comfortable density that doesn't make people strain. [mac]
- **Let people resize, hide, show and move windows; support full-screen mode.** Full screen offers a distraction-free context. [mac]
- **Use the menu bar to give access to all commands.** [mac]
- **Handle keyboard shortcuts.** Accelerate actions and support keyboard-only work styles. [mac]
- **Support high-precision input for pixel-perfect selection and editing.** [mac]
- **Support standard trackpad and touch-display gestures; use larger tap targets and controls that expand on touch.** Keep control size and density the same so the UI stays optimized for keyboard and pointer. [mac]
- **Allow personalization.** Customizable toolbars, window configurations showing the views people use most, and choice of colors and fonts. [mac]

### Designing for iOS
Source: [Designing for iOS](https://developer.apple.com/design/human-interface-guidelines/designing-for-ios)

- **Display: medium-size, high-resolution.** [iOS]
- **Ergonomics: held in one or both hands, switching orientations; viewing distance "no more than a foot or two."** [iOS]
- **Inputs: Multi-Touch, virtual keyboard, voice; plus personal data, gyroscope/accelerometer, spatial interactions.** [iOS]
- **Interactions range from a minute or two to an hour or more; people switch frequently among open apps.** [iOS]
- **Integrate system features:** widgets, Home Screen quick actions, Spotlight, Shortcuts, activity views. [iOS]
- **Limit onscreen controls; make secondary details and actions discoverable with minimal interaction.** Helps people concentrate on primary tasks and content. [iOS]
- **Adapt seamlessly to appearance changes** — orientation, Dark Mode, Dynamic Type — letting people choose their configuration. [iOS]
- **Accommodate how people hold the device.** Controls in the middle or bottom of the display are easier to reach, so support swipe-to-go-back and swipe actions in list rows. [iOS]
- **With permission, use platform data instead of asking people to enter it.** E.g. payments, biometric authentication, location. [iOS]

### Designing for iPadOS
Source: [Designing for iPadOS](https://developer.apple.com/design/human-interface-guidelines/designing-for-ipados)

- **Display: large, high-resolution.** [iPad]
- **Ergonomics: held, set on a surface or a stand; viewing distance typically within about 3 feet.** [iPad]
- **Inputs: Multi-Touch, virtual or attached keyboard, pointing device, Apple Pencil, voice — often combined.** [iPad]
- **Interactions range from quick actions to hours; people view several apps at once and use drag and drop.** [iPad]
- **Integrate system features:** multitasking, widgets, drag and drop. [iPad]
- **Use the large display to elevate content, minimizing modal interfaces and full-screen transitions.** Place controls where they're easy to reach but not in the way. [iPad]
- **Use viewing distance and input mode to set the size and density of content.** [iPad]
- **Support Multi-Touch, physical keyboard/trackpad and Apple Pencil; consider interactions that combine input modes.** [iPad]
- **Adapt seamlessly to orientation, multitasking modes, Dark Mode and Dynamic Type, and transition effortlessly to running in macOS.** [iPad]

### Designing for iPhone Duo
Source: [Designing for iPhone Duo](https://developer.apple.com/design/human-interface-guidelines/designing-for-iphone-duo)

- **You're still designing for iPhone.** Designing-for-iOS patterns apply; standard components plus resizing support adapt to poses automatically. [iOS]
- **Anatomy: outer display (closed) puts toolbars and tab bars on the side to maximize vertical content space; controls stay on the side when opened in landscape.** A center hinge affects available space when folded; the outer camera sits in a corner aligned with side controls; the inner camera is hidden until active. [iOS]
- **Use size classes, not per-pose layouts.** Compact width for the outer display + regular width for the inner display covers every pose (book, flat, on edge); "Don't reinvent your app when it resizes" — let the layout expand. Preview poses with Device Hub in Xcode. [iOS]
- **Build your app to resize.** Use size classes, layout margins and safe area insets; avoid fixed widths and display-specific dependencies. [iOS]
- **Create a consistent experience across displays.** Same functionality and element state; keep the information hierarchy but optionally show one more level on the inner display (Mail: list *or* message closed, both side by side open). [iOS]
- **Maintain the same functionality across device poses.** Controls may overflow and content may move/resize, but the same controls and content stay reachable. [iOS]
- **Follow the system's vertical layout for toolbars, tab bars and navigation.** Outer display is wider and shorter than other iPhones; inner display keeps side controls in landscape at the same vertical height. [iOS]
- **Make games playable in every pose.** Locking orientation is allowed but fill the screen; keep text/control sizes consistent; prefer changing aspect ratio over letter/pillarboxing, and fill unavoidable bars with artwork. [iOS]
- **Lay out with margins and safe area insets; avoid fixed widths.** APIs: `safeAreaInsets` (SwiftUI/UIKit). [iOS]
- **Respect reserved regions** — areas content avoids or components adapt to: the outer camera (always present; expands into the Dynamic Island for Live Activities), the inner camera (only while active; UI moves aside), and the folding region (when partially open, divides the inner display and excludes the center). Alerts, context menus and sheets move for the fold; split views adapt column width and margins; custom views use `ReservedRegion` / `UIView.ReservedRegion`. [iOS]
- **Adapt your layout when the device folds.** Prefer auto-adapting containers (Notes' split view); in grids prefer an even number of columns so content divides cleanly; use `ReservedRegion` to keep important elements off the center. [iOS]
- **Avoid extreme layout changes as people fold.** Move only what's necessary; favor small adjustments over rearrangement. [iOS]
- **Split views expand on the inner display and collapse to one pane on the outer**, like regular vs compact elsewhere (`NavigationSplitView`, `UISplitViewController`). [iOS]
- **Arrangement views hold a primary and secondary view and organize them by size, orientation and reserved regions.** *Split* divides horizontally when wider than tall, vertically when taller than wide (axes can be limited); *overlay* stacks them, moving each to one side when partially folded (secondary can be collapsed). APIs: `ArrangementView`, `UIArrangementViewController`. [iOS]
- **Consider an arrangement view when your layout already resembles one.** HStack/VStack → split arrangement; ZStack → overlay. [iOS]
- **Keep navigation outside arrangement views.** Wrap them in navigation split views / tab views, not the reverse. [iOS]
- **Vertical controls: toolbars, tab bars and navigation move to the side, except on the inner display in portrait.** Side controls include the Dynamic Island, status bar, toolbar (incl. navigation buttons) and tab bar; in Split View each app puts controls on its outer edge; side controls stay aligned with hardware and on the same side in RTL languages. [iOS]
- **Account for asymmetry in your layouts.** Use safe areas so controls (including the opposite edge's in Split View) never cover content. [iOS]
- **Keep controls consistent across device poses.** Keep relative positions as similar as possible so people don't relearn where actions live. [iOS]
- **Follow the standard placement order for toolbar items.** Top of the vertical axis: primary navigation (Back, Close), then prominent actions (Done); keep remaining items in their groupings; the system inserts vertical space between items from the top and bottom bars. [iOS]
- **Prioritize frequently used toolbar items.** Items overflow bottom-to-top by default; set visibility priority per group then per item (`ToolbarItemVisibilityPriority`, `UIBarButtonItemVisibilityPriority`); preserve frequent actions (Compose, New Note) and badged/status items longest. [iOS]
- **In general, don't override the default bar placement.** Vertical-axis control position is a core iPhone Duo pattern. [iOS]
- **Consider the full display width where bars aren't needed.** Fine for immersive non-scrolling views (Calculator) if nothing conflicts with the Dynamic Island or status bar; can combine full-width background/header with inset scrolling content. [iOS]
- **Group related toolbar items instead of spacing them manually.** `ToolbarItemGroup` / `UIBarButtonItemGroup` add and adapt spacing; don't add fixed spacing. [iOS]
- **Locate controls near the content they affect.** Controls for a non-trailing pane stay with that pane (Mail's list controls stay above the leading pane). [iOS]
- **Provide both a title and a symbol for each non-text toolbar item.** The system picks the representation and uses the title in overflow menus and expanded forms. [iOS]
- **Keep text-based buttons to a minimum.** Text labels stay in a horizontal bar; prefer symbols. [iOS]
- **When space is limited, preserve the toolbar or the tab bar based on the experience.** Navigation-focused: toolbar items go to overflow, tab bar stays (default). Task-oriented: minimize the tab bar to keep toolbar actions (`ToolbarVerticalCompressionBehavior`, `UIVerticalBarCompressionBehavior`). [iOS]
- **Use the system overflow menu.** Move custom overflow actions into it; reserve the ellipsis symbol for overflow and give other menus a distinct symbol (`ToolbarOverflowMenu`, `additionalOverflowItems`). [iOS]

### Branding
Source: [Branding](https://developer.apple.com/design/human-interface-guidelines/branding)

- **Use your brand's unique voice and tone in all written communication.** E.g. plain words, occasional exclamation marks and emoji, simple sentences to convey optimism.
- **Apply your app's accent color judiciously.** Too broad dilutes it; minimize it on controls and use it for primary actions or status (unread badges, selected tab icon); to express brand color, move it into the content layer where it scrolls beneath Liquid Glass controls and gets picked up dynamically.
- **Consider using a custom font.** It must be legible at all sizes and support Bold Text and Dynamic Type; a good split is custom font for headlines/subheadings, system font for body and captions (system fonts are optimized for small sizes).
- **Express your brand with familiar components.** If you customize appearance, preserve platform-appropriate sizing, placement and behavior.
- **Ensure branding always defers to content.** Don't spend screen space on elements that only display a brand asset.
- **Help people feel comfortable by using standard patterns consistently.** Place UI in expected locations, use standard symbols for common actions, follow navigation and modality conventions.
- **Resist displaying your logo throughout the app unless essential for context.** People seldom need reminding which app they're in.
- **Avoid using a launch screen as a branding opportunity.** It disappears too quickly; put branding in a welcome/onboarding screen instead.
- **Follow Apple's trademark guidelines.** Apple trademarks must not appear in your app name or images.
- **No platform-specific branding considerations** for iOS, iPadOS or macOS.

## 3. Layout, spacing and typography

Layout is about ordering content by importance, aligning and grouping it, and adapting to every size, orientation, window and text size through size classes, safe areas and layout guides — never device type. Typography is about legible sizes (17 pt default / 11 pt minimum on iOS and iPadOS; 13 / 10 on macOS), hierarchy via weight, size and color, the built-in text styles with Dynamic Type, and avoiding light weights. Most decision-relevant: decide by size class, keep functionality identical across sizes, keep controls off the bottom of Mac windows, use text styles rather than hard sizes, and keep tracking per the size-specific tables.

The geometry behind these rules (margins, gaps, alignment edges, the spacing ladder, and per-surface anatomy for alerts, sheets, forms, settings, popovers, panels, menus, rows, window chrome and controls, with runtime, kit and archive reconciled) is in `apple-layout.md` §1–2 and §5–12.

### Layout — visual hierarchy
Source: [Layout](https://developer.apple.com/design/human-interface-guidelines/layout)

- **Order content by relative importance.** People read top-to-bottom, leading-to-trailing, so put the most important items near the top and leading side; prefer standard components that adapt to right-to-left reading order.
- **Align elements to make them easier to scan, and use indentation to convey hierarchy.** Aligned items read as related; indented items read as subordinate to the item they follow.
- **Group related items to clearly express related information or functions.** Use negative space, container shapes or separator lines.
- **Use progressive disclosure to make layouts cleaner.** Disclosure triangles, menus, nested views, or scrollable sections (especially for media apps) reduce initial content.
- **Differentiate controls from content.** Use the Liquid Glass material for controls; instead of a solid or semi-opaque background under controls, use a scroll edge effect to elevate them above content.
- **Extend full-screen background content under sidebars, toolbars and tab bars** to fill the entire screen or window.
- **If sidebars or inspectors would cover important parts of a full-bleed background image, use a background extension effect.** It flips and blurs the image beneath adjacent components (`backgroundExtensionEffect()`, `UIBackgroundExtensionView`).

### Layout — adaptability
Source: [Layout](https://developer.apple.com/design/human-interface-guidelines/layout)

- **Handle every common environment characteristic** (SwiftUI or Auto Layout): regular/compact horizontal and vertical size classes; screen sizes; orientations and aspect ratios; the Dynamic Island; external displays, Display Zoom, resizable windows on iPad and Mac; text-size changes; locale features (LTR/RTL, date/time/number formats, font variation, text length).
- **Design a layout that adapts gracefully and consistently.** Stay familiar on rotate, resize, extra display or device switch; respect system safe areas, margins and guides and use layout modifiers to fine-tune.
- **Even orientation-locked apps (e.g. landscape-only games) must resize well** across devices and window sizes.
- **Be prepared for text-size changes.** Support Dynamic Type: stack horizontally adjacent views vertically, let rows and containers grow so text isn't cropped or overlapping, and let single-line rows grow to multiple lines. Unity games: Apple's accessibility plug-in.
- **Preview on multiple devices, size classes, localizations and text sizes.** Test the largest and smallest layouts first; Device Hub simulates devices to check clipping, including resized iPad apps and iPhone Mirroring on Mac.
- **When necessary, scale background artwork in response to display changes.** Never change the artwork's aspect ratio; scale it to fill completely, and expect very wide/short or tall/narrow windows to need artwork beyond the usual visible area.

### Layout — size classes
Source: [Layout](https://developer.apple.com/design/human-interface-guidelines/layout)

- **Size classes describe available space: horizontal compact (narrow) / regular (wide), vertical compact (short) / regular (tall).** Set by device, window configuration and multitasking state (full screen, Slide Over, mirrored to Mac); apps can be in every combination. APIs: `UITraitChangeObservable`, `UserInterfaceSizeClass`. [iOS/iPad]
- **Determine layout based on size classes, not device type or orientation.** Orientation and idiom don't tell you how much space is available; size classes also cover freely resized iPhone Mirroring windows and iPad apps resized in multitasking or on macOS. [iOS/iPad]
- **Consider all possible combinations of size classes.** A layout built only for iPhone landscape (regular width, compact height) wastes vertical space on a regular-height iPad window; one built only for compact portrait leaves extra space at regular width. [iOS/iPad]
- **Keep functionality the same as size classes change; keep layout changes recognizable and familiar to the platform.** You may change *how much* is visible — e.g. switch a tab bar to a sidebar or surface overflow-menu items in larger spaces. The idiom never changes on resize, so keep the layout idiomatic. [iOS/iPad]

#### Specs

Both tables come from the HIG layout page's "Specifications" section, which has since been removed, via the archived DocC JSON [HIG archive 2025-12](https://web.archive.org/web/20251201140322/https://developer.apple.com/tutorials/data/design/human-interface-guidelines/layout.json). That page defines regular as "a larger screen or a screen in landscape orientation" and compact as "a smaller screen or a screen in portrait orientation". Size classes shown are for full-screen use. [iOS/iPad]

##### iOS, iPadOS device screen dimensions [HIG archive 2025-12](https://web.archive.org/web/20251201140322/https://developer.apple.com/tutorials/data/design/human-interface-guidelines/layout.json)

| Model | Dimensions (portrait) |
|---|---|
| iPad Pro 12.9-inch | 1024x1366 pt (2048x2732 px @2x) |
| iPad Pro 11-inch | 834x1194 pt (1668x2388 px @2x) |
| iPad Pro 10.5-inch | 834x1194 pt (1668x2388 px @2x) |
| iPad Pro 9.7-inch | 768x1024 pt (1536x2048 px @2x) |
| iPad Air 13-inch | 1024x1366 pt (2048x2732 px @2x) |
| iPad Air 11-inch | 820x1180 pt (1640x2360 px @2x) |
| iPad Air 10.9-inch | 820x1180 pt (1640x2360 px @2x) |
| iPad Air 10.5-inch | 834x1112 pt (1668x2224 px @2x) |
| iPad Air 9.7-inch | 768x1024 pt (1536x2048 px @2x) |
| iPad 11-inch | 820x1180 pt (1640x2360 px @2x) |
| iPad 10.2-inch | 810x1080 pt (1620x2160 px @2x) |
| iPad 9.7-inch | 768x1024 pt (1536x2048 px @2x) |
| iPad mini 8.3-inch | 744x1133 pt (1488x2266 px @2x) |
| iPad mini 7.9-inch | 768x1024 pt (1536x2048 px @2x) |
| iPhone 17 Pro Max | 440x956 pt (1320x2868 px @3x) |
| iPhone 17 Pro | 402x874 pt (1206x2622 px @3x) |
| iPhone Air | 420x912 pt (1260x2736 px @3x) |
| iPhone 17 | 402x874 pt (1206x2622 px @3x) |
| iPhone 16 Pro Max | 440x956 pt (1320x2868 px @3x) |
| iPhone 16 Pro | 402x874 pt (1206x2622 px @3x) |
| iPhone 16 Plus | 430x932 pt (1290x2796 px @3x) |
| iPhone 16 | 393x852 pt (1179x2556 px @3x) |
| iPhone 16e | 390x844 pt (1170x2532 px @3x) |
| iPhone 15 Pro Max | 430x932 pt (1290x2796 px @3x) |
| iPhone 15 Pro | 393x852 pt (1179x2556 px @3x) |
| iPhone 15 Plus | 430x932 pt (1290x2796 px @3x) |
| iPhone 15 | 393x852 pt (1179x2556 px @3x) |
| iPhone 14 Pro Max | 430x932 pt (1290x2796 px @3x) |
| iPhone 14 Pro | 393x852 pt (1179x2556 px @3x) |
| iPhone 14 Plus | 428x926 pt (1284x2778 px @3x) |
| iPhone 14 | 390x844 pt (1170x2532 px @3x) |
| iPhone 13 Pro Max | 428x926 pt (1284x2778 px @3x) |
| iPhone 13 Pro | 390x844 pt (1170x2532 px @3x) |
| iPhone 13 | 390x844 pt (1170x2532 px @3x) |
| iPhone 13 mini | 375x812 pt (1125x2436 px @3x) |
| iPhone 12 Pro Max | 428x926 pt (1284x2778 px @3x) |
| iPhone 12 Pro | 390x844 pt (1170x2532 px @3x) |
| iPhone 12 | 390x844 pt (1170x2532 px @3x) |
| iPhone 12 mini | 375x812 pt (1125x2436 px @3x) |
| iPhone 11 Pro Max | 414x896 pt (1242x2688 px @3x) |
| iPhone 11 Pro | 375x812 pt (1125x2436 px @3x) |
| iPhone 11 | 414x896 pt (828x1792 px @2x) |
| iPhone XS Max | 414x896 pt (1242x2688 px @3x) |
| iPhone XS | 375x812 pt (1125x2436 px @3x) |
| iPhone XR | 414x896 pt (828x1792 px @2x) |
| iPhone X | 375x812 pt (1125x2436 px @3x) |
| iPhone 8 Plus | 414x736 pt (1080x1920 px @3x) |
| iPhone 8 | 375x667 pt (750x1334 px @2x) |
| iPhone 7 Plus | 414x736 pt (1080x1920 px @3x) |
| iPhone 7 | 375x667 pt (750x1334 px @2x) |
| iPhone 6s Plus | 414x736 pt (1080x1920 px @3x) |
| iPhone 6s | 375x667 pt (750x1334 px @2x) |
| iPhone 6 Plus | 414x736 pt (1080x1920 px @3x) |
| iPhone 6 | 375x667 pt (750x1334 px @2x) |
| iPhone SE 4.7-inch | 375x667 pt (750x1334 px @2x) |
| iPhone SE 4-inch | 320x568 pt (640x1136 px @2x) |
| iPod touch 5th generation and later | 320x568 pt (640x1136 px @2x) |

##### iOS, iPadOS device size classes (full screen) [HIG archive 2025-12](https://web.archive.org/web/20251201140322/https://developer.apple.com/tutorials/data/design/human-interface-guidelines/layout.json)

| Model | Portrait (W / H) | Landscape (W / H) |
|---|---|---|
| iPad Pro 12.9-inch | Regular / Regular | Regular / Regular |
| iPad Pro 11-inch | Regular / Regular | Regular / Regular |
| iPad Pro 10.5-inch | Regular / Regular | Regular / Regular |
| iPad Air 13-inch | Regular / Regular | Regular / Regular |
| iPad Air 11-inch | Regular / Regular | Regular / Regular |
| iPad 11-inch | Regular / Regular | Regular / Regular |
| iPad 9.7-inch | Regular / Regular | Regular / Regular |
| iPad mini 7.9-inch | Regular / Regular | Regular / Regular |
| iPhone 17 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 17 Pro | Compact / Regular | Compact / Compact |
| iPhone Air | Compact / Regular | Regular / Compact |
| iPhone 17 | Compact / Regular | Compact / Compact |
| iPhone 16 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 16 Pro | Compact / Regular | Compact / Compact |
| iPhone 16 Plus | Compact / Regular | Regular / Compact |
| iPhone 16 | Compact / Regular | Compact / Compact |
| iPhone 16e | Compact / Regular | Compact / Compact |
| iPhone 15 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 15 Pro | Compact / Regular | Compact / Compact |
| iPhone 15 Plus | Compact / Regular | Regular / Compact |
| iPhone 15 | Compact / Regular | Compact / Compact |
| iPhone 14 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 14 Pro | Compact / Regular | Compact / Compact |
| iPhone 14 Plus | Compact / Regular | Regular / Compact |
| iPhone 14 | Compact / Regular | Compact / Compact |
| iPhone 13 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 13 Pro | Compact / Regular | Compact / Compact |
| iPhone 13 | Compact / Regular | Compact / Compact |
| iPhone 13 mini | Compact / Regular | Compact / Compact |
| iPhone 12 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 12 Pro | Compact / Regular | Compact / Compact |
| iPhone 12 | Compact / Regular | Compact / Compact |
| iPhone 12 mini | Compact / Regular | Compact / Compact |
| iPhone 11 Pro Max | Compact / Regular | Regular / Compact |
| iPhone 11 Pro | Compact / Regular | Compact / Compact |
| iPhone 11 | Compact / Regular | Regular / Compact |
| iPhone XS Max | Compact / Regular | Regular / Compact |
| iPhone XS | Compact / Regular | Compact / Compact |
| iPhone XR | Compact / Regular | Regular / Compact |
| iPhone X | Compact / Regular | Compact / Compact |
| iPhone 8 Plus | Compact / Regular | Regular / Compact |
| iPhone 8 | Compact / Regular | Compact / Compact |
| iPhone 7 Plus | Compact / Regular | Regular / Compact |
| iPhone 7 | Compact / Regular | Compact / Compact |
| iPhone 6s Plus | Compact / Regular | Regular / Compact |
| iPhone 6s | Compact / Regular | Compact / Compact |
| iPhone SE | Compact / Regular | Compact / Compact |
| iPod touch 5th generation and later | Compact / Regular | Compact / Compact |

### Layout — guides and safe areas
Source: [Layout](https://developer.apple.com/design/human-interface-guidelines/layout)

- **Use layout guides to position, align and space content.** Predefined guides apply standard margins and restrict text width for readability; custom guides are allowed (`UILayoutGuide`, `NSLayoutGuide`).
- **Respect the safe area.** It's the window region not covered by hardware (Dynamic Island, camera housing) or bars (toolbar, tab bar, status bar); keep content and controls inside it (`SafeAreaRegions`).
- **No additional layout considerations for iOS or iPadOS** beyond the above.

### Layout — macOS
Source: [Layout](https://developer.apple.com/design/human-interface-guidelines/layout)

- **Avoid placing controls or critical information at the bottom of a window.** People often drag windows so the bottom edge sits below the screen. [mac]
- **Avoid displaying content behind the camera housing at the top edge of the window.** (`NSPrefersDisplaySafeAreaCompatibilityMode`) [mac]

### Typography — legibility
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **Use font sizes that most people can read easily.** Follow each platform's default and minimum sizes for system and custom fonts; with a thin custom weight go larger than recommended.
- **Test legibility in different contexts.** If text is hard to read, use a larger size, increase text/background contrast, or use fonts optimized for legibility (the system fonts).
- **In general, avoid light font weights.** Prefer Regular, Medium, Semibold or Bold; avoid Ultralight, Thin and Light, especially at small sizes.

#### Specs

| Platform | Default size | Minimum size |
|---|---|---|
| iOS, iPadOS | 17 pt | 11 pt |
| macOS | 13 pt | 10 pt |

### Typography — hierarchy
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **Adjust font weight, size and color to emphasize important information.** Preserve relative hierarchy and distinction when people change text size.
- **Minimize the number of typefaces, even in a highly customized interface.** Too many obscure hierarchy, hinder readability and feel inconsistent.
- **Prioritize important content when responding to text-size changes.** Not every word must grow: tab titles in a tabbed window needn't scale; in games, dialog matters more than transient hit-damage numbers.

### Typography — system fonts
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **San Francisco (SF) is the sans-serif family:** SF Pro, SF Compact, SF Arabic, SF Armenian, SF Georgian, SF Hebrew, SF Mono; all but Mono also come in Rounded variants for soft/rounded UI or an alternative voice.
- **New York (NY) is the serif family**, designed to work alone and alongside SF.
- **System fonts are variable fonts with dynamic optical sizes.** Text and Display optical sizes and weights merge into one continuous design interpolated per point size; discrete optical sizes are only needed in tools lacking full variable-font support.
- **Weights run Ultralight → Black; SF also has widths including Condensed and Expanded.** SF Symbols use equivalent weights, so symbols weight-match adjacent text at any size; prefer symbols for concepts/objects, especially inline.
- **A text style = weight + point size + leading for each text size.** Body is tuned for multi-line reading; Headline distinguishes headings; styles scale with system text size and Larger Text.
- **Consider using the built-in text styles.** They convey hierarchy consistently and, with system fonts, give Dynamic Type and accessibility sizes for free.
- **Modify the built-in text styles if necessary, via symbolic traits.** Bold adds a hierarchy level; loose leading for wide columns/long passages; tight leading for height-constrained areas like list rows — but "If you need to display three or more lines of text, avoid tight leading" (`leading(_:)`).
- **Never embed system fonts; access them via `Font.Design`.** `.default` = system font on every platform, `.serif` = New York.
- **If necessary, adjust tracking in interface mockups.** Running apps adjust tracking at every point size automatically; mockups need the tracking tables below.
- **Emphasized variants use symbolic traits** — SwiftUI `bold()`, UIKit `traitBold` — yielding medium, semibold, bold or heavy depending on style (see tables).
- **SF Pro is the system font on iOS and iPadOS; apps can also use NY.** [iOS/iPad]
- **SF Pro is the system font on macOS; NY is available only to Mac Catalyst apps; macOS doesn't support Dynamic Type.** [mac]

### Typography — custom fonts
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **Make sure custom fonts are legible** at all viewing distances; follow the minimum sizes per style and weight in the specs.
- **Implement accessibility features for custom fonts.** Match system behavior for Dynamic Type and Bold Text (see "Applying custom fonts to text"); Unity games use Apple's plug-ins or offer another text-size control.

### Typography — Dynamic Type
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **Dynamic Type is a system-level text-size setting on iOS and iPadOS (not macOS).** Size tables also ship in Apple Design Resources. [iOS/iPad]
- **Make sure your layout adapts to all font sizes.** Test with Settings › Accessibility › Display & Text Size › Larger Text › Larger Accessibility Text Sizes on. [iOS/iPad]
- **Increase the size of meaningful interface icons as font size increases.** SF Symbols scale automatically with Dynamic Type. [iOS/iPad]
- **Keep text truncation to a minimum as font size increases.** Show as much useful text at the largest accessibility size as at the largest standard size; don't truncate in scrollable regions unless a separate view shows the rest; allow as many lines as needed (`numberOfLines`). [iOS/iPad]
- **Consider adjusting your layout at large font sizes.** In constrained widths, stack text above secondary items (glyphs, timestamps); reduce column count for multicolumn text (`isAccessibilityCategory`). [iOS/iPad]
- **Maintain a consistent information hierarchy regardless of font size.** Keep primary elements toward the top even at very large sizes. [iOS/iPad]

#### Specs — iOS/iPadOS Dynamic Type sizes (size/leading pt; * = default; AX = larger accessibility sizes)

| Style (weight → emphasized) | xSmall | Small | Medium | Large* | xLarge | xxLarge | xxxLarge | AX1 | AX2 | AX3 | AX4 | AX5 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Large Title (Regular→Bold) | 31/38 | 32/39 | 33/40 | 34/41 | 36/43 | 38/46 | 40/48 | 44/52 | 48/57 | 52/61 | 56/66 | 60/70 |
| Title 1 (Regular→Bold) | 25/31 | 26/32 | 27/33 | 28/34 | 30/37 | 32/39 | 34/41 | 38/46 | 43/51 | 48/57 | 53/62 | 58/68 |
| Title 2 (Regular→Bold) | 19/24 | 20/25 | 21/26 | 22/28 | 24/30 | 26/32 | 28/34 | 34/41 | 39/47 | 44/52 | 50/59 | 56/66 |
| Title 3 (Regular→Semibold) | 17/22 | 18/23 | 19/24 | 20/25 | 22/28 | 24/30 | 26/32 | 31/38 | 37/44 | 43/51 | 49/58 | 55/65 |
| Headline (Semibold→Semibold) | 14/19 | 15/20 | 16/21 | 17/22 | 19/24 | 21/26 | 23/29 | 28/34 | 33/40 | 40/48 | 47/56 | 53/62 |
| Body (Regular→Semibold) | 14/19 | 15/20 | 16/21 | 17/22 | 19/24 | 21/26 | 23/29 | 28/34 | 33/40 | 40/48 | 47/56 | 53/62 |
| Callout (Regular→Semibold) | 13/18 | 14/19 | 15/20 | 16/21 | 18/23 | 20/25 | 22/28 | 26/32 | 32/39 | 38/46 | 44/52 | 51/60 |
| Subhead (Regular→Semibold) | 12/16 | 13/18 | 14/19 | 15/20 | 17/22 | 19/24 | 21/28 | 25/31 | 30/37 | 36/43 | 42/50 | 49/58 |
| Footnote (Regular→Semibold) | 12/16 | 12/16 | 12/16 | 13/18 | 15/20 | 17/22 | 19/24 | 23/29 | 27/33 | 33/40 | 38/46 | 44/52 |
| Caption 1 (Regular→Semibold) | 11/13 | 11/13 | 11/13 | 12/16 | 14/19 | 16/21 | 18/23 | 22/28 | 26/32 | 32/39 | 37/44 | 43/51 |
| Caption 2 (Regular→Semibold) | 11/13 | 11/13 | 11/13 | 11/13 | 13/18 | 15/20 | 17/22 | 20/25 | 24/30 | 29/35 | 34/41 | 40/48 |

### Typography — macOS text styles and font variants
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **Use the built-in macOS text styles (fixed sizes; no Dynamic Type).** Note Headline is Bold 13 (emphasized Heavy), Caption 2 is Medium. [mac]
- **When necessary, use dynamic system font variants to match the text in standard controls.** They give the same look as system controls and consistency with other apps. [mac]

#### Specs

| Text style | Weight | Size (points) | Line height (points) | Emphasized weight |
|---|---|---|---|---|
| Large Title | Regular | 26 | 32 | Bold |
| Title 1 | Regular | 22 | 26 | Bold |
| Title 2 | Regular | 17 | 22 | Bold |
| Title 3 | Regular | 15 | 20 | Semibold |
| Headline | Bold | 13 | 16 | Heavy |
| Body | Regular | 13 | 16 | Semibold |
| Callout | Regular | 12 | 15 | Semibold |
| Subheadline | Regular | 11 | 14 | Semibold |
| Footnote | Regular | 10 | 13 | Semibold |
| Caption 1 | Regular | 10 | 13 | Medium |
| Caption 2 | Medium | 10 | 13 | Semibold |

| Dynamic font variant [mac] | API |
|---|---|
| Control content | `controlContentFont(ofSize:)` |
| Label | `labelFont(ofSize:)` |
| Menu | `menuFont(ofSize:)` |
| Menu bar | `menuBarFont(ofSize:)` |
| Message | `messageFont(ofSize:)` |
| Palette | `paletteFont(ofSize:)` |
| Title | `titleBarFont(ofSize:)` |
| Tool tips | `toolTipsFont(ofSize:)` |
| Document text (user) | `userFont(ofSize:)` |
| Monospaced document text (user fixed pitch) | `userFixedPitchFont(ofSize:)` |
| Bold system font | `boldSystemFont(ofSize:)` |
| System font | `systemFont(ofSize:)` |

### Typography — tracking values
Source: [Typography](https://developer.apple.com/design/human-interface-guidelines/typography)

- **SF Pro tracking runs positive below 12 pt, 0 at 12, negative 13–23 (most negative −26/1000 em at 17), positive again from 24, and reaches 0 at 80+.** macOS SF Pro is identical to iOS except 52 pt (+0.31 pt) and 53 pt (+0.33 pt), where the two tables swap values.
- **SF Pro Rounded is looser everywhere** (+46/1000 em even at 12 pt), converging to 0 at 80 pt.
- **New York tightens monotonically:** positive to 14 pt, 0 at 15, negative from 16 down to −18/1000 em at 220–260 pt.

#### Specs — SF Pro / SF Pro Rounded tracking (1/1000 em / points)

| Size pt | SF Pro iOS/iPad (1/1000 em, pt) | SF Pro macOS (1/1000 em, pt) | SF Pro Rounded iOS/iPad (1/1000 em, pt) |
|---|---|---|---|
| 6 | +41 / +0.24 | +41 / +0.24 | +87 / +0.51 |
| 7 | +34 / +0.23 | +34 / +0.23 | +80 / +0.54 |
| 8 | +26 / +0.21 | +26 / +0.21 | +72 / +0.57 |
| 9 | +19 / +0.17 | +19 / +0.17 | +65 / +0.57 |
| 10 | +12 / +0.12 | +12 / +0.12 | +58 / +0.57 |
| 11 | +6 / +0.06 | +6 / +0.06 | +52 / +0.56 |
| 12 | 0 / 0.0 | 0 / 0.0 | +46 / +0.54 |
| 13 | -6 / -0.08 | -6 / -0.08 | +40 / +0.51 |
| 14 | -11 / -0.15 | -11 / -0.15 | +35 / +0.48 |
| 15 | -16 / -0.23 | -16 / -0.23 | +30 / +0.44 |
| 16 | -20 / -0.31 | -20 / -0.31 | +26 / +0.41 |
| 17 | -26 / -0.43 | -26 / -0.43 | +22 / +0.37 |
| 18 | -25 / -0.44 | -25 / -0.44 | +21 / +0.37 |
| 19 | -24 / -0.45 | -24 / -0.45 | +20 / +0.37 |
| 20 | -23 / -0.45 | -23 / -0.45 | +18 / +0.36 |
| 21 | -18 / -0.36 | -18 / -0.36 | +17 / +0.35 |
| 22 | -12 / -0.26 | -12 / -0.26 | +16 / +0.34 |
| 23 | -4 / -0.10 | -4 / -0.10 | +16 / +0.35 |
| 24 | +3 / +0.07 | +3 / +0.07 | +15 / +0.35 |
| 25 | +6 / +0.15 | +6 / +0.15 | +14 / +0.35 |
| 26 | +8 / +0.22 | +8 / +0.22 | +14 / +0.36 |
| 27 | +11 / +0.29 | +11 / +0.29 | +14 / +0.36 |
| 28 | +14 / +0.38 | +14 / +0.38 | +13 / +0.36 |
| 29 | +14 / +0.40 | +14 / +0.40 | +13 / +0.37 |
| 30 | +14 / +0.40 | +14 / +0.40 | +12 / +0.37 |
| 31 | +13 / +0.39 | +13 / +0.39 | +12 / +0.36 |
| 32 | +13 / +0.41 | +13 / +0.41 | +12 / +0.38 |
| 33 | +12 / +0.40 | +12 / +0.40 | +12 / +0.39 |
| 34 | +12 / +0.40 | +12 / +0.40 | +12 / +0.38 |
| 35 | +11 / +0.38 | +11 / +0.38 | +11 / +0.38 |
| 36 | +10 / +0.37 | +10 / +0.37 | +11 / +0.39 |
| 37 | +10 / +0.36 | +10 / +0.36 | +10 / +0.38 |
| 38 | +10 / +0.37 | +10 / +0.37 | +10 / +0.39 |
| 39 | +10 / +0.38 | +10 / +0.38 | +10 / +0.38 |
| 40 | +10 / +0.37 | +10 / +0.37 | +10 / +0.39 |
| 41 | +9 / +0.36 | +9 / +0.36 | +10 / +0.38 |
| 42 | +9 / +0.37 | +9 / +0.37 | +10 / +0.39 |
| 43 | +9 / +0.38 | +9 / +0.38 | +9 / +0.38 |
| 44 | +8 / +0.37 | +8 / +0.37 | +8 / +0.37 |
| 45 | +8 / +0.35 | +8 / +0.35 | +8 / +0.37 |
| 46 | +8 / +0.36 | +8 / +0.36 | +8 / +0.36 |
| 47 | +8 / +0.37 | +8 / +0.37 | +8 / +0.37 |
| 48 | +8 / +0.35 | +8 / +0.35 | +8 / +0.35 |
| 49 | +7 / +0.33 | +7 / +0.33 | +8 / +0.36 |
| 50 | +7 / +0.34 | +7 / +0.34 | +7 / +0.34 |
| 51 | +7 / +0.35 | +7 / +0.35 | +6 / +0.32 |
| 52 | +6 / +0.33 | +6 / +0.31 | +6 / +0.33 |
| 53 | +6 / +0.31 | +6 / +0.33 | +6 / +0.31 |
| 54 | +6 / +0.32 | +6 / +0.32 | +6 / +0.32 |
| 56 | +6 / +0.30 | +6 / +0.30 | +6 / +0.30 |
| 58 | +5 / +0.28 | +5 / +0.28 | +4 / +0.25 |
| 60 | +4 / +0.26 | +4 / +0.26 | +4 / +0.23 |
| 62 | +4 / +0.24 | +4 / +0.24 | +4 / +0.21 |
| 64 | +4 / +0.22 | +4 / +0.22 | +3 / +0.19 |
| 66 | +3 / +0.19 | +3 / +0.19 | +2 / +0.16 |
| 68 | +2 / +0.17 | +2 / +0.17 | +2 / +0.13 |
| 70 | +2 / +0.14 | +2 / +0.14 | +2 / +0.14 |
| 72 | +2 / +0.14 | +2 / +0.14 | +2 / +0.11 |
| 76 | +1 / +0.07 | +1 / +0.07 | +1 / +0.07 |
| 80 | 0 / 0 | 0 / 0 | 0 / 0.00 |
| 84 | 0 / 0 | 0 / 0 | 0 / 0.00 |
| 88 | 0 / 0 | 0 / 0 | 0 / 0.00 |
| 92 | 0 / 0 | 0 / 0 | 0 / 0.00 |
| 96 | 0 / 0 | 0 / 0 | 0 / 0.00 |

#### Specs — New York tracking (iOS, iPadOS)

| Size pt | NY (1/1000 em) | NY (pt) | | Size pt | NY (1/1000 em) | NY (pt) |
|---|---|---|---|---|---|---|
| 6 | +40 | +0.23 | | 35 | -14 | -0.48 |
| 7 | +32 | +0.22 | | 36 | -14 | -0.49 |
| 8 | +25 | +0.20 | | 38 | -14 | -0.52 |
| 9 | +20 | +0.18 | | 40 | -14 | -0.55 |
| 10 | +16 | +0.15 | | 42 | -14 | -0.57 |
| 11 | +11 | +.12 | | 44 | -14 | -0.62 |
| 12 | +6 | +0.07 | | 46 | -14 | -0.65 |
| 13 | +4 | +0.05 | | 48 | -14 | -0.68 |
| 14 | +2 | +0.03 | | 50 | -14 | -0.71 |
| 15 | +0 | +0.00 | | 52 | -14 | -0.74 |
| 16 | -2 | -0.03 | | 54 | -15 | -0.79 |
| 17 | -4 | -0.07 | | 58 | -15 | -0.85 |
| 18 | -6 | -0.11 | | 62 | -15 | -0.91 |
| 19 | -8 | -0.15 | | 66 | -15 | -0.97 |
| 20 | -10 | -0.20 | | 70 | -16 | -1.06 |
| 21 | -10 | -0.21 | | 72 | -16 | -1.09 |
| 22 | -10 | -0.23 | | 80 | -16 | -1.21 |
| 23 | -11 | -0.25 | | 88 | -16 | -1.33 |
| 24 | -11 | -0.26 | | 96 | -16 | -1.50 |
| 25 | -11 | -0.27 | | 100 | -16 | -1.56 |
| 26 | -12 | -0.29 | | 120 | -16 | -1.88 |
| 27 | -12 | -0.32 | | 140 | -16 | -2.26 |
| 28 | -12 | -0.33 | | 160 | -16 | -2.58 |
| 29 | -12 | -0.34 | | 180 | -17 | -2.99 |
| 30 | -12 | -0.37 | | 200 | -17 | -3.32 |
| 31 | -13 | -0.39 | | 220 | -18 | -3.76 |
| 32 | -13 | -0.41 | | 240 | -18 | -4.22 |
| 33 | -13 | -0.42 | | 260 | -18 | -4.57 |
| 34 | -14 | -0.45 | |  |  |  |

#### Gaps
- The current HIG has no iPhone/iPad device tables; the specs above come from the Dec 2025 archive and list nothing newer than iPhone 17 / iPhone Air. iPhone Duo has no published point dimensions. The HIG has no Mac screen spec table; nothing unsourced was added.
- The HIG doesn't publish New York tracking for macOS: NY is Catalyst-only there.

## 4. Color, dark mode and materials

Color in Apple UI is semantic and adaptive: you choose colors by role (label, separator, grouped background), never by value, and every color has to hold up in light, dark and increased contrast. Liquid Glass forms a separate functional layer above content; standard materials structure the content layer below it. What matters most: never let color carry meaning on its own; use dynamic system colors for their stated purpose only; supply light, dark and high-contrast variants for every custom color; apply color to glass sparingly (tint the background of the one primary action); and keep Liquid Glass out of the content layer.

### Color: best practices
Source: [HIG Color](https://developer.apple.com/design/human-interface-guidelines/color)

- **Avoid using the same color to mean different things.** If the brand color marks borderless buttons as interactive, don't use the same or a similar color on noninteractive text. Keep color meanings for status and interactivity consistent.
- **Make sure all your app's colors work well in light, dark, and increased contrast contexts.** System colors already define all of these variants. For a custom color, supply light and dark variants plus an increased contrast option for each that makes a *significantly* larger difference. "Even if your app ships in a single appearance mode, provide both light and dark colors to support Liquid Glass adaptivity."
- **Test your app's color scheme under a variety of lighting conditions.** In bright surroundings colors look darker and more muted; in dark ones they look brighter and more saturated. Tune for the most common cases.
- **Test your app on different devices.** True Tone shifts the white point to match ambient light. Reading, photo, video and game apps can strengthen or weaken it with `UIWhitePointAdaptivityStyle`. On Mac, test with the P3 and sRGB profiles (System Settings > Displays).
- **Consider how artwork and translucency affect nearby colors.** Change nearby colors when the artwork changes; for example, Maps uses a light scheme for the map and a dark scheme for satellite. Colors also look different behind or on a translucent element such as a toolbar.
- **If your app lets people choose colors, prefer system-provided color controls.** The built-in pickers (`ColorPicker`) behave consistently and let people save colors for use in any app.

### Inclusive color
Source: [HIG Color](https://developer.apple.com/design/human-interface-guidelines/color)

- **Avoid relying solely on color to differentiate objects, indicate interactivity, or communicate essential information.** Give the same information another way too, such as a text label or a glyph shape.
- **Avoid colors that make content hard to perceive.** Low contrast makes icons and text blend into the background, and some color pairs can't be told apart by people who are color blind (see Accessibility).
- **Consider how colors are perceived in other countries and cultures.** For example, red means danger in some cultures and has positive connotations in others.

### System and dynamic colors
Source: [HIG Color](https://developer.apple.com/design/human-interface-guidelines/color)

- **Avoid hard-coding system color values.** The published values are design-time references and "may fluctuate from release to release". Use APIs such as `Color`, `UIColor` or `NSColor`.
- **Dynamic system colors are defined by purpose, not appearance.** iOS, iPadOS and macOS define view backgrounds at several levels of hierarchy plus foreground roles (labels, links, separators), and these adapt to light and dark automatically.
- **Avoid redefining the semantic meanings of dynamic system colors.** For example, don't use the separator color for text, or the secondary label color as a background.
- **iOS has two background sets, *system* and *grouped*, each with primary, secondary and tertiary.** Use `systemGroupedBackground`, `secondarySystemGroupedBackground` and `tertiarySystemGroupedBackground` for grouped table views; otherwise use `systemBackground`, `secondarySystemBackground` and `tertiarySystemBackground`. [iOS/iPad]
- **Map the variants to hierarchy:** primary for the overall view, secondary for groups within it, tertiary for groups within secondary elements. [iOS/iPad]
- **On macOS, set an app accent color (macOS 11+).** It tints your buttons, selection highlights and sidebar icons, but only while the General > Accent color setting is *multicolor*. Any other setting replaces it with the user's choice. The exception is a sidebar icon with a fixed color you specify: it carries meaning, so the system never overrides it. [mac]

#### Specs: iOS/iPadOS foreground dynamic colors [iOS/iPad]
| Color | Use for | UIKit API |
|---|---|---|
| Label | Primary content text | `label` |
| Secondary label | Secondary content text | `secondaryLabel` |
| Tertiary label | Tertiary content text | `tertiaryLabel` |
| Quaternary label | Quaternary content text | `quaternaryLabel` |
| Placeholder text | Placeholder in controls/text views | `placeholderText` |
| Separator | Separator that lets underlying content show | `separator` |
| Opaque separator | Separator that hides underlying content | `opaqueSeparator` |
| Link | Text that functions as a link | `link` |

#### Specs: macOS dynamic system colors (Developer palette in the Color panel) [mac]
| Color | Use for | AppKit API |
|---|---|---|
| Alternate selected control text | Text on a selected surface in a list/table | `alternateSelectedControlTextColor` |
| Alternating content backgrounds | Alternating rows/columns in list, table, collection | `alternatingContentBackgroundColors` |
| Control accent | Accent color the user chose in System Settings | `controlAccentColor` |
| Control background | Background of large elements (browser, table) | `controlBackgroundColor` |
| Control color | Surface of a control | `controlColor` |
| Control text | Text of an available control | `controlTextColor` |
| Current control tint | System-defined control tint | `currentControlTint` |
| Unavailable control text | Text of an unavailable control | `disabledControlTextColor` |
| Find highlight | Find indicator | `findHighlightColor` |
| Grid | Table gridlines | `gridColor` |
| Header text | Table header cell text | `headerTextColor` |
| Highlight | Virtual light source onscreen | `highlightColor` |
| Keyboard focus indicator | Focus ring during keyboard navigation | `keyboardFocusIndicatorColor` |
| Label | Primary label text | `labelColor` |
| Link | Link to other content | `linkColor` |
| Placeholder text | Placeholder in control/text view | `placeholderTextColor` |
| Quaternary label | Less important than tertiary (e.g. watermark) | `quaternaryLabelColor` |
| Secondary label | Subheadings, additional info | `secondaryLabelColor` |
| Selected content background | Selected content in key window/view | `selectedContentBackgroundColor` |
| Selected control | Surface of a selected control | `selectedControlColor` |
| Selected control text | Text of a selected control | `selectedControlTextColor` |
| Selected menu item text | Text of a selected menu item | `selectedMenuItemTextColor` |
| Selected text background | Background of selected text | `selectedTextBackgroundColor` |
| Selected text | Selected text | `selectedTextColor` |
| Separator | Between sections of content | `separatorColor` |
| Shadow | Virtual shadow of a raised object | `shadowColor` |
| Tertiary label | Less important than secondary | `tertiaryLabelColor` |
| Text background | Behind text | `textBackgroundColor` |
| Text | Document text | `textColor` |
| Under page background | Behind a document's content | `underPageBackgroundColor` |
| Unemphasized selected content background | Selected content in non-key window/view | `unemphasizedSelectedContentBackgroundColor` |
| Unemphasized selected text background | Selected-text background in non-key window | `unemphasizedSelectedTextBackgroundColor` |
| Unemphasized selected text | Selected text in non-key window | `unemphasizedSelectedTextColor` |
| Window background | Window background | `windowBackgroundColor` |
| Window frame text | Title-bar area text | `windowFrameTextColor` |

#### Specs: system colors
- **Twelve named system colors:** Red, Orange, Yellow, Green, Mint, Teal, Cyan, Blue, Indigo, Purple, Pink and Brown (SwiftUI `red` … `brown`). The HIG gives each one four values: default light, default dark, increased contrast light and increased contrast dark.
- **The values adapt to appearance and Increase Contrast, and they were updated on June 9, 2025** (HIG change log). Treat published values as references only (see "Avoid hard-coding" above).
- **macOS values measured at runtime:** see §17 System colors (macOS).
- **Already measured in appearance.md §"Resolve semantic pairs":** blue `#0088FF` → dark `#0091FF`, red `#FF383C` → dark `#FF4245`, blue increased contrast `#1E6EF4` / `#5CB8FF` [Runtime]. The contrast shifts differ by hue (blue −7.46 L\*, red −6.94, orange −20.23, yellow −34.84), so no fixed offset reproduces the palette.
- **iOS/iPadOS system grays:** `systemGray` through `systemGray6` (UIKit), each with the same four columns; in SwiftUI `gray` = `systemGray`. [iOS/iPad]

### Liquid Glass color
Source: [HIG Color](https://developer.apple.com/design/human-interface-guidelines/color)

- **Liquid Glass has no color of its own.** It takes its color from the content behind it. You can tint it to look like stained glass, which is how the system draws prominent buttons. Symbols and text on glass can also be colored.
- **Small glass elements flip between light and dark.** Toolbars and tab bars switch with the content underneath, and their symbols and text stay monochrome: darker over light content, lighter over dark content.
- **Large glass elements are more opaque.** Sidebars, for example, become more opaque to stay legible over complex backgrounds and to hold richer content.
- **Apply color sparingly to the Liquid Glass material, and to symbols or text on it.** Reserve color for status indicators and primary actions.
- **To emphasize a primary action, color the background, not the symbol or text.** The system puts the accent color in the background of prominent buttons such as Done. "Refrain from adding color to the background of multiple controls."
- **Avoid using similar colors in control labels if your app has a colorful background.** Over colorful or rich content, prefer monochrome toolbars and tab bars, or an accent with enough differentiation. In apps whose content is mostly monochrome, the brand color makes a good accent.
- **Be aware of where color sits in the content layer.** Avoid similar colors overlapping between content and controls. Colorful content can scroll under controls now and then, but the resting state (for example, the top of a scroll view) must stay clearly legible.

### Color management
Source: [HIG Color](https://developer.apple.com/design/human-interface-guidelines/color)

- **Apply color profiles to your images.** sRGB is accurate on most displays.
- **Use wide color to enhance the experience on compatible displays.** P3 gives richer, more saturated color than sRGB. Use Display P3 at 16 bits per channel and export PNG. You need a wide color display to design P3 images and pick P3 colors.
- **Provide color space–specific image and color variations if necessary.** Two similar P3 colors can be hard to tell apart on sRGB, and P3 gradients can clip there. Asset catalogs can hold separate versions per color space.

### Dark Mode
Source: [HIG Dark Mode](https://developer.apple.com/design/human-interface-guidelines/dark-mode)

- **Avoid offering an app-specific appearance setting.** It makes people adjust two settings, and they may think the app is broken when it ignores the system choice.
- **Ensure the app looks good in both modes.** With Auto, the appearance can switch during the day while your app is running.
- **Test that content stays legible in both modes, with Increase Contrast and Reduce Transparency on, separately and together.** In Dark Mode, Increase Contrast can actually *reduce* the contrast between dark text and a dark background.
- **In rare cases, use only a dark appearance.** One example is immersive media viewing, where the UI should recede.
- **Dark colors aren't inversions of light ones.** Dark Mode uses dimmer backgrounds and brighter foregrounds; many colors invert but some don't.
- **Embrace colors that adapt to the current appearance.** Use semantic colors (`labelColor`, `controlColor`, `separator`). For a custom color, add a Color Set to the asset catalog with bright and dim variants. Avoid hard-coded colors and colors that don't adapt.
- **Aim for sufficient contrast in all appearances: never below 4.5:1, and strive for 7:1 for custom colors, especially small text.**
- **Soften white backgrounds.** Darken content images that have white backgrounds slightly so they don't glow in a dark context.
- **Use SF Symbols wherever possible.** They adapt to both modes when you tint them with dynamic colors or add vibrancy.
- **Design separate light and dark interface icons if necessary.** For example, a full moon may need a dark outline on light backgrounds and none on dark; an oil drop may need a slight border on dark.
- **Make sure full-color images and icons look good in both appearances.** Use one asset if it works in both. Otherwise modify it or provide light and dark versions combined into one named image in the asset catalog.
- **Use the system-provided label colors for labels.** Primary through quaternary adapt automatically.
- **Use system views to draw text fields and text views.** They adjust automatically to whether vibrancy is present, so prefer them over drawing text yourself.
- **Dark Mode uses *base* and *elevated* backgrounds.** Base is dimmer and recedes; elevated is brighter and advances. [iOS/iPad]
- **Prefer the system background colors.** The background switches from base to elevated automatically for foreground UI such as popovers and sheets, and the system uses elevated to separate apps in multitasking and windows. Custom backgrounds hide these cues. [iOS/iPad]
- **Desktop tinting:** with the graphite accent, window backgrounds pick up color from the desktop picture. [mac]
- **Include some transparency in custom component backgrounds when appropriate.** Only for components with a visible background or bezel, and only in a neutral (uncolored) state. Never on colored states, or the color would shift as the window moves or the wallpaper changes. [mac]

### Materials: Liquid Glass
Source: [HIG Materials](https://developer.apple.com/design/human-interface-guidelines/materials)

- **There are two kinds of material.** Liquid Glass is a functional layer for controls and navigation (tab bars, sidebars) that floats above content and lets content scroll and peek through underneath. Standard materials separate elements within the content layer.
- **Don't use Liquid Glass in the content layer.** Use standard materials there, for example for app backgrounds. The exception is content-layer controls with a transient interactive element, such as sliders and toggles, which take on glass while they're activated.
- **Use Liquid Glass effects sparingly.** Standard components get glass automatically. On custom controls, limit it to the most important functional elements; overuse pulls attention from content.
- **Only use clear Liquid Glass for components that appear over visually rich backgrounds.** Both variants, regular and clear, change with the user's preferred glass look, Reduce Transparency and Increase Contrast.
- **The *regular* variant blurs the background and adjusts its luminosity.** Most system components use it. Use it when the background may hurt legibility or the component holds a lot of text (alerts, sidebars, popovers). Scroll edge effects add legibility by blurring and fading the content behind.
- **The *clear* variant is highly translucent.** Use it over photos and video for an immersive feel.
- **Dimming behind clear glass:** over bright content, add a dark dimming layer at **35% opacity**. None is needed when the content is already dark, or when AVKit's standard playback controls supply their own.

### Materials: standard materials and vibrancy
Source: [HIG Materials](https://developer.apple.com/design/human-interface-guidelines/materials)

- **Choose materials and effects by semantic meaning and recommended use, not by the color they appear to give.** System settings change how they look.
- **Use vibrant colors on top of materials.** System vibrant colors stay legible on any material and context. Use them on whichever material you choose.
- **Weigh contrast against context.** Thicker (more opaque) materials give better contrast for text and fine features; thinner (more translucent) ones keep the background visible as context.
- **iOS/iPadOS has four standard materials: ultraThin, thin, regular (default), thick.** Use them in the content layer. [iOS/iPad]
- **Vibrancy levels are tied to materials.** Labels and fills have several levels, separators one. The default level has the most contrast and quaternary the least. [iOS/iPad]
- **Label vibrancy:** `.label` (default), `.secondaryLabel`, `.tertiaryLabel` and `.quaternaryLabel` (`UIVibrancyEffectStyle`). All work on any material except quaternary; avoid quaternary on thin and ultraThin, where its contrast is too low. [iOS/iPad]
- **Fill vibrancy:** `.fill` (default), `.secondaryFill` and `.tertiaryFill`, on all materials. Separators have one default vibrancy that works everywhere. [iOS/iPad]
- **macOS has several purpose-specific materials (`NSVisualEffectView.Material`) and vibrant versions of all system colors.** [mac]
- **Choose when to allow vibrancy in custom views and controls.** Test it in a range of contexts to find where it helps. [mac]
- **Choose a background blending mode that suits the design:** *behind window* or *within window* (`NSVisualEffectView.BlendingMode`). [mac]

## 5. Icons, symbols and images

Interface icons are simple black-and-clear template shapes that the system tints. App icons are layered artwork that the system renders as Liquid Glass. What matters most: prefer SF Symbols, with weights matched to adjacent text; let the containing view pick outline or fill; keep all icons consistent in size, detail, stroke and perspective, with optical centering; deliver vector or properly scaled assets; and build app icons as layered, unmasked Icon Composer files without baked-in effects.

### SF Symbols: rendering modes, gradients, variable color
Source: [HIG SF Symbols](https://developer.apple.com/design/human-interface-guidelines/sf-symbols)

- **Symbols align with San Francisco text automatically at every weight and size.** Use them wherever interface icons appear: toolbars, tab bars, context menus and inline in text. Features are tied to OS versions, and a year's new symbols don't exist on earlier systems.
- **Never use symbols, or anything confusingly similar, in app icons, logos or trademarks.** The license prohibits it.
- **There are four rendering modes, all built on layers** (for example, `cloud.sun.rain.fill` has primary cloud, secondary sun and tertiary rain layers):
  - **Monochrome:** one color for all layers; paths render in that color or as transparent cutouts.
  - **Hierarchical:** one color, with opacity varied by layer level.
  - **Palette:** two or more colors, one per layer. With only two colors on a three-level symbol, secondary and tertiary share the second color.
  - **Multicolor:** intrinsic colors that add meaning (`leaf` is green, `trash.slash` is red for data loss); some layers can take other colors.
- **Use system colors in every mode.** Symbols then adapt to accessibility settings, vibrancy and Dark Mode. API: `renderingMode(_:)`.
- **Confirm the rendering mode works in every context.** Size and background contrast affect legibility. The automatic setting gives the symbol's preferred mode, but check whether another mode reads better in places.
- **Gradients (SF Symbols 7+):** a smooth linear gradient generated from one source color. It works in all modes, with system or custom colors and on custom symbols, and looks best at large sizes.
- **Variable color colors layers as a value crosses thresholds between 0 and 100%.** It works in any rendering mode. For example, `speaker.wave.3` lights wave layers as volume rises, and layers can opt out (the speaker body).
- **Use variable color to communicate change, not depth.** For depth and hierarchy, use Hierarchical mode.

### SF Symbols: weights, scales, variants
Source: [HIG SF Symbols](https://developer.apple.com/design/human-interface-guidelines/sf-symbols)

- **There are 9 weights, ultralight to black, each matching an SF font weight.** Match the symbol weight to adjacent text.
- **There are 3 scales: small, medium (default) and large, defined relative to SF cap height.** Change the scale to adjust emphasis without breaking weight matching at the same point size. APIs: `imageScale(_:)`, `UIImage.SymbolScale`, `NSImage.SymbolConfiguration`.
- **Variants include outline (most common, text-like, no solid areas), fill, slash and enclosed (circle, square, rectangle), and many combinations.** Use slash for unavailable and fill for selected.
- **Outline suits toolbars, lists and anywhere a symbol sits next to text.**
- **Enclosed shapes improve legibility at small sizes.**
- **Fill adds emphasis.** Use it in iOS tab bars, swipe actions and accent-colored selection.
- **Let the view choose the variant.** The iOS tab bar prefers fill and the toolbar takes outline, so you usually don't specify one.
- **Script-specific variants switch automatically with the device language.** Covered scripts include Latin, Arabic, Hebrew, Hindi, Thai, Chinese, Japanese, Korean, Cyrillic, Devanagari and Indic numerals.

### SF Symbols: custom symbols
Source: [HIG SF Symbols](https://developer.apple.com/design/human-interface-guidelines/sf-symbols)

- **Start from an exported template of a similar symbol and modify it in a vector editor.** Symbols depicting Apple products and features (marked with an Info badge) can be displayed but not customized.
- **Annotate each layer with a color or a hierarchy level** to support the rendering modes; each instance can use a different mode.
- **Use the template as a guide.** Match the system symbols' detail, optical weight, alignment, position and perspective. Aim for simple, recognizable, inclusive and directly related to the action or content.
- **Assign negative side margins if necessary,** for optical alignment when badges widen a symbol. Follow the naming pattern, for example "left-margin-Regular-M".
- **Optimize layers for animation.** Annotate layers in the SF Symbols app. Z-order sets the variable-color order (front-to-back or back-to-front), and layer groups move together.
- **Test custom symbols with every animation preset.** Draw whole shapes and use offset paths annotated as *erase* layers instead of cutouts (as `person.2.fill` does), so layer information survives animation.
- **Avoid building common variants (enclosures, badges) into custom symbols.** Use the app's component library instead.
- **Provide alternative text labels for custom symbols** so VoiceOver can describe them.
- **Don't design replicas of Apple products.**

### Interface icons
Source: [HIG Icons](https://developer.apple.com/design/human-interface-guidelines/icons)

- **Interface icons ("glyphs") use black and clear to define shape;** the system colors the black areas.
- **Create a recognizable, highly simplified design.** Use familiar metaphors directly tied to the action or content.
- **Keep all interface icons consistent in size, level of detail, stroke thickness (weight) and perspective, whether custom or system.** Adjust dimensions for visual weight.
- **In general, match the weights of interface icons and adjacent text,** unless you mean to emphasize one of them.
- **Add padding to achieve optical alignment if necessary.** Asymmetric icons look off when centered geometrically; for example, a download arrow is bottom-heavy and looks low. Build the adjustment into the asset's padding so that centering the asset geometrically centers the icon optically. The adjustments are tiny but have a big impact.
- **Provide a selected-state version only if necessary.** Toolbars, tab bars and buttons render the selected state automatically.
- **Use inclusive images.** Prefer gender-neutral figures and avoid imagery that's hard to recognize across cultures.
- **Include text only when it's essential.** Localize individual characters (formatting icons). Draw an abstract representation of a passage of text, with a flipped version for RTL.
- **Use a vector format (PDF or SVG) for custom interface icons.** They scale automatically. PNG doesn't scale, so it needs a version per scale factor. A custom SF Symbol with a scale is the alternative.
- **Provide alternative text labels for custom interface icons.**
- **Avoid replicas of Apple hardware.** It dates quickly. Use Apple Design Resources images or the product SF Symbols.

#### Specs: standard icons (SF Symbol names)
Where rows share an icon, the HIG table merges the cells with rowspans. The names below are resolved from the DocC JSON `extendedData` rowspans and image identifiers (for example `icons-symbols-meaning-done-save`).

| Group | Action → symbol |
|---|---|
| Editing | Cut `scissors` · Copy `document.on.document` · Paste `document.on.clipboard` · Done / Save `checkmark` · Cancel / Close `xmark` · Delete `trash` · Undo `arrow.uturn.backward` · Redo `arrow.uturn.forward` · Compose `square.and.pencil` · Duplicate `plus.square.on.square` · Rename `pencil` · Move to / Folder `folder` · Attach `paperclip` · Add `plus` · More `ellipsis` |
| Selection | Select `checkmark.circle` · Deselect / Close `xmark` · Delete `trash` |
| Text formatting | Superscript `textformat.superscript` · Subscript `textformat.subscript` · Bold `bold` · Italic `italic` · Underline `underline` · Align Left `text.alignleft` · Center `text.aligncenter` · Justified `text.justify` · Align Right `text.alignright` |
| Search | Search `magnifyingglass` · Find / Find and Replace / Find Next / Find Previous / Use Selection for Find `text.page.badge.magnifyingglass` (one shared icon) · Filter `line.3.horizontal.decrease` |
| Sharing | Share / Export `square.and.arrow.up` · Print `printer` |
| Users | Account / User / Profile `person.crop.circle` |
| Ratings | Dislike `hand.thumbsdown` · Like `hand.thumbsup` |
| Layer ordering | Bring to Front `square.3.layers.3d.top.filled` · Send to Back `square.3.layers.3d.bottom.filled` · Bring Forward `square.2.layers.3d.top.filled` · Send Backward `square.2.layers.3d.bottom.filled` |
| Other | Alarm `alarm` · Archive `archivebox` · Calendar `calendar` |

### Document icons [mac]
Source: [HIG Icons](https://developer.apple.com/design/human-interface-guidelines/icons)

- **Document icons look like paper with the top-right corner folded.** If you don't supply one, macOS composites your app icon and the file extension. You supply any combination of background fill, center image and text; the system layers, masks and composites them. [mac]
- **Design simple images that clearly communicate the document type.** Use uncomplicated shapes and a small palette, recognizable down to 16×16 px. [mac]
- **A single expressive background fill can be enough on its own,** as with Xcode and TextEdit, which use no center image. [mac]
- **Reduce complexity in small versions.** Use fewer, thicker, grid-aligned lines, and drop them entirely at 16×16. [mac]
- **Avoid important content in the top-right corner of the background fill.** It's masked, and the white fold is drawn on top. [mac]
- **Use a center image of a familiar object if it conveys the type.** It's half the canvas size; for example, a 32×32 icon takes a 16×16 center image. [mac]
- **Keep a margin of about 10% and keep most of the image inside about 80% of the canvas;** for example, 205×205 within 256×256. [mac]
- **Specify a succinct term if the extension is unfamiliar** (for example "scene", not "scn"). The system scales the text to fit and capitalizes it. [mac]

#### Specs: document icon assets [mac]
| Background fill @1x / @2x | Center image @1x / @2x |
|---|---|
| 512 / 1024 px | 256 / 512 px |
| 256 / 512 px | 128 / 256 px |
| 128 / 256 px | 32 / 64 px |
| 32 / 64 px | 16 / 32 px |
| 16 / 32 px | — |

### Images
Source: [HIG Images](https://developer.apple.com/design/human-interface-guidelines/images)

- **A point is an abstract unit; the scale factor sets pixels per point.** @1x is 1:1, @2x is 2:1 and @3x is 3:1.
- **Provide high-resolution assets for every bitmap on every device you support.** Use the @1x, @2x and @3x filename suffixes in the asset catalog.
- **Design at the lowest resolution and scale up.** Put vector control points on whole values at 1x so they stay on the pixel grid at 2x and 3x.
- **Include a color profile with each image.**
- **Always test images on a range of real devices.** Images can look pixelated, stretched or compressed.

#### Specs
| Platform | Scale factors |
|---|---|
| iOS | @2x and @3x |
| iPadOS | @2x |
| macOS | @1x and @2x |

| Image type | Format |
|---|---|
| Bitmap/raster | De-interlaced PNG |
| PNG not needing 24-bit color | 8-bit palette |
| Photos | JPEG (optimized) or HEIC |
| Stereo/spatial photos | Stereo HEIC |
| Flat icons, interface icons, flat art needing scaling | PDF or SVG |

### App icons
Source: [HIG App icons](https://developer.apple.com/design/human-interface-guidelines/app-icons)

- **iOS, iPadOS and macOS icons are a background layer plus one or more foreground layers,** rendered with Liquid Glass (specular highlights, refraction, translucency). The effects adapt to size and can differ between OS versions.
- **Build in Icon Composer.** Import foreground layers, define the background, position layers, apply effects, annotate default, dark and mono variants, preview across OS versions, and export to Xcode.
- **Prefer clearly defined edges in foreground layers.** Soft or feathered edges spoil the system highlights and shadows.
- **Vary opacity in foreground layers for depth and liveliness** (Photos is the example). Import opaque layers and set transparency in Icon Composer.
- **Design a background that stands out and emphasizes the foreground.** Gradients must respond well to system lighting. Icon Composer makes solid and gradient backgrounds, and any imported background must be full-bleed and opaque.
- **Prefer vector (SVG, PDF) layers.** Outline the artwork and convert text to outlines. Use PNG (lossless) for mesh gradients and raster art.
- **Provide the icon in Icon Composer format for control.** A bitmap still works, but the system then segments it into two layers itself. It applies glass only to large, simple shapes, never to text or thin lines.
- **Shape:** iOS, iPadOS and macOS icons are square, masked to rounded rectangles concentric with the system UI and device bezel.
- **Produce square, unmasked layers.** Pre-masked layers break the specular highlights and leave jagged edges.
- **Keep primary content centered** to avoid truncation by masking. Use the grids in the Apple Design Resources templates.
- **Embrace simplicity.** Build on one core idea with a minimal number of shapes and a simple solid or gradient background; the canvas doesn't need to be full.
- **Keep the design visually consistent across all platforms** so people don't mistake it for several apps.
- **Consider filled, overlapping shapes,** with transparency and blur for depth.
- **Include text only when it's essential.** It isn't accessible or localizable. A mnemonic letter is fine; avoid "Watch", "Play", "New" and the like.
- **Prefer illustrations to photos, and don't replicate UI components or screenshots.** Avoid very thin lines and sharp corners, which degrade at small sizes.
- **Don't use replicas of Apple hardware.**
- **Let the system handle blur and other visual effects.** Don't bake in specular highlights, drop shadows, bevels, blurs or glows; system effects are dynamic and custom ones are static. If you must add effects, test them in Icon Composer, Device Hub or on hardware.
- **Group layers to apply effects at group level.** Groups get extra Liquid Glass controls: specular, refraction and translucency.
- **Appearances (iOS, iPadOS, macOS): default, dark, clear and tinted.** The system generates any variant you don't provide.
- **Keep the icon's features consistent across appearances.** Don't swap elements between variants.
- **Design dark and tinted icons that sit well beside system icons and widgets.** Dark is more subdued, and clear and tinted even more so.
- **Use the light icon as the basis for the dark one.** Choose complementary colors and avoid excessive brightness. Colored backgrounds give the most contrast in dark icons.
- **Consider alternate app icons that people choose in Settings.** Each must stay clearly related to the app. On iOS they need their own dark, clear and tinted variants and go through App Review. [iOS/iPad]

#### Specs
| Platform | Layout | After masking | Layout size | Style | Appearances |
|---|---|---|---|---|---|
| iOS, iPadOS, macOS | Square | Rounded rectangle | 1024×1024 px | Layered | Default, dark, clear light, clear dark, tinted light, tinted dark |

- **The system scales down from the 1024 master** for Settings, notifications and other places. Color spaces: sRGB, Gray Gamma 2.2 and Display P3.
- **Per-size assets from the pre-Liquid Glass HIG (2024).** At the time you could let Xcode generate every size from the 1024×1024 px App Store icon, or supply your own versions per size. iOS added a 1 px stroke to icons in Settings, so the HIG said not to add your own border. [HIG archive 2024-03-02](http://web.archive.org/web/20240302010835/https://developer.apple.com/design/human-interface-guidelines/app-icons)

| iOS/iPadOS use | @2x px | @3x px (iPhone only) |
|---|---|---|
| Home Screen, iPhone | 120×120 | 180×180 |
| Home Screen, iPad Pro | 167×167 | – |
| Home Screen, iPad / iPad mini | 152×152 | – |
| Spotlight | 80×80 | 120×120 |
| Settings | 58×58 | 87×87 |
| Notifications | 76×76 | 114×114 |

| macOS @1x px | macOS @2x px |
|---|---|
| 512×512 | 1024×1024 |
| 256×256 | 512×512 |
| 128×128 | 256×256 |
| 32×32 | 64×64 |
| 16×16 | 32×32 |

## 6. Motion

Apple's motion is purposeful, brief and cancelable, and it must never be the only channel for information. System components already animate and adapt to accessibility settings and input method; for example, Liquid Glass reacts more strongly to direct touch than to a trackpad. What matters most: animate only with a purpose; keep frequent interactions free of extra motion; make feedback realistic and tied to the gesture; let people interrupt; and use symbol effects whose meaning fits the event.

### Motion principles
Source: [HIG Motion](https://developer.apple.com/design/human-interface-guidelines/motion)

- **Expect system motion to adapt to the input.** Liquid Glass responds to direct touch with more emphasis and is more subdued with a trackpad.
- **Add motion purposefully, supporting the experience without overshadowing it.** Gratuitous animation distracts and can cause physical discomfort.
- **Make motion optional.** Never make it the only way to communicate; pair it with haptics and audio.
- **Strive for realistic feedback motion that follows people's gestures and expectations.** A view that slides down from the top shouldn't be dismissed by sliding it sideways.
- **Aim for brevity and precision in feedback animations.** Brief feedback precisely tied to the action conveys more than prominent animation.
- **In apps, generally avoid adding motion to frequent UI interactions.** Standard elements already animate subtly, so don't make people watch motion on every use of a custom element.
- **Let people cancel motion.** Don't make them wait for an animation to finish, especially one they'll see repeatedly.
- **Consider animated symbols where it makes sense** (SF Symbols 5+, on system and custom symbols).
- **No macOS-, iOS- or iPadOS-specific motion considerations exist in the HIG.**

### Liquid Glass motion
Source: [HIG Materials](https://developer.apple.com/design/human-interface-guidelines/materials), [HIG Motion](https://developer.apple.com/design/human-interface-guidelines/motion)

- **Content-layer controls with transient parts (sliders, toggles) take on Liquid Glass only while activated,** then return to their content appearance, which emphasizes the interactivity.
- **Small glass bars change between light and dark as content scrolls beneath them;** symbols and labels invert along with them.
- **Scroll edge effects blur and fade content as it passes under glass controls.**
- **Glass materialize and morph timings aren't in the HIG.** For the framework's initialized defaults, see apple-evidence.md §1 and framework-catalog.md.

### Symbol animations: catalog and when to use
Source: [HIG SF Symbols](https://developer.apple.com/design/human-interface-guidelines/sf-symbols)

- **Symbol effects work on every symbol, in every rendering mode, weight and scale, including custom symbols.** They can play once or repeat indefinitely until a condition is met. Speed is adjustable, and an effect can reverse before repeating. API: `SymbolEffect`.
- **Appear:** the symbol gradually emerges into view.
- **Disappear:** the symbol gradually recedes out of view.
- **Bounce:** a brief elastic scale up or down that returns to the original state. It plays once by default. Use it when an action occurred or needs to happen.
- **Scale:** grows or shrinks the symbol and *persists* until you change or remove it. Use it to draw attention to a selected item or to acknowledge a choice.
- **Pulse:** varies opacity over time, on annotated layers only by default or optionally all layers. Use it for ongoing activity, running until a condition is met.
- **Variable color:** steps opacity through the layers, either *cumulative* (each layer stays lit until the cycle ends) or *iterative* (one layer at a time). Options: autoreverse, and hide inactive layers instead of dimming them. Use it for progress or activity such as playback, connecting or broadcasting. Layers that don't meet end to end are *open loop*; closed-loop shapes (circular progress) play seamlessly.
- **Replace:** swaps one symbol for another, across weights and rendering modes, in three configurations:
  - **Down-up** (old shrinks, new grows): a change of state.
  - **Up-up** (both grow): a change with forward progression.
  - **Off-up** (old hides instantly, new grows): emphasizes the next available state or action.
- **Magic Replace (the default replace):** a smart transition between related shapes, where slashes draw on and off and badges appear, disappear or change independently. Between unrelated symbols it falls back to down-up, and you can pick a different fallback direction.
- **Wiggle:** moves the symbol back and forth along an axis. Use it to highlight a change or call to action people might miss, or to reinforce meaning (an arrow pointing a direction).
- **Breathe:** smoothly increases and decreases presence, changing opacity *and* size (pulse changes opacity only). Use it for status changes or ongoing activity such as recording.
- **Rotate:** spins the whole symbol or only some layers (By Layer, as with fan blades). Use it to confirm a task in progress or imitate a real object.
- **Draw On / Draw Off (SF Symbols 7+):** draws the symbol along guide points onto or off the screen, with all layers at once, staggered, or one at a time. Use it for progress (downloads) or to reinforce meaning (direction).
- **Apply symbol animations judiciously.** There's no technical limit, but too many overwhelm the interface.
- **Make sure animations serve a clear purpose in communicating the symbol's intent.** Each motion carries a meaning, so check that combinations aren't confusing.
- **Use symbol animations to communicate information efficiently,** presenting complex feedback in little space.
- **Consider your app's tone** and brand when choosing animations.

#### Gaps
- **System color swatch values:** the HIG publishes them only as images. macOS values come from runtime measurement in §17. iOS values (other than blue and red in appearance.md) and the systemGray1–6 values are not established here.

## 7. Input and interaction

How people point, touch, type, write and move focus on Mac, iPhone and iPad. What matters most: every input mode (touch, pointer, keyboard, Pencil) reaches the same result for the same action; system gestures and standard shortcuts are never redefined; use the system pointer, focus and content effects rather than inventing new ones; and touch on Mac is secondary, so the layout doesn't change for it.

### Pointing devices
Source: [Pointing devices](https://developer.apple.com/design/human-interface-guidelines/pointing-devices)

- **Be consistent when responding to mouse and trackpad gestures.** People expect gestures like "Swipe between pages" to behave the same for document pages, webpages and images.
- **Avoid redefining systemwide trackpad gestures.** People expect Dock and Mission Control gestures to keep working everywhere, and Mac users can customize those gestures.
- **Provide a consistent experience whether people use gestures, eyes, a pointing device, or a keyboard.** People switch between inputs freely and don't want to learn each mode separately.
- **Let people use the pointer to reveal and hide controls that automatically minimize or fade out.** For example, hovering over Safari's minimized toolbar reveals it on iPad and it minimizes again when the pointer leaves; the same goes for full-screen video playback controls.
- **Provide a consistent experience for modifier keys held while interacting.** For example, an Option-drag that duplicates must give the same result with touch or with the pointer.
- **iPadOS pointer adds to touch; it doesn't replace it.** The pointer adapts to context and gives rich feedback. [iPad]
- **Allow multiple selection in custom views when necessary.** A click-drag grows the pointer into a selection rectangle. Standard nonlist collection views do this by default; custom views need `UIBandSelectionInteraction`. [iPad]
- **Distinguish between pointer and finger input only if it provides value.** For example, a scrubber can let the pointer click a precise seek point while drag still works with both. [iPad]

#### Pointer shape and content effects [iPad]
- **The default pointer is an arrow; it changes to a system or custom shape over specific regions.** For example, it becomes an I-beam over text entry areas.
- **Highlight effect:** a Liquid Glass shape forms between the pointer and the control, with subtle movement. It is the default for bar buttons, tab bars, segmented controls and edit menus.
- **Lift effect:** a subtle parallax plus elevation. The element scales up, a shadow appears below it and a soft specular highlight appears on top. It is the default for standalone Liquid Glass controls, app icons and Control Center buttons.
- **Hover effect:** a generic effect with custom scale, tint and/or shadow. It doesn't change the default pointer shape.
- **Pointer accessories are secondary indicators that combine with any pointer.** For example, small arrows show that an element resizes along an axis (`UIPointerAccessory`).
- **Use clear, simple images to create custom accessories.** Accessories are small, so avoid detail.
- **Consider using the accessory transition to signal a change in state or behavior.** The system animates changes between accessory shapes and positions. For example, a `plus` accessory can morph to `circle.slash` when adding becomes unavailable.

#### Standard pointers and effects [iPad]
- **When possible, support the system-provided content effects.** Match each effect to what it was designed for:
  - Use **highlight** for a group of controls inside a Liquid Glass container.
  - Use **lift** for a standalone Liquid Glass control or a small element with an opaque background.
  - Use **hover** for large elements, customizing scale, tint and shadow.
- **Prefer the system-provided pointer appearances for standard buttons and text-entry areas.**
- **Add padding around interactive elements to create comfortable hit regions.** Add about **12 pt** around elements with a bezel and about **24 pt** around the visible edges of elements without one. Too small a region demands precision; too large makes the pointer feel stuck.
- **Create contiguous hit regions for custom bar buttons.** Gaps between regions make the highlight shape briefly disappear as the pointer moves between buttons, which is distracting.

#### Customizing pointers [iPad]
- **Prefer system-provided pointer effects for custom elements that behave like standard ones.** Custom toolbar buttons without the standard highlight look broken.
- **Use pointer effects in consistent ways throughout your app.** For example, give every drawing area the same pointer behavior.
- **Avoid creating gratuitous pointer and content effects.** Purely decorative effects distract and irritate.
- **Keep custom pointer shapes simple.** The shape should signal the available action without drawing attention to itself. A shape people don't understand instantly wastes their time.
- **Consider showing custom annotations that provide useful information.** Examples: X/Y values over a graph, or Keynote's width and height readout while resizing an image.
- **Avoid displaying instructional text with a pointer.** It makes the app seem complicated; make the interface itself clear instead.
- **Consider how shadow, scale and element spacing interact in custom hover effects.** Scale only elements that can grow without crowding their neighbors (not table rows). For tightly spaced elements, use tint without scale or shadow. Never use shadow without scale, because an unscaled element doesn't read as closer.

#### macOS clicks and gestures [mac]
- **macOS supports a wide range of standard mouse and trackpad interactions, and people can customize them.** People can turn non-primary clicks and gestures on or off, choose secondary-click regions, and choose finger combinations.

| Click or gesture | Expected behavior |
|---|---|
| Primary click | Select or activate an item, such as a file or button. |
| Secondary click | Reveal context menus. |
| Scrolling | Move content up, down, left, or right within a view. |
| Smart zoom | Zoom in or out on content, such as a web page or PDF. |
| Swipe between pages | Navigate forward or backward between individually displayed pages. |
| Swipe between full-screen apps | Navigate between full-screen apps and spaces. |
| Mission Control (double-tap mouse with two fingers, or swipe up on trackpad with three or four fingers) | Activate Mission Control. |
| Lookup and data detectors (force click with one finger, or tap with three fingers) | Display a lookup window above selected content. |
| Tap to click | Primary click using a tap. |
| Force click | Click then press firmly for Quick Look or lookup. Variable pressure drives pressure-sensitive controls such as variable-speed media controls. |
| Zoom in or out (pinch with two fingers) | Zoom in or out. |
| Rotate (two fingers in a circular motion) | Rotate content, such as an image. |
| Notification Center (swipe from the trackpad edge) | Display Notification Center. |
| App Exposé (swipe down with three or four fingers) | Show the current app's windows in Exposé. |
| Apps (pinch with thumb and three fingers) | Display the list of apps. |
| Show Desktop (spread with thumb and three fingers) | Slide all windows away to reveal the desktop. |

#### macOS pointers [mac]
- **Use the standard pointer styles to show an element's interactive state or the result of a drag.**

| Pointer | Meaning | APIs |
|---|---|---|
| Arrow | Standard pointer for selecting and interacting. | AppKit `arrow`; SwiftUI `default` |
| Closed hand | Dragging to reposition content within a view. | `closedHand`; `grabActive` |
| Context menu | A context menu is available. Generally shown only while Control is pressed. | `contextualMenu` |
| Cross | Precise rectangular selection is possible (e.g. Preview). | `crosshair`; `rectSelection` |
| Disappearing item | The dragged item disappears when dropped; any original it references is unaffected (e.g. dragging a mailbox out of Mail's favorites bar). | `disappearingItem` |
| Drag copy | Dropping duplicates the item instead of moving it. Appears while Option is pressed during a drag. | `dragCopy` |
| Drag link | Dropping creates an alias; the original stays put. Appears while Option-Command is pressed during a drag. | `dragLink` |
| Horizontal I-beam | Text selection or insertion in a horizontal layout. | `iBeam`; `horizontalText` |
| Open hand | Dragging to reposition content is possible. | `openHand`; `grabIdle` |
| Operation not allowed | The dragged item can't be dropped here. | `operationNotAllowed` |
| Pointing hand | The content is a link to a webpage, document or other item. | `pointingHand`; `link` |
| Resize up / down | A horizontal divider can move only upward / only downward. | `rowResize(directions:)` |
| Resize up down | Resize a row by dragging a horizontal divider either way. | `rowResize`, `rowResize(directions:)` |
| Resize left / right | A vertical divider can move only left / only right. | `columnResize(directions:)` |
| Resize left right | Resize a column by dragging a vertical divider either way. | `columnResize`, `columnResize(directions:)` |
| Resize north / south / east / west | A frame edge can move only in that direction, e.g. at its min or max size. | `frameResize(position:directions:)` |
| Resize north south / east west | Drag the top/bottom or left/right frame edge either way. | `frameResize(position:directions:)` |
| Resize northeast / northwest / southeast / southwest | A corner can move only in that direction, e.g. at its min or max size. | `frameResize(position:directions:)` |
| Resize northeast southwest / northwest southeast | Drag a diagonal pair of corners either way. | `frameResize(position:directions:)` |
| Vertical I-beam | Text selection or insertion in a vertical layout. | `iBeamCursorForVerticalLayout`; `verticalText` |
| Zoom in / Zoom out | Magnify or shrink a canvas or object. | `zoomIn` / `zoomOut` |

#### Touch support for hidden controls (Mac touch displays) [mac]
- **Decide which hover-revealed controls need touch support.** Add it only for essential controls. Skip static information such as tooltips, and skip features touch can already reach another way (e.g. a carousel people can swipe). Don't keep hidden controls visible all the time just for touch.
- **Reveal a hidden control when someone taps its general location.** Reveal only the controls relevant to the current content. Hide the control again when the person is done, or "after a few seconds" if it goes unused. Sidebars and tab close buttons follow their own rules below.
- **Retain the current selection when revealing a hidden control.** Keep it through both the revealing tap and the tap on the control, because the control may act on that selection.
- **Make essential hidden controls available in a context menu.** Keep the menu short; touch and hold opens it.
- **In a sidebar, reveal hidden controls when someone taps the section header or row.** The tap does what a click does (e.g. tapping Finder's Favorites header collapses the section and shows its disclosure button). Reveal only the tapped item's controls and keep them until touch moves outside the sidebar or a pointing device is used. A tap on a hidden control's area reveals it without activating it; the next tap activates it.
- **In a tabbed window, reveal the selected tab's close button when someone taps anywhere in the window.** Keep it visible until a pointing device is used again. If the tab is closed by touch, show the close button on the newly selected tab.

### Gestures
Source: [Gestures](https://developer.apple.com/design/human-interface-guidelines/gestures)

- **Give people more than one way to interact with your app.** Never assume people can perform a particular gesture; they may use voice, a keyboard or Switch Control.
- **In general, respond to gestures the way people expect.** Tap activates or selects. Don't give a familiar gesture an action unique to your app, and don't invent a gesture for a standard action like activating a button or scrolling.
- **Handle gestures as responsively as possible.** Give immediate feedback that helps people predict the result and shows how far and what kind of movement completes the action.
- **Indicate when a gesture isn't available.** Otherwise the app looks frozen. For example, show that a locked object can't be dragged, and make an unavailable button clearly distinct from an available one.
- **Add custom gestures only when necessary.** Reserve them for frequent, specialized tasks no existing gesture covers. A custom gesture must be discoverable, straightforward to perform, distinct from other gestures, and "not the only way to perform an important action".
- **Make custom gestures easy to learn.** Teach them in context and test in real use. If simple words and graphics can't describe a gesture, it's too hard.
- **Use shortcut gestures to supplement standard gestures, not replace them.** For example, keep the Back button in the top toolbar even when an edge swipe also goes back.
- **Avoid conflicting with gestures that access system UI.**
- **Consider allowing simultaneous recognition of multiple gestures if it improves the experience.** This is mostly for games, e.g. a joystick and fire buttons used together. [iOS/iPad]

#### iOS/iPadOS additional gestures [iOS/iPad]
| Gesture | Common action |
|---|---|
| Three-finger swipe | Undo (left swipe); redo (right swipe). |
| Three-finger pinch | Copy selected text (pinch in); paste (pinch out). |
| Four-finger swipe (iPadOS only) | Switch between apps. |
| Shake | Undo; redo. |

#### macOS touch and gestures [mac]
- **Touch on Mac (a Mac with a touch display, or iPad via Sidecar) is a secondary input mode.** Keyboard and pointing device are primary.
- **Keep the layout and size of interface elements the same when you support touch.** People switch inputs often, so the UI must stay stable.
- **Make tap targets bigger, not the controls themselves.** Expect touches to land slightly outside a control's visual bounds. Standard framework controls get optimal tap targets automatically.
- **Consider providing expandable controls.** For small or dense controls, show a temporary touch-sized variant when tapped. Keep it visible while held and for a short time after the finger lifts. Standard steppers, sliders and dials do this automatically.
- **Don't make touch the only way to reach a control or feature.** Everything must work with keyboard and pointer. Conversely, give touch equivalents for pointer-only actions such as Shift-drag or hover menus.
- **Where possible, align with gestures people already know.** Keep gestures your app has on iPhone, iPad or Mac trackpad/Magic Mouse, and test them against macOS system gestures.
- **Make sure custom gestures work for both touch and trackpad.** Support direct and indirect touch, adding modifier keys where needed.

#### Specs
Standard gestures (all three platforms):

| Gesture | Common action |
|---|---|
| Tap | Activate a control; select an item. |
| Swipe | Reveal actions and controls; dismiss views; scroll. |
| Drag | Move a UI element. |
| Touch (or pinch) and hold | Reveal additional controls or functionality. |
| Double tap | Zoom in; zoom out if already zoomed in; open an item on a Mac with a touch display. |
| Zoom | Zoom a view; magnify content. |
| Rotate | Rotate a selected item. |

macOS trackpad vs touch display:

| Action | Trackpad | Touch display |
|---|---|---|
| Select | Primary click | Tap |
| Open | Double click | Double tap |
| Scroll | Slide two fingers up or down | Slide one finger up or down |
| Zoom | Pinch | Pinch |
| Rotate | Move two fingers around each other | Move two fingers around each other |
| Open a context menu | Secondary click | Touch and hold |
| Drag | Click and drag | Touch and hold, then drag |

### Keyboards
Source: [Keyboards](https://developer.apple.com/design/human-interface-guidelines/keyboards)

- **A keyboard shortcut is a primary key plus one or more modifiers (Control, Option, Shift, Command).**
- **Support Full Keyboard Access when possible.** It lets people reach windows, menus, controls and system features from the keyboard alone (iOS, iPadOS, macOS). Test it via Settings › Accessibility.
- **Don't build your own keyboard navigation for controls (buttons, segmented controls, switches); leave that to Full Keyboard Access.** iPadOS supports keyboard navigation in text fields, text views and sidebars, and has APIs for collection and custom views. [iPad]
- **Respect standard keyboard shortcuts.** For a frequent unique action, create a custom shortcut instead of repurposing a standard one.
- **In general, don't repurpose standard shortcuts for custom actions.** Redefine one only if its action makes no sense in your app. For example, an app without text editing can use Command-I for Get Info instead of Italic.

#### Specs: standard keyboard shortcuts
| Primary key | Keyboard shortcut | Action |
|---|---|---|
| Space | Command-Space | Show or hide the Spotlight search field. |
| | Shift-Command-Space | Varies. |
| | Option-Command-Space | Show the Spotlight search results window. |
| | Control-Command-Space | Show the Special Characters window. |
| Tab | Shift-Tab | Navigate through controls in reverse. |
| | Command-Tab | Move forward to the next most recently used app. |
| | Shift-Command-Tab | Move backward through open apps (by recent use). |
| | Control-Tab | Move focus to the next group of controls in a dialog, or to the next table (when Tab moves to the next cell). |
| | Control-Shift-Tab | Move focus to the previous group of controls. |
| Esc | Esc | Cancel the current action or process. |
| Esc | Option-Command-Esc | Open the Force Quit dialog. |
| Eject | Control-Command-Eject | Quit all apps (after saving open documents) and restart. |
| | Control-Option-Command-Eject | Quit all apps (after saving) and shut down. |
| F1 | Control-F1 | Toggle full keyboard access on or off. |
| F2 | Control-F2 | Move focus to the menu bar. |
| F3 | Control-F3 | Move focus to the Dock. |
| F4 | Control-F4 | Move focus to the active (or next) window. |
| | Control-Shift-F4 | Move focus to the previously active window. |
| F5 | Control-F5 | Move focus to the toolbar. |
| | Command-F5 | Turn VoiceOver on or off. |
| F6 | Control-F6 | Move focus to the first (or next) panel. |
| | Control-Shift-F6 | Move focus to the previous panel. |
| F7 | Control-F7 | Temporarily override the keyboard access mode in windows and dialogs. |
| F8 | | Varies. |
| F9 | | Varies. |
| F10 | | Varies. |
| F11 | | Show desktop. |
| F12 | | Hide or display Dashboard. |
| Grave accent (`) | Command-Grave accent | Activate the next open window in the frontmost app. |
| | Shift-Command-Grave accent | Activate the previous open window in the frontmost app. |
| | Option-Command-Grave accent | Move focus to the window drawer. |
| Hyphen (-) | Command-Hyphen | Decrease the size of the selection. |
| | Option-Command-Hyphen | Zoom out when screen zooming is on. |
| Left bracket ({) | Command-Left bracket | Left-align a selection. |
| Right bracket (}) | Command-Right bracket | Right-align a selection. |
| Pipe (\|) | Command-Pipe | Center-align a selection. |
| Colon (:) | Command-Colon | Display the Spelling window. |
| Semicolon (;) | Command-Semicolon | Find misspelled words in the document. |
| Comma (,) | Command-Comma | Open the app's settings window. |
| | Control-Option-Command-Comma | Decrease screen contrast. |
| Period (.) | Command-Period | Cancel an operation. |
| | Control-Option-Command-Period | Increase screen contrast. |
| Question mark (?) | Command-Question mark | Open the app's Help menu. |
| Forward slash (/) | Option-Command-Forward slash | Turn font smoothing on or off. |
| Equal sign (=) | Shift-Command-Equal sign | Increase the size of the selection. |
| | Option-Command-Equal sign | Zoom in when screen zooming is on. |
| 3 | Shift-Command-3 | Capture the screen to a file. |
| | Control-Shift-Command-3 | Capture the screen to the Clipboard. |
| 4 | Shift-Command-4 | Capture a selection to a file. |
| | Control-Shift-Command-4 | Capture a selection to the Clipboard. |
| 8 | Option-Command-8 | Turn screen zooming on or off. |
| | Control-Option-Command-8 | Invert the screen colors. |
| A | Command-A | Select every item in a document or window, or all characters in a text field. |
| | Shift-Command-A | Deselect all selections or characters. |
| B | Command-B | Boldface the selected text, or toggle bold on and off. |
| C | Command-C | Copy the selection to the Clipboard. |
| | Shift-Command-C | Display the Colors window. |
| | Option-Command-C | Copy the style of the selected text. |
| | Control-Command-C | Copy the formatting settings of the selection to the Clipboard. |
| D | Option-Command-D | Show or hide the Dock. |
| | Control-Command-D | Show the selected word's definition in Dictionary. |
| E | Command-E | Use the selection for a find operation. |
| F | Command-F | Open a Find window. |
| | Option-Command-F | Jump to the search field control. |
| | Control-Command-F | Enter full screen. |
| G | Command-G | Find the next occurrence of the selection. |
| | Shift-Command-G | Find the previous occurrence of the selection. |
| H | Command-H | Hide the windows of the currently running app. |
| | Option-Command-H | Hide the windows of all other running apps. |
| I | Command-I | Italicize the selected text, or toggle italic on or off. |
| | Command-I | Display an Info window. |
| | Option-Command-I | Display an inspector window. |
| J | Command-J | Scroll to a selection. |
| M | Command-M | Minimize the active window to the Dock. |
| | Option-Command-M | Minimize all windows of the active app to the Dock. |
| N | Command-N | Open a new document. |
| O | Command-O | Display a dialog for choosing a document to open. |
| P | Command-P | Display the Print dialog. |
| | Shift-Command-P | Display the Page Setup dialog. |
| Q | Command-Q | Quit the app. |
| | Shift-Command-Q | Log out the current user. |
| | Option-Shift-Command-Q | Log out the current user without confirmation. |
| S | Command-S | Save a new document or save a version of a document. |
| | Shift-Command-S | Duplicate the active document or initiate a Save As. |
| T | Command-T | Display the Fonts window. |
| | Option-Command-T | Show or hide a toolbar. |
| U | Command-U | Underline the selected text, or toggle underlining. |
| V | Command-V | Paste the Clipboard contents at the insertion point. |
| | Shift-Command-V | Paste as (e.g. Paste as Quotation). |
| | Option-Command-V | Apply the style of one object to the selection. |
| | Option-Shift-Command-V | Paste and match the style of the surrounding text. |
| | Control-Command-V | Apply formatting settings to the selection. |
| W | Command-W | Close the active window. |
| | Shift-Command-W | Close a file and its associated windows. |
| | Option-Command-W | Close all windows in the app. |
| X | Command-X | Remove the selection and store it on the Clipboard. |
| Z | Command-Z | Undo the previous operation. |
| | Shift-Command-Z | Redo (when Undo and Redo are separate commands rather than toggled with Command-Z). |
| Right arrow | Command-Right arrow | Change keyboard layout to the current Roman-script layout. |
| | Shift-Command-Right arrow | Extend selection to the next semantic unit, typically end of line. |
| | Shift-Right arrow | Extend selection one character right. |
| | Option-Shift-Right arrow | Extend selection to end of current word, then end of next word. |
| | Control-Right arrow | Move focus to another value or cell within a view, such as a table. |
| Left arrow | Command-Left arrow | Change keyboard layout to the current system-script layout. |
| | Shift-Command-Left arrow | Extend selection to the previous semantic unit, typically start of line. |
| | Shift-Left arrow | Extend selection one character left. |
| | Option-Shift-Left arrow | Extend selection to start of current word, then start of previous word. |
| | Control-Left arrow | Move focus to another value or cell within a view. |
| Up arrow | Shift-Command-Up arrow | Extend selection upward to the next semantic unit, typically start of document. |
| | Shift-Up arrow | Extend selection to the line above, at the nearest character boundary at the same horizontal position. |
| | Option-Shift-Up arrow | Extend selection to start of current paragraph, then start of next. |
| | Control-Up arrow | Move focus to another value or cell within a view. |
| Down arrow | Shift-Command-Down arrow | Extend selection downward to the next semantic unit, typically end of document. |
| | Shift-Down arrow | Extend selection to the line below, at the nearest character boundary at the same horizontal position. |
| | Option-Shift-Down arrow | Extend selection to end of current paragraph, then end of next (including the paragraph terminator, e.g. Return, in cut/copy/paste). |
| | Control-Down arrow | Move focus to another value or cell within a view. |

Input-source shortcuts (these don't correspond to menu commands):

| Keyboard shortcut | Action |
|---|---|
| Control-Space | Toggle between the current and last input source. |
| Control-Option-Space | Switch to the next input source in the list. |
| [Modifier key]-Command-Space | Varies. |
| Command-Right arrow | Change keyboard layout to the current Roman-script layout. |
| Command-Left arrow | Change keyboard layout to the current system-script layout. |

#### Custom shortcuts
- **Define custom keyboard shortcuts only for the most frequently used app-specific commands.** Too many make the app seem hard to learn.
- **Use modifier keys in ways people expect.** Command-drag moves items as a group. Shift during a drag-resize keeps the aspect ratio. Holding an arrow key moves the selection by the smallest app-defined unit until the key is released.
- **Modifier roles:**

| Modifier | Symbol | Recommended usage |
|---|---|---|
| Command | ⌘ | Prefer it as the main modifier in custom shortcuts. |
| Shift | ⇧ | Prefer it as a secondary modifier that complements a related shortcut. |
| Option | ⌥ | Use sparingly, for less-common commands or power features. |
| Control | ⌃ | Avoid. The system uses it for many features (focus movement, screenshots). |

- **Avoid adding modifiers to characters that aren't on every keyboard.** Some layouts need modifiers to type certain characters (French Option-5 = "{"). Command is usually safe; if you must use another modifier, use it only with alphabetic characters.
- **List modifier keys in the correct order: Control, Option, Shift, Command.** (⌃⌥⇧⌘)
- **Avoid adding Shift to a shortcut that uses the upper character of a two-character key.** Write Command-Question mark, not Shift-Command-Slash (compare Hide Status Bar = Command-Slash).
- **Let the system localize and mirror your shortcuts.** It adapts primary and modifier keys to the connected keyboard and mirrors shortcuts in RTL layouts.
- **Avoid creating a new shortcut by adding a modifier to an existing shortcut for an unrelated command.** For example, don't use Shift-Command-Z for anything except redo.

### Virtual keyboards
Source: [Virtual keyboards](https://developer.apple.com/design/human-interface-guidelines/virtual-keyboards)

- **Virtual keyboards don't support keyboard shortcuts.** They are available on iOS and iPadOS only, not macOS. [iOS/iPad]
- **Choose a keyboard that matches the type of content people are editing.** Setting a semantic content type also improves autocorrection (`keyboardType(_:)`, `textContentType(_:)`, `UIKeyboardType`, `UITextContentType`).
- **Keyboard types:** ASCII capable, ASCII capable number pad, Decimal pad, Default, Email address (adds "@", ".", maybe ".com"), Name phone pad, Number pad, Numbers and punctuation, Phone pad, Twitter, URL, Web search.
- **Consider customizing the Return key type if it clarifies text entry.** It defaults from the keyboard type; e.g. use a search Return key when the field initiates a search (`submitLabel(_:)`, `UIReturnKeyType`).
- **A custom input view replaces the system keyboard inside your app.** Example: Numbers' numeric input view (`inputViewController`, `ToolbarItemPlacement`).
- **Make sure your custom input view makes sense in context.** Otherwise people wonder why they can't get the system keyboard back.
- **Play the standard keyboard sound while people type in a custom input view.** Use `playInputClick()`. It respects Settings › Sounds.
- **Custom keyboard extensions work systemwide except in secure text fields and phone number fields.** Use one only for a new input method or an unsupported language. For in-app needs, build a custom input view instead. [iOS/iPad]
- **Provide an obvious and easy way to switch between keyboards.** People expect behavior like the Globe key, which replaces the Emoji key when multiple keyboards exist.
- **Avoid duplicating system-provided keyboard features.** The Emoji/Globe and Dictation keys can appear below custom keyboards anyway, so don't repeat them.
- **Consider providing a keyboard tutorial in your app.** Explain how to choose, activate, use and switch back. Don't put help content inside the keyboard itself.
- **Use the keyboard layout guide to make the keyboard feel like part of your interface.** It keeps important UI visible while the keyboard is up (`UIKeyboardLayoutGuide`). [iOS/iPad]
- **Place custom controls above the keyboard thoughtfully.** Input accessory controls must be relevant to the current task (e.g. Numbers' calculation controls). If the rest of the app uses Liquid Glass, or the view looks out of place, put Liquid Glass on the container. A standard toolbar adopts it automatically. Use the layout guide and standard padding (`inputAccessoryView`, `ToolbarItemPlacement`). [iOS/iPad]

### Focus and selection
Source: [Focus and selection](https://developer.apple.com/design/human-interface-guidelines/focus-and-selection)

- **Focusing an item often also selects it, unless auto-selection would cause a distracting context shift** such as opening a new view.
- **iPadOS and macOS show focus with a ring around the item or a highlight.**
- **Rely on system-provided focus effects.** Create custom ones only if it's "absolutely necessary".
- **Avoid changing focus without people's interaction.** People lose track of where they are. Exception: when people move focus with a discrete directional device (keyboard arrows, controller) and the focused item disappears, move focus to a nearby item. Otherwise just hide the focus indicator.
- **Be consistent with the platform as you help people bring focus to items.** On iPadOS and macOS, Full Keyboard Access already reaches every control, so support focus only for content elements (list items, text fields, search fields), not buttons, sliders or toggles. [mac][iPad]
- **Show focus the way the platform does.** Focused list items get white text on an accent-color highlight; unfocused selected items get standard text color on a gray highlight (`UICollectionView`, `NSTableView`). [mac][iPad]
- **In general, use a focus ring for a text or search field and a highlight in a list or collection.** A ring can suit an item that fills a cell (a photo), but whole-row highlights are easier to scan.
- **iPadOS 15+ focus groups:** Tab/Shift-Tab moves between groups (sidebar, grid, list); arrow keys move directionally within a group. [iPad]
- **Halo effect (focus ring):** a customizable outline for custom views and fully opaque cell content such as images. [iPad]
- **Customize the halo focus effect when necessary.** Its shape is inferred from the item. You can refine it to rounded corners or Bézier paths and reposition it when occluded or clipped, e.g. keep a badge above the halo or stop a parent clipping it (`UIFocusHaloEffect`). [iPad]
- **The highlighted appearance (text in the accent color) shows focus but isn't a focus effect.** It appears automatically on selected cells that use content configurations. [iPad]
- **Ensure focus moves through custom views in a sensible order.** Tab follows reading order: leading to trailing, then top to bottom. To move down a vertical stack before moving sideways, make the stack one focus group (`focusGroupIdentifier`). [iPad]
- **Adjust an item's priority to reflect its importance within its focus group.** The highest-priority (primary) item gets focus when the group does (`UIFocusGroupPriority`). [iPad]

### Apple Pencil and Scribble
Source: [Apple Pencil and Scribble](https://developer.apple.com/design/human-interface-guidelines/apple-pencil-and-scribble)

All rules in this section are iPad only. [iPad]
- **Support behaviors people intuitively expect from a marking instrument.** For example, writing in margins.
- **Let people choose when to switch between Pencil and finger input.** Controls must respond to Pencil, or they look broken (as if the battery were low). Scribble accepts only Pencil.
- **Let people make a mark the moment Pencil touches the screen.** No button or mode switch first.
- **Respond to how people use Pencil:** tilt (altitude), force (pressure), orientation (azimuth) and barrel roll. Map pressure to continuous properties such as opacity or brush size.
- **Provide visual feedback that shows a direct connection with content.** Pencil shouldn't trigger disconnected actions or affect content elsewhere on screen.
- **Design a great left- and right-handed experience.** Keep controls where neither hand covers them, or let people move them.
- **Use hover to help people predict what will happen when Pencil touches.** Preview the mark's size and color. Avoid changing the preview continuously with hover height.
- **Avoid using hover to initiate an action.** Hover is imprecise, so it must never trigger anything, least of all something destructive.
- **Prefer preview values near the middle of a dynamic range.** Maximum pressure can cover the work area; minimum can be invisible.
- **Consider using hover for interactions close to where people are marking.** For example, show a tool-size menu near the tip on squeeze or a modifier key.
- **Prefer showing hover previews for Pencil, not for a pointing device.** Restrict them to Pencil if both would otherwise trigger them.
- **Respect people's double-tap settings where they make sense.** The default toggles between the current tool and the eraser. The alternatives are current/previous tool, show/hide color picker, or off. If the system settings don't fit, double tap may switch modes, e.g. raise/lower in a mesh tool.
- **Give people a way to choose custom double-tap behavior if necessary.** Show which mode is active, make it discoverable, and keep it off by default.
- **Avoid using double tap for actions that modify content.** Accidental double taps happen; prefer easily undone actions and never risk data loss.
- **Squeeze (Pencil Pro) works only while the iPad screen is on and the Pencil isn't touching it.** People may assign squeeze to an App Shortcut instead of your action.
- **Treat squeeze as a single, quick gesture for a discrete action, not a continuous one.** Respond to one squeeze and show the result promptly.
- **If squeeze reveals UI such as a contextual menu, show it near the Pencil Pro tip.**
- **Make squeeze actions nondestructive and easy to undo.**
- **Use barrel roll only to modify marking, not for navigation or controls.** For example, rotating the angle of a highlighter mark.
- **Make text entry feel fluid and effortless.** Scribble works in all standard text components except password fields. Don't make people tap a custom field before they can write.
- **Make Scribble available wherever people might want to enter text.** For example, Reminders accepts writing in the blank space below the last item (`UIIndirectScribbleInteraction`).
- **Avoid distracting people while they write.** No autocompletion while writing; hide placeholder text as soon as writing starts.
- **Keep a text field stationary while people write in it.** If it must move or resize, wait until they pause.
- **Prevent autoscrolling text while people write or edit in a field.**
- **Give people enough space to write.** Enlarge the field before writing starts or when it pauses, never during writing (`UIScribbleInteraction`).
- **Help people draw on top of existing content.** PencilKit colors adapt to Dark Mode; turn that off when marking up PDFs or photos.
- **Consider custom undo/redo buttons in compact environments.** The tool picker has them only in regular width. Also consider supporting the 3-finger undo/redo gesture.

### Mac Catalyst
Source: [Mac Catalyst](https://developer.apple.com/design/human-interface-guidelines/mac-catalyst)

- **Good Catalyst candidates already support drag and drop, keyboard navigation and shortcuts, multitasking (Split View, Slide Over, Picture in Picture → free window resizing), and multiple scenes (→ multiple windows).** [mac]
- **Apps whose core needs a gyroscope, accelerometer, rear camera, HealthKit or ARKit, or whose main purpose is marking, handwriting or navigation, may not suit the Mac.** [mac]
- **Catalyst gives you these automatically:** pointer and keyboard focus and navigation, window management, toolbars, rich text (copy/paste, editing context menus), file management, menu bar menus, and a Settings entry. Split view, file browser, activity view, form sheet, contextual actions and color picker take on a Mac look. [mac]
- **iPad idiom ("Scale Interface to Match iPad") scales views and text to 77%.** The 17 pt iPad baseline font becomes 13 pt, which can look slightly less detailed. [mac]
- **Consider the Mac idiom once the app feels at home.** Text and art render in more detail, controls look more Mac-like, and graphics-heavy apps may gain performance and power. It's best for text-, art- or animation-heavy apps. [mac]
- **When you adopt the Mac idiom, audit your layout thoroughly and plan to change it.** Consider a separate asset catalog for the Mac. [mac]
- **Adjust font sizes as needed.** With the Mac idiom, text renders at 100% and can look too large. Use text styles, not fixed sizes. [mac]
- **Make sure views and images look good on the Mac.** With the Mac idiom, views render at 100% and look more detailed. Unscaled views report different metrics, so avoid fixed font, view and layout sizes. [mac]
- **Limit appearance customizations to standard macOS ones that match or resemble iPadOS ones.** [mac]
- **Go beyond showing your iPad layout in a Mac window.** [mac]
- **Replace a tab bar with a split view and sidebar (preferred) or a segmented control (for flat hierarchies).** A sidebar on both iPad and Mac keeps the layouts consistent. [mac]
- **Keep important tab-bar items reachable on the Mac.** List top-level items in the View menu. [mac]
- **Offer multiple ways to move between pages.** Add Next and Previous buttons alongside swipe gestures. [mac]
- **Gestures translate automatically.** Mouse: tap = left or right click, touch and hold = click and hold, pan = left click and drag. Trackpad: tap = click, touch and hold = click and hold, pan = click and drag, pinch = pinch, rotate = rotate. Both pinch and rotate touches go to the view under the pointer. [mac]
- **Create a macOS version of your app icon.** [mac]
- **Update the layout for the wider screen:** split one column into several; use regular width and height size classes and reflow side by side as the window resizes; show an inspector beside the content instead of a popover. [mac]
- **Consider moving controls from the main UI into the toolbar, and list their commands in the menu bar menus.** [mac]
- **As much as possible, adopt a top-down flow.** Put the most important actions and content near the top of the window; iPad toolbar controls go in the window toolbar. [mac]
- **Relocate buttons from the side and bottom edges.** The reachability reasons for edge placement on iPad don't apply on a Mac. [mac]
- **Mac users expect every command in the menu bar.** iPad users find commands in the UI or the Command-key shortcut overlay. Use `UIKeyCommand`, `UIMenuBuilder` and `UICommand`. [mac]
- **Pop-up and pull-down button menus and context menus convert automatically.** Add more context menus, because Mac users expect every object to have one. [mac]

## 8. Accessibility, inclusion, writing

How people with any ability, language or reading direction perceive and operate the app, and how its words read. What matters most: support text enlarged to at least 200%; meet 4.5:1 contrast for text up to 17 pt; keep controls at or above the per-platform minimum size (44 pt default and 28 pt minimum on iOS/iPadOS, 28 and 20 pt on macOS); never rely on color, gestures or timers alone; label everything for VoiceOver; mirror for RTL only what expresses direction; and write verb-first, blame-free copy.

### Accessibility
Source: [Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility)

- **Make the interface intuitive, perceivable and adaptable.** Audit it with Accessibility Inspector and declare your support with Accessibility Nutrition Labels on the App Store.
- **Support larger text sizes.** "Ideally, give people the option to enlarge text by at least 200 percent", through custom UI or Dynamic Type.
- **Use recommended defaults for custom type sizes.** See the table below.
- **Bear in mind that font weight affects legibility.** For thin custom weights, go larger than the recommended sizes.
- **Strive to meet minimum color contrast standards.** Use WCAG or APCA calculators. Accessibility Inspector checks WCAG AA values (table below).
- **If the default colors fall short, provide a higher-contrast scheme when Increase Contrast is on.** Check contrast in both light and dark appearances.
- **Prefer system-defined colors.** They have accessible variants that adapt to Increase Contrast and to light/dark.
- **Convey information with more than color alone.** Red-green and blue-orange pairings are especially hard. Add shapes or icons, and consider letting people customize color schemes such as chart colors.
- **Describe your interface and content for VoiceOver.**
- **Support text-based ways to enjoy audio and video.** Offer captions (synced text of audio), subtitles (dialogue in the person's language), audio descriptions (narration of visual-only information during pauses) and transcripts (full text of audio and visuals). Let people customize how the text looks.
- **Use haptics in addition to audio cues.** Pair success and error sounds with matching haptics. iOS and iPadOS also offer Music Haptics and Audio graphs.
- **Augment audio cues with visual cues.** This matters especially when content is off screen.
- **Offer sufficiently sized controls.** Meet each platform's minimum (table below).
- **Treat spacing between controls as being as important as size.** Use about 12 pt of padding around bezeled elements and about 24 pt around the visible edges of unbezeled ones.
- **Support simple gestures for common interactions.** Avoid custom multifinger and multihand gestures for repeated actions.
- **Offer alternatives to gestures.** For example, add a button alongside swipe-to-dismiss.
- **Let people use Voice Control to give commands and enter information by speaking.** Label every element properly.
- **Integrate with Siri and Shortcuts so people can do tasks by voice alone.**
- **Support mobility-related assistive technologies:** VoiceOver, AssistiveTouch, Full Keyboard Access, Pointer Control and Switch Control. Test with each, with proper labels.
- **Let people navigate and interact using the keyboard alone.** Don't override system or accessibility shortcuts; test with Full Keyboard Access.
- **Support Switch Control.** It works with external hardware, game controllers or sounds such as a click or pop.
- **Keep actions simple and intuitive.** Prefer familiar system gestures over custom ones.
- **Minimize use of time-boxed interface elements.** Prefer dismissing views with an explicit action over auto-dismiss timers.
- **Let people control audio and video playback.** Don't autoplay without discoverable start/stop controls; respect global autoplay opt-outs (`isVideoAutoplayEnabled`).
- **Let people opt out of flashing lights in video.** Respect Dim Flashing Lights.
- **Be cautious with fast-moving and blinking animations.** Under Reduce Motion, cut automatic and repeating animation (zooming, scaling, peripheral motion). Also:
  - tighten springs to reduce bounce;
  - make animations track gestures directly;
  - don't animate z-axis depth changes;
  - replace x/y/z transitions with fades;
  - don't animate into or out of blurs.
- **Optimize for Assistive Access.** When it's on: keep only core functionality, split multistep flows into one interaction per screen, and "always ask for confirmation twice" before hard-to-recover actions such as deleting a file. [iOS/iPad]

#### Specs
Default and minimum text size:

| Platform | Default | Minimum |
|---|---|---|
| iOS, iPadOS | 17 pt | 11 pt |
| macOS | 13 pt | 10 pt |

Minimum contrast (WCAG AA, as used by Accessibility Inspector):

| Text size | Weight | Min ratio |
|---|---|---|
| Up to 17 pt | All | 4.5:1 |
| 18 pt | All | 3:1 |
| All | Bold | 3:1 |

Control size:

| Platform | Default | Minimum |
|---|---|---|
| iOS, iPadOS | 44×44 pt | 28×28 pt |
| macOS | 28×28 pt | 20×20 pt |

### VoiceOver
Source: [VoiceOver](https://developer.apple.com/design/human-interface-guidelines/voiceover)

- **Provide alternative labels for all key interface elements.** System controls have generic labels; replace them with descriptive ones, label every custom element, and keep labels updated as content changes.
- **Describe meaningful images.** Describe only what the image itself conveys, not nearby captions.
- **Make charts and other infographics fully accessible.** Give a concise description of what each conveys, and expose its interactions to VoiceOver.
- **Exclude purely decorative images from VoiceOver.** Use `accessibilityHidden(_:)` or `isAccessibilityElement`.
- **Use titles and headings to help people navigate the information hierarchy.** The title is the first thing announced, so give each page a unique, succinct one; add accurate section headings.
- **Specify how elements are grouped, ordered or linked.** Relationships shown only visually must be described. VoiceOver reads in the locale's reading order (US English: top-to-bottom, left-to-right). Group each image with its caption (`shouldGroupAccessibilityChildren`).
- **Inform VoiceOver when visible content or layout changes.** Use `AccessibilityNotification`.
- **Support the VoiceOver rotor when possible.** Expose headings, links and other content types; the rotor can also open the braille keyboard (`AccessibilityRotorEntry`, `UIAccessibilityCustomRotor`, `NSAccessibilityCustomRotor`).

### Inclusion
Source: [Inclusion](https://developer.apple.com/design/human-interface-guidelines/inclusion)

- **Design through many perspectives:** age, gender and gender identity, race and ethnicity, sexuality, physical and cognitive attributes, permanent, temporary and situational disability, language and culture, religion, education, political or philosophical opinion, social and economic context. "An inoffensive app … isn't necessarily an inclusive one."
- **Consider the tone of your copy from different perspectives.** For example, an academic tone suggests the app is only for the highly educated. Be clear, direct and respectful.
- **Pay attention to how you refer to people.** Use *you*/*your*, not "the user" or "the player". Reserve *we*/*our* for the software or company.
- **Avoid specialized or technical terms without defining them.** Define them first and make the definitions easy to look up. Plain language also reads and translates better.
- **Replace colloquial expressions with plain language.** Some have exclusionary origins (e.g. *peanut gallery*, *grandfathered in*).
- **Consider carefully before including humor.** It's subjective, hard to translate, and wears thin with repetition.
- **Be approachable.** Keep the interface clear and straightforward, and offer skippable onboarding.
- **Avoid unnecessary references to gender.** "Subscribers can post recipes…" instead of "his or her". This also localizes better.
- **Let people customize avatars, emoji and characters rather than assigning a gender.** Depict generic people with nongendered images (SF Symbols `person`/`figure`).
- **Ask for gender only when required (health, legal).** Offer *nonbinary*, *self-identify* and *decline to state*, and consider asking for pronouns.
- **Portray a range of people and avoid stereotyped roles.** For example, not only male doctors and female nurses.
- **Prefer settings and objects most people find relatable.** Showing high affluence can feel out of touch.
- **Avoid stereotypes and assumptions.** Don't assume a narrow definition of "family". Base security questions on universal experiences ("What's your favorite activity?") rather than culture- or capability-specific ones ("make of your first car").
- **Support accessibility features** such as VoiceOver, Display Accommodations, closed captioning, Switch Control and Speak Screen. Never assume a disability means someone doesn't want the experience. Disability is a spectrum and can be temporary or situational.
- **Avoid images and language that exclude people with disabilities.** Don't use a disability to express a negative quality.
- **Take a people-first approach when writing about people with disabilities.** Learn how the person or community self-identifies.
- **Prioritize simplicity and perceivability.** Make content work through sight, hearing or touch.
- **Internationalize, then localize.** SF Symbols supplies language-specific and RTL glyphs.
- **Check what your colors mean in each locale.** For example, white means death or grief in some cultures and purity or peace in others.

### Right to left
Source: [Right to left](https://developer.apple.com/design/human-interface-guidelines/right-to-left)

- **System frameworks flip standard components automatically in RTL.** Standard layouts may need no changes.
- **Adjust text alignment to match the interface direction if the system doesn't.** Left-aligned in LTR becomes right-aligned in RTL.
- **Align a paragraph by its language, not the current context.** Paragraph = three or more lines. One- and two-line blocks follow the context's direction.
- **Use one alignment for all text items in a list.** Reverse every item, including items in another script.
- **Don't reverse the order of numerals within a number.** "541", phone numbers and card numbers keep their digit order.
- **Reverse the order of numerals that show progress or counting direction, but never flip the numerals themselves.** This applies to progress bars, sliders, rating controls and ordered sequences.
- **Different RTL locales use different numerals.** Hebrew uses Western Arabic numerals; Arabic uses Western or Eastern Arabic depending on the region. Number-centric apps must research each locale; others can rely on the system.
- **Flip controls that show progress from one value to another.** Sliders and progress indicators flip, and their start and end glyphs swap places.
- **Flip controls for navigating or accessing items in a fixed order.** A back button points right in RTL; next and previous buttons flip.
- **Preserve the direction of a control that refers to an actual direction or points at an onscreen area.** "To the right" always points right.
- **Visually balance adjacent Latin and RTL scripts when necessary.** Next to all-caps Latin text, increase the Arabic or Hebrew font size by about 2 pt (those scripts have no uppercase).
- **Avoid flipping photos, illustrations and general artwork.** Flipping changes meaning and may violate copyright. Make a new version if the content is tied to reading direction.
- **Reverse the positions of images when their order is meaningful** (chronological, alphabetical, favorites).
- **Flip interface icons that represent text or reading direction.** For example, left-aligned text bars become right-aligned.
- **Consider a localized version of an interface icon that shows text.** SF Symbols has Latin, Hebrew and Arabic variants of signature, rich-text and I-beam. If the text in an icon isn't about reading or writing, redesign the icon without text.
- **Flip an interface icon that shows forward or backward motion.** For example, speaker sound waves come from the left in LTR and from the right in RTL.
- **Don't flip logos or universal signs and marks** (e.g. the checkmark), even when a logo contains text.
- **In general, avoid flipping icons of real-world objects** (clocks, right-handed tools) unless they indicate direction.
- **Before flipping a complex custom icon, consider each component and the overall balance.** Keep design-language parts fixed (SF Symbols uses the same backslash for negation in both directions). Flip a badge that depicts flipping UI. Move a meaning-modifying badge if leaving it unbalances the icon (e.g. a cart badge). Keep a handed tool's orientation while flipping the base image.

### Writing
Source: [Writing](https://developer.apple.com/design/human-interface-guidelines/writing)

- **Determine your app's voice.** Know your audience and vocabulary, and keep a list of common terms to stay consistent.
- **Match your tone to the context.** For example, direct for serious situations, light for celebration.
- **Be clear.** Use fewer words, check each one is needed, and read it out loud.
- **Write for everyone.** Use plain language and avoid jargon and gendered terms; keep accessibility and localization in mind.
- **Consider each screen's purpose.** Put the most important information first, format for readability, and split multiple ideas across screens.
- **Be action oriented.** Use active voice and label buttons and links with verbs. "Send" beats "Let's do it!"; for links, "Learn more about UX Writing" beats "Click here" (this matters for screen readers).
- **Build language patterns.** Reuse consistent phrasing.
- **Adopt capitalization rules that fit your app's style, then apply them consistently.** Title case reads formal, sentence case casual. Pick one per element type, e.g. title case for all alerts.
- **Give clear guidance and use consistent language through multistep processes.** Start with "Get Started", then use "Continue" or "Next" (or labels that hint at the next step) consistently, and end with "Done".
- **Use possessive pronouns sparingly.** "Favorites", not "Your Favorites". If you use them, stay consistent and don't switch perspective. Avoid *we* entirely: "Unable to load content", not "We're having trouble loading this content."
- **Write for how people use each device.** Say "tap" on iPhone and iPad, "click" on Mac. Small screens need brevity; shared big screens need care about who you're addressing.
- **Provide clear next steps on any blank screen.** Guide people to an action, with a button or link if possible. Empty states are temporary, so never put crucial information in them.
- **Write clear error messages.** Show them as close to the problem as possible, don't blame, and say how to fix it ("Choose a password with at least 8 characters" beats "That password is too short"). Skip "oops!" and "uh-oh". If many people hit the error, redesign the interaction.
- **Choose the right delivery method.** Weigh urgency, importance, context and the information needed (notification, alert or action sheet), with a fitting tone.
- **Keep settings labels clear and simple.** If a label isn't enough, explain what the setting does when on; people infer the off state. Link directly to a setting instead of describing where it is.
- **Show hints in text fields.** Label every field and use placeholders for format ("name@example.com", "Your name"). Show errors beside the field as instructions: "Use only letters for your name", not "Don't use numbers or symbols" or "Invalid name".

#### Gaps
- The current HIG Pointing devices page gives no iPadOS pointer **magnetism** or pointer **size/shape metrics**. It covers only content effects, accessories and the 12/24 pt hit-region padding. Magnetism (pointer snapping to targets) exists in `UIPointerEffect` but isn't documented as HIG guidance.
- The macOS gesture table's Mouse and Trackpad support columns are images in the source and couldn't be extracted.
- The HIG keyboard table labels Command-Pipe as "Pipe (/)" and the brackets as "{" and "}". The Pipe row is written here as `|`; the bracket rows are kept exactly as given.

## 9. Buttons, menus and toolbars

Commands live in three places that must agree: in-view buttons, menus (pop-up, pull-down, context, edit, Dock, menu bar) and toolbars. What matters most: hit regions of at least 44×44 pt and a visible press state; one or two prominent buttons per view, ranked by style rather than size; the primary role never on a destructive button; every command reachable from the macOS menu bar in the standard menu order, with the standard shortcuts; menus listed by priority, grouped with separators, labelled in title case with the ellipsis rule; toolbars with no more than three groups, one `.prominent` primary action on the trailing side, and no custom backgrounds.

### Buttons
Source: [Buttons](https://developer.apple.com/design/human-interface-guidelines/buttons)

- **A button combines style, content and role.** Style covers size, color and shape. Content is a symbol/icon, a text label, or both. Role is the system meaning (normal, primary, cancel, destructive) and can change how the button looks.
- **Make buttons easy for people to use.** Leave enough space around a button so it reads as separate from nearby components, and give it a hit region of **at least 44×44 pt** for any input (finger, pointer, remote).
- **Always include a press state for a custom button.** Without one the button "can feel unresponsive".
- **In general, use a prominent visual style for the most likely action in a view.** The system tints a prominent button's background with the accent color. **Keep it to one or two prominent buttons per view**; more raises cognitive load.
- **Use style, not size, to mark the preferred choice among several options.** Buttons of the same size read as one coherent set; mixing sizes side by side looks confusing. Give the preferred option a more prominent style and the others a less prominent one.
- **Avoid giving button labels a color similar to the content layer behind them.** Over bright, colorful content, keep the default monochromatic label (see Liquid Glass color).
- **Ensure each button clearly communicates its purpose** through a symbol, text, or both, depending on the platform.
- **macOS shows a tooltip after the pointer rests on a button for a moment.** Write it as a brief phrase that explains what the button does. [mac]
- **Associate familiar actions with familiar icons.** For example, `square.and.arrow.up` means Share. Use an existing or customized SF Symbol (see Standard icons).
- **Use text when a short label is clearer than an icon.** Write a few words in title-style capitalization, ideally starting with a verb, e.g. "Add to Cart".
- **There are four roles: Normal, Primary (the default button), Cancel, Destructive.** A primary button uses the app's accent color; a destructive button uses system red.
- **Assign the primary role to the button people are most likely to choose.** It responds to Return. In a temporary view (sheet, editable view, alert), Return also closes the view.
- **Don't assign the primary role to a destructive button, even when it's the most likely choice.** People sometimes press a prominent button without reading it.
- **Show an activity indicator inside a button when its action doesn't complete instantly.** You can switch to an alternative label while it spins ("Checkout" → "Checking out…"). The system shows the indicator beside the label and hides the button's image. [iOS/iPad]

#### macOS button types
- **The push button is the standard macOS button.** It can show text, a symbol, an icon, an image, or text plus image. It can be the default button and can be tinted. [mac]
- **Use a flexible-height push button only for tall or variable-height content,** such as two lines of text or a tall icon. It keeps the push button's corner radius and content padding (`NSButton.BezelStyle.flexiblePush`). [mac]
- **Append a trailing ellipsis to a push button's title when it opens another window, view or app.** The ellipsis signals that more input follows, e.g. Safari's AutoFill "Edit…" buttons. [mac]
- **Consider supporting spring loading.** With a Magic Trackpad, people can drag items onto a button and force click to activate it without dropping the items, then keep dragging. [mac]
- **The square button (also called the gradient button) acts on a view,** e.g. adding or removing table rows. It holds symbols or icons, never text, and can behave like a push button, toggle or pop-up button. Place it within or beneath its view (`NSButton.BezelStyle.smallSquare`). [mac]
- **Use square buttons in a view, never in the window frame (toolbar or status bar).** In a toolbar, use a toolbar item instead. [mac]
- **Prefer a symbol in a square button,** because SF Symbols color themselves correctly at rest and during interaction. [mac]
- **Don't add a label to introduce a square button.** Its tie to the view already makes its purpose clear. [mac]
- **The help button is a circular, fixed-size button with a question mark** that opens app-specific help. [mac]
- **Use the system-provided help button** rather than a custom one. [mac]
- **Open the help topic for the current context when possible.** If none applies, open the top level of your help. [mac]
- **Include no more than one help button per window.** [mac]
- **Position help buttons where people expect them** (table below). [mac]
- **Use a help button within a view, never in a toolbar or status bar.** [mac]
- **Don't add text that introduces a help button.** [mac]
- **The image button shows an image, symbol or icon in a view** and can behave like a push button, toggle or pop-up button. [mac]
- **Use an image button in a view, not in the window frame.** In toolbars, use a toolbar item. [mac]
- **Leave about 10 px of padding between the image and the image button's edges.** The edges define the clickable area even when they aren't visible. In general, avoid a system border (`isBordered`). [mac]
- **If an image button needs a label, place it below the button.** [mac]

#### Specs
| Item | Value |
|---|---|
| Minimum hit region | 44×44 pt |
| Prominent buttons per view | 1–2 |
| Image-button padding | ~10 px from image to button edge [mac] |
| Help buttons | ≤1 per window [mac] |

| View style | Help button location [mac] |
|---|---|
| Dialog with dismissal buttons (OK/Cancel) | Lower corner opposite the dismissal buttons, vertically aligned with them |
| Dialog without dismissal buttons | Lower-left or lower-right corner |
| Settings window or pane | Lower-left or lower-right corner |

### Pop-up buttons
Source: [Pop-up buttons](https://developer.apple.com/design/human-interface-guidelines/pop-up-buttons)

- **A pop-up button presents a flat list of mutually exclusive options or states.** After a choice, the menu closes and the button shows the selection. Use a pull-down button instead for actions, multiple selection, or submenus.
- **Provide a useful default selection** that most people are likely to want. Before people choose, the button shows it.
- **Let people predict the options without opening the menu.** Use an introductory label or a button label that describes the effect.
- **Consider a pop-up button when space is limited** and the options don't need to show all the time.
- **If needed, add a Custom option** for occasional extra items. You can place explanatory text below the list.
- **In a popover or modal view, consider a pop-up button instead of a disclosure indicator for a list item's options.** People pick without navigating to a detail view. Works best for a small, well-defined set. [iPad]
- APIs: SwiftUI `MenuPickerStyle`, UIKit `changesSelectionAsPrimaryAction`, AppKit `NSPopUpButton`.

### Pull-down buttons
Source: [Pull-down buttons](https://developer.apple.com/design/human-interface-guidelines/pull-down-buttons)

- **Use a pull-down button for commands or items directly related to the button's action.** Examples: Add → which item to add; Sort → which attribute; Back → which location. For mutually exclusive non-command choices, use a pop-up button.
- **Don't put all of a view's actions in one pull-down button.** Primary actions must stay discoverable.
- **Balance menu length with ease of use.** List **at least three items** so opening the menu feels worthwhile. For one or two, use buttons, toggles or switches. Too many items slow people down.
- **Show a short menu title only if it adds meaning.** The button content plus descriptive items usually give enough context.
- **Mark destructive items and ask people to confirm.** Menus show destructive items in red text. Choosing one makes the system show an action sheet (iOS) or popover (iPadOS) to confirm or cancel.
- **Add an interface icon to a menu item when it adds value.** The icon goes after the label. SF Symbols stay aligned with the text at every scale.
- **A pull-down menu can also open from a gesture,** e.g. touch and hold on Safari's Tabs button (iOS 14+). [iOS/iPad]
- **Consider a More pull-down button for items that don't need prominent placement.** It saves space but hurts discoverability, because the ellipsis icon doesn't predict the contents. [iOS/iPad]
- APIs: UIKit `showsMenuAsPrimaryAction`, AppKit `pullsDown`.

### Menus (general)
Source: [Menus](https://developer.apple.com/design/human-interface-guidelines/menus)

- **Write a clear, succinct label for every menu item.** Label action items with a verb or verb phrase (View, Close, Select).
- **Use title-style capitalization.** Capitalize every word except articles, coordinating conjunctions and short prepositions, and always capitalize the last word.
- **Remove articles (a, an, the) from labels.** "View Settings", not "View the Settings".
- **Show when a menu item is unavailable** by dimming it so it doesn't respond. **If every item is unavailable, the menu itself stays openable** so people can learn what it contains.
- **Append an ellipsis (…) when the action needs more information before it can complete,** typically entered in another view.
- **In apps, a menu item can show its keyboard shortcut.** Games rarely do.
- **Represent common actions consistently** with the standard icons (Share, Print, Search…; see Standard icons).
- **Use menu item icons sparingly and with purpose.** Good candidates: the most common actions and key features, file-system locations, connected devices, visual concepts (rotate, flip), and user content (folders, documents). If no icon clearly fits, use none.
- **Treat every item in a group the same way:** icons on all of them or none.
- **List important or frequently used items first,** since people scan from the top.
- **Group logically related items and separate groups with a separator.** Depending on platform and menu type, a separator is a horizontal line or a short gap.
- **Keep logically related commands in one group even when their importance differs,** e.g. Paste and Match Style stays with Copy/Cut/Paste.
- **Be mindful of menu length.** Split an overly long menu or move items into a submenu. Exception: menus of user-defined or dynamic content (Safari History, Bookmarks) can be long and scroll.
- **A submenu is marked by a chevron after the item's label.** It works exactly like a menu.
- **Use submenus sparingly.** Consider one when a term appears in **more than two items of a group**: "Sort by" → Date, Score, Time. Put the repeated term in the parent item's label.
- **Limit submenus to one level of depth and about five items.** Beyond about five, consider a new menu.
- **Keep a submenu openable even when all of its items are unavailable.**
- **Use a submenu rather than indenting menu items.** Indentation is inconsistent with the system.
- **Consider one toggled item whose label shows its state:** Show Map ↔ Hide Map.
- **Add a verb if the changeable label is ambiguous:** "Turn HDR On"/"Turn HDR Off" rather than "HDR On/Off".
- **If needed, show both items instead of one toggle,** with only the applicable one enabled (Take Account Online / Take Account Offline).
- **Use a checkmark to show that an attribute is in effect,** e.g. Format > Font styles.
- **Offer one item that clears several toggled attributes at once,** e.g. Plain.
- **Small layout: a top row of four icon-only items above a list of the rest.** Use it only for closely related grouped actions like Bold/Italic/Underline/Strikethrough, with recognizable symbols. [iOS/iPad]
- **Medium layout: a top row of three items with icon and short label above the list.** Use it for three important frequent actions, e.g. Notes' Scan/Lock/Pin (`preferredElementSize`). [iOS/iPad]
- **Large layout (the default): every item in a list.** [iOS/iPad]

### Context menus
Source: [Context menus](https://developer.apple.com/design/human-interface-guidelines/context-menus)

- **People open a context menu with** touch-and-hold (iOS/iPadOS), Control-click (macOS, iPadOS), or secondary click on a Magic Trackpad (macOS, iPadOS).
- **Choose items by relevance.** Context menus are for the commands people most likely need right now, not advanced or rarely used ones. Mail's inbox message menu has reply and move, not mailbox management.
- **Aim for a small number of items.**
- **Support context menus consistently across the app.** If they work in some places and not others, people think something is broken.
- **Always make context-menu items available in the main interface too.** On macOS, the menu bar lists every command, including those in context menus.
- **Keep submenus to one level,** with intuitive titles.
- **Hide unavailable items; don't dim them.** The macOS exception: Cut, Copy and Paste may appear dimmed.
- **Put the most frequently used items where people see them first,** nearest the finger or pointer. When the menu opens above the content rather than below, reverse the order.
- **Show keyboard shortcuts in the main menus, not in context menus.**
- **Use separators to group items, with at most about three groups.**
- **List destructive items (Delete, Remove) at the end and mark them destructive** so the system shows them in red. [iOS/iPad]
- **Include a title only if it clarifies the effect,** e.g. the number of selected messages.
- **Represent actions with the familiar system icons** (Copy, Share, Delete).
- **Offer either a context menu or an edit menu for an item, never both.** [iOS/iPad]
- **Consider a context menu for creating a new object,** e.g. a new folder in Files via long press or secondary click on empty space. [iPad]
- **Prefer a graphical preview that clarifies what the commands target.** People can tap the preview to open it or drag it. [iOS/iPad]
- **Make sure the preview looks good as it animates.** The system animates the preview out of the content and dims everything behind it. Match the clipping path to the preview's shape so rounded corners don't change mid-animation (`UIContextMenuInteractionDelegate`). [iOS/iPad]
- **On the Mac, a context menu is also called a "contextual menu".** [mac]

### Edit menus
Source: [Edit menus](https://developer.apple.com/design/human-interface-guidelines/edit-menus)

- **How it appears depends on the platform.** iOS: a compact horizontal bar after touch-and-hold or double-tap, with a trailing chevron that expands it into a context menu. iPadOS: the horizontal bar for touch, or a context menu directly for keyboard or pointer. macOS: in a context menu and in the menu bar's Edit menu. On iOS/iPadOS, the system can add data-detector actions (e.g. Get Directions for an address).
- **Prefer the system-provided edit menu** (`UIResponderStandardEditActions`).
- **Reveal it with the standard interactions:** touch-and-hold, or secondary click. Never require a custom gesture.
- **Offer only commands that apply now; remove or dim the rest.** No Copy/Cut without a selection, no Paste with an empty pasteboard.
- **List custom commands next to related system ones,** e.g. custom formatting after the system format commands. Don't add too many.
- **Where sensible, let people select and copy noneditable text** such as captions and statuses. Content text, yes; control labels, no.
- **Support undo and redo.** Edit commands run without confirmation.
- **Don't build other controls that duplicate edit-menu commands.**
- **Make different deletion commands distinct:** Delete equals the Delete key; Cut copies to the pasteboard first.
- **Give custom commands short verb labels.**
- **Make the menu work in both styles,** horizontal for Multi-Touch and vertical for keyboard or pointer. [iOS/iPad]
- **Move the menu if it covers important content.** By default it appears above or below the selection, with a pointer toward the target. You can change its position but not its shape. [iOS/iPad]

### Dock menus
Source: [Dock menus](https://developer.apple.com/design/human-interface-guidelines/dock-menus)

- **Secondary-clicking the Dock icon opens a menu of system and custom items.** The system items change depending on whether the app is open. [mac]
- **Label and organize items like any menu.** [mac]
- **Make custom Dock items available elsewhere too** (menu bar or interface). [mac]
- **Prefer high-value items:** lists of open or recent windows, and actions useful when the app isn't frontmost or has no windows (Mail: Get New Mail, New Message). API: `applicationDockMenu(_:)`. [mac]

### The menu bar
Source: [The menu bar](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar)

- **Menu order: *AppName* (short name), File, Edit, Format, View, app-specific menus, Window, Help.** macOS also puts the Apple menu on the leading side and menu bar extras on the trailing side. iPadOS uses the same order and shortcut patterns.
- **Support the default system menus and their order.** The system implements many standard items itself, e.g. Edit > Copy for text fields.
- **Always show the same set of items.** If an item can't act right now, disable it; don't hide it.
- **Use the familiar system icons** for actions such as Copy, Share and Delete.
- **Support the standard keyboard shortcuts for the standard items you include.** Define custom shortcuts only when necessary.
- **Prefer short, one-word menu titles.** Multi-word titles use title case.

#### App menu (in order; the app name is shown in bold)
| Item | Action | Guidance |
|---|---|---|
| About *AppName* | About window with copyright and version | Short name of **≤16 characters**; no version number |
| Settings… | Settings window (iPadOS: your page in Settings) | App-level settings only; document settings go in File |
| App-specific items | Custom app-level configuration | After Settings, in the same group |
| Services (macOS only) | Submenu of services for the current context | |
| Hide *AppName* (macOS only) | Hides the app and activates the most recent app | Same short name |
| Hide Others (macOS only) | Hides other apps | |
| Show All (macOS only) | Shows other apps behind yours | |
| Quit *AppName* | Quits; Option → Quit and Keep Windows | Same short name |
- **List About first, followed by a separator,** so it sits alone in its group.

#### File menu (in order; rename or remove it if the app handles no files)
| Item | Action | Guidance |
|---|---|---|
| New *Item* | New document, file or window | Name the item type (Calendar: Event, Calendar) |
| Open | Opens the selection or a picker | Add an ellipsis when a picker follows |
| Open Recent | Submenu of recent documents plus *Clear Menu* | Names people recognize, no paths; most recent first |
| Close | Closes window/document; Option → Close All; Close Tab replaces it in tab windows | Consider adding Close Window in tab windows |
| Close Tab | Option → Close Other Tabs | |
| Close File | Closes the file and all of its windows | When the app opens several views of one file |
| Save | Saves | Autosave periodically; ask for name and location for new docs; offer multiple formats via a pop-up in the Save sheet |
| Save All | Saves all open documents | |
| Duplicate | Duplicates and keeps both open; Option → Save As | Prefer over Save As, Export, Copy To, Save To |
| Rename… | Renames the document | |
| Move To… | Picks a new location | |
| Export As… | Name, location and format; original stays open, export doesn't open | Only for formats the app doesn't normally handle |
| Revert To | With autosave: submenu of versions plus version browser | |
| Page Setup… | Panel for paper size and orientation, saved per document | Only for per-document parameters; global or frequently changed ones (printer, copies) go in Print |
| Print… | Standard Print panel (print, fax, PDF) | |

#### Edit menu (in order)
- **Decide whether Find belongs in Edit.** Searching for files or objects may fit File better.

| Item | Action / guidance |
|---|---|
| Undo | Name the target: "Undo Paste and Match Style", "Undo Typing" |
| Redo | Same: "Redo Typing" |
| Cut | Removes the selection to the Clipboard, replacing its contents |
| Copy | Copies the selection to the Clipboard |
| Paste | Inserts at the insertion point; Clipboard is unchanged, so it can repeat |
| Paste and Match Style | Pastes matching the surrounding style |
| Delete | Removes without touching the Clipboard. Call it **Delete**, never Erase or Clear (matches the Delete key) |
| Select All | Selects everything in the document or container |
| Find ▸ | Find, Find and Replace, Find Next, Find Previous, Use Selection for Find, Jump to Selection |
| Spelling and Grammar ▸ | Show Spelling and Grammar, Check Document Now, Check Spelling While Typing, Check Grammar With Spelling, Correct Spelling Automatically |
| Substitutions ▸ | Show Substitutions, Smart Copy/Paste, Smart Quotes, Smart Dashes, Smart Links, Data Detectors, Text Replacement |
| Transformations ▸ | Make Uppercase, Make Lowercase, Capitalize |
| Speech ▸ | Start Speaking, Stop Speaking |
| Start Dictation | Added by the system at the bottom |
| Emoji & Symbols | Character Viewer; added by the system at the bottom |

#### Format menu (in order; omit it without formatted text editing)
| Item | Submenu |
|---|---|
| Font ▸ | Show Fonts, Bold, Italic, Underline, Bigger, Smaller, Show Colors, Copy Style, Paste Style |
| Text ▸ | Align Left, Align Center, Justify, Align Right, Writing Direction, Show Ruler, Copy Ruler, Paste Ruler |

#### View menu (in order)
- **The View menu customizes how all windows look.** Navigating between windows and managing them belongs in the Window menu.
- **Provide a View menu even with a subset of functions,** e.g. only Enter/Exit Full Screen.
- **Make each show/hide title reflect the current state** (Show Toolbar when hidden, Hide Toolbar when shown).

| Item | Action |
|---|---|
| Show/Hide Tab Bar | Tab bar visibility |
| Show All Tabs / Exit Tab Overview | Tab overview |
| Show/Hide Toolbar | Toolbar visibility |
| Customize Toolbar | Opens toolbar customization |
| Show/Hide Sidebar | Sidebar visibility |
| Enter/Exit Full Screen | Full screen in a new space |

#### App-specific menus (between View and Window)
- **Provide app-specific menus for custom commands,** even ones available elsewhere. This aids discovery, allows keyboard shortcuts, and supports Full Keyboard Access. Leaving out even advanced commands makes them hard to find.
- **Mirror the app's hierarchy,** e.g. Mail: Mailbox, Message, Format.
- **Order app-specific menus from most to least general or commonly used.**

#### Window menu (in order)
- **The Window menu has no appearance or close commands.** Appearance belongs in View; Close belongs in File.
- **Provide a Window menu even for a single-window app,** with Minimize and Zoom for Full Keyboard Access.
- **Consider items to show and hide panels.** The Fonts and Colors panels are already in Format.

| Item | Action | Guidance |
|---|---|---|
| Minimize | To the Dock; Option → Minimize All | |
| Zoom | Toggles between a content-fit size and the user's size; Option → Zoom All | Never use it for full screen |
| Show Previous Tab | | |
| Show Next Tab | | |
| Move Tab to New Window | | |
| Merge All Windows | Combines windows into one tabbed window | |
| Enter/Exit Full Screen | | Only if there's no View menu; keep Minimize and Zoom |
| Bring All to Front | Keeps position, size and layering; Option → Arrange in Front (tiled) | |
| *Open window names* | Brings that window to the front | **Alphabetical**; no panels or modal views |

#### Help menu (trailing end; Help Book format adds a search field automatically)
| Item | Guidance |
|---|---|
| Send *AppName* Feedback to Apple | Opens Feedback Assistant |
| *AppName* Help | Opens Help Viewer (Help Book format) |
| Additional items | Separator before them (registration, release notes); keep the total small or link from the help instead |

#### Dynamic items, iPadOS, extras
- **A dynamic menu item changes when a modifier (Control, Option, Shift, Command) is held.** Don't make one the only way to do a task.
- **Use dynamic items mainly in menu bar menus,** not in context or Dock menus.
- **Require only a single modifier to reveal a dynamic item** (`isAlternate`). macOS sizes the menu to fit its widest item, dynamic items included.
- **The iPadOS menu bar is hidden until revealed** by moving the pointer to the top edge or swiping down from it. It occupies the status bar's space. [iPad]
- **Because the menu bar is often hidden in full screen, make every function reachable in the UI.** Dynamic items need a hardware keyboard, so always offer alternatives. Don't use the menu bar as a catch-all. [iPad]
- **Reserve *AppName* > Settings for the app's page in iPadOS Settings.** Put internal preferences in a separate item beneath it, in the same group. [iPad]
- **In tab-navigation apps, consider listing each tab in the View menu,** with key bindings. [iPad]
- **Group items into submenus more often than on Mac,** because iPad menu rows are taller for touch. [iPad]
- **The Apple menu always comes first on the leading side and can't be modified.** When space runs short, the system tightens the spacing between titles and truncates them. In full screen the menu bar hides until revealed. [mac]
- **Menu bar extras sit on the trailing side and stay while the app runs, even when it isn't frontmost.** The system hides them to make room for app menus or when there are too many (`MenuBarExtra`). [mac]
- **Consider a symbol for a menu bar extra.** Use black and clear shapes so the system can tint it for light, dark and selected states. **The menu bar is 24 pt tall.** [mac]
- **Show a menu, not a popover, when people click a menu bar extra,** unless the functionality is too complex for a menu. [mac]
- **Let people, not the app, decide whether the extra appears** (a setting, optionally offered during setup). [mac]
- **Don't rely on menu bar extras being visible,** or on where they sit. [mac]
- **Expose the same functionality elsewhere too,** e.g. a Dock menu, which is always available. [mac]

| | iPadOS | macOS |
|---|---|---|
| Visibility | Hidden until revealed | Visible by default |
| Alignment | Centered | Leading |
| Menu bar extras | None | System and custom |
| Window controls | In menu bar when app is full screen | Never |
| Apple menu | None | Always |
| App menu | No About, Services or visibility items | Full |

### Toolbars
Source: [Toolbars](https://developer.apple.com/design/human-interface-guidelines/toolbars)

- **A toolbar holds three kinds of content: the view title; navigation (back/forward, search); and actions (buttons, menus).** It sits at the top or bottom edge. A tab bar is only for moving between app areas.
- **Choose items deliberately to avoid overcrowding.** Decide which items move to overflow as the window narrows. **The system adds the overflow menu on macOS/iPadOS; never add one yourself,** and avoid layouts that overflow by default.
- **Add a More menu only if really needed,** filled with the less important actions.
- **Consider letting people customize the toolbar,** especially in apps with many or advanced items or long sessions. [mac/iPad]
- **Reduce toolbar backgrounds and tinted controls.** Let the content layer color the bar, and use a `ScrollEdgeEffectStyle` to separate bar from content.
- **Don't give toolbar item labels a color similar to the content behind them.** Keep the default monochrome appearance over colorful content.
- **Prefer standard components.** Their corner radii are concentric with the bar's corners; custom components must be concentric too.
- **Consider hiding toolbars temporarily for distraction-free use,** contextually, with a reliable way to bring them back.
- **Give each window a useful title,** or leave the title empty if it would be redundant (Notes with one window; separate windows take the note's first line).
- **Don't title windows with the app name.**
- **Keep titles concise, under 15 characters.**
- **A toolbar with navigation controls sits at the top of the window.** On iOS it is sometimes called the navigation bar.
- **Use the standard Back and Close buttons with their standard symbols, never text labels reading "Back" or "Close".** A custom version must look and behave the same everywhere.
- **Provide actions that support the main tasks,** prioritized by likelihood or by importance of the object they act on.
- **Make each control's meaning clear.** Prefer recognizable symbols to text, except for actions like Edit that symbols don't represent well.
- **Prefer system symbols without borders** (no outlined-circle variants). The group already provides a container, and the system draws hover and selection states.
- **Use the `.prominent` style for a key action such as Done or Submit.** It separates and tints the action. **Only one primary action, on the trailing side.**
- **The leading edge holds back and sidebar toggle, then the title, then an optional document menu** (Duplicate, Rename, Move, Export). **Leading items aren't customizable.**
- **The center area holds common controls, plus the title if it isn't at the leading edge.** On macOS/iPadOS it is customizable, and its items collapse into the overflow menu as the window shrinks.
- **The trailing edge holds important items, inspector buttons, optional search, the More menu (which also hosts customization) and the primary action.** **Trailing items stay visible at every window size.**
- **Pin items to leading, center or trailing, and insert space where appropriate.**
- **Group items by function and frequency of use.** Keynote has presentation, playback and insert groups.
- **Put navigation and critical actions (Done, Close, Save) in dedicated, visually distinct sections.**
- **Keep groupings and placement consistent across platforms.**
- **Aim for at most three groups.**
- **Keep text-labelled actions separate.** Next to a symbol button, a text button reads as one combined button, and adjacent text buttons run together. Insert fixed space between them (`UIBarButtonItem.SystemItem.fixedSpace`).
- **Keep only the essential items in the main toolbar area; put the rest in a More menu.** [iOS]
- **Use a large title (`prefersLargeTitles`).** It shrinks to a standard title on scroll and returns at the top. [iOS]
- **Consider combining a toolbar with a tab bar in the same top row.** [iPad]
- **The toolbar lives in the window frame, below or merged with the title bar.** Titles can sit inline with controls, and **toolbar items have no bezel**. [mac]
- **Make every toolbar item available as a menu bar command.** The toolbar can be hidden or customized, but not every menu command needs a toolbar item. [mac]

### Activity views (share sheet)
Source: [Activity views](https://developer.apple.com/design/human-interface-guidelines/activity-views)

- **The share sheet appears as a sheet or popover depending on device and orientation.** App-specific actions are listed before system-wide ones, and people can edit the list. macOS has no activity view, but share and action extensions still work there. [iOS/iPad]
- **Don't duplicate standard actions.** If yours is similar, give it a distinct title such as "Print Transaction".
- **Consider a symbol for a custom activity.** For a custom icon, center it in an area of about **70×70 px**.
- **Give each custom action a short, descriptive title,** a verb or brief verb phrase, since long titles wrap and truncate. No company or product name; share activities show the company name under their icon.
- **Keep activities appropriate to the context.** You can't reorder system tasks, but you can exclude ones that don't apply (e.g. Print).
- **Open the activity view from the Share button,** with no alternative path to the same thing.
- **Present share extensions in the share sheet on iOS/iPadOS.** On macOS they come from the toolbar Share button or a context menu's Share item, and action extensions from hovering embedded content, a toolbar button, or Finder quick actions.
- **Make a custom extension UI feel familiar.** Share extensions should prefer the system composition view; action extensions include the app name and app UI elements.
- **Streamline and limit interaction,** e.g. a single-tap post.
- **Don't put a modal view above an extension.** An alert is acceptable.
- **Provide an image if needed.** Share extensions use the app icon automatically; action extensions use a symbol or interface icon.
- **Show progress of long operations in the main app.** The view dismisses immediately. Notify people about problems, never just about completion.

### Home Screen quick actions
Source: [Home Screen quick actions](https://developer.apple.com/design/human-interface-guidelines/home-screen-quick-actions)

- **Touch-and-hold an icon to show a title, a leading or trailing icon (by Home Screen position) and an optional subtitle.** Text is always left-aligned in LTR languages, and the actions can update dynamically. [iOS/iPad]
- **Create quick actions for compelling, high-value tasks.** People expect at least one; **the maximum is four.** [iOS/iPad]
- **Don't change quick actions unpredictably.** Changes driven by location, recent activity, time or settings are fine if people can predict them. [iOS/iPad]
- **Give each action a short title that states its result** ("Directions Home", "New Message"), with an optional subtitle for context. No app name, short enough to avoid truncation, written with localization in mind. [iOS/iPad]
- **Give each action a familiar interface icon,** preferably an SF Symbol; custom icons use the Quick Action Icon Template. [iOS/iPad]
- **Never use an emoji in place of the icon.** Quick action icons are monochrome and adapt to Dark Mode. [iOS/iPad]

## 10. Windows and presentation

This chapter covers how content is presented outside the current view: windows, modal views (sheets, alerts, action sheets), transient views (popovers), macOS panels, and the scroll views and page controls that move content inside them. What matters most: use modality sparingly and always provide an obvious dismissal; show one sheet, popover or alert at a time; in alerts, put the default on the trailing side (or top of a stack) and Cancel on the leading side (or bottom), with specific verb titles, never a Cancel default, and destructive style only for unintended destruction; macOS sheets block only their parent window; use scroll edge effects only behind floating chrome.

Measured composition for each of these surfaces (the NSAlert chain and button-row rules, sheet and dialog margins, popover insets, panels, iOS alerts and sheets, and how each grows) is in `apple-layout.md` §3–4, §7–8 and §13–14.

### Modality
Source: [Modality](https://developer.apple.com/design/human-interface-guidelines/modality)

- **Present content modally only when there's a clear benefit,** such as focus, or choices that affect content or device.
- **Keep modal tasks simple, short and streamlined.**
- **Don't build a modal experience that feels like an app within your app.** If it needs subviews, give a single path through them, and avoid buttons that could be mistaken for the dismiss button.
- **Consider a full-screen modal for in-depth content or complex tasks** (video, photos, camera, markup, photo editing).
- **Always give an obvious way to dismiss.** On iOS/iPadOS that's a top-toolbar button or swipe down; on macOS it's a button in the main content view.
- **Confirm before closing if user content could be lost,** whether dismissed by gesture or button. On iOS, use an action sheet with a save option.
- **Make the modal task easy to identify** with a title, plus optional descriptive or guidance text.
- **Dismiss one modal view before presenting another.** An alert can appear on top of everything, but **never show more than one alert at once.**
- **iOS, iPadOS and macOS typically use sheets or popovers for distinct tasks;** iPadOS and macOS can also use a separate window.

### Windows
Source: [Windows](https://developer.apple.com/design/human-interface-guidelines/windows)

- **There are two kinds of window.** A primary window holds the app's main navigation and content. An auxiliary window holds one task or area, has no navigation to other areas, and usually has a close button for when the task is done. Windows don't exist on iOS.
- **Make windows adapt fluidly to different sizes** for multitasking.
- **Choose the right moment to open a new window,** e.g. Mail's Compose. Don't open new windows as default behavior unless it suits the app.
- **Consider offering "open in new window"** via a context menu or the File menu (`OpenWindowAction`).
- **Don't create custom window UI.** No custom frames or controls, and no imitation of the system's; an imperfect match feels broken.
- **Call windows "window" in user-facing text,** never "scene".
- **The user picks Full screen or Windowed in Multitasking & Gestures.** Full screen: windows fill the screen and people switch with the app switcher. Windowed: freely resizable, overlapping windows whose size and position the system remembers even after the app closes. [iPad]
- **Make sure window controls don't cover toolbar items.** In windowed mode the controls sit at the toolbar's leading edge, so move leading buttons inward when they appear. [iPad]
- **Consider a gesture to open content in a new window,** e.g. pinching a Notes item (`UIWindowScene.ActivationInteraction`). [iPad]
- **Apps must support multiple windows.** A single file can be shown without your own window (`QLPreviewSceneActivationConfiguration`). [iPad]
- **A Mac window is a frame plus a body.** People drag the frame to move it and the edges to resize. The frame holds window controls and the toolbar, and rarely a bottom bar below the body. [mac]
- **A window is in one of three states.** Main: the app's frontmost window, one per app. Key (active): the window receiving input, **one onscreen**, usually the main window, but a panel can be key. Clicking the Dock icon makes only the most recently used window key. Inactive: not in the foreground. [mac]
- **Each state looks different.** The key window has colored close/minimize/zoom buttons; main-but-not-key and inactive windows have gray ones. Inactive windows have no vibrancy and look subdued and farther away. [mac]
- **Panels such as Colors and Fonts become key only when people click the title bar or a text-input component.** [mac]
- **Make custom windows use the system-defined state appearances.** System components update automatically; custom ones must do it themselves. [mac]
- **Don't put critical information or actions in a bottom bar,** because people often move windows so the bottom edge is hidden. Use it only for a little info about the window or selection (Finder's status bar: item count, selected count, free space). For more, use an inspector. [mac]

### Sheets
Source: [Sheets](https://developer.apple.com/design/human-interface-guidelines/sheets)

- **A sheet is for a scoped task closely tied to the current context,** e.g. attaching a file or choosing a save location.
- **macOS sheets are always modal.** iOS/iPadOS sheets can be modal or nonmodal; a nonmodal sheet affects the parent while it stays open (Notes formatting).
- **There are three standard buttons.** Cancel (or Close) dismisses without saving and is common. Done dismisses after finishing or saving. Back goes to the previous step or parent and never dismisses.
- **For complex or long flows, consider alternatives to a sheet.** On iOS/iPadOS, a full-screen modal (`UIModalPresentationStyle.fullScreen`). On macOS, a new window or full screen.
- **Show only one sheet at a time from the main interface.** If a sheet leads to another, close the first, then present the second; reopen the first afterward if needed.
- **Use a nonmodal view for supplementary items that affect the parent task:** a panel on macOS, a nonmodal sheet on iOS/iPadOS.
- **Always pair Done with Cancel (or Back).** Done alone implies the only way out is to finish.
- **Never show Cancel, Done and Back together.**
- **In a single-view sheet, put Cancel on the leading edge of the top toolbar and Done on the trailing edge.** In multi-step flows, the placement changes per step (first, subsequent, final). [iOS/iPad]
- **Resizable sheets rest at detents.** System detents are *large* (full height) and *medium* (about half), and custom detents are allowed. Large is always supported; adding medium allows both; medium alone prevents full height. People resize by scrolling or dragging the grabber. [iOS/iPad]
- **On iPhone, consider the medium detent for progressive disclosure,** as the share sheet does. Skip it when full height matters more (Messages and Mail compose). [iOS]
- **Include a grabber in a resizable sheet.** Tapping it cycles detents, and it works with VoiceOver (`prefersGrabberVisible`). [iOS/iPad]
- **Support swiping down to dismiss.** If there are unsaved changes, confirm with an action sheet. [iOS/iPad]
- **On iPad, prefer the page or form sheet styles:** a default size, centered over a dimmed background. [iPad]
- **A Mac sheet is a rounded card floating over a dimmed parent window,** which blocks only that parent. [mac]
- **Present a sheet at a reasonable default size.** People don't expect to resize sheets, but supporting resizing helps when content benefits from expanding. [mac]
- **Let people use other app windows without dismissing the sheet.** Opening a sheet brings its parent to the front, along with a document window's modeless panels. [mac]
- **Use a panel instead of a sheet for repeated input-and-observe loops,** e.g. find and replace. [mac]

### Alerts
Source: [Alerts](https://developer.apple.com/design/human-interface-guidelines/alerts)

- **Use alerts sparingly.** Each one should carry only essential information and useful actions.
- **Don't use an alert just to inform.** Show the information in context instead (Mail's offline indicator).
- **Don't alert for common, undoable actions, even destructive ones** like deleting an email. Do alert for uncommon destructive actions that can't be undone.
- **Never show an alert at app launch.** For startup problems such as no network, show cached or placeholder data with a nonintrusive label.
- **An alert has a title, optional informative text and up to three buttons.** iOS, iPadOS and macOS alerts can add a text field. macOS can add an icon, an accessory view, a suppression checkbox and a Help button.
- **Be direct, with a neutral, approachable tone.** Never oblique, accusatory or downplaying severity.
- **Write a title that clearly and succinctly describes the situation:** what happened, where and why. Not "Error" or "Error 329347 occurred", and **no longer than two lines**. A full-sentence title uses sentence case with ending punctuation; a fragment uses title case with no punctuation.
- **Add informative text only if it adds value:** as short as possible, complete sentences, sentence case, punctuated.
- **Don't explain the buttons.** If you must, say *choose* and use the exact button title without quotes.
- **Include a text field only when input is needed to resolve the situation,** e.g. a secure password field.

#### Alert buttons
- **Use one- or two-word button titles that describe the result.** Prefer verbs tied to the alert text: "View All", "Reply", "Ignore". Title case, no ending punctuation.
- **Use "OK" only in purely informational alerts, and never "Yes"/"No".** In a confirmation, "OK" is ambiguous; use the specific verb ("Erase", "Convert", "Clear", "Delete").
- **Always title the cancelling button "Cancel".**
- **Put the button people most likely choose on the trailing side of a row, or at the top of a stack. The default button always goes there.** **Cancel goes on the leading side of a row, or at the bottom of a stack.**
- **Use the destructive style only for destruction people didn't deliberately choose.** If they chose Empty Trash, the confirming Empty Trash button is not styled destructive, so Return can confirm it.
- **Include Cancel whenever there's a destructive action. Never make Cancel the default.**
- **To make people read the alert rather than hit Return, make no button the default.**
- **A single-button alert whose button is the default uses "Done", not "Cancel".**
- **Provide other ways to cancel:** exiting to the Home Screen (iOS/iPadOS); Esc or Command-Period on a keyboard (iOS, iPadOS, macOS).
- **Use an action sheet, not an alert, for choices related to an intentional action,** e.g. Mail's discard/save/keep editing. [iOS/iPad]
- **Avoid alerts that scroll** at large text sizes: short titles, a message only when needed. [iOS/iPad]
- **macOS shows the app icon automatically.** You can replace it with another icon or symbol, let people suppress repeating alerts, append an accessory view (`accessoryView`), and add a Help button. [mac]
- **Use the caution symbol (`exclamationmark.triangle`) sparingly,** only when extra attention is needed, such as unexpected data loss. Not for tasks whose purpose is to overwrite or remove, like saving or emptying the trash. [mac]

### Action sheets
Source: [Action sheets](https://developer.apple.com/design/human-interface-guidelines/action-sheets)

- **Use an action sheet, not an alert, for choices related to an action people started.** Alerts are unexpected and report problems; action sheets offer related options (delete or save a draft). SwiftUI uses `confirmationDialog` on all platforms; UIKit uses `UIAlertController.Style.actionSheet`.
- **Use action sheets sparingly.**
- **Keep the title to a single line.**
- **Add a message only if necessary.**
- **Provide a Cancel button at the bottom when the action could destroy data.** SwiftUI's confirmation dialog includes one by default.
- **Use the destructive style for destructive buttons and place them at the top.**
- **Use an action sheet, not a menu, for choices that follow an action.** People expect menus only when they ask for them. [iOS/iPad]
- **Don't let an action sheet scroll.** It's harder and risks mis-taps. [iOS/iPad]

### Popovers
Source: [Popovers](https://developer.apple.com/design/human-interface-guidelines/popovers)

- **Use a popover for a small amount of information or functionality,** a few related tasks. It closes after the interaction (calendar event popover).
- **Consider a popover when you need temporary room** instead of a sidebar or panel.
- **Point the arrow as directly as possible at the element that opened it.** Don't cover that element or content people need while using it.
- **Add a Close/Cancel/Done button only for clarity,** e.g. leaving with or without saving. Otherwise the popover closes on a click or tap outside or on a selection. **With multiple selections, keep it open** until explicitly dismissed or clicked outside.
- **Always save work when a nonmodal popover closes automatically.** Discard only on an explicit Cancel.
- **Show one popover at a time, never a cascade.** Close the open one before showing another.
- **Show nothing on top of a popover except an alert.**
- **Let one click or tap both close the open popover and open another,** especially across bar buttons.
- **Size it only to fit its content and its arrow.** The system may adjust the size.
- **Animate size changes** so it doesn't look like one popover replaced another.
- **Don't say "popover" in help text.** "Select the Show button."
- **Never use a popover to warn.** Use an alert.
- **Don't use popovers in compact size classes.** Use a full-screen modal such as a sheet. [iOS/iPad]
- **Consider letting people detach a popover into a panel** that stays visible while they work elsewhere. [mac]
- **Change the detached panel's appearance as little as possible.** [mac]

### Panels
Source: [Panels](https://developer.apple.com/design/human-interface-guidelines/panels)

- **A panel floats above windows with supplementary controls or info for the active window or selection.** It looks less prominent than a main window. Panels exist only on macOS; other platforms use a modal view. [mac]
- **Use a panel for quick access to important controls related to the current content.** [mac]
- **Consider a panel for an inspector,** which updates with the selection. An Info window, which keeps the same contents when the selection changes, is a regular window, not a panel. A split-view pane can also host an inspector. [mac]
- **Prefer simple adjustment controls such as sliders and steppers** over text entry or select-then-act controls. [mac]
- **Give it a brief noun title in title case** ("Fonts", "Colors", "Inspector"). It needs a title bar so people can position it. [mac]
- **Bring all open panels to the front when the app activates; hide them all when it's inactive.** [mac]
- **Keep panels out of the Window menu's document list.** Show/hide commands for them are fine. [mac]
- **Generally don't offer a minimize button.** [mac]
- **Refer to panels by title, without the word "panel".** Menus say "Show Fonts", "Show Colors", "Show Inspector"; help says "Fonts window" where clearer. [mac]
- **Prefer standard panels to HUDs (dark, translucent; `hudWindow`).** Use a HUD only in media apps (movies, photos, slides), when a standard panel would hide essential content, or when no controls are needed. Most system controls except the disclosure triangle don't match the HUD look. [mac]
- **Keep the same panel style across modes,** e.g. a HUD stays a HUD when leaving full screen. [mac]
- **Use color sparingly in HUDs,** small amounts of high-contrast color only. [mac]
- **Keep HUDs small,** never covering or competing with the content they adjust. [mac]

### Scroll views
Source: [Scroll views](https://developer.apple.com/design/human-interface-guidelines/scroll-views)

- **The scroll indicator is translucent, usually appears once scrolling starts, and shows position (beginning, middle, end).**
- **Support the default scroll gestures and keyboard shortcuts.** Custom scrolling must keep the elastic behavior.
- **Make it obvious that content scrolls,** e.g. show partial content at the edge.
- **Never nest scroll views with the same orientation.** Horizontal inside vertical, or the reverse, is fine.
- **Consider page-by-page scrolling.** A page is usually the view's height or width; subtract an overlap unit (a line of text, a row of glyphs) to keep context (`PagingScrollTargetBehavior`).
- **Scroll automatically when needed:** to reveal a new selection or search hit; back to the insertion point when typing resumes; following the pointer past the edge during a selection; to bring a selection into view before acting on it. **Scroll only as much as needed.** If part of the selection is visible, don't scroll it all into view.
- **If you support zoom, set sensible minimum and maximum scales.**
- **Scroll edge effects separate floating chrome (toolbars) from the content scrolling behind it.** Styles are automatic, hard and soft. Custom bars may add one manually (`ScrollEdgeEffectStyle`, `UIScrollEdgeEffect.Style`, `NSScrollEdgeEffectStyle`).
- **Prefer the automatic style.** It gives a more opaque separation for top toolbars with many controls, for text outside Liquid Glass controls, and for pinned table headers. If you use soft, test legibility thoroughly.
- **Use a scroll edge effect only behind floating interface elements.** It's not decorative and doesn't block or darken like an overlay.
- **Apply one scroll edge effect per view.** In iPad/Mac split views, each pane can have its own; keep them the same height.
- **Consider a page control with a paged scroll view,** and then hide the scroll indicator on that axis. [iOS/iPad]
- **On macOS the scroll indicator is called the scroll bar.** [mac]
- **Use small or mini scroll bars in tight panels,** and use the same size for every control in that panel. [mac]

### Page controls
Source: [Page controls](https://developer.apple.com/design/human-interface-guidelines/page-controls)

- **A page control is a row of equally spaced dots, one per page.** A solid dot marks the current page, and the row clips when there are too many. Not available on macOS.
- **Use it only for an ordered, flat list of pages,** not hierarchical or nonsequential ones (use a sidebar or split view).
- **Center it horizontally near the bottom of the view.**
- **Don't show too many pages: more than about 10 dots are hard to count.** Use a grid or similar instead.
- **Keep custom indicator images simple:** no negative space, text or inner lines.
- **Customize the default indicator only when it adds meaning** (e.g. `bookmark.fill` for bookmark pages; Weather's `location.fill` for the current location) (`preferredIndicatorImage`, `setIndicatorImage(_:forPage:)`).
- **Use at most two different indicator images.**
- **Don't color the indicators;** let the system color them.
- **The control highlights the current dot and shrinks edge dots when overflowing.** Tap left or right of the current dot for the previous or next page; scrub (touch and drag) to move in sequence, and scrubbing past an end jumps to the first or last page. On iPad, the pointer can target a specific dot. [iOS/iPad]
- **Don't animate page transitions while scrubbing.** Animate only for taps. [iOS/iPad]
- **Choose a background style.** Automatic shows the background only during interaction (when the control isn't the main navigation). Prominent always shows it (only when it is the main navigation). Minimal never shows it (`backgroundStyle`). [iOS/iPad]
- **Don't support scrubbing with the minimal style,** since it gives no scrub feedback. [iOS/iPad]

## 11. Navigation and organization

How people move between an app's sections and scan collections of content: tab bars and sidebars at the top level, split views for hierarchy, lists/tables/outlines/columns/collections for content, and the small structural pieces (disclosure, boxes, labels, search, tokens). What matters most: navigation controls navigate and never act; keep top-level navigation visible and stable (never disable or hide tabs); persistently highlight the selection on the path to the detail view; show at most two levels in a sidebar and switch to a split view beyond that; text belongs in lists, images in collections.

### Sidebars
Source: [Sidebars](https://developer.apple.com/design/human-interface-guidelines/sidebars)

- **A sidebar needs a lot of vertical and horizontal space.** When space is limited, prefer a compact control like a tab bar; many apps can adopt a tab bar style that offers both (`sidebarAdaptable`).
- **Extend visually rich content beneath the sidebar.** In iOS, iPadOS and macOS sidebars float above content in the Liquid Glass layer; let content scroll horizontally under it or apply a *background extension effect* (`backgroundExtensionEffect()`), which mirrors adjacent content so it seems to stretch under the sidebar.
- **When possible, let people customize the contents of a sidebar.** Which areas appear and in what order.
- **Group hierarchy with disclosure controls if your app has a lot of content.** Keeps vertical space manageable.
- **Consider using familiar symbols to represent items.** Use SF Symbols; for custom icons, make a custom symbol rather than a bitmap.
- **Consider letting people hide the sidebar, using platform interactions they know.** iPadOS: built-in edge swipe; macOS: a show/hide button or Show Sidebar / Hide Sidebar commands in the View menu. "Avoid hiding the sidebar by default" so it stays discoverable.
- **In general, show no more than two levels of hierarchy in a sidebar.** Deeper data → split view with a content list between sidebar and detail.
- **If you include two levels, title each group with succinct, descriptive labels.** Omit unnecessary words.
- **Make sure any sidebar icon colors serve a clear purpose.** Icons default to the app accent color; in macOS people change the system accent color and expect *all* sidebar icons to follow it. Use fixed colors sparingly to clarify meaning or draw attention (Mail's yellow VIP icon).
- **With `sidebarAdaptable`, choose whether a sidebar or a tab bar shows at launch.** Both variants include a button to switch; the style adapts per platform and responds to rotation and window resizing. Sidebar-only: `NavigationSplitView` primary pane or `UISplitViewController`. [iOS/iPad]
- **Consider using a tab bar first.** It gives more space to content; its convertible sidebar appearance can expose less-used areas. [iOS/iPad]
- **If not using SwiftUI, apply the correct sidebar appearance.** `UICollectionLayoutListConfiguration.Appearance.sidebar`. [iOS/iPad]
- **Sidebar row height, text and glyph size follow its size: small, medium or large.** Settable in code, but people also change it via the sidebar icon size in General settings — respect it. [mac]
- **Consider automatically hiding and revealing the sidebar as the window resizes.** Mail collapses its sidebar when the viewer window shrinks. [mac]
- **Avoid putting critical information or actions at the bottom of a sidebar.** People often move windows so the bottom edge is offscreen. [mac]

### Tab bars
Source: [Tab bars](https://developer.apple.com/design/human-interface-guidelines/tab-bars)

- **Use a tab bar to support navigation, not to provide actions.** Controls acting on the current view go in a toolbar.
- **Keep the tab bar visible when people navigate to different sections.** Hiding it makes people forget where they are; exception: a modal view may cover it because it's temporary and self-contained.
- **Use the appropriate number of tabs.** Fewer tabs are easier to navigate; for complex structures consider a sidebar or a tab bar that adapts to one.
- **Avoid overflow tabs.** When space runs out the trailing tab becomes a More tab (iOS/iPadOS) listing the rest; hidden tabs are harder to notice and reach.
- **"Don't disable or hide tab bar buttons, even when their content is unavailable."** Toggling availability makes the UI feel unstable; if a section is empty, explain why.
- **Include tab labels.** Beneath or beside the icon; single words whenever possible.
- **Consider SF Symbols for tab icons.** They adapt to regular/compact: icon above label in compact, side by side in regular. "Prefer filled symbols or icons." Custom icon dimensions: Apple Design Resources.
- **Use a badge to indicate critical information.** Red oval with white text, a number or "!"; reserve for critical info so it keeps impact.
- **Avoid applying a similar color to tab labels and content-layer backgrounds.** Over colorful content, prefer a monochromatic tab bar or a clearly differentiated accent.
- **The tab bar floats above content at the bottom on a Liquid Glass background.** Content peeks through. [iOS]
- **With an attached accessory (e.g. Music MiniPlayer) you may minimize the tab bar on scroll-down and move the accessory inline.** Tapping a tab or scrolling to top exits the minimized state (`TabBarMinimizeBehavior`, `UITabBarController.MinimizeBehavior`). [iOS]
- **A tab bar can include a dedicated search tab at the trailing end.** See Search fields. [iOS]
- **The tab bar sits near the top of the screen, fixed or with a button that converts it to a sidebar.** `tabBarOnly` / `sidebarAdaptable`; sidebar without conversion → navigation split view. [iPad]
- **Prefer a tab bar for navigation; offer conversion to a sidebar for complex apps.** [iPad]
- **Let people customize the tab bar.** Add frequent, remove rare items (Music favorite playlist); keep the default list to five or fewer for continuity between compact and regular sizes (`TabViewCustomization`, `UITab.Placement`). [iPad]
- **macOS has no tab bar component.** Use a sidebar, tab view or segmented control. [mac]

### Tab views
Source: [Tab views](https://developer.apple.com/design/human-interface-guidelines/tab-views)

- **Use a tab view to present closely related areas of content.** It strongly signals enclosure; tabs should hold similar content. [mac]
- **Controls within a pane affect content only in that pane.** Panes are mutually exclusive and self-contained. [mac]
- **Label each tab to describe its pane.** Nouns or short noun phrases (verbs sometimes), title-style capitalization. [mac]
- **Avoid using a pop-up button to switch between tabs.** Tabs take one click and show all choices; a pop-up takes two and hides them. A pop-up is acceptable when there are too many panes for tabs. [mac]
- **"Avoid providing more than six tabs in a tab view."** Six or more → another design, e.g. view options in a pop-up button menu. [mac]
- **The tabbed control sits on the top edge of the content area and may be hidden for programmatic switching.** Hidden → content area can be borderless (solid or transparent), bezeled, or line-bordered. [mac]
- **Inset a tab view with a margin of window-body area on all sides.** Extending to the window edges is possible but unusual. [mac]
- **iOS/iPadOS have no tab view; use a segmented control for similar function.** [iOS/iPad]

### Split views
Source: [Split views](https://developer.apple.com/design/human-interface-guidelines/split-views)

- **Use a split view to show multiple hierarchy levels at once.** Primary selection shows content in secondary; optional tertiary pane. Rarely, panes supplement a main view (Keynote navigator, presenter notes, inspector around the canvas).
- **Persistently highlight the current selection in each pane that leads to the detail view.** Clarifies relationships, keeps people oriented.
- **Consider letting people drag and drop content between panes.**
- **Prefer a split view in a regular, not compact, environment.** iPhone portrait can't fit panes without wrapping/truncation. [iOS]
- **iPad split views have two (Mail) or three (Keynote) vertical panes.** [iPad]
- **Account for narrow, compact and intermediate window widths.** Windows resize fluidly; keep navigation between panes logical at every width (`NavigationSplitView`, `UISplitViewController`). [iPad]
- **Panes can be arranged vertically, horizontally or both, with draggable dividers.** `VSplitView` / `HSplitView`. [mac]
- **Set reasonable minimum and maximum pane sizes.** Keep the divider visible; a too-small pane makes the divider seem to vanish. [mac]
- **Consider letting people hide a pane.** E.g. hide navigator and notes to focus on editing. [mac]
- **Provide multiple ways to reveal hidden panes.** Toolbar button and menu command with keyboard shortcut. [mac]
- **"Prefer the thin divider style."** 1 pt wide; use thicker styles only when needed, e.g. both sides show table rows with strong linear elements (`NSSplitView.DividerStyle`). [mac]

### Lists and tables
Source: [Lists and tables](https://developer.apple.com/design/human-interface-guidelines/lists-and-tables)

- **Prefer displaying text in a list or table.** Rows make text easy to scan; items of widely varying size or many images → collection.
- **Let people edit a table when it makes sense.** People like reordering even if they can't add/remove. In iOS/iPadOS people must enter edit mode before selecting table items.
- **Provide appropriate feedback when people select an item.** Navigation tables persistently highlight the selected row to show the path; option lists highlight briefly then add a checkmark.
- **Keep item text succinct.** Minimizes truncation/wrapping; for long content list titles only and reveal content in a detail view.
- **Preserve readability of text that might be clipped.** In narrow/resizable tables a middle ellipsis keeps beginning and end distinguishable.
- **Use descriptive column headings in multicolumn tables.** Nouns/short noun phrases, title-style capitalization, no ending punctuation; single-column without heading → give context with a label or header.
- **Choose a table/list style that suits your data and platform.** iOS/iPadOS grouped style: headers, footers and extra space between groups; macOS bordered style: alternating row backgrounds for large tables (`ListStyle`).
- **Choose a row style that fits the information.** E.g. small leading image + brief label; use built-in row styles like `UIListContentConfiguration` for rows, headers, footers.
- **Use an info button (detail disclosure button) only to reveal more information about a row.** It doesn't navigate; to drill in use a disclosure indicator accessory (`UITableViewCell.AccessoryType.disclosureIndicator`). [iOS/iPad]
- **Avoid an index on a table whose rows have trailing controls like disclosure indicators.** Both live on the trailing side; people hit one while aiming for the other. (Index = vertical alphabet at the trailing side jumping to sections.) [iOS/iPad]
- **When it provides value, let people click a column heading to sort.** Clicking an already-sorted heading re-sorts in the opposite direction. [mac]
- **Let people resize columns.** [mac]
- **Consider alternating row colors in a multicolumn table.** Helps track values across wide rows. [mac]
- **Use an outline view, not a table, for hierarchical data.** [mac]

### Outline views
Source: [Outline views](https://developer.apple.com/design/human-interface-guidelines/outline-views)

- **Outline views suit text content and often sit on the leading side of a split view.** [mac]
- **Use a table instead of an outline view for non-hierarchical data.** [mac]
- **Expose hierarchy in the first column only.** Other columns show attributes (size, date). [mac]
- **Use descriptive column headings.** Nouns/short noun phrases, title case, no punctuation — "avoid adding a trailing colon"; always provide headings in multi-column outlines; single-column without heading needs context from a label. [mac]
- **Consider click-to-sort on column headings.** Ascending/descending; secondary-column sorting may happen behind the scenes; sorting the primary column sorts at each hierarchy level (Finder); re-click reverses. [mac]
- **Let people resize columns.** [mac]
- **Make expanding/collapsing easy.** Click a disclosure triangle expands only that container; Option-click expands all its descendants. [mac]
- **Retain people's expansion choices.** Restore the expansion state next time. [mac]
- **Consider alternating row colors in multi-column outline views.** [mac]
- **Let people edit data if it makes sense.** Single-click an editable cell edits it; double-click may differ (rename vs open a file); allow reorder/add/remove if useful. [mac]
- **Consider a centered ellipsis to truncate cell text instead of clipping.** [mac]
- **Consider a search field for lengthy outline views.** Usually in the toolbar. [mac]

### Column views
Source: [Column views](https://developer.apple.com/design/human-interface-guidelines/column-views)

- **Use a column view (browser) for deep hierarchies people traverse back and forth, when you don't need sorting.** Each column is one level; parents marked with a triangle; Finder's column view. iPad: use a split view instead. [mac]
- **Show the root level in the first column.** People scroll back to it to restart. [mac]
- **Show information about the selected item when it has no children.** Finder shows preview, creation/modification dates, type, size. [mac]
- **Let people resize columns.** Especially for long item names. [mac]

### Collections
Source: [Collections](https://developer.apple.com/design/human-interface-guidelines/collections)

- **Use the standard row or grid layout whenever possible.** Avoid custom layouts that confuse or draw attention to themselves.
- **Consider a table instead of a collection for text.**
- **Make it easy to choose an item.** Adequate padding around images keeps focus/hover effects visible and prevents overlap.
- **Add custom interactions when necessary.** Defaults: tap to select, touch and hold to edit, swipe to scroll.
- **Consider animations for insert, delete and reorder feedback.** Standard animations exist; custom allowed.
- **Use caution with dynamic layout changes.** Make changes easy to track; avoid changing layout while people interact unless they explicitly asked. [iOS/iPad]

### Disclosure controls
Source: [Disclosure controls](https://developer.apple.com/design/human-interface-guidelines/disclosure-controls)

- **Use a disclosure control to hide details until they're relevant.** Most-used controls at the top, always visible; advanced functionality hidden by default.
- **Disclosure triangle: points inward from the leading edge when collapsed, down when expanded.** Click/tap toggles; the view resizes to fit (`NSButton.BezelStyle.disclosure`).
- **Provide a descriptive label with a disclosure triangle.** Say what's disclosed, e.g. "Advanced Options."
- **Disclosure button: points down when hidden, up when visible.** Shows functionality tied to a specific control (Save sheet expander next to Save As) (`NSButton.BezelStyle.pushDisclosure`).
- **Place a disclosure button near the content it shows and hides.**
- **"Use no more than one disclosure button in a single view."**
- **iOS/iPadOS: use SwiftUI `DisclosureGroup`.** [iOS/iPad]

### Boxes
Source: [Boxes](https://developer.apple.com/design/human-interface-guidelines/boxes)

- **Keep a box relatively small compared with its containing view.** Near window size it stops communicating separation and crowds content.
- **Use padding and alignment, not nested boxes, for subgroups.** Nested borders feel busy and constrained.
- **Provide a succinct introductory title if it clarifies the contents.** Also helps VoiceOver users predict contents.
- **Title: a brief phrase, sentence-style capitalization, no ending punctuation** — except in a settings pane, where you append a colon.
- **Boxes use the secondary and tertiary background colors by default.** [iOS/iPad]
- **The box title appears above the box by default.** [mac]

### Labels
Source: [Labels](https://developer.apple.com/design/human-interface-guidelines/labels)

- **Use a label for small amounts of text people don't need to edit.** Editable short text → text field; large text → text view.
- **Prefer system fonts.** Labels support Dynamic Type by default; custom styles must stay legible.
- **Use the system label colors to communicate relative importance.** See table.
- **Make useful label text selectable.** Error messages, locations, IP addresses — let people copy them.
- **Uneditable text in AppKit is an `NSTextField` with `isEditable` false.** [mac]

#### Specs
| Color | Use | iOS/iPadOS | macOS |
|---|---|---|---|
| Label | Primary information | `label` | `labelColor` |
| Secondary label | Subheading, supplemental text | `secondaryLabel` | `secondaryLabelColor` |
| Tertiary label | Unavailable item or behavior | `tertiaryLabel` | `tertiaryLabelColor` |
| Quaternary label | Watermark text | `quaternaryLabel` | `quaternaryLabelColor` |

### Lockups
Source: [Lockups](https://developer.apple.com/design/human-interface-guidelines/lockups)

- **Lockups are tvOS-only (not supported in iOS, iPadOS or macOS).** Out of scope; the transferable rules: leave room around elements that grow on focus/hover, and keep sizes consistent within a row or group.

### Path controls
Source: [Path controls](https://developer.apple.com/design/human-interface-guidelines/path-controls)

- **Two styles: standard and pop-up.** Standard: linear root disk → parents → item, each icon + name, middle names hidden when too long; pop-up: shows selected item, click opens a menu of the path. [mac]
- **If editable, accept drops; the pop-up style adds a Choose command.** [mac]
- **Use a path control in the window body, not the window frame.** Not for toolbars or status bars; Finder's path bar is at the bottom of the window body. [mac]

### Status bars
Source: [Status bars](https://developer.apple.com/design/human-interface-guidelines/status-bars)

- **Obscure content under the status bar.** Its background is transparent; keep it readable and don't imply content behind it is interactive. Prefer a scroll edge effect to blur behind it (`ScrollEdgeEffectStyle`, `UIScrollEdgeEffect`). [iOS/iPad]
- **Consider temporarily hiding it for full-screen media.** Photos hides it while browsing. [iOS/iPad]
- **Avoid permanently hiding the status bar.** Let a simple, discoverable gesture (single tap in Photos) bring it back. [iOS/iPad]

### Search fields
Source: [Search fields](https://developer.apple.com/design/human-interface-guidelines/search-fields)

- **A search field shows a Search icon, a Clear button and placeholder text.** May use a scope bar and tokens.
- **Use placeholder text to say what people can search.** Reinforces scope and content type.
- **If possible, start searching immediately as people type.** Continuously refined results feel responsive.
- **Consider showing suggested search terms.** Recent searches before typing, predictive suggestions while typing.
- **Simplify search results.** Most relevant first; consider categorizing.
- **Consider letting people filter results.** E.g. a scope bar in the results area.
- **Use a scope bar to filter among clearly defined categories.** Broad → narrow (Mail: all mailboxes → current).
- **Default to a broader scope and let people refine.**
- **Use tokens to filter by common terms or items.** A token is a selectable, editable unit (contact in Mail, photos in Messages); macOS equivalent: token fields.
- **Pair tokens with search suggestions.** People don't know which tokens exist.
- **Three entry points: a tab in the tab bar, a toolbar (bottom or top), or inline with content.** [iOS]
- **Search tab styles: standard (navigates to a landing page with a field at top) or button appearance (separate button, focuses the field and shows the keyboard immediately).** [iOS]
- **Choose the standard tab style to provide suggestions, promote discovery and exploration.** Apple TV shows genres before search. [iOS]
- **Choose the button appearance to help people quickly find what they need.** Transient; returns people to their previous tab on exit. [iOS]
- **In a bottom toolbar, search is an expanded field or a button that animates into a field above the keyboard; in a top toolbar (navigation bar) it's a button that animates into a field above the keyboard or at top.** [iOS]
- **"Place search at the bottom if there's room."** Add to an existing toolbar or a toolbar of its own (Settings alone; Mail, Notes alongside controls). [iOS]
- **Place search at the top when content at the bottom must not be covered, or there's no bottom toolbar.** Wallet's pass stack. [iOS]
- **Use an inline search field when sitting next to the content it searches strengthens that relationship.** Useful with multiple search fields or location-dependent scope (Music library filter). [iOS]
- **Position an inline field at the top above its list; consider pinning it to the top toolbar on scroll.** [iOS]
- **Keep search consistent between iPad and Mac.** [iPad/mac]
- **Put a search field at the trailing side of the toolbar for many common uses.** Split-view apps searching across columns (Mail, Notes, Voice Memos) or filtering the detail view (Freeform). [iPad/mac]
- **Include search at the top of the sidebar when it filters the sidebar.** Settings exposes deep sections. [iPad/mac]
- **Include search as an item in the sidebar or tab bar for a dedicated discovery area.** Music, TV. [iPad/mac]
- **In a dedicated search area, consider focusing the field immediately on arrival.** Exception: iPad with only a virtual keyboard — leave it unfocused so the keyboard doesn't cover the view. [iPad/mac]
- **Account for window resizing.** Search resizes fluidly; in compact iPad widths put it where contextually useful (Notes/Mail: above the content list column). [iPad/mac]

### Token fields
Source: [Token fields](https://developer.apple.com/design/human-interface-guidelines/token-fields)

- **A token field converts text into selectable, draggable tokens, optionally with suggestions.** Mail address fields: reorder or move tokens between fields. [mac]
- **Add value with a context menu on tokens.** Edit, mark VIP, show contact card. [mac]
- **Consider additional ways to convert text into tokens.** Default trigger is typing a comma; add e.g. Return. [mac]
- **Consider customizing the delay before suggested tokens appear.** Default is immediate, which can distract while typing. [mac]

#### Gaps
- The current HIG Lists and tables page contains no guidance on swipe actions, iOS edit-mode controls (delete/reorder affordances) or section header metrics; none of the assigned pages cover them.

## 12. Controls and forms

How people give an app information: typed text, choices from lists, ranges, increments and on/off states. What matters most: prefer choosing over typing and pull data from the system; size fields to the expected input and validate at the right moment; pick the toggle form by platform (iOS switches only in list rows, elsewhere a toggling button; macOS checkbox for single settings and hierarchies, radio buttons for 2–5 exclusive options, switch only for emphasized groups); cap segmented controls at ~5 segments on iPhone, 5–7 when wide.

### Entering data
Source: [Entering data](https://developer.apple.com/design/human-interface-guidelines/entering-data)

- **Pre-gather as much information as possible and support all available input methods.**
- **Get information from the system whenever possible.** Don't ask for what settings or a permission (location, calendar) can supply.
- **Be clear about the data you need.** A prompt in the field ("username@company.com") or an introductory label ("Email"); prefill reasonable defaults to cut decisions.
- **Use a secure text-entry field when appropriate.** Obscures each character, typically as a small filled circle (`SecureField`).
- **"Never prepopulate a password field."** Ask for it, or use biometric/keychain authentication.
- **When possible, offer choices instead of requiring text entry.** Pickers, menus and other selection components beat typing even with a keyboard.
- **Let people provide data by drag and drop or paste.**
- **Dynamically validate field values.** Verify as soon as entered and give immediate feedback; use a number formatter for numeric data (decimal places, percent, currency).
- **Make clear that required data must be provided before proceeding.** E.g. enable Next/Continue only once required data is entered.
- **Consider an expansion tooltip to show the full clipped/truncated text in a field.** Appears when the pointer rests on the field; also applies to iOS/iPadOS apps running on Mac. [mac]

### Text fields
Source: [Text fields](https://developer.apple.com/design/human-interface-guidelines/text-fields)

- **Use a text field for a small amount of information, such as a name or email.** Larger text → text view.
- **Show a hint (placeholder) to communicate purpose.** E.g. "Email", "Password"; because it vanishes on typing, also add a separate label.
- **Use secure text fields to hide private data.** Always for passwords and other sensitive data.
- **Match the field's size to the anticipated quantity of text.** Size signals how much to enter.
- **Evenly space multiple text fields.** Enough space to pair each field with its label; stack vertically when possible; consistent widths per group (first/last name one width, address/city another).
- **Ensure tabbing between fields flows as expected.** Logical focus order; the system usually handles it.
- **Validate fields when it makes sense, at the right time.** Email: validate when people move to another field; user name or password creation: validate *before* they leave the field.
- **Use a number formatter for numeric data.** Accepts only numbers; formats decimals, percent, currency — never assume presentation, it varies by locale.
- **Adjust line breaks to the field's needs.** Default clips; alternatives: wrap at character or word, or truncate with an ellipsis at beginning, middle or end.
- **Consider an expansion tooltip for clipped or truncated text.** Appears on pointer hover.
- **Show the appropriate keyboard type.** Numbers, URLs, etc. [iOS/iPad]
- **Display a Clear button at the trailing end.** Saves repeated Delete taps. [iOS/iPad]
- **Use images and buttons for clarity and function.** Leading end indicates purpose; trailing end offers extra features (e.g. system Bookmarks button). [iOS/iPad]
- **Consider a combo box to pair text input with a list of choices.** [mac]

### Combo boxes
Source: [Combo boxes](https://developer.apple.com/design/human-interface-guidelines/combo-boxes)

- **A combo box = text field + pull-down button; custom entries are not added to the list.** [mac]
- **Populate the field with a meaningful default value from the list.** It needn't be the first item. [mac]
- **Use an introductory label: title-style capitalization, ending with a colon.** [mac]
- **Provide relevant choices.** The most likely values, plus custom entry. [mac]
- **Make sure list items aren't wider than the text field.** Otherwise they truncate. [mac]

### Pickers
Source: [Pickers](https://developer.apple.com/design/human-interface-guidelines/pickers)

- **Values and their order depend on device language/location.**
- **Use a picker for medium-to-long lists.** Short list → pull-down button (a picker is too heavy); very large set → list or table (adjustable height, index).
- **Use predictable, logically ordered values.** Most values are hidden; e.g. alphabetized countries.
- **Avoid switching views to show a picker.** Show it in context, below or near the field; typically at the bottom of a window or in a popover.
- **Consider less granularity for minutes.** Default 60 values (0–59); any interval that divides 60 evenly, e.g. 0, 15, 30, 45.
- **Use a compact date picker when space is constrained.** A button showing the value in the accent color; tap opens a modal calendar editor and time picker; multiple edits, tap outside to confirm. [iOS/iPad]
- **Choose textual or graphical date picker style.** Textual: limited space, specific date/time entry; graphical: browsing days, selecting ranges, or a clock face (`NSDatePicker`). [mac]

#### Specs
| iOS/iPadOS date picker | Behavior |
|---|---|
| Compact style | Button → modal with editable date/time |
| Inline style | Time only: button showing wheels; date+time: inline calendar |
| Wheels style | Scrolling wheels, also accepts built-in/external keyboard entry |
| Automatic style | System chooses by platform and mode |
| Date mode | Months, days, years |
| Time mode | Hours, minutes, optional AM/PM |
| Date and time mode | Dates, hours, minutes, optional AM/PM |
| Countdown timer mode | Hours and minutes, max 23 h 59 min; not in inline or compact |

### Segmented controls
Source: [Segmented controls](https://developer.apple.com/design/human-interface-guidelines/segmented-controls)

- **Segments are usually equal width and hold text or images, optionally with labels beneath.** Single choice everywhere; macOS also allows multiple choice (Keynote font attributes) or momentary action segments (Mail Reply/Reply All/Forward; `isMomentary`, `NSSegmentedControl.SwitchTracking.momentary`).
- **Use a segmented control for closely related choices affecting an object, state or view.** E.g. inspector attributes, toolbar view actions.
- **Consider it when grouping functions or clearly showing selection state matters.** It keeps its grouping at any size or location.
- **Keep control types consistent within one control.** No actions in a selection control, no selection state in an action control.
- **Limit the number of segments.** "No more than about five to seven segments in a wide interface and no more than about five segments on iPhone."
- **Keep segment size consistent.** Equal widths; consistent icon and title widths.
- **Prefer text or images — not a mix — in one control.**
- **Use content of similar size in each segment.**
- **Use nouns or noun phrases, title-style capitalization.** A text-labelled control needs no introductory text.
- **Consider a segmented control to switch between closely related subviews.** Calendar New Event: event vs reminder; separate app sections → tab bar. [iOS/iPad]
- **Consider introductory text to clarify purpose; with symbols/icons, consider a label under each segment; if the app has tooltips, give each segment one.** [mac]
- **Use a tab view in the main window area for view switching instead of a segmented control.** Segmented controls switch views in toolbars or inspector panes. [mac]
- **Consider supporting spring loading.** With a Magic Trackpad, drag items over a segment and force click to activate it without dropping; dragging can continue. [mac]

### Sliders
Source: [Sliders](https://developer.apple.com/design/human-interface-guidelines/sliders)

- **The track between minimum and thumb fills with color; optional min/max icons illustrate meaning.**
- **Customize appearance only if it adds value.** Track color, thumb image/tint, end icons (small vs large image icon for an image-size slider).
- **Use familiar directions.** Horizontal: min leading, max trailing; vertical: min bottom, max top (0% leading → 100% trailing).
- **Consider supplementing a slider with a text field and stepper.** Exact values and whole-step increments, especially for wide ranges.
- **"Don't use a slider to adjust audio volume."** Use a volume view (level slider + output-device control). [iOS/iPad]
- **Sliders can have tick marks.** Linear: narrow lozenge thumb, filled track; circular: small circle thumb, ticks as evenly spaced dots around the circumference. [mac]
- **Consider live feedback as the value changes.** Dock Size slider rescales icons live. [mac]
- **Choose the style that matches expectations.** Horizontal for fixed start/end (opacity 0–100%); circular for repeating/continuous values (rotation 0–360°, spins: 4 spins = 1440°). [mac]
- **Consider a label to introduce a slider: sentence-style capitalization, ending with a colon.** [mac]
- **Use tick marks to increase clarity and accuracy.** [mac]
- **Consider labelling tick marks.** Numbers or words; usually only min and max; periodic labels for nonlinear scales (Energy Saver); add a tooltip showing the thumb's value on hover. [mac]

### Steppers
Source: [Steppers](https://developer.apple.com/design/human-interface-guidelines/steppers)

- **A stepper sits next to a field showing its value; it shows none itself.**
- **Make the value a stepper affects obvious.**
- **Pair a stepper with a text field when large changes are likely.** E.g. print copies.
- **For large ranges, consider Shift-click to change the value faster.** E.g. 10× the default increment. [mac]

### Toggles
Source: [Toggles](https://developer.apple.com/design/human-interface-guidelines/toggles)

- **Use a toggle to choose between two opposing values affecting content or view state.** Other actions (choosing from a list) → e.g. a pop-up button. Buttons that toggle (state-dependent appearance) are also supported (`ToggleStyle`).
- **Clearly identify what the toggle affects.** Context usually suffices; macOS often adds a label; a toggling button uses an icon and changes appearance (typically background) by state.
- **Make state differences obvious.** Add/remove fill, show/hide background shape, change inner detail (checkmark, dot); never rely on color alone.
- **"Use the switch toggle style only in a list row."** No label needed; the row provides context. [iOS/iPad]
- **Change a switch's default green only if necessary.** The accent color is fine if it contrasts enough with the off appearance. [iOS/iPad]
- **Outside a list, use a button that behaves like a toggle, not a switch.** Phone's filter button gains a blue highlight when active. [iOS/iPad]
- **Avoid a label explaining a toggle button's purpose.** Icon plus alternate backgrounds suffice (`changesSelectionAsPrimaryAction`). [iOS/iPad]
- **macOS offers switch, checkbox and radio buttons.** [mac]
- **Use switches, checkboxes and radio buttons in the window body, not the window frame.** Avoid them in toolbars and status bars. [mac]
- **Prefer a switch for settings you want to emphasize.** More visual weight; suits turning a group of settings on/off. [mac]
- **Within a grouped form, consider a mini switch for a single-row setting.** Its height matches buttons and controls, keeping rows consistent; hierarchy: regular switch for primary, mini switches for subordinates (`GroupedFormStyle`, `ControlSize`). [mac]
- **In general, don't replace a checkbox with a switch.** Keep existing checkboxes. [mac]
- **Checkbox: small square; empty = off, checkmark = on, dash = mixed; title on the trailing side (may be untitled in an editable checklist).** [mac]
- **Use checkboxes instead of switches for a hierarchy of settings.** Align along the leading edge and indent to show dependencies. [mac]
- **Consider radio buttons for more than two mutually exclusive options.** [mac]
- **Introduce an unclear checkbox group with a label whose baseline aligns with the first checkbox.** [mac]
- **Accurately reflect checkbox state.** A parent checkbox shows mixed when subordinates differ (all styles vs bold/italic/underline; `allowsMixedState`). [mac]
- **Radio button: small circle + label, typically in groups of two to five; filled = selected, empty = not.** Mixed (dash) is rarely useful — use a checkbox for mixed. [mac]
- **Prefer radio buttons for mutually exclusive options; checkboxes for multiple choice.** [mac]
- **Avoid too many radio buttons.** More than about five options → a pop-up button. [mac]
- **For a single on/off setting, prefer a checkbox.** Rarely, when a checkbox can't express both states, use a pair of labelled radio buttons. [mac]
- **Use consistent spacing for horizontal radio buttons.** Measure the longest label and use that width for all. [mac]

### Color wells
Source: [Color wells](https://developer.apple.com/design/human-interface-guidelines/color-wells)

- **Consider the system color picker for a familiar experience.** Consistent, saves color sets across apps, familiar across iOS, iPadOS and macOS.
- **On click a color well highlights to confirm it's active, opens the picker, then shows the chosen color.** [mac]
- **Color wells support drag and drop between wells and from the picker.** [mac]

### Image wells
Source: [Image wells](https://developer.apple.com/design/human-interface-guidelines/image-wells)

- **An image well is an editable image view: select to copy, paste or delete; drag in a new image without selecting first.** [mac]
- **Revert to a default image when necessary.** If an image is required, show the default after clearing. [mac]
- **If it supports copy/paste, make the standard Edit menu items and shortcuts available.** [mac]

### Digit entry views
Source: [Digit entry views](https://developer.apple.com/design/human-interface-guidelines/digit-entry-views)

- **Digit entry views are tvOS-only (not supported in iOS, iPadOS or macOS).** Out of scope; transferable rules: use secure (asterisk) entry for sensitive digits, and state why digits are needed with a title and prompt.

## 13. Status and data display

How an app reports work in progress and presents values, data, text, images and web content. What matters most: prefer determinate progress, keep it accurate and moving, and never morph a spinner into a bar; on macOS use an unlabelled spinner for background work or tight spaces; keep charts simple with the data most prominent, summarize the main message in text, never rely on color alone, and make every chart accessible; make useful text selectable; don't build a browser out of a web view.

### Progress indicators
Source: [Progress indicators](https://developer.apple.com/design/human-interface-guidelines/progress-indicators)

- **Progress indicators are transient: shown only while an operation runs.** Determinate (known duration, e.g. file conversion) or indeterminate/activity indicator (loading, syncing). Progress bars fill leading → trailing; circular indicators fill clockwise; every platform has the spinning circle, macOS also an indeterminate bar (`ProgressView`).
- **When possible, use a determinate progress indicator.** Lets people decide to wait, do something else, retry later or abandon.
- **Be as accurate as possible; even out the pace.** "Showing 90 percent completion in five seconds and the last 10 percent in 5 minutes" feels stalled or deceptive.
- **Keep progress indicators moving.** A stationary indicator reads as frozen; if a process stalls, explain the problem and what to do.
- **When possible, switch a progress bar from indeterminate to determinate** once the duration becomes known.
- **"Don't switch from the circular style to the bar style."** Different shapes and sizes; the transition disrupts the interface.
- **If helpful, display an accurate, succinct description.** Avoid vague terms like *loading* or *authenticating*.
- **Display progress in a consistent location.** Within and across apps and platforms.
- **When feasible, let people halt processing.** Cancel if interrupting is harmless; add Pause alongside Cancel if stopping loses work (e.g. a partial download).
- **Tell people when halting has a negative consequence.** An alert offering to confirm cancellation or resume.
- **Refresh control: a hidden activity indicator revealed by dragging down a view (typically a table) to reload now.** Mail Inbox (`UIRefreshControl`). [iOS/iPad]
- **Perform automatic content updates too.** Don't make people trigger every refresh. [iOS/iPad]
- **Give a refresh control a short title only if it adds value.** Never explain how to refresh; give useful info, e.g. Podcasts' last-update time. [iOS/iPad]
- **Indeterminate indicators can be a bar or circular.** [mac]
- **Prefer a spinner for background operations or constrained space.** Small, unobtrusive: server fetches, inside a text field, next to a button. [mac]
- **Avoid labelling a spinner.** People initiated the process, so a label is usually redundant. [mac]

### Gauges and level indicators
Source: [Gauges](https://developer.apple.com/design/human-interface-guidelines/gauges)

- **A gauge maps a value onto a circular or linear path.** Standard style shows an indicator at the value; capacity style fills up to it; the *accessory* variant echoes watch complications and suits iOS Lock Screen widgets.
- **Write succinct labels for the current value and both endpoints.** Not every style shows all labels, but VoiceOver reads the visible ones.
- **Consider a gradient fill to communicate purpose.** E.g. red → blue for hot → cold.
- **macOS also has level indicators: capacity, rating or (rarely) relevance styles.** [mac]
- **Capacity continuous: translucent horizontal track filled by a solid bar; discrete: equal rectangular segments, one per unit of capacity, filled completely — never partially.** [mac]
- **Consider the continuous style for large ranges.** Discrete segments become too small. [mac]
- **Consider changing the fill color at significant levels.** Default green; change the whole fill at e.g. very low/very high/past middle, or use the tiered state to show several colors in one indicator. [mac]
- **Relevance style: a shaded horizontal bar, e.g. in sorted search results.** Rarely used. [mac]

### Rating indicators
Source: [Rating indicators](https://developer.apple.com/design/human-interface-guidelines/rating-indicators)

- **A rating indicator shows a row of symbols (stars by default), rounded to whole symbols, at fixed spacing that never stretches or shrinks to fit width.** `NSLevelIndicator.Style.rating`. [mac]
- **Make it easy to change rankings inline in a list, without a separate editing screen.** [mac]
- **If you replace the star with a custom symbol, make its purpose clear.** [mac]

### Charts
Source: [Charts](https://developer.apple.com/design/human-interface-guidelines/charts)

- **Anatomy: marks plotted in a plot area via scales; axes with ticks and grid lines; labels, accessibility labels, titles, subtitles, annotations; a legend for non-positional properties like color or shape.**
- **Choose a mark type for the information you want to communicate.** Bar: compare categories, parts of a whole, or sums over time (daily steps); line: change over time and trends via slope; point: relationships between two properties, outliers and clusters.
- **Consider combining mark types when it adds clarity.** Points on a line show trend plus individual values.
- **Use a fixed or dynamic axis range depending on meaning.** Fixed when bounds matter (battery 0–100%); dynamic when values vary widely and marks should fill the plot (Health Steps).
- **Define the lower bound by mark type and use.** Bars: zero baseline to compare heights; zero can hide meaningful differences elsewhere (heart rate).
- **Prefer familiar tick/grid-line sequences.** 0, 5, 10 — not 1, 6, 11.
- **Tailor grid-line and label density and weight to the use case.** Too many overwhelm, too few hinder estimation; interactive charts can use fewer lines and lighter labels.
- **Write descriptions that explain what a chart does before people view it.** Vital for VoiceOver users and some cognitive disabilities.
- **Summarize the chart's main message.** Weather's title/subtitle describe next-hour precipitation.
- **Establish a consistent visual hierarchy: data most prominent**, descriptions and axes supporting without competing.
- **In compact environments, maximize plot-area width.** Shorten vertical-axis labels; move units to the title; put long axis labels inside the plot when unobscuring.
- **Make every chart accessible.** VoiceOver accessibility labels plus Audio Graphs (tones for values and trend, plus text summaries).
- **Let people interact with data when it makes sense, but never require interaction to reveal critical information.** Stocks shows the line for a chosen period (1 day, 3 months, 5 years); drag a vertical indicator for details.
- **Make interaction easy for everyone.** If marks are too small to target, expand the hit target to the whole plot area and let people scrub.
- **Make interactive charts navigable via keyboard (incl. Full Keyboard Access) and Switch Control.** Define a logical path (e.g. along the X axis) with accessibility APIs (`accessibilityRespondsToUserInteraction(_:)`), or move focus among subsets for large datasets.
- **Help people notice important changes.** Animate mark/axis changes, but also announce them for VoiceOver and Reduce Motion users (`UIAccessibility.Notification`, `NSAccessibility.Notification`).
- **Align a chart with surrounding elements.** Align leading edges; put vertical grid-line labels on their trailing side; consider moving the Y axis to the trailing side so tick labels don't protrude; anchor orphan labels to a grid line with a tick.
- **Avoid relying solely on color.** Add shapes or patterns (Health uses two point shapes for blood-pressure components).
- **Add visual separation between contiguous color areas.** Separators between stacked bar segments.
- **Consider Audio Graphs for VoiceOver users.** Swift Charts provides defaults; supply a title and summary. Without Audio Graphs, give an overview: chart type, what each axis represents, axis bounds.
- **A chart usually needs accessibility labels per important or interactive element (or group).** A tiny preview chart in a button may use a single high-level label.
- **Write accessibility labels that support the chart's purpose.** Maps summarizes elevation over route portions; Health labels every Steps bar.
- **Prioritize clarity and comprehensiveness in labels.** Give context (date, location) before details; don't repeat axis names provided elsewhere.
- **Avoid subjective terms** (rapidly, gradually, almost) — use actual values.
- **Avoid ambiguous formats and abbreviations.** "June 6" not "6/6"; "60 minutes"/"60 meters" not "60m".
- **Describe what details represent, not what they look like.** Name the series, not its color.
- **Refer to axes consistently.** E.g. always X first.
- **Hide visible axis and tick text labels from assistive technologies.** VoiceOver gets values from accessibility labels and Audio Graphs.

### Charting data
Source: [Charting data](https://developer.apple.com/design/human-interface-guidelines/charting-data)

- **Not all data needs a chart.** If you aren't conveying information about it, use a scrollable, searchable, sortable list or table.
- **Use a chart to highlight important information about a dataset.** Charts draw attention; say clearly what people can learn.
- **Keep a chart simple; let people choose more detail.** Reveal levels of detail or subsets progressively; offer versions with increasing functionality to teach interaction.
- **Make every chart accessible.** Accessibility labels for values and components, and accessibility elements for interaction.
- **Prefer common chart types.** Bar and line charts are already familiar.
- **For novel charts, teach interpretation.** Activity animates each ring individually to map it to move, exercise, stand.
- **Examine data at macro, mid and individual levels for details to display.** Totals/averages, useful subsets, specific values.
- **Add descriptive text.** Titles, subtitles, annotations and a headline summary ("Chance of light rain in the next hour" above 24 hourly forecasts); a summary doesn't replace accessibility labels.
- **Match chart size to functionality, topic and detail.** Large enough for readable details and interaction; small for glanceable info or previews of a larger version.
- **Prefer consistency across charts; deviate only to highlight differences.**
- **Maintain continuity among charts of the same data.** Same type, colors, annotations, layouts and text (Health Trends small chart → expanded chart).

### Text views
Source: [Text views](https://developer.apple.com/design/human-interface-guidelines/text-views)

- **Text views show multiline, styled, optionally editable text of any height, scrolling when needed; default leading-aligned in the system label color.** Editable text views raise the keyboard on selection in iOS/iPadOS.
- **Use a text view for long, editable or specially formatted text.** Small amounts → label or text field.
- **Keep text legible.** Adopt Dynamic Type and test with accessibility options such as Bold Text.
- **Make useful text selectable.** Error messages, serial numbers, IP addresses.
- **Show the appropriate keyboard type.** [iOS/iPad]

### Image views
Source: [Image views](https://developer.apple.com/design/human-interface-guidelines/image-views)

- **An image view shows one image or an animated sequence, on a transparent or opaque background; stretch, scale, fit or pin; typically non-interactive.**
- **Use an image view when the purpose is simply to display an image.** For an interactive image, configure a system button with the image instead of adding button behavior.
- **For icons, use a symbol or interface icon instead of an image view.** SF Symbols (vector, multi-color/opacity) or template icons can adopt people's accent colors.
- **Image views accept PNG, JPEG, PDF and other rich formats.**
- **Take care overlaying text on images.** Ensure contrast; consider a text shadow or background layer.
- **Use a consistent size for all images in an animated sequence.** Prescale to the view to avoid system scaling; same size and shape performs best.
- **For an editable image view, use an image well.** Copy, paste, drag, Delete to clear. [mac]
- **For a clickable image, use an image button, not an image view.** [mac]

### Web views
Source: [Web views](https://developer.apple.com/design/human-interface-guidelines/web-views)

- **Support forward and back navigation when appropriate.** Not on by default; if people will visit multiple pages, enable it and provide controls (`WKWebView`).
- **Avoid using a web view to build a web browser.** Brief in-context web access is fine; replicating Safari is "unnecessary and discouraged."

## 14. Patterns

Recurring interaction patterns that cut across components: telling people what happened, getting them started, interrupting them (modality, permissions, ratings, notifications), letting them reverse and move things, and managing documents, windows and settings. What matters most: match the level of interruption to the importance of the information; never make people wait or commit before they've seen value (launch instantly, delay sign-in, ask permission at point of use); make everything reversible and auto-saved; use system mechanisms (Edit menu undo, Cmd-, settings, system full screen, system prompts and panels) instead of custom ones.

### Feedback
Source: [Feedback](https://developer.apple.com/design/human-interface-guidelines/feedback)

- **Match the significance of information to how it's delivered.** Status works best passive (viewable when wanted); a possible-data-loss warning must interrupt.
- **Make sure all feedback is accessible.** Combine color, text, sound and haptics so it reaches people with the device silenced, looking away, or using VoiceOver.
- **Consider integrating status feedback into your interface.** Put it near the items it describes; e.g. iOS Mail shows last-update time and unread count in the mailbox toolbar — unobtrusive, checkable on demand.
- **Use alerts to deliver critical — and ideally actionable — information.** Alerts disrupt context by design; overuse or trivial content drains their impact.
- **Warn people when they initiate a task that can cause data loss that's unexpected and irreversible.** Don't warn when loss is the expected result — Finder doesn't confirm every Move to Trash.
- **When it makes sense, confirm that a significant action or task has completed.** Reserve for sufficiently important tasks (e.g. a payment); people expect success and mainly need to know about failure.
- **Show people when a command can't be carried out and help them understand why.** E.g. Maps explains it can't route to and from the same location.

### Loading
Source: [Loading](https://developer.apple.com/design/human-interface-guidelines/loading)

- **"The best content-loading experience finishes before people become aware of it."**
- **Show something as soon as possible.** A blank wait reads as a bug; show placeholder text, graphics or animations and replace them as content arrives.
- **Let people do other things while they wait for content to load.** Load in the background so other actions stay available.
- **If loading takes an unavoidably long time, give people something interesting to view.** Tips, hints, new-feature intros; estimate remaining time accurately so placeholder content neither runs short nor has to repeat.
- **Improve installation and launch time by downloading large assets in the background.** Background Assets framework: schedule right after install, during updates, or other nondisruptive times.
- **Clearly communicate that content is loading and how long it might take.** For anything over "a moment or two" use system progress indicators: *determinate* when duration is known, *indeterminate* when not.
- **For games, consider a custom loading view.** Standard indicators can feel out of place in a game.

### Launching
Source: [Launching](https://developer.apple.com/design/human-interface-guidelines/launching)

- **Launch instantly.** People "sometimes … don't want to wait more than a couple of seconds." Launch ends when the first screen is ready; onboarding (if any) comes after.
- **If the platform requires it, provide a launch screen.** iOS/iPadOS show it the instant the app starts and swap in the first screen; macOS doesn't use launch screens. [iOS/iPad]
- **If you need a splash screen, show it at the beginning of onboarding.** A splash screen is a branding graphic — not the launch screen; with no onboarding, show it right after launch completes.
- **Restore the previous state when your app restarts.** Restore granular detail: scroll position, windows in the same state and location people left them.
- **Downplay the launch experience.** A launch screen isn't onboarding, a splash screen, or "an opportunity for artistic expression"; its only job is to make launch feel fast. [iOS/iPad]
- **Design a launch screen that's nearly identical to the first screen.** Differences cause a flash at handoff; if the app first shows a solid color, the launch screen is only that color; match current orientation and appearance (light/dark). [iOS/iPad]
- **Avoid text on the launch screen, even if the first screen has text.** It's static and won't be localized. [iOS/iPad]
- **Don't advertise.** No splash-like or About-like screen, no logos/branding unless they're a fixed part of the first screen. [iOS/iPad]
- **Launch in the appropriate orientation.** Support both → launch in the device's current orientation; single-orientation → launch in it and let people rotate; landscape-only must work whether rotated left or right. [iOS/iPad]

### Onboarding
Source: [Onboarding](https://developer.apple.com/design/human-interface-guidelines/onboarding)

- **Design onboarding that's "fast, fun, and optional,"** and only if people can't understand the app simply by using it; it happens after launch, not as part of it.
- **Teach through interactivity.** Let people safely try the action/feature rather than read instructions.
- **Consider a collection of context-specific tips instead of a single onboarding flow.** One action at a time; show instructions near the interface area they refer to (TipKit).
- **If you need a prerequisite flow, make it brief and enjoyable, without much to memorize.** Teaching too much overwhelms and isn't retained.
- **If you offer a separate tutorial, consider making it optional.** If skipped, don't show it again on later launches, but keep it findable (help, account or settings area).
- **Keep onboarding focused on your experience** — not on how to use the system or device.
- **Briefly display a splash screen if necessary** — just long enough to absorb at a glance.
- **Don't let large downloads hinder onboarding.** Ship enough media in the package so people can start immediately.
- **Avoid displaying licensing details in onboarding.** Let the App Store show agreements; if required, integrate without disrupting.
- **Postpone nonessential setup or customization.** Provide reasonable defaults so most people can start right away.
- **If the app needs private data to function at all, consider putting the permission request in onboarding** so you can explain why and the benefit; otherwise request when people first use the dependent feature.
- **Prefer letting people experience the app before prompting for ratings or purchases.**

### Modality
Source: [Modality](https://developer.apple.com/design/human-interface-guidelines/modality)

- **Modality = a separate mode that blocks the parent view and needs an explicit action to dismiss.** Uses: critical info, confirming/modifying the last action, a distinct narrowly scoped task, immersion/concentration. Components: alerts (all platforms), activity views, sheets, confirmation dialogs/action sheets, popovers; iPadOS and macOS may just use a separate window.
- **Present content modally only when there's a clear benefit** — when it helps people focus or make choices affecting their content or device.
- **Keep modal tasks simple, short, and streamlined.** Complex modal tasks make people lose track of the suspended task, especially when the parent is obscured.
- **Avoid a modal experience that feels like an app within your app.** If it needs subviews, give a single path through the hierarchy and no buttons that could be mistaken for the dismiss button.
- **Consider a full-screen modal style for in-depth content or a complex task** — video, photos, camera, markup, photo editing.
- **Always give people an obvious way to dismiss a modal view.** iOS/iPadOS: a button in the top toolbar or swipe down; macOS: a button in the main content view.
- **Get confirmation before closing a modal view when content could be lost.** Applies to both gesture and button dismissal; explain and offer resolutions (iOS: action sheet with a save option).
- **Make it easy to identify a modal view's task.** Title naming the task, optional guidance text.
- **Let people dismiss a modal view before presenting another.** Stacked modals add clutter and cognitive load; an alert may appear above everything, including other modals, but never show more than one alert at a time.

### Undo and redo
Source: [Undo and redo](https://developer.apple.com/design/human-interface-guidelines/undo-and-redo)

- **Help people predict the results of undo and redo.** Label menu items with the result, e.g. "Undo Typing", "Redo Bold"; on iPhone describe it in the shake-to-undo alert.
- **Show the results of an undo or redo.** If the affected content is offscreen, scroll to/highlight it (e.g. scroll to a restored paragraph) so people don't think nothing happened and repeat it.
- **Let people undo multiple times.** No unnecessary limits; people expect to undo everything since a logical step such as opening or saving the document.
- **Consider letting people revert multiple changes at once.** Coalesce incremental adjustments to one property; optionally offer "undo all since open/save".
- **Provide undo and redo buttons only when necessary.** People use the Edit menu, keyboard shortcuts (Mac/iPad) or shake (iPhone); if you add buttons, use the standard system symbols and put them in a toolbar.
- **Avoid redefining standard undo/redo gestures** — three-finger swipe, shake. [iOS/iPad]
- **Briefly and precisely describe the operation.** The alert title auto-prefixes "Undo " / "Redo " (with trailing space); you supply one or two words, e.g. "Undo Name", "Redo Address Change". [iOS/iPad]
- **Put Undo and Redo at the top of the Edit menu and support ⌘Z / ⇧⌘Z.** [mac]

### Drag and drop
Source: [Drag and drop](https://developer.apple.com/design/human-interface-guidelines/drag-and-drop)

- **Default semantics: within the same container = move; to a different container = copy; between apps = always copy.**
- **Support drag and drop throughout your app as much as possible.** People try it everywhere; system text fields/views support it for free.
- **Offer alternative ways to do drag-and-drop actions.** Menu commands for copy/move; on iOS/iPadOS expose sources/destinations to assistive tech (`accessibilityDragSourceDescriptors`, `accessibilityDropPointDescriptors`). Mac: pointer, Full Keyboard Access, VoiceOver, touch display.
- **Decide when a drop moves vs copies.** Before changing defaults, prefer the behavior "least likely to result in frustration or data loss."
- **Support multi-item drag when it makes sense.** macOS allows a group gathered from several apps; iPadOS lets people add items mid-drag.
- **Prefer letting people undo a drop.** For irreversible drops ask for confirmation first (Finder confirms dropping into a write-only folder) or offer a way to reverse (Photos cancels sharing to a shared stream).
- **Offer multiple representations ordered from highest to lowest fidelity.** E.g. PDF vector → lossless PNG with transparency → lossy JPEG; or native chart object → image.
- **Consider supporting spring loading.** Dragging over buttons/segmented controls activates them (Calendar's day/week/month/year segments); Mac Magic Trackpad: force click while holding; iPad: hover while holding.
- **Display a drag image as soon as the selection moves about 3 points.** Make it translucent so it's distinct from the original and destinations show through; keep it until the drop.
- **Modify the drag image if it helps predict the result** (e.g. expand to the photo's default size in the document); use *flocking* to group multiple items and ungroup on drop; avoid constant, radical changes.
- **Show whether a destination can accept the content.** Insertion point or container highlight only when acceptable; otherwise nothing or an explicit "not allowed" image (`circle.slash`); show cues only while hovering over the destination; with several candidates, identify one at a time.
- **Give visual feedback on an invalid or failed drop.** Animate back to the source (if visible) or scale up and fade out ("evaporate").
- **Auto-scroll a scrolling destination while dragging over it;** stop once the drag leaves the container (system text views do this).
- **Pick the richest dropped representation you can accept.**
- **Extract only the relevant portion of dropped content** (Mail keeps a dropped contact's name and email only).
- **Check for the Option key at drop time.** Option forces copy within the same container; releasing it before drop reverts to move.
- **Provide feedback when dropped content needs time to transfer.** Progress indicator; placeholder at the drop location in collections/lists/tables; the system may alert for slow cross-app transfers.
- **Provide feedback when a drop starts a task** (e.g. dropping on Print) and keep people informed of progress.
- **Style dropped text appropriately.** Keep original font/typeface/size/attributes if both sides support them; otherwise apply the destination's style.
- **After a drop, keep the content selected in the destination; update the source.** Same-container copy: deselect the original; different container: deselect in the source.
- **Let people perform multiple simultaneous drags and add items to an in-progress drag** (flocking feedback; accept multiple simultaneous drops). [iPad]
- **Consider letting people drag content into the Finder** in a format you can reopen (Calendar → `.ics`); use a *clipping* for things like text (unrelated to the Clipboard). [mac]
- **Let people drag a background selection from an inactive window without activating it.** Background selections look different from active selections. [mac]
- **Let people drag individual unselected items from an inactive window without disturbing its background selection.** [mac]
- **Consider a count badge during multi-item drags** — a small filled oval with the number; update it if the destination accepts only a subset. [mac]
- **Consider changing the pointer to predict the drop result:** copy, drag link, disappearing item, operation not allowed. [mac]
- **Let people select and drag in a single motion** (unless multi-selecting) — no pause between selecting and dragging. [mac]

### Entering data
Source: [Entering data](https://developer.apple.com/design/human-interface-guidelines/entering-data)

- **Pre-gather as much as possible and support all input methods.**
- **Get information from the system whenever possible** — from settings, or via permission (location, calendar) instead of typing.
- **Be clear about the data you need.** Placeholder prompt ("username@company.com") or an introductory label ("Email"); prefill reasonable defaults.
- **Use a secure text-entry field for sensitive data** — shows a small filled circle per character (`SecureField`).
- **Never prepopulate a password field.** Require entry or biometric/keychain auth.
- **When possible, offer choices instead of text entry** — picker, menu or other selection component, even with a keyboard available.
- **Let people provide data by dragging and dropping or pasting.**
- **Dynamically validate field values.** Validate on entry and flag problems immediately; use a number formatter for numeric fields (restricts to numbers; decimals, percent, currency display).
- **Make clear required data must be provided before proceeding** — enable Next/Continue only once required fields are filled.
- **Consider an expansion tooltip to show the full text of a clipped or truncated field** when the pointer rests on it (also for iOS/iPad apps on Mac). [mac]

### Searching
Source: [Searching](https://developer.apple.com/design/human-interface-guidelines/searching)

- **Use a search field for in-app search; personalize with recent searches, suggestions, completions, corrections;** scope/filter with scope bars and tokens; support find-in-window/page on iOS, iPadOS, macOS.
- **If search is important, give it a primary position.** Notes: search field in the bottom toolbar; tab-bar apps (Photos): a dedicated Search tab.
- **Aim to make all content searchable through a single location.** Distinct sections may also get a local search acting as a filter on the current view (Music library).
- **Clearly display the current scope of a search** — descriptive placeholder, scope bar, or title (Mail always names the mailbox searched).
- **Provide suggestions** — recent searches before typing, predictive suggestions while typing (`searchSuggestions(_:)`).
- **Consider privacy before showing search history;** if shown, provide a way to clear it.
- **Make your app's content searchable in Spotlight** — index it with descriptive metadata.
- **Define metadata for custom file types** via a Spotlight File Importer (`CSImportExtension`).
- **Use Spotlight for advanced file search within your app** — e.g. a button that searches on the current selection, with a custom results view.
- **Prefer the system open and save views** — they include a built-in search field over the whole system.
- **Implement a Quick Look generator for custom file types** so Spotlight and other apps can preview them.

### Settings
Source: [Settings](https://developer.apple.com/design/human-interface-guidelines/settings)

- **Provide defaults that give the best experience to the largest number of people** so most need no adjustment.
- **Minimize the number of settings.** Too many make the app less approachable and settings harder to find.
- **Make settings available in expected ways** — ⌘, (Command-Comma) with a keyboard.
- **Don't use settings to ask for setup info you can detect** (connected accessories, Dark Mode).
- **Respect systemwide settings; don't duplicate them in your settings.** Accessibility, scrolling behavior, authentication methods belong to system Settings; duplicates imply the system setting doesn't apply or that yours affects other apps.
- **Put general, infrequently changed settings in your custom settings area** (window configuration, account options).
- **Prefer task-specific options in the screens they affect** — show/hide parts of the view, reorder, filter — not in Settings, which disconnects them from context and hides results.
- **Add only the most rarely changed options to the system Settings app;** consider a button that opens it directly from your UI.
- **Include a Settings item in the App menu; avoid settings buttons in a window's toolbar.** Document-level options go in the File menu. [mac]
- **Dim the settings window's minimize and maximize buttons.** It reopens fast with ⌘, and sizes itself to the current pane. [mac]
- **Use a noncustomizable, always-visible toolbar of panes that always indicates the active pane.** [mac]
- **Update the window title to the visible pane;** single-pane windows are titled "*App Name* Settings". [mac]
- **Restore the most recently viewed pane** when the window reopens. [mac]

### Offering help
Source: [Offering help](https://developer.apple.com/design/human-interface-guidelines/offering-help)

- **Let your app's tasks determine the kind of help.** One- or two-step tasks: a succinct inline view; complex multistep tasks: a tutorial; tie help to the current action and make it easy to dismiss or avoid.
- **Use relevant, consistent language and images.** Match the current input device and platform terms — don't say "click" on iPhone or "tap" on Mac.
- **Make all help content inclusive.**
- **Don't bloat help explaining standard components;** describe what the element does in your app; for unique controls or nonstandard input, prefer animation/graphics over long text.
- **Tips (TipKit): use the right type.** *Popover* tip to preserve content flow; *inline* tip to keep surrounding info visible; *annotation*-style inline tip pointing at a UI element; *hint*-style when not tied to specific UI.
- **Use tips for simple features** — more than three actions is "probably too complicated for a tip."
- **Make tips short, actionable, engaging** — one or two sentences, direct action language, nothing promotional or about another flow.
- **Define eligibility rules so tips reach the right audience** (parameter- or event-based; don't show to people who already use the feature); with several tips set a frequency, e.g. once every 24 hours.
- **Include an associated image or symbol, preferring the filled variant** (star for favorites); don't repeat an image the tip points at directly.
- **Use buttons in tips to direct people to settings or more information** (e.g. a setup flow).
- **Tooltips (help tags) describe only the control people point at** — appear on pointer hover; also for iOS/iPad apps on Mac (`help(_:)`). [mac]
- **Explain the action the control initiates, ideally starting with a verb** — "Restore default settings", "Add or remove a language from the list." [mac]
- **Generally don't repeat the control's name in its tooltip.** [mac]
- **Be brief: at most 60–75 characters** (localization changes length); fragments, omit articles; needing a lot of text signals the UI should be simpler. [mac]
- **Use sentence case;** omit ending punctuation on complete sentences unless your app's style requires it. [mac]
- **Consider context-sensitive tooltips** — different text for a control's different states. [mac]
- **Help books / Help menu:** the HIG page defers to the Help menu topic and `NSHelpManager` for Mac help books; no further rules here. [mac]

### File management
Source: [File management](https://developer.apple.com/design/human-interface-guidelines/file-management)

- **Use app menus and keyboard shortcuts to create and open documents.** New/Open appear in iPadOS's hold-⌘ shortcuts overlay and the macOS File menu; also include an Add (+) button; on Mac the add action lives in the File menu.
- **If you need a custom file browser, respect people's understanding of the file system.** You may open on the most relevant place (Documents, iCloud, last location) but let people browse everywhere.
- **Help people be confident their work is always preserved unless they cancel or delete it.** Avoid explicit save; autosave periodically while editing and on close or app switch.
- **Hide file extensions by default but let people show them;** reflect the choice in every open/save interface.
- **Use a Quick Look viewer to preview files your app can't open.**
- **Consider a Quick Look generator for custom file types** so Finder, Files and Spotlight can preview them.
- **Document launcher (iOS 18/iPadOS 18, `DocumentGroupLaunchScene`):** full-screen browse/open/create with a title card (app name + two buttons), background plus *accessory* images, and a file-browser sheet. [iOS/iPad]
- **Assign the title card's buttons to your most important functions** — primary usually creates a document (Numbers: "Start Writing"), secondary offers options ("Choose a Template"). [iOS/iPad]
- **Make the background clearly distinct from accessories and title card** — solid color, gradient, or pattern; no complex images. [iOS/iPad]
- **Place accessories carefully** — in front of/behind the card for depth, but keep the app name and both buttons visible; don't clutter; test all sizes and orientations. [iOS/iPad]
- **Use animation sparingly** — gentle repeating motion (breathe, sway). [iOS/iPad]
- **File provider extension: show only documents appropriate to the context** (PDFs for a PDF editor); optionally modification date, size, local/remote. [iOS/iPad]
- **Let people choose a destination when exporting/moving** (unless you use a single directory); consider letting them add subdirectories. [iOS/iPad]
- **Don't add a custom top toolbar in a file provider extension** — its modal view already has one. [iOS/iPad]
- **Use the default file browser unless you have an important reason not to.** [mac]
- **Make a custom open interface convenient** — "open recent", filters, multi-select; retitle the open panel's Open button to the task (e.g. "Insert"). [mac]
- **Provide a save interface to change name, format, location.** New documents are "Untitled" until named; default to a logical location; offer a format choice if multiple formats. [mac]
- **Consider a custom accessory view in the Save dialog** (Mail's "include attachments"). [mac]
- **Finder Sync extensions** for sync apps: sync-status badges, contextual menu items, toolbar buttons in Finder. [mac]
- **Help people avoid losing work when autosave is off** ("Ask to keep changes when closing documents" in Desktop & Dock): show unsaved state and present a save dialog on close, quit, log out, restart. [mac]
- **With autosave off, show unsaved changes with a dot on the close button and beside the document name in the Window menu;** with autosave on, don't show the dot. Either way you may append "Edited" to the title, removing it as soon as autosave or explicit save happens. [mac]

### Going full screen
Source: [Going full screen](https://developer.apple.com/design/human-interface-guidelines/going-full-screen)

- **Support full-screen mode when it makes sense** — games, media/slideshows, in-depth distraction-free tasks.
- **Adjust layout in full screen if needed, but don't programmatically resize the window.** Adjust proportions without changing which items appear; keep changes subtle to avoid jarring transitions.
- **Keep essential features and controls accessible** so people needn't exit (e.g. persistent or easily revealed playback controls).
- **Except in games, let people reveal the Dock in full screen.** Games may make iPadOS ignore the first bottom-edge swipe or hide the Dock on macOS (`preferredScreenEdgesDeferringSystemGestures`, `hideDock`). [iPad] [mac]
- **Help people resume where they left off after switching away** — auto-pause games and slideshows.
- **Let people choose when to exit full screen;** don't exit automatically on switching or finishing an activity.
- **Prioritize content by temporarily hiding toolbars and navigation controls;** restore with a familiar action — tap, swipe down, or moving the pointer to the top of the screen; keep essential navigation visible.
- **Consider deferring system gestures to prevent accidental exits.** The Home indicator auto-hides and reappears on bottom interaction, one swipe exits; if that causes accidental exits, require two swipes. [iOS/iPad]
- **Use the system full-screen experience** (`toggleFullScreen(_:)`) — it accommodates the camera housing at top-center on some Macs. [mac]
- **In a game, don't change the display mode when going full screen.** [mac]
- **Always let people choose when to enter full screen** — window's Enter Full Screen button, View menu item, or ⌃⌘F; avoid a custom menu of window modes (games may add a toggle). [mac]

### Multitasking
Source: [Multitasking](https://developer.apple.com/design/human-interface-guidelines/multitasking)

- **Every app must work well with multitasking** (rare exceptions: some games) and be ready to save and restore context at any time.
- **Pause activities needing attention or participation when people switch away;** resume as if they never left.
- **Respond smoothly to audio interruptions.** Pause indefinitely for primary interruptions (music, podcasts, audiobooks); duck or pause briefly for short ones (GPS prompts) and restore volume/playback afterward.
- **Finish user-initiated tasks in the background** (downloads, video processing) before suspending.
- **Use notifications sparingly.** Notify on completion of important or time-sensitive tasks people left; not for routine ones.
- **iPhone multitasking = Picture in Picture video/FaceTime over another app.** [iOS]
- **iPad supports full-screen apps (switch via app switcher) or resizable windowed apps** with system controls for tiling, full screen, minimize, close; frontmost window gets colored window controls and casts a shadow on windows behind; PiP floats over both. Apps aren't told which configuration people choose — adapt gracefully to any size. [iPad]
- **On Mac multitasking is the default;** layered window shadows and window-state effects distinguish windows (see macOS window states). [mac]
- **Don't pause a window's video playback when people look at/work in another window** — people expect playback to continue (stated for visionOS "as in macOS"). [mac]

### Managing accounts
Source: [Managing accounts](https://developer.apple.com/design/human-interface-guidelines/managing-accounts)

- **Require an account only if core functionality needs it.**
- **Explain the benefits of creating an account and how to sign up** — brief, friendly text in the sign-in view.
- **Delay sign-in as long as possible** (e.g. browse freely, sign in at purchase).
- **If you don't use Sign in with Apple, prefer passkeys;** if you keep passwords, require two-factor authentication.
- **Always identify the authentication method** — "Sign In with Face ID", not "Sign In".
- **Refer only to methods available in context** — check `LABiometryType`; don't mention Face ID where absent.
- **Avoid an app-specific opt-in setting for biometric auth** — it's enabled at system level.
- **Avoid the term *passcode*** for account authentication — it means the device passcode.
- **If people can create an account in-app, they must be able to delete it (not just deactivate).** Explain any legally required retention.
- **Provide a clear in-app way to start account deletion;** otherwise a direct, discoverable link to the deletion webpage (not buried in Privacy Policy/ToS).
- **Make in-app and web deletion flows equally simple.**
- **Consider letting people schedule deletion in the future,** always also offering immediate deletion.
- **Tell people when deletion will complete and notify them when it's done.**
- **With in-app purchases, explain billing and cancellation on deletion** — auto-renewing subscriptions continue billing through Apple until cancelled; explain how to cancel or request refunds.

### Managing notifications
Source: [Managing notifications](https://developer.apple.com/design/human-interface-guidelines/managing-notifications)

- **Get permission before sending any notification.** People can change it or silence all in Settings.
- **Classify notifications:** *communication* (calls/messages, via SiriKit intents; sender decides delivery) vs *noncommunication*, each with a system interruption level. Focus may delay the alert, but the notification is available immediately.
- **Build trust by accurately representing urgency** — don't use high urgency for low-priority info.
- **Use Time Sensitive only for things relevant now** — happening now or within an hour; the system explains it on first arrival and periodically lets people turn it off.
- **Never use Time Sensitive for marketing.**
- **Get explicit permission before sending promotional or marketing notifications** via an alert/modal describing what you'll send, with clear opt-in/out.
- **Provide in-app notification settings** to change those choices.

#### Specs
| Interruption level | Meaning | Overrides scheduled delivery | Breaks through Focus | Overrides Ring/Silent (iPhone/iPad) |
|---|---|---|---|---|
| Passive | View at leisure | No | No | No |
| Active (default) | Good to know on arrival | No | No | No |
| Time Sensitive | Needs immediate attention | Yes | Yes | No |
| Critical (entitlement) | Urgent health/safety | Yes | Yes | Yes |

### Collaboration and sharing
Source: [Collaboration and sharing](https://developer.apple.com/design/human-interface-guidelines/collaboration-and-sharing)

- **Place the Share button somewhere convenient, like a toolbar.** iOS 16 share sheet / iPadOS 16 & macOS 13 sharing popover handle sharing method and permissions (`ShareLink`).
- **Customize the share sheet/popover for the sharing types you support** — "send copy" works when you include the file (or plain-text representation) with the collaboration object.
- **Write succinct permission summaries** — "Only invited people can edit", "Everyone can make changes"; shown on a button revealing options.
- **Offer a minimal set of simple sharing options** (who can access, edit vs read, can add participants), grouped for at-a-glance understanding.
- **Prominently display the Collaboration button as soon as collaboration starts,** next to the Share button.
- **Add custom actions to the collaboration popover only if needed.** Its three sections: collaborators + Messages/FaceTime buttons (top), your custom items (middle), manage button (bottom).
- **Customize the "Manage Shared File" button title if it makes sense;** CloudKit provides the management view, otherwise build it.
- **Consider posting collaboration events to Messages** (content change, membership, mention) with a universal link (`SWHighlightEvent`).

### Playing haptics
Source: [Playing haptics](https://developer.apple.com/design/human-interface-guidelines/playing-haptics)

- **Use system haptic patterns according to their documented meanings;** if none fits, use a generic or custom pattern instead of repurposing one.
- **Use haptics consistently** — a clear cause-and-effect link per pattern; never reuse a "failure" pattern for success.
- **Prefer haptics that complement other feedback** — match haptic intensity and sharpness to the accompanying animation; sync with sound.
- **Avoid overusing haptics.** The best haptics go unnoticed but are missed when off; user-test the balance.
- **In most apps prefer short haptics for discrete events;** long-running haptics dilute meaning (and are unpleasant on Apple Pencil Pro).
- **Make haptics optional** — mutable, app still fully usable without them.
- **Beware of haptics disturbing camera, gyroscope or microphone use.**
- **Custom haptics (Core Haptics):** *transient* events (taps/impulses) and *continuous* events (sustained vibration), each with *sharpness* (soft/organic ↔ crisp/mechanical) and *intensity*; can vary dynamically with input.
- **On iPhone, standard toggles, sliders, pickers play system haptics automatically; use a feedback generator for notification, impact, and selection patterns when it makes sense.** [iOS]
- **Mac: with a Force Touch/Magic Trackpad, play one of three patterns in response to a drag or force click** (`NSHapticFeedbackPerformer`). [mac]
- **iPad: Apple Pencil Pro and some trackpads can play haptics.** [iPad]

#### Specs
| Platform | Category / pattern | Use when | API variants |
|---|---|---|---|
| iOS | Notification | Outcome of a task/action (deposit a check, unlock a vehicle) | `.success`, `.warning`, `.error` [API: `UINotificationFeedbackGenerator`] |
| iOS | Impact | Physical metaphor for a visual event — tap as a view snaps into place, thud as heavy objects collide | `.light`, `.medium`, `.heavy`, `.soft`, `.rigid` + intensity [API: `UIImpactFeedbackGenerator`] |
| iOS | Selection | While a UI element's value is changing | `selectionChanged()` [API: `UISelectionFeedbackGenerator`] |
| macOS | Alignment | Dragged item snaps into alignment, fits dimensions, reaches preferred spot, or hits start/end/min/max of a scrubber | `NSHapticFeedbackManager` `.alignment` |
| macOS | Level change | Crossing discrete pressure levels (e.g. force-press fast-forward speeds) | `.levelChange` |
| macOS | Generic | General feedback when the others don't apply | `.generic` |

### Printing
Source: [Printing](https://developer.apple.com/design/human-interface-guidelines/printing)

- **Make printing discoverable.** macOS: Print in the File menu (optional toolbar button people can add via customization); iOS/iPadOS: a toolbar button opening an action sheet.
- **Present printing only when possible.** Nothing to print or no printers → dim File > Print [mac], remove Print from the action sheet [iOS/iPad]; dim or hide custom print buttons.
- **Present relevant options (page range, copies, duplex) through the system print view** when the printer supports them.
- **Add a custom print-panel category for app-specific options,** uniquely named (e.g. your app name), alongside Layout, Paper Handling, Media & Quality (Keynote: presenter notes, backgrounds, skipped slides). [mac]
- **Consider a page setup dialog for document-specific page settings** (size, orientation, scaling); don't reimplement orientation or reverse order, the system has them. [mac]
- **Make option interdependencies clear** (double-sided disables transparencies). [mac]
- **Separate advanced features behind a disclosure control labeled "Advanced Options".** [mac]
- **Consider previewing a setting's effect** (live thumbnail). [mac]
- **Consider storing modified print settings with the document;** at minimum until it closes. [mac]

### Ratings and reviews
Source: [Ratings and reviews](https://developer.apple.com/design/human-interface-guidelines/ratings-and-reviews)

- **Ask for a rating only after people demonstrate engagement** (completed a level or significant task); never on first launch or during onboarding.
- **Don't interrupt a task or game;** wait for natural breaks.
- **Avoid pestering** — at least a week or two between requests, after further engagement.
- **Prefer the system prompt** (`RequestReviewAction`): one tap/click to rate or dismiss, global opt-out, auto-limited to 3 displays per app per 365 days.
- **Weigh resetting the summary rating on a new version** against showing fewer ratings.

### Privacy
Source: [Privacy](https://developer.apple.com/design/human-interface-guidelines/privacy)

- **Request access only to data you actually need,** as specifically as possible, and not before people show interest.
- **Be transparent about collection and use;** respect Hide My Email and Mail Privacy Protection; know your tracking obligations.
- **Process data on device where possible.**
- **Adopt system privacy protections and security best practices** (e.g. CloudKit encryption).
- **Permission is required for:** personal data (location, health, financial, contacts), user content (mail, messages, calendar, photos, audio/video), protected resources (Bluetooth, local network, Wi‑Fi), camera and microphone, the advertising identifier.
- **Request permission only when the app clearly needs it** — ideally when people use the feature (e.g. the location button).
- **Avoid requesting at launch unless required to function** (navigation app needing location is fine).
- **Write purpose strings that state how the app uses the data:** brief, complete, specific sentence; sentence case; active voice; end with a period. Shown after the app name, before the buttons; also visible in Settings > Privacy.
- **Pre-alert screens: include only one button and make clear it opens the system alert** — title it "Continue" or "Next", never "Allow".
- **No other actions on a pre-alert screen** (no close/cancel to skip the alert) unless needed for legal consent.
- **Tracking: show the system alert before collecting any tracking data;** never precede it with a misleading screen — incentives, fake requests, images of the alert, or annotations behind it are rejected (App Review 5.1.1(iv)); legally required consent screens are allowed.
- **Consider the location button for lightweight one-time location sharing** (attach to a post, find a store); first tap shows an explanatory alert, later taps grant one-time access. [iOS/iPad]
- **Customize the location button only within limits:** system title ("Current Location", "Share My Current Location"), filled/outlined glyph, background and title/glyph colors, corner radius; must stay legible and untruncated at all text sizes/languages or the system withholds location. [iOS/iPad]
- **Don't rely solely on passwords** — passkeys, 2FA, biometrics (Face ID/Touch ID) for kept-signed-in apps.
- **Store sensitive info in the keychain; never plain-text files.**
- **Don't invent custom authentication schemes** — passkeys, Sign in with Apple, Password AutoFill.
- **Sign outside-store apps with Developer ID.** [mac]
- **Use app sandboxing** — required for the Mac App Store. [mac]
- **Don't assume who is signed in** — fast user switching. [mac]

#### Specs
| Purpose string | Verdict |
|---|---|
| "The app records during the night to detect snoring sounds." | Good: active, says how and why |
| "Microphone access is needed for a better experience." | Bad: passive, vague |
| "Turn on microphone access." | Bad: imperative, no justification |

### Live-viewing apps
Source: [Live-viewing apps](https://developer.apple.com/design/human-interface-guidelines/live-viewing-apps)

- **Feature live content prominently** — live content in the first tab so playback is at most one tap away.
- **Let people tap once — or not at all — to start playback.** A Watch Now button disappears instantly and goes full-screen.
- **Make live content look live** — distinguish from VOD with a "Live" row and badge, symbol, or sash.
- **Consider showing progress of in-progress live content.**
- **Keep playback the primary action; order secondary actions consistently everywhere** — e.g. Watch, Start Over, Record, Favorite; show other airings.
- **Consider a content footer for browsing during playback:** subtle darkening for legibility, mark the playing item (badge or tinted progress), match EPG categories, symmetric invoke/dismiss (swipe up / swipe down).
- **Give instant visual feedback on channel change** — confirms arrival and buys load time.
- **Match audio to context** — keep live audio while browsing in the live tab; stop it when leaving the live tab.
- **EPG: make current program, channel and time prominent with an easy return to playback.**
- **EPG: make browsing effortless** (page, scroll, jump; My Channels / Favorites).
- **EPG: group content in familiar categories** (Movies, TV Shows, Kids, Sports, Popular), same as the content footer.
- **EPG: browse without leaving content** — keep playing in PiP or background.
- **Cloud DVR: start/stop recording from the info panel.**
- **Cloud DVR: record future programs from a detail view,** one program or all future episodes.
- **Cloud DVR: let people specify precisely what to record** (current, new only, specific teams).
- **Cloud DVR: allow play/delete/recording settings inside the DVR area.**
- **Cloud DVR: consider storage-management controls** — delete watched or older-than-N-days, auto-overwrite oldest/watched.

#### Gaps
- iOS haptic subtype names in the table come from UIKit API, not HIG text (the HIG page's per-type artwork didn't extract).
- Offering-help page has no help-book rules; Mac help books are covered only by the Help menu page and `NSHelpManager` docs.

## 15. System surfaces and AI

Everything an app shows outside its own windows: notifications, Live Activities, widgets, Control Center/Lock Screen controls and App Shortcuts. It also covers how to present machine-learning and generative-AI results, and how media playback should behave. The practices that matter most: be honest about urgency and never spam; design glanceable content that deep-links to the right place; respect the system's fixed sizes, margins (14 pt Live Activity, 16/11 pt widget) and the 2 s animation cap; let people stay in control of AI output (undo, retry, feedback, disclosure); defer to system players and audio behavior.

### Notifications
Source: [Notifications](https://developer.apple.com/design/human-interface-guidelines/notifications)

- **Notification styles depend on platform.** Banner or view on Lock Screen, Home Screen or desktop; badge on app icon; item in Notification Center. Communication notifications (calls, messages) show contact avatars and group names instead of the app icon.
- **Provide concise, informative notifications.** People enable them for quick updates; deliver value succinctly.
- **Avoid sending multiple notifications for the same thing, even if someone hasn't responded.** They fill Notification Center and lead people to turn off all your notifications.
- **Avoid sending a notification that tells people to perform specific tasks within your app.** People forget instructions once they dismiss the notification. Offer notification actions for simple tasks instead.
- **Use an alert — not a notification — to display an error message.**
- **Handle notifications gracefully when your app is in the foreground.** The system doesn't show your notifications while your app is frontmost. Surface the info discoverably but not invasively, e.g. bump a badge or insert the data into the view (Mail just adds the message to the unread list).
- **Avoid including sensitive, personal, or confidential information in a notification.** Others may see it.
- **Create a short title if it provides context.** The title sits at the top. Use a headline, event name or email subject. Communication notifications show the sender's name, and noncommunication notifications show the app name when you give no title. If you can only offer a generic title ("New Document"), let the system show the app name instead. Use title-style capitalization and no ending punctuation.
- **Write succinct, easy-to-read notification content.** Use complete sentences, sentence case and proper punctuation. Don't truncate; the system truncates when needed.
- **Provide generically descriptive text for when previews are hidden.** With previews hidden, the system shows only the app icon and the title *Notification*. Write sentence-case body text such as "Friend request", "New comment", "Reminder" or "Shipment" (`hiddenPreviewsBodyPlaceholder`).
- **Avoid including your app name or icon.** The system already shows a large app icon at the leading edge, or in communication notifications the contact image badged with a small icon.
- **Consider providing a sound.** Use a custom sound (short, distinctive, professionally produced) or a system alert sound. Never rely on sound for important info. Vibration can't be provided programmatically (`UNNotificationSound`).

#### Notification actions
- **The detail view holds up to four action buttons.** They let people act without opening the app (e.g. Calendar's Snooze).
- **Provide beneficial actions that make sense in context.** Choose common, time-saving tasks. Labels are short title-case terms that describe the result, with no app name; keep them brief to avoid truncation and plan for localization.
- **Avoid providing an action that merely opens your app.** Tapping the notification already does that.
- **Prefer nondestructive actions.** If you need a destructive one, give enough context. The system styles actions flagged as destructive distinctly.
- **Provide a simple, recognizable interface icon for each action.** The system shows it on the trailing side of the action title. Use SF Symbols or an edited symbol.

#### Badging
- **A badge is a small filled oval with a number on the app icon.** It counts unread notifications and disappears once they're addressed. People can turn badges off.
- **Use a badge only to show how many unread notifications there are.** Never use it for weather, dates, stock prices or scores.
- **Make sure badging isn't the only way you communicate essential information.** Make important info easy to find as soon as the app opens.
- **Keep badges up to date.** Update the badge as soon as people open the corresponding notifications. Setting the count to zero removes all related notifications from Notification Center.
- **Avoid creating a custom image or component that mimics a badge.** People who turned badges off get frustrated by fake ones.

### Managing notifications: Focus, interruption levels, marketing
Source: [Managing notifications](https://developer.apple.com/design/human-interface-guidelines/managing-notifications)

- **Get permission before sending any notification.** People can change the decision in Settings or silence all notifications (except government alerts in some locales).
- **Focus and scheduled delivery filter alerts.** A Focus (sleep, work, reading, driving) filters alerts. Scheduled delivery groups them into a summary at times people choose. People pick which contacts and apps break through. "Even though a Focus might delay the delivery of a notification alert, the notification itself is available as soon as it arrives."
- **Classify each notification as communication or noncommunication.** Communication notifications (calls, messages) adopt SiriKit intents (`INSendMessageIntent`, `UNNotificationContentProviding`), and delivery follows the sender. Each noncommunication notification needs an interruption level.
- **Choose from four interruption levels.** *Passive*: view at leisure (restaurant recommendation). *Active* (the default): worth knowing on arrival (score update). *Time Sensitive*: directly impacts the person and needs immediate attention (account security, package delivery). *Critical*: urgent health/safety; extremely rare and requires an entitlement.
- **Build trust by accurately representing urgency.** Never use high urgency for low-priority info.
- **Use Time Sensitive only for notifications relevant in the moment.** The event must be happening now or within an hour. On the first one, the system explains the level and offers to turn it off, and it re-prompts people periodically (`UNNotificationInterruptionLevel`).
- **Don't send marketing or promotional content unless people explicitly agree.**
- **Never use Time Sensitive for a marketing notification.** Marketing must never break through Focus or scheduled delivery.
- **Get explicit permission for promotional notifications.** Use an alert, modal or other UI that describes the content and gives a clear opt-in/opt-out.
- **Provide an in-app settings screen to manage notification choices.**

#### Specs
| Interruption level | Overrides scheduled delivery | Breaks through Focus | Overrides Ring/Silent [iOS/iPad] |
|---|---|---|---|
| Passive | No | No | No |
| Active (default) | No | No | No |
| Time Sensitive | Yes | Yes | No |
| Critical (entitlement) | Yes | Yes | Yes |

### Live Activities
Source: [Live Activities](https://developer.apple.com/design/human-interface-guidelines/live-activities)

- **Live Activities start on iPhone/iPad and appear across devices.** Lock Screen and Home Screen on iPhone/iPad; Dynamic Island and StandBy on iPhone; menu bar on a paired Mac. [iOS/iPad]
- **Support all four presentations: compact, minimal, expanded and Lock Screen.** The system composes other contexts from them.
- **Compact presentation.** Used in the Dynamic Island when only one activity is active. It has two separate elements, leading and trailing of the TrueDepth camera. [iOS]
- **Minimal presentation.** With multiple activities, up to three show in the Dynamic Island: one attached, plus one or two detached, circular or oval by content size. Tap opens the app; touch-and-hold shows expanded. [iOS]
- **Expanded presentation.** Appears when people touch and hold a compact or minimal presentation. [iOS]
- **Lock Screen presentation.** A banner at the bottom of the Lock Screen with a layout similar to expanded. On devices without a Dynamic Island, alerts briefly show it as a banner over the Home Screen or other apps.
- **StandBy.** The activity appears minimal; tap shows the Lock Screen presentation scaled 2x to fill the screen, and a custom background color extends full-screen. [iOS]
- **Offer Live Activities for tasks and events with a defined beginning and end.** Short to medium duration, no more than eight hours.
- **Focus on important information people need at a glance.** Tapping opens the app for detail.
- **Don't use a Live Activity to display ads or promotions.**
- **Avoid displaying sensitive information.** It's visible on the Lock Screen and Always-On display. Show an innocuous summary or redact views, and let people opt in to showing sensitive data.
- **Match your app's visual aesthetic in both dark and light appearances.**
- **If you include a logo mark, display it without a container.** Don't use the entire app icon.
- **Don't add elements to your app that draw attention to the Dynamic Island.** [iOS]
- **Ensure text is easy to read.** Use large, heavier-weight text (medium weight or higher); use small text sparingly.

#### Layout
- **Adapt to different screen sizes and presentations.** Provide layouts and assets per device and scale factor, using the Specs values.
- **Adjust element size and placement for efficient use of space.** Use only the space the content needs.
- **Support limited-width presentations.** In contexts like the Dynamic Island in landscape, fit compact and minimal content inside a **28 pt-diameter circle**. Use an abbreviation or graphic instead of full text. If limited-width leading and trailing views don't both make sense, ship leading only; the system hides the empty trailing view (`isDynamicIslandLimitedInWidth`). [iOS]
- **Use familiar layouts for custom views.** Start from the Apple Design Resources templates with system margins and text sizes.
- **Use consistent margins and concentric placement.** Keep even margins between rounded shapes and the edge. Use `ContainerRelativeShape` for corner radii instead of hard-coding them, and keep content snug inside a margin concentric to the outer edge.
- **When separating a block of content, place it in an inset container shape or use a thick line.** Don't draw content to the edge of the Dynamic Island.
- **Tip: blur nonrounded content in your drawing tool to find the alignment that fits the rounded corners.**
- **Dynamically change height on the Lock Screen and in expanded.** Shrink when there's little to show and grow as info arrives (rideshare: compact while locating a driver, taller with ETA and driver details).

#### Color
- **Carefully consider custom background color and opacity.** Compact, minimal and expanded can't have custom backgrounds; the Dynamic Island is always black and opaque. Only the Lock Screen presentation can. Ensure contrast, especially for tints on reduced-luminance Always-On.
- **Use color to express the app's character.** Use bold colors for text and objects on the black Island.
- **Tint the key line color to match your content.** In dark backgrounds or Dark Mode, a key line outlines the Dynamic Island. [iOS]

#### Animation
- **Animations have a maximum duration of two seconds.** This applies to system and custom animations alongside the expand/contract transitions. No animations run on reduced-luminance Always-On.
- **Use animations to reinforce information and draw attention to updates.** Use the default content-replace transition or custom scale/opacity/movement (numeric content transitions for scores, fading a timer at zero).
- **Animate layout changes.** Preserve the existing layout by moving elements to their new positions rather than removing and re-adding them.
- **Try to avoid overlapping elements.** Animate out and back in at the new position if needed. In lists, animate only the moving item and fade the others.

#### Interactivity
- **Make sure tapping the Live Activity opens your app at the right location.** Deep-link directly to related details.
- **Focus on simple, direct actions.** Offer only essential controls that people activate once or pause/resume (playback, workouts, live recording). Prefer a single interactive element to avoid mis-taps.
- **Consider letting people respond to updates.** For example, a "contact driver" button.

#### Lifecycle
- **Start at appropriate times, and make it easy to turn them off in your app.** Starts should be expected (after an order, a ride request, a match start). Offer an off control in the matching app view, or people disable Live Activities in Settings altogether.
- **Offer an App Shortcut that starts your Live Activity.** For example, from the Action button.
- **Update only when new content is available.**
- **Alert people only for essential updates.** Alerts light the screen, play the notification sound, and show expanded (or a banner without a Dynamic Island). Never send push notifications for the same updates.
- **Track multiple events with a single Live Activity.** Use a dynamic layout that rotates through events instead of several activities.
- **Always end immediately when the task ends; consider a custom dismissal time.** The Dynamic Island removes it at once. The Lock Screen and Mac menu bar keep it up to **four hours**. A dismissal of **15–30 minutes** is usually adequate (rideshare: 30 min for summary and tip).

#### Presentations
- **Start with the iPhone design, then refine it for other contexts.**
- **Compact: focus on the most important info.** For example, two team logos and the score.
- **Compact: unify leading and trailing.** Make the two sides read as one piece of info, with consistent color and typography.
- **Compact: keep content as narrow as possible and snug against the TrueDepth camera.** Don't pad next to the camera or obscure the status bar. Balance the two sides with shortened units or less precise data.
- **Compact: link both elements to the same screen.**
- **Minimal: keep it recognizable.** Show updated info rather than only a logo (Timer shows the remaining time).
- **Expanded: maintain the relative placement of elements across presentations.** It expands predictably from compact or minimal.
- **Expanded: wrap content tightly around the TrueDepth camera.**
- **Lock Screen: don't replicate notification layouts.**
- **Lock Screen: choose colors that work on a personalized Lock Screen.** Use custom background and tint sparingly.
- **Lock Screen: verify contrast in Dark Mode and on Always-On.** The default background is light in light mode and dark in dark mode. A custom color must work in both or have per-appearance variants.
- **Lock Screen: verify the generated dismiss-button color.** Adjust it with `activitySystemActionForegroundColor(_:)`.
- **Lock Screen: use the standard 14 pt margin to align with notifications.** Tighter margins are OK for graphics and buttons, but don't crowd the edges.
- **StandBy: update your layout.** Assets must hold up at the larger scale; consider a custom layout. [iOS]
- **StandBy: consider the default background color.** It blends with the bezel and lets the system scale the activity larger, since no TrueDepth margins are needed. [iOS]
- **StandBy: use standard margins and don't extend graphics to the screen edge.** Content otherwise gets cut off. [iOS]
- **StandBy: verify your design in Night Mode.** The system applies a red tint. [iOS]
- **On the Mac, activities appear in the menu bar.** They use compact, minimal and expanded; clicking launches iPhone Mirroring. Use iOS dimensions. [mac]

#### Specs (pt)
| iPhone screen (portrait) | Compact (each side) | Minimal (width range × h) | Expanded (w × h range) | Lock Screen (w × h range) | Limited width |
|---|---|---|---|---|---|
| 430×932 | 62.33×36.67 | 36.67–45×36.67 | 408×84–160 | 408×84–160 | 28×28 |
| 393×852 | 52.33×36.67 | 36.67–45×36.67 | 371×84–160 | 371×84–160 | 28×28 |

| iPad screen (portrait) | Lock Screen (w × h range) |
|---|---|
| 1366×1024 | 500×84–160 |
| 1194×834, 1012×834, 1080×810, 1024×768 | 425×84–160 |

macOS: use the iOS dimensions.

### Widgets
Source: [Widgets](https://developer.apple.com/design/human-interface-guidelines/widgets)

- **Widgets appear in several places.** Home Screen and Lock Screen on iPhone/iPad; desktop and Notification Center on Mac.
- **There are two families.** System family: small, medium, large, extra large; extra-large portrait is visionOS only. Accessory: circular, rectangular, inline; corner is watch only.
- **Appearances depend on context.** On the Home Screen, people pick light, dark, clear or tinted. Clear desaturates and adds translucency, highlights and Liquid Glass. Tinted desaturates and applies the chosen tint. The iPad Lock Screen is monochrome without tint. StandBy scales widgets up with the background removed and a red tint in low light.
- **There are three rendering modes.** *Full-color*: views unchanged. *Accented*: background replaced with tint or Liquid Glass, views split into accent and primary groups, each filled with a solid color. *Vibrant*: content desaturated and colored for the Lock Screen or macOS desktop (`WidgetRenderingMode`).

#### Best practices
- **Choose simple ideas that relate to your app's main purpose.** Weather shows the current high/low and conditions.
- **Give quick access to the content people want.** Offer meaningful content, useful actions and deep links. Replicating the app icon adds little.
- **Prefer dynamic information that changes throughout the day.**
- **Look for opportunities to surprise and delight.** For example, special treatment on birthdays.
- **Offer multiple sizes only when it adds value.** Small shows one piece of information. Don't just stretch small content to fill a larger size; one size done well beats every size.
- **Balance information density.** Sparse layouts seem pointless and dense ones aren't glanceable. Go up a size or use graphics instead of text.
- **Display only info directly related to the widget's main purpose.** Larger sizes widen the range around the same focus (Calendar is always about events).
- **Use brand elements thoughtfully.** If a logo is needed (e.g. multiple sources), a small logo in the **top-right corner** is enough.
- **Choose between automatic content and person-configured content.** Stocks lets people pick symbols; Podcasts is automatic.
- **Avoid mirroring the widget's appearance within your app.**
- **Let people know when authentication adds value.** For example, "Sign in to view reservations".

#### Updating
- **Widgets refresh periodically, never in real time.** The system adjusts the update budget.
- **Keep your widget up to date.** Match the frequency to how fast the data changes (tides: hourly). If people check more often than you can update, show when the data was last updated.
- **Use system functionality to refresh dates and times.** This preserves the update budget. Show content quickly; don't hide stale data behind placeholders.
- **Use animated transitions to bring attention to updates.** Standard and custom animations run **up to two seconds**.

#### Interactivity
- **Tapping or clicking a non-control area launches the app.** Buttons and toggles act in place (Reminders' completion toggles).
- **Offer simple, relevant functionality; reserve complexity for the app.**
- **Ensure interactions open the app at the right location.** Medium Stocks opens to that symbol.
- **Stay glanceable and uncluttered.** Avoid app-like layouts and size targets for confident taps. Inline accessory widgets have **only one tap target**.

#### Margins, text, color
- **Supply content at the right sizes and let the system resize.** iOS resizes large-device designs down for small devices. iPadOS renders large and scales down. Use SwiftUI for flexibility.
- **Use standard margins: 16 pt for most widgets.** Use 11 pt for tighter groupings (graphics, buttons, background shapes). The Mac desktop and the Lock Screen (including StandBy) use smaller margins.
- **Coordinate content corner radius with the widget's.** Use `ContainerRelativeShape`.
- **Prefer the system font, text styles and SF Symbols.** If you use a custom font, use it sparingly, e.g. for large text with SF Pro for small text.
- **Avoid very small font sizes: 11 pt or larger.**
- **Avoid rasterizing text.** Use text elements so text scales and VoiceOver can read it.
- **Dynamic Type support is Large to AX5.** It applies when you use `Font` or `custom(_:size:)`. [iOS/iPad]
- **Use color to enhance without competing with content.** The asset catalog can set the editing-mode UI colors.
- **Don't rely on color alone for meaning.** Widgets can be monochrome; add text and icons.
- **Use full-color images judiciously.** Tinted and clear appearances desaturate images by default. Opting out draws attention and looks foreign; reserve it for media (album art) and keep the image smaller than the widget.
- **Full-color mode: support light and dark.** Use light backgrounds for light and dark for dark, semantic system colors and asset variants.
- **Accented mode: group components into accent and primary groups.** On iPhone, iPad and Mac, both groups are tinted white (`widgetAccentable(_:)`).
- **Vibrant mode: offer enough contrast.** Pixel opacity sets the strength of the material and brightness sets vibrancy; brighter gray means more contrast.
- **Vibrant mode: create optimized assets.** Use full opacity, white or light gray for primary content and darker grays for secondary. Use opaque grays, not white at reduced opacity.

#### Gallery, placeholders
- **Design a realistic gallery preview.** Use real data, or realistic simulated data if loading is slow.
- **Design recognizable placeholder content.** Combine static components with semi-opaque shapes: rectangles of varied widths for text lines, circles or squares for glyphs and images.
- **Write a succinct description.** Begin with an action verb ("See the current weather…"). Never write "This widget shows…", "Use this widget to…" or "Add this widget". Use sentence case.
- **Group sizes together with a single description.**
- **Consider coloring the Add button.**
- **Lock Screen widgets work like complications.** Provide information; don't use them as a launcher. Styles are inline text above the clock and circular or rectangular below it. [iOS/iPad]
- **Support the Always-On display.** Use gray levels with enough contrast at reduced luminance. [iOS]
- **Offer Live Activities for real-time updates.** Widgets aren't real-time; build the two in tandem. [iOS/iPad]
- **StandBy shows two small widgets side by side, scaled up.** Background is removed; the same design serves CarPlay. Mark the background removable. Limit rich images and color for meaning; scale up and rearrange text for distance viewing. [iOS]

#### Specs (pt)
| iPhone screen (portrait) | Small | Medium | Large | Circular | Rectangular | Inline |
|---|---|---|---|---|---|---|
| 430×932 | 170×170 | 364×170 | 364×382 | 76×76 | 172×76 | 257×26 |
| 428×926 | 170×170 | 364×170 | 364×382 | 76×76 | 172×76 | 257×26 |
| 414×896 | 169×169 | 360×169 | 360×379 | 76×76 | 160×72 | 248×26 |
| 414×736 | 159×159 | 348×157 | 348×357 | 76×76 | 170×76 | 248×26 |
| 393×852 | 158×158 | 338×158 | 338×354 | 72×72 | 160×72 | 234×26 |
| 390×844 | 158×158 | 338×158 | 338×354 | 72×72 | 160×72 | 234×26 |
| 375×812 | 155×155 | 329×155 | 329×345 | 72×72 | 157×72 | 225×26 |
| 375×667 | 148×148 | 321×148 | 321×324 | 68×68 | 153×68 | 225×26 |
| 360×780 | 155×155 | 329×155 | 329×345 | 72×72 | 157×72 | 225×26 |
| 320×568 | 141×141 | 292×141 | 292×311 | N/A | N/A | N/A |

| iPad screen (portrait) | Target | Small | Medium | Large | Extra large |
|---|---|---|---|---|---|
| 768×1024, 744×1133 | Canvas | 141×141 | 305.5×141 | 305.5×305.5 | 634.5×305.5 |
| | Device | 120×120 | 260×120 | 260×260 | 540×260 |
| 810×1080 | Canvas | 146×146 | 320.5×146 | 320.5×320.5 | 669×320.5 |
| | Device | 124×124 | 272×124 | 272×272 | 568×272 |
| 820×1180, 834×1194 | Canvas | 155×155 | 342×155 | 342×342 | 715.5×342 |
| | Device | 136×136 | 300×136 | 300×300 | 628×300 |
| 834×1112 | Canvas | 150×150 | 327.5×150 | 327.5×327.5 | 682×327.5 |
| | Device | 132×132 | 288×132 | 288×288 | 600×288 |
| 954×1373*, 970×1389* | Canvas = Device | 162×162 | 350×162 | 350×350 | 726×350 |
| 1024×1366 | Canvas | 170×170 | 378.5×170 | 378.5×378.5 | 795×378.5 |
| | Device | 160×160 | 356×160 | 356×356 | 748×356 |
| 1192×1590* | Canvas = Device | 188×188 | 412×188 | 412×412 | 860×412 |

Contexts: small runs on iPhone Home Screen, Today View, StandBy and CarPlay; on iPad Home Screen, Today View and Lock Screen; on Mac desktop and Notification Center. Medium and large run on Home Screen and Today View, plus Mac. Extra large is iPad and Mac only. The HIG lists no Mac pixel sizes.

### Controls (Control Center, Lock Screen, Action button)
Source: [Controls](https://developer.apple.com/design/human-interface-guidelines/controls)

- **A control is a button (action, deep link, or locked-camera launch) or a toggle (two states).** It contains a symbol, a title and an optional value. Control Center shows the symbol, plus title and value at larger sizes. The Lock Screen shows only the symbol. The Action button shows the symbol and value in the Dynamic Island. Available on iOS, iPadOS and macOS.
- **Offer controls for actions that benefit most without launching the app.** For example, starting a Live Activity.
- **Update controls on interaction, on completion, or remotely via push.** Reflect in-progress state.
- **Choose a descriptive symbol.** Title and value may be hidden. Toggles need on and off symbols (`door.garage.open` / `door.garage.closed`).
- **Use symbol animations to highlight state changes.** Toggles animate between states. Buttons with durations animate indefinitely until the action completes (`SymbolEffect`).
- **Select a brand tint color.** It's applied to a toggle's on-state symbol and to the Dynamic Island display.
- **Help people provide configuration the action needs.** Prompt on first add (`promptsForUserConfiguration()`); people can reconfigure anytime.
- **Provide verb-based hint text for the Action button.** It's shown on press; press and hold performs the action (`controlWidgetActionHint(_:)`).
- **If title or value varies, include a placeholder.** It's shown in the controls gallery and before Action-button assignment.
- **Hide sensitive information when locked.** Redact title and value; optionally redact the symbol state, which then shows off.
- **Require authentication for security-affecting actions.** Door locks, starting a car (`IntentAuthenticationPolicy`).
- **Locked camera: use the same camera UI in the app and the locked capture experience.** Anything beyond capture needs unlock (iOS 18+, `LockedCameraCapture`). [iOS]
- **Locked camera: provide instructions for adding the control.** [iOS]

### App Shortcuts
Source: [App Shortcuts](https://developer.apple.com/design/human-interface-guidelines/app-shortcuts)

- **Up to 10 App Shortcuts per app.** They're available right after install, before first launch, and are built on App Intents. Invoked from Siri, Spotlight, the Shortcuts app, the Action button or an Apple Pencil squeeze.
- **To surface common functionality, consider adopting app schemas instead.** Schemas expose actions to Apple Intelligence and Siri contextually. Use App Shortcuts for unique features outside the schemas.
- **Offer App Shortcuts for your most common and important tasks.** Prefer tasks done in place; opening the app is fine for multistep tasks.
- **Add flexibility with a single optional parameter.** For example, "Start [morning, daily, sleep] meditation". Use predictable values, since people can't see the list.
- **Ask for clarification when optional info is missing.** Suggest the most recent or time-appropriate value as the default, with a short list of alternatives.
- **Keep voice interactions simple.** If a phrase is hard to say aloud, simplify it and ask for more in a later step.
- **Make App Shortcuts discoverable in your app.** Show occasional tips after common actions (`SiriTipUIView`).
- **Respond with Siri dialog, snippets or Live Activities.** Snippets show static info or options; Live Activities show changing info like timers.
- **Provide enough detail for audio-only devices.** Put all critical info in the full dialog text (`init(full:supporting:systemImageName:)`).
- **Provide brief, memorable activation phrases and natural variants.** The app name is required; be creative ("Create a Keynote").
- **Write "App Shortcuts" and "Shortcuts" in title case, plural; write lowercase "shortcut" for individual ones.**
- **Order shortcuts by importance.** The order sets the initial Spotlight and Shortcuts ranking; usage reorders them later. Each shortcut has an SF Symbol or a preview image. [iOS/iPad]
- **App Shortcuts aren't supported on macOS.** App Intents actions still appear in Shortcuts on Mac for custom shortcuts. [mac]

### Generative AI
Source: [Generative AI](https://developer.apple.com/design/human-interface-guidelines/generative-ai)

- **Design your experience responsibly.** Outputs vary with tiny input changes, even for the same input. Design for inclusion, care and privacy.
- **Keep people in control.** Honor in-scope requests and handle sensitive content carefully. Let people dismiss new content and revert or retry transformations. "Clearly identify when and where you use AI."
- **Ensure an inclusive experience for all.** Ask for personal attributes rather than infer them, seek clarity before assuming (gender, relationships), and test with diverse people.
- **Design engaging and useful generative features.** Offer them only where they provide clear value: time savings, communication, creativity.
- **Ensure a great experience when generative features are unavailable or declined.** Offer a non-AI fallback when possible (regular emoji beside Genmoji).
- **Communicate where your app uses AI.** "Never trick someone into thinking they're interacting with or viewing content authored by a human." Follow regional disclosure rules.
- **Set clear expectations about what the feature can and can't do.** Use a brief tutorial, curated starter suggestions for open prompts, and up-front limitations with explanations.
- **Choose a model type that fits needs and protects privacy.** On-device is private, fast and offline. For server processing, minimize what's shared, tell people, show what's sent, and say what's stored or used for training.
- **Ask permission before using personal information and usage data.** Use the minimum data and always offer opt-out. Sensitive data for training needs explicit permission. Kids' apps have stricter rules.
- **Clearly disclose how the app and model use and store personal information.** Explain benefits concisely, and say whether data trains the model.
- **Thoughtfully evaluate model capabilities.** Some models are unavailable by device, network or battery. Foundation Models needs a compatible device with Apple Intelligence on.
- **Be intentional when choosing or creating a dataset.** Use diverse data with known provenance and proper licenses, and test for bias.
- **Guide people on how to use the feature.** Offer diverse predefined example inputs.
- **Raise awareness about and minimize hallucinations.** Say clearly that output may contain errors. Scope requests tightly, avoid asking for facts without verified data, and avoid AI where a hallucination could harm.
- **Get permission before irreversible or problematic tasks.** Don't automate destructive actions (deleting photos) or hard-to-undo ones (purchases). Confirm significant actions.
- **Make it easy to refine or revert results, and acknowledge corrections.** Put Edit, Undo, Retry or Adjust near the generated content, and clearly signal when an adjustment took effect.
- **Help people improve requests when results are blocked or undesirable.** Coach them (Image Playground: "Unable to use that description") and offer example requests.
- **Reduce harmful outcomes with design and thorough testing.** Test out-of-scope, vague, sensitive and adversarial prompts.
- **Strive to avoid replicating copyrighted content.** Build on protected models, curate inputs, or offer pre-approved prompts.
- **Factor processing time into your design.** Generative output is slow; design a loading experience or generate in the background.
- **Give specific, reassuring feedback during generation.** "Summarizing key themes from your notes" beats "Processing…". On failure, say what happened in plain language and give a clear next step.
- **Consider offering alternate versions of results.** Present multiple meaningfully different results to choose from.
- **Consider ways to improve the model over time.** Update blocklists outside releases; retest and re-prompt for new base models.
- **Let people share feedback on outputs.** Keep it voluntary and in a clear, non-interrupting place. Offer quick thumbs-up/down, plus detailed feedback for complex issues.
- **Design flexible, adaptable features.** Decouple the model from the UX so it can be swapped.

### Machine learning: presenting results
Source: [Machine learning](https://developer.apple.com/design/human-interface-guidelines/machine-learning)

- **Match accuracy expectations to the feature's role.** Critical features (Face ID) need more accuracy than complementary ones (QuickType). Sensitive data raises the stakes. Proactive results get less tolerance than reactive ones. Invisible features struggle to convey reliability or gather feedback.
- **Request explicit feedback only when necessary.** Prefer implicit signals. Favoriting and social reactions count as implicit feedback.
- **Always make explicit feedback voluntary.**
- **Use simple, direct language that states consequences.** Write "Suggest less pop music", "Suggest more thrillers" or "Mute politics for a week", not vague terms like "dislike".
- **Add icons to option descriptions if they help.** Never use an icon alone.
- **Consider offering multiple, progressively more specific feedback options.**
- **Act immediately on explicit feedback and persist it.** Hide unwanted content everywhere in the app.
- **Use explicit feedback to tune when and where results show.**
- **Always secure implicit feedback, and let people control their information flow.** Explain how data is gathered and shared across apps.
- **Don't let implicit feedback reduce exploration.** Beware confirmation bias; don't rely on implicit signals alone.
- **Use multiple feedback signals.** Withhold suggestions based on private or sensitive topics, since devices are shared.
- **Prioritize recent feedback.** Fall back to historical feedback.
- **Update predictions at a cadence that matches the mental model.** Typing suggestions update instantly; song recommendations shouldn't churn continuously.
- **Expect implicit feedback to shift when the UI changes.** Moving a button changes usage.
- **Calibration: use only when the feature can't work without it.** Explain why in terms of what the feature does, not how it works. Collect only the essentials, once, early (objects such as a new field excepted). Make it quick: avoid info people must look up and hard actions.
- **Calibration: show an explicit goal and progress.** Face ID's tick marks fill as you scan.
- **Calibration: help immediately if progress stalls.** Never imply fault, and always give a next step.
- **Calibration: confirm success with a clear path into the feature.**
- **Calibration: let people cancel anytime without judgment or follow-up messaging.**
- **Calibration: let people edit or remove calibration data, including outside the flow.**
- **Mistakes: understand the significance of consequences.** Match corrective tools to severity (a typo vs. a missed flight).
- **Mistakes: make frequent or predictable mistakes easy to correct.**
- **Mistakes: keep the feature updated with evolving interests and domain info, at no cost to the person.**
- **Mistakes: address them without complicating the UI.** A wrong attribution magnifies the mistake.
- **Mistakes: be especially careful in proactive features.**
- **Mistakes: weigh trade-offs.** Improving one class (dogs) can hurt another (cats).
- **Corrections: give familiar, easy ways to correct.** Expose the controls the automation used (Photos highlights its auto-crop controls so people can refine or undo).
- **Corrections: show corrected content instantly and persist it.**
- **Corrections: let people correct their corrections.**
- **Corrections: balance benefit against correction effort.** If doing it by hand is easier, people abandon the feature.
- **Corrections: never use them to make up for low-quality results.**
- **Corrections: learn from them when they'll improve quality.**
- **Corrections: prefer guided over freeform.** Guided offers alternatives, like speech-to-text options; freeform is like the crop tool. Combining both is fine.
- **Multiple options: prefer diverse options.** Maps offers no-toll, scenic and highway routes.
- **Multiple options: avoid too many.** Fit them on one screen without scrolling.
- **Multiple options: list the most likely first.** Rank by confidence or context, and consider preselecting the first.
- **Multiple options: make them easy to distinguish.** Highlight differences with brief descriptions; group large sets into scannable categories.
- **Multiple options: learn from selections.**
- **Confidence: know what values mean before presenting them.** If you can't correlate confidence with quality, don't show it.
- **Confidence: translate values into concepts people understand.** Say "Because you listen to pop music", not "97% match".
- **Confidence: imply it by ranking.** If you must show it, use semantic categories ("high chance" / "low chance").
- **Confidence: show numbers where people expect statistics.** Weather, sports and polls get intervals or percentages.
- **Confidence: prefer actionable suggestions.** "This is a good time to buy", "Consider waiting for a better price".
- **Confidence: change presentation by threshold.** Photos shows matches when confident and asks for confirmation when not.
- **Confidence: avoid showing low-confidence results.** Set a floor, especially for proactive suggestions.
- **Attribution: use it to distinguish results.** For example, "New books by authors you've read".
- **Attribution: be neither too specific (feels watched) nor too general (feels impersonal).**
- **Attribution: keep it factual.** "Because you've read nonfiction", never "Because you love nonfiction"; don't imply emotions or beliefs.
- **Attribution: avoid technical or statistical jargon.** The exception is statistical domains.
- **Limitations: set realistic expectations up front for rare serious limits.** Use attributions for minor ones.
- **Limitations: demonstrate how to get the best results.** Use placeholder text that suggests input (Photos search: "Photos, People, Places…"), live guidance (Memoji: more light, move closer), and alternatives instead of empty results.
- **Limitations: explain why results are poor.** Memoji says it doesn't work well in the dark.
- **Limitations: consider telling people when a limitation is resolved.**

### Playing audio
Source: [Playing audio](https://developer.apple.com/design/human-interface-guidelines/playing-audio)

- **Silent mode plays only explicitly initiated audio.** Media, alarms and A/V messaging play; keyboard clicks, effects and game soundtracks are silenced. [iOS/iPad]
- **Volume settings govern all sound.** The iPhone ringer volume is the exception. Adjust relative mix levels, never the system volume.
- **Headphones: route seamlessly on connect and pause immediately on disconnect.**
- **Permit rerouting of audio when possible.** AirPlay, stereo, car.
- **Use the system volume view.** It has a slider plus a route control, and the slider look can be customized (`MPVolumeView`). [iOS/iPad]
- **Choose an audio category that fits** (`AVAudioSession.Category`):

| Category | Silence switch | Mixes | Background |
|---|---|---|---|
| Solo ambient (game soundtrack) | Obeys | No | No |
| Ambient (game allowing other music) | Obeys | Yes | No |
| Playback (audiobook, language lessons) | Ignores | Optional | Plays |
| Record (voice notes) | Ignores | No | Records |
| Play and record (VoIP, video call) | Ignores | Optional | Both |

- **Respond to external audio controls only when it makes sense.** Respond when playing, in an audio context, or connected via Bluetooth or AirPlay. Otherwise never halt another app's audio.
- **Avoid repurposing audio controls.** Ignore controls you don't support.
- **Create custom player controls only for commands the system lacks.** For example, custom skip increments or a related sports score.
- **Let other apps know when temporary audio ends** (`notifyOthersOnDeactivation`).
- **Decide how to respond to interruptions.** For example, don't auto-unmute the iPad microphone after a Smart Folio reopen (privacy).
- **When an interruption ends, decide whether to resume.** Media apps resume only if resumable (`shouldResume`); games can always resume.
- **Use system sound services for short sounds and vibrations.** [iOS/iPad]
- **Notification sounds mix with other audio by default.** [mac]

### Playing video
Source: [Playing video](https://developer.apple.com/design/human-interface-guidelines/playing-video)

- **Default playback modes follow aspect ratio.** Aspect-fill (cropped) is the default for wide video, 2:1–2.40:1. Aspect-fit (letterbox or pillarbox) is the default for standard video up to 2:1 and ultrawide above 2.40:1.
- **Use the system video player.** A custom player must mirror the system's behavior; slight divergence frustrates habits.
- **Always display video at its original aspect ratio.** Never bake letterbox or pillarbox padding into the frame. It shrinks video in both modes and breaks edge-to-edge contexts like Picture in Picture on iPad.
- **Provide additional info (image, title, description) when it adds value.** Don't obscure playback (`externalMetadata`). [iOS/iPad]
- **Support expected interactions on any input device.** Space plays and pauses on Mac, iPhone and iPad with a keyboard.
- **Avoid mixing audio from different sources as viewers switch modes.** For example, PiP unmute over a game soundtrack (`silenceSecondaryAudioHintNotification`).
- **Avoid loading screens when possible.** If loading exceeds **two seconds**, show black with a centered spinner and minimal content. Start playback as soon as possible and keep loading in the background.
- **Resume automatically from the previous end time.** Don't ask whether to resume. Exiting playback lands on the content's detail view with a resume option. These rules come from the TV-app section but apply generally.

#### Gaps
- The Notifications HIG has no guidance on notification **grouping/threading** (thread identifiers, summary text); only Focus and scheduled-delivery summaries are covered. Not established from the HIG.
- The Widgets HIG lists no macOS pixel sizes; Mac uses the system families on the desktop and in Notification Center with "smaller margins" (no number given).

## 16. iPhone and iPad metrics

These are the concrete UIKit/SwiftUI numbers the HIG leaves out: bar heights, insets, margins, row and control sizes, sheet geometry and keyboard heights. Apple's docs describe most of them only qualitatively ("approximately half the height", "platform-specific default"), so most figures here are community measurements, tagged with the iOS version they were read on. The things that matter most:
- **On iOS 26, bars float.** The tab bar is a 62 pt capsule 21 pt above the bottom edge, so scrolling content needs 83 pt of bottom clearance.
- **The inline navigation bar grew** from 44 to 54 pt.
- **Dynamic Island phones** have a 54 pt status bar inside a 59/62/68 pt top safe area.
- **Content sits 16 pt from the edges** on iPhone.
- **Hit targets are 44×44 pt by default** (28×28 pt minimum).

Never hard-code any of these: read safe areas, layout margins and the readable guide at runtime.

### Screens, safe areas and display corners
Source: [Use Your Loaf: iPhone 17 Screen Sizes](https://useyourloaf.com/blog/iphone-17-screen-sizes) · [Use Your Loaf: iPhone 16 Screen Sizes](https://useyourloaf.com/blog/iphone-16-screen-sizes) · [Modaal: Screen sizes, safe areas and corner radii](https://docs.modaal.dev/articles/screen-design-constraints) · [HIG Layout](https://developer.apple.com/design/human-interface-guidelines/layout)

- **Lay out against the safe area, not the screen.** The safe area is the part of the window not covered by hardware features or bars (toolbar, tab bar, status bar); keep text, controls and tap targets inside it and let backgrounds run to the edges. [HIG Layout](https://developer.apple.com/design/human-interface-guidelines/layout) · [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Expect a 20 pt top inset in landscape on iOS 26 iPhones.** On iOS 18 the landscape top inset was 0 (iPhone 16: top 0, bottom 21, sides 59/62); on iOS 26 it is top 20, bottom 20, sides 62 (iPhone 17/17 Pro/Pro Max) or bottom 29, sides 68 (iPhone Air). [iOS] [Community](https://useyourloaf.com/blog/iphone-17-screen-sizes) iOS 26 · [Community](https://useyourloaf.com/blog/iphone-16-screen-sizes) iOS 18
- **Give elements inside a display corner a concentric radius: the screen radius minus their margin.** Display radii: 62 pt (iPhone 17, Air, 17 Pro Max), 55 pt (iPhone 16), 47.33 pt (16e), square (SE); 30 pt on iPad Pro, 25 pt on iPad (A16), 21.5 pt on iPad mini. [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Design for the narrowest width first.** A layout that works at 390 pt "will almost certainly work" at 440 pt, but not the reverse. [iOS] [Community](https://www.learnui.design/blog/ios-design-guidelines-templates.html) iOS 26

#### Specs
Portrait insets are top/bottom; size classes are width × height. [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0, [Community](https://useyourloaf.com/blog/iphone-17-screen-sizes) iOS 26.

| Device | Points | Status bar | Insets portrait | Insets landscape (T/B/L/R) | Size class portrait / landscape |
|---|---|---|---|---|---|
| iPhone SE (3rd gen) | 375×667 @2x | 20 | 20 / 0 | 0/0/0/0 | C×R / C×C |
| iPhone 16e (notch) | 390×844 @3x | 47 (= inset) | 47 / 34 | 0/20/47/47 | C×R / C×C |
| iPhone 16 (16 Plus 430×932, same insets) | 393×852 @3x | 54 | 59 / 34 | 0/20/59/59 | C×R / C×C |
| iPhone 16 Pro, 17, 17 Pro | 402×874 @3x | 54 | 62 / 34 | iOS 26: 20/20/62/62 (Use Your Loaf) · iOS 27.0: 0/20/62/62 (Modaal) · iOS 18 16 Pro: 0/21/62/62 | C×R / C×C |
| iPhone 16 Pro Max, 17 Pro Max | 440×956 @3x | 54 | 62 / 34 | as above | C×R / R×C |
| iPhone Air | 420×912 @3x | 54 | 68 / 34 | 20/29/68/68 (Use Your Loaf) · 0/20/68/68 (Modaal) | C×R / R×C |
| iPad mini (A17 Pro) | 744×1133 @2x | — | 32 / 20 | 32/20/0/0 | R×R |
| iPad (A16) | 820×1180 @2x | — | 32 / 20 | 32/20/0/0 | R×R |
| iPad Pro 11″ / 13″ (M5) | 834×1210 / 1032×1376 @2x | — | 32 / 20 | 32/20/0/0 | R×R |

The landscape rows conflict: Use Your Loaf (iOS 26) reports a top inset of 20 on the 17 family and Air, while Modaal (iOS 26.5/27.0 simulators) reports 0 on every iPhone. Read the real insets at runtime.

### Status bar and home indicator
Source: [My Larp Wallet: iPhone status bar height](https://mylarpwallet.com/guides/iphone-status-bar-dimensions) · [Use Your Loaf: iPhone 17](https://useyourloaf.com/blog/iphone-17-screen-sizes) · [Learn UI: iOS 26 Design Guidelines](https://www.learnui.design/blog/ios-design-guidelines-templates.html)

- **The status bar is 54 pt tall on every Dynamic Island iPhone, but the reserved top area is larger: 59, 62 or 68 pt depending on model.** Lay out against the top safe area; use 54 pt only to redraw the status bar in a mockup. [iOS] [Community](https://mylarpwallet.com/guides/iphone-status-bar-dimensions) iOS 27 · [Community](https://useyourloaf.com/blog/iphone-17-screen-sizes) iOS 26
- **On notch iPhones and the 17e, status bar height equals the top safe area.** [iOS] [Community](https://mylarpwallet.com/guides/iphone-status-bar-dimensions) iOS 27
- **Keep fixed elements out of the home indicator's zone.** The bottom inset is 34 pt in portrait on every Face ID iPhone; Learn UI describes the indicator as owning "its own 21pt tall 'box' that no other fixed elements can be shown in". [iOS] [Community](https://useyourloaf.com/blog/iphone-17-screen-sizes) iOS 26 · [Community](https://www.learnui.design/blog/ios-design-guidelines-templates.html) iOS 26
- **iPads reserve 20 pt at the bottom and 32 pt at the top in both orientations.** [iPad] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 27.0

### Navigation bar
Source: [Modaal: System bars](https://docs.modaal.dev/articles/screen-design-constraints) · [Ivo Mynttinen: iOS Design Guidelines](https://ivomynttinen.com/blog/ios-design-guidelines) · [Appetite UI: Large title](https://www.appetiteui.com/glossary/large-title) · [Stack Overflow: UITabBar heights](https://stackoverflow.com/questions/25550831/whats-the-height-of-a-uitabbar-on-ios-8-ios-9-ios-10-and-ios-11)

- **iOS 26 inline navigation bar: 54 pt.** Its top sits at the top safe-area inset in iPhone portrait and on iPads, and 24 pt from the window top on iPhones in landscape. [iOS/iPad] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **iOS 26 large-title bar: 106 pt (54 + a 52 pt title row).** The title is 34 pt bold, 16 pt from the leading edge, and the bar collapses to 54 pt once content has scrolled 52 pt. [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **iOS 26 bar buttons are 44 pt glass circles, 16 pt from the side edge, top-aligned with the bar.** Items on one side share a single 44 pt capsule. [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Pre-iOS 26 the inline bar was 44 pt, and large titles add 52 pt (so 96 pt).** iOS 9–10 measured 64 pt including the 20 pt status bar. [iOS] [Community](https://www.appetiteui.com/glossary/large-title) · [Community](https://ivomynttinen.com/blog/ios-design-guidelines) iOS 12+ · [Community](https://stackoverflow.com/questions/25550831/whats-the-height-of-a-uitabbar-on-ios-8-ios-9-ios-10-and-ios-11) iOS 9–10
- **Pre-iOS 26 iPad bars were 6 pt taller (50 pt) from iOS 12 on, with large titles still adding 52 pt.** [iPad] [Community](https://ivomynttinen.com/blog/ios-design-guidelines) iOS 12+
- **The large-title text style is 34 pt.** [Community](https://www.appetiteui.com/glossary/large-title) · [Community](https://www.learnui.design/blog/ios-design-guidelines-templates.html) iOS 26

### Tab bar
Source: [Modaal: System bars](https://docs.modaal.dev/articles/screen-design-constraints) · [Simon Dziak: The 15 points under my iPhone tab bar](https://simondziak.com/writing/ios-tab-bar-measured) · [shayann07/liquidglass reference measurements](https://github.com/shayann07/liquidglass/blob/main/docs/research/reference-measurements.md) · [Learn UI](https://www.learnui.design/blog/ios-design-guidelines-templates.html) · [Stack Overflow](https://stackoverflow.com/questions/25550831/whats-the-height-of-a-uitabbar-on-ios-8-ios-9-ios-10-and-ios-11) · [Ivo Mynttinen](https://ivomynttinen.com/blog/ios-design-guidelines)

- **iOS 26 iPhone tab bar: a centered 62 pt capsule whose bottom edge is 21 pt above the window bottom, on every iPhone including the SE.** It hugs its tabs (274 pt wide with three) and narrows them before coming closer than 21 pt to a side edge. [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0 · [Community](https://www.learnui.design/blog/ios-design-guidelines-templates.html) iOS 26
- **Reserve 83 pt (21 + 62) at the bottom for content scrolling under an iOS 26 tab bar.** The capsule overlaps the 34 pt home-indicator inset, sitting 13 pt inside it. [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Measure the drawn pill, not the view: the `UITabBar` view is 68 pt tall, but the glass draws 15 pt above it.** The pill's top was 83.0 pt above the screen bottom on an iPhone 17 Pro Max (iOS 26.4) and an iPhone 18 Pro (iOS 27.0). [iOS] [Community](https://simondziak.com/writing/ios-tab-bar-measured) iOS 26.4/27.0
- **In landscape the iOS 26 tab bar is a 44 pt capsule, 20 pt above the bottom and at least 38 pt from each side.** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Tab labels are 11 pt SF.** [iOS] [Community](https://www.learnui.design/blog/ios-design-guidelines-templates.html) iOS 26
- **Device capture of the Phone app's iOS 26 tab bar:** a true capsule (radius = half height) 62.9–64.3 pt tall; resting selection indicator one tab wide and 56 pt tall (0.89 of the bar), drawn as a flat inset rather than glass; the held "lens" 73 pt tall (1.135×), about one item + 16 pt wide, 4.3 pt proud above and below, formed within 2 frames (≤66 ms) of touch-down and subsiding over 330–460 ms. [iOS] [Community](https://github.com/shayann07/liquidglass/blob/main/docs/research/reference-measurements.md) iOS 26 device
- **On iPadOS 26 the tab bar sits at the top.** Its frame is unmeasured. [iPad] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 27.0
- **Pre-iOS 26: 49 pt (iPhone and iPad, portrait and regular landscape), 32 pt in compact landscape (iOS 11+).** With a home indicator: 83 pt (49 + 34) portrait, 53 pt (32 + 21) landscape; on XS Max landscape, 70 pt (49 + 21). [iOS] [Community](https://stackoverflow.com/questions/25550831/whats-the-height-of-a-uitabbar-on-ios-8-ios-9-ios-10-and-ios-11) iOS 11
- **Pre-iOS 26 iPad tab bars were 50 pt from iOS 12 on, with labels beside the icons, plus 15 pt below on home-indicator iPads.** [iPad] [Community](https://ivomynttinen.com/blog/ios-design-guidelines) iOS 12+

### Toolbars
Source: [Modaal: System bars](https://docs.modaal.dev/articles/screen-design-constraints) · [Ivo Mynttinen](https://ivomynttinen.com/blog/ios-design-guidelines) · [seunghan91 iOS 27 component specs](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

- **iOS 26 bottom toolbar: glass capsules 48 pt tall, 28 pt from the side edges and 28 pt above the bottom edge.** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Pre-iOS 26 iPad toolbars were 50 pt (6 pt taller from iOS 12 on).** [iPad] [Community](https://ivomynttinen.com/blog/ios-design-guidelines) iOS 12+
- **A Figma-kit extraction lists the toolbar at 44 pt standard, 96 pt with a large title (collapsing to 44), 16 pt horizontal padding and a 44 pt minimum button width.** These are the pre-26 numbers and conflict with the measured 54/106 pt; treat them as unverified. [Community](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

### Margins, readable width and spacing
Source: [UIView.directionalLayoutMargins](https://developer.apple.com/documentation/uikit/uiview/directionallayoutmargins) · [UIViewController.systemMinimumLayoutMargins](https://developer.apple.com/documentation/uikit/uiviewcontroller/systemminimumlayoutmargins) · [UIView.readableContentGuide](https://developer.apple.com/documentation/uikit/uiview/readablecontentguide) · [UIStackView.spacing](https://developer.apple.com/documentation/uikit/uistackview/spacing) · [SwiftUI padding(_:_:)](https://developer.apple.com/documentation/swiftui/view/padding(_:_:)) · [SwiftUI VStack init](https://developer.apple.com/documentation/swiftui/vstack/init(alignment:spacing:content:)) · [Modaal](https://docs.modaal.dev/articles/screen-design-constraints) · [Use Your Loaf: Readable Content Guides](https://useyourloaf.com/blog/readable-content-guides) · [Fatbobman: spacing = nil](https://fatbobman.com/en/posts/spacing-of-swiftui) · [SwiftUI Field Guide: Padding](https://www.swiftuifieldguide.com/layout/padding)

- **A root view's margins come from the system minimum plus the safe area. Custom margins can only enlarge them.** "If the value for one system minimum margin is 20 points and you specify a value of 10… the view uses the value 20." Don't override `systemMinimumLayoutMargins`; opt out with `viewRespectsSystemMinimumLayoutMargins = false`. [Apple docs](https://developer.apple.com/documentation/uikit/uiviewcontroller/systemminimumlayoutmargins)
- **Use directional (leading/trailing) margins so they flip in right-to-left layouts.** [Apple docs](https://developer.apple.com/documentation/uikit/uiview/directionallayoutmargins)
- **Measured content margin: 16 pt on iPhone (SE, 16, 17); 20 pt in windows 669 pt wide and wider.** iPads and landscape iPhones were not measured. [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Lay single columns of text out in the readable content guide, not the layout margins.** It never extends past the margin guide, is centered in it, and its width is at most "the readable width defined for the current dynamic text size". For multiple columns, use its width to size the columns. [Apple docs](https://developer.apple.com/documentation/uikit/uiview/readablecontentguide)
- **Readable width tracks text size.** Measured on an iPad in landscape: 672 pt wide, inset 176 pt (~87 characters per line) at the default size, growing to 896 pt at the largest standard size. [iPad] [Community](https://useyourloaf.com/blog/readable-content-guides) iOS 9
- **`UIStackView.spacing` defaults to 0.** It is exact for fill distributions and a minimum for equal-spacing and equal-centering; negative values overlap. [Apple docs](https://developer.apple.com/documentation/uikit/uistackview/spacing)
- **SwiftUI's `padding()` with no length uses "a platform-specific default amount" chosen for the platform and presentation context.** SwiftUI Field Guide's web simulation uses 16, but that is not an Apple-stated iOS value. [Apple docs](https://developer.apple.com/documentation/swiftui/view/padding(_:_:)) · [Community](https://www.swiftuifieldguide.com/layout/padding)
- **SwiftUI stack `spacing: nil` is a per-pair default, not a constant 8.** Apple: the stack chooses "a default distance for each pair of subviews". Measured spacing next to `Text` is not 8 and isn't uniform; it varies by view type, hardware and platform. [Apple docs](https://developer.apple.com/documentation/swiftui/vstack/init(alignment:spacing:content:)) · [Community](https://fatbobman.com/en/posts/spacing-of-swiftui)

### Lists
Source: [Modaal: Margins and spacing](https://docs.modaal.dev/articles/screen-design-constraints) · [Learn UI](https://www.learnui.design/blog/ios-design-guidelines-templates.html) · [seunghan91 component specs](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

- **iOS 26 list rows: 52 pt for one line, 70.67 pt with a subtitle, text 16 pt in from the section edge.** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **iOS 26 inset-grouped sections: 16 pt from the side edges, corner radius 26 pt.** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **Row text: primary 17 pt regular; secondary 15 pt (or 12 pt), with tertiary 15 pt lighter still.** [iOS] [Community](https://www.learnui.design/blog/ios-design-guidelines-templates.html) iOS 26
- **A Figma-kit extraction lists rows at 36/44/58 pt (small/regular/large), padding 16 horizontal and 11 vertical, separator inset 16 pt.** Unverified pre-26 values that conflict with the measured 52 pt. [Community](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

### Search
Source: [Modaal](https://docs.modaal.dev/articles/screen-design-constraints) · [seunghan91 component specs](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

- **iOS 26 search field: 44 pt tall, 16 pt from the side edges.** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **A Figma-kit extraction gives the rounded search field as ~36 pt tall with a ~10 pt radius, placed in the navigation bar, inline, or in a floating bottom glass bar.** Unverified; conflicts with the 44 pt measured. [Community](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

### Sheets and alerts
Source: [HIG Sheets](https://developer.apple.com/design/human-interface-guidelines/sheets) · [UISheetPresentationController.Detent.medium()](https://developer.apple.com/documentation/uikit/uisheetpresentationcontroller/detent/medium()) · [preferredCornerRadius](https://developer.apple.com/documentation/uikit/uisheetpresentationcontroller/preferredcornerradius-3mb5) · [Modaal](https://docs.modaal.dev/articles/screen-design-constraints) · [seunghan91 component specs](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

- **Medium detent = "approximately half the height of the screen", and it is inactive in compact height.** Sheets always support the large (full-height) detent; adding medium lets the sheet rest at both, and medium alone stops it expanding to full height. [Apple docs](https://developer.apple.com/documentation/uikit/uisheetpresentationcontroller/detent/medium()) · [HIG Sheets](https://developer.apple.com/design/human-interface-guidelines/sheets)
- **Show a grabber on resizable sheets.** People drag it to resize or tap it to cycle through detents, and it works with VoiceOver. [HIG Sheets](https://developer.apple.com/design/human-interface-guidelines/sheets)
- **Leave the sheet corner radius to the system.** `preferredCornerRadius` defaults to `nil` and only applies while the sheet is frontmost. [Apple docs](https://developer.apple.com/documentation/uikit/uisheetpresentationcontroller/preferredcornerradius-3mb5)
- **Measured iOS 26 sheet: top corners 38 pt at the large detent, grabber 60×4 pt.** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **A Figma-kit extraction instead lists the grabber at 36×5 pt, 8 pt from the top, with top radius 34 pt (iPhone) / 38 pt (iPad) and detents of 25/50/100%.** Unverified; the grabber size conflicts with the measurement above. [Community](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)
- **Measured iOS 26 alert: 320 pt wide, radius 34 pt, text inset 30 pt from the sides.** The Figma-kit extraction lists the older 270 pt wide, 14 pt radius alert with 44 pt buttons. [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0 · [Community](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

### Buttons, controls and hit targets
Source: [HIG Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility) · [HIG Buttons](https://developer.apple.com/design/human-interface-guidelines/buttons) · [Modaal](https://docs.modaal.dev/articles/screen-design-constraints) · [Explore SwiftUI: ControlSize](https://exploreswiftui.com/library/view/controlsize) · [seunghan91 component specs](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

- **Give every button a hit region of at least 44×44 pt on iOS/iPadOS.** The HIG table lists 44×44 pt as the default control size and 28×28 pt as the minimum. [iOS/iPad] [HIG Buttons](https://developer.apple.com/design/human-interface-guidelines/buttons) · [HIG Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility)
- **Space controls apart: about 12 pt of padding around bezeled elements, about 24 pt around the visible edges of unbezeled ones.** [HIG Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility)
- **iOS 26 bordered buttons are capsules 34.33 pt tall (`.regular`) and 50.33 pt tall (`.large`).** [iOS] [Community](https://docs.modaal.dev/articles/screen-design-constraints) iOS 26.5/27.0
- **`.controlSize(.extraLarge)` is only bigger than `.large` on visionOS.** That is the comment in Explore SwiftUI's iOS sample. [Community](https://exploreswiftui.com/library/view/controlsize) iOS 26
- **Figma-kit extraction values (unverified, likely pre-26):** buttons 28/34/44/50/56 pt tall (mini/small/regular/large/XL) with radii 8/10/12/14/16; glass text button 44 pt tall as a pill; glass symbol button 44×44 circle; segmented control 32 pt; toggle 51×31 with a 27 pt thumb; slider track 4 pt with a 28 pt thumb; stepper 94×36; text field 44 pt tall, radius 10, 12 pt padding; wheel picker rows 32 pt; iPad sidebar 320 pt wide with 44 pt rows; menu rows 44 pt, radius 14, max width 250; popover min width 320, 12 pt arrow. [Community](https://raw.githubusercontent.com/seunghan91/ios27-design-system/main/skills/ios27-design/references/components.md)

### Keyboard
Source: [marybnq keyboard height gist](https://gist.github.com/marybnq/f716d7ab9598bad8035d7399f2f8a226) · [The Apple Wiki: iOS Keyboard](https://theapplewiki.com/wiki/Dev:IOS_Keyboard)

- **Never hard-code keyboard height. Heights vary by device class and by whether the predictive/accessory bar shows, and on notch phones they include the bottom safe area.** [iOS] [Community](https://gist.github.com/marybnq/f716d7ab9598bad8035d7399f2f8a226) iOS 14 era

#### Specs
Values in points, without / with the predictive or accessory bar. [Community](https://gist.github.com/marybnq/f716d7ab9598bad8035d7399f2f8a226) (2020) · [Community](https://theapplewiki.com/wiki/Dev:IOS_Keyboard)

| iPhone class | Portrait | Landscape |
|---|---|---|
| 4″ and 4.7″ (SE, 6–8) | 216 / 260 | 162 / 200 |
| 5.5″ Plus | 226 / 271 | 162 / 200 |
| 5.8″ X-class (X, XS, 11 Pro, 12 mini) | 291 / 336 | 171 / 209 |
| 6.1–6.5″ (XR, XS Max, 11, 11 Pro Max) | 301 / 346 | 171 / 209 |

#### Gaps
These iOS 26 metrics are not confirmed by any page opened for this chapter:
- **SF Symbols in bars:** default point size and scale in navigation bars, toolbars and tab bars (iOS 26 or earlier).
- **Keyboard:** heights on iOS 26 or on any 6.1″+ Dynamic Island iPhone. The table above stops at iOS 14-era devices.
- **Sheets:** grabber size and position. Modaal measured 60×4 pt; the Figma-kit extraction says 36×5 pt, 8 pt from the top. Also unconfirmed: medium-detent height in points, and sheet radius at the medium detent.
- **Inset-grouped lists:** the pre-26 corner radius and the section header/footer spacing, on any version.
- **Search bar:** the pre-26 `UISearchBar` height.
- **Bottom toolbar:** the iPhone height before iOS 26. Only the Figma kit's 44 pt claim was found.
- **iPad layout margins:** 20 pt regular-width margins on iOS 26. iPads were not measured; Apple's docs give 20 only as an example.
- **iPad tab bar:** the iPadOS 26 top tab bar's frame and height.
- **iPad readable width:** iOS 26 values. A developer-forum thread titled "readableContentGuide is too wide on iPads iOS 26.x" exists but was behind a verification wall.
- **SwiftUI defaults on iOS 26:** the `padding()` value (only a web simulation's 16 was found) and the stack spacing between common view pairs.
- **controlSize:** `.mini` and `.small` button heights on iOS 26.
- **Toggles and controls:** whether the iOS 26 toggle is still 51×31, and the segmented control and slider dimensions on iOS 26.
- **Landscape top inset:** Use Your Loaf (iOS 26) says 20 pt on the 17 family and Air; Modaal (iOS 26.5/27.0) says 0 on every iPhone.

## 17. Measured AppKit metrics and timings

These are AppKit's real defaults, read live from the frameworks instead of taken from documentation. Environment: macOS 27.2.1 (build 26B131), arm64; Apple Swift 6.4.2 (swiftlang-6.4.2.1.9) with the Command Line Tools SDK. Method: `swiftc -O` probes in which the host window was never ordered on screen, the activation policy was `.prohibited`, and user defaults were only read. The facts that matter most:
- Control widths derive from the title: about ½ × control height of padding per side, and no separate minimum width.
- Menus are 24 pt rows inside 5 pt top and bottom padding, with 11 pt separators. macOS 27 hides menu item images by default.
- A drag begins after a move of ≥5 pt; vertical drags in a table begin after >3 pt.
- System spacing is 8 pt, except 6 pt from a label to its field. The window margin is 20 pt, and corner adaptation adds 16 pt.
- The tooltip delay is 1.5 s, and button autorepeat waits 0.2 s and then repeats every 0.025 s.

Note on this Mac's user overrides, which affect some live values: `NSWindowResizeTime`=0.001, `NSAutomaticWindowAnimationsEnabled`=0, `KeyRepeat`=2, `InitialKeyRepeat`=15, and the app appearance is Dark. Where an override applies, the tables give both the live value and the value under the factory setting, injected through the argument domain (so no defaults were written).

### Interaction timings
Source: runtime probe; HIG context: [Pointing devices](https://developer.apple.com/design/human-interface-guidelines/pointing-devices), [Keyboards](https://developer.apple.com/design/human-interface-guidelines/keyboards), [Motion](https://developer.apple.com/design/human-interface-guidelines/motion)
- **Treat 0.5 s as the double-click window.** `NSEvent.doubleClickInterval` = 0.5 s. This is the user's setting, read live, so code must query it rather than hard-code 0.5. [Runtime: macOS 27.2.1] [mac]
- **Key-repeat values are user settings in 1/60 s ticks.** `InitialKeyRepeat` 15 → `keyRepeatDelay` 0.25 s, and `KeyRepeat` 2 → `keyRepeatInterval` 0.0333 s. These are this user's values, not factory values. [Runtime: macOS 27.2.1] [mac]
- **Tooltips appear after 1.5 s of hover.** The private `NSToolTipManager._toolTipDelay` = 1.5 s with `NSInitialToolTipDelay` unset. Its quick mode (immediate display after a tooltip was recently shown) exists as `_inQuickDisplayModeForWindow:`. The tooltip body uses the 11 pt system font, has a 6×2 pt content margin and sits 18 pt below the pointer (`toolTipYOffset`). [Runtime: macOS 27.2.1] [mac]
- **Autorepeat controls wait 0.2 s, then fire every 25 ms.** `NSCell.getPeriodicDelay` returns 0.2 / 0.025 s for the base, slider and scroller cells. The stepper is slower at 0.5 s / 0.1 s, so values don't race. [Runtime: macOS 27.2.1] [mac]
- **Spring-loaded targets open after 0.5 s of hovering during a drag.** `com.apple.springing.delay` = 0.5 in the global domain, and `com.apple.springing.enabled` = 1. [Runtime: macOS 27.2.1] [mac]
- **Explicit AppKit animations default to 0.25 s.** `NSAnimationContext.current.duration` = 0.25 both outside and inside `runAnimationGroup`. `allowsImplicitAnimation` defaults to false and `timingFunction` to nil. [Runtime: macOS 27.2.1] [mac]
- **Window frame animations scale sub-linearly with distance and are capped.** With the factory `NSWindowResizeTime` 0.2 (seconds per 150 px), `animationResizeTime` was 0.063 s for +30 px, 0.221 s for +150 px, 0.335 s for +300 px and 0.35 s for +1000 px. A diagonal +300×300 change took 0.335 s, the same as its larger axis. [Runtime: macOS 27.2.1] [mac]
- **Gesture recognition thresholds: magnify 0.3, rotate 20°.** These are the private `NSEvent.standardMagnificationThreshold` and `standardRotationThreshold`. `NSPanGestureRecognizer` hysteresis is 1 pt for the mouse and 10 pt for touch. [Runtime: macOS 27.2.1] [mac]
- **Accessibility display flags are read live from `NSWorkspace`.** On this Mac, Reduce Motion, Reduce Transparency, Increase Contrast, Differentiate Without Color, Invert Colors, VoiceOver and Switch Control were all off. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Item | Value | Method |
|---|---|---|
| Double-click interval | 0.5 s | `NSEvent.doubleClickInterval` |
| Key repeat delay / interval | 0.25 s / 0.0333 s (user: 15 / 2 ticks) | `NSEvent.keyRepeatDelay/Interval`, `defaults read -g` |
| Tooltip delay | 1.5 s | `NSToolTipManager` ivar `_toolTipDelay`, `_getDisplayDelay:inQuickMode:forView:` |
| Tooltip font / margin / y offset | system 11 pt / 6×2 / 18 | `toolTipAttributes`, `toolTipContentMargin`, `toolTipYOffset` (private) |
| Autorepeat (button, slider, scroller) | 0.2 s then 0.025 s | `NSCell.getPeriodicDelay(_:interval:)` |
| Autorepeat (stepper) | 0.5 s then 0.1 s | `NSStepperCell.getPeriodicDelay` |
| Spring-loading delay | 0.5 s | `defaults read -g com.apple.springing.delay` |
| `NSAnimationContext` duration | 0.25 s; implicit off; timing nil | `NSAnimationContext.current` |
| Window resize, factory 0.2 | +30 px 0.063 · +150 0.221 · +300 0.335 · +1000 0.35 s | `animationResizeTime(_:)` with `-NSWindowResizeTime 0.2` |
| Window resize, this user (0.001) | +150 px 0.0011 s · +1000 0.0029 s | same, live |
| Magnify / rotate threshold | 0.3 / 20° | `NSEvent` private class methods |
| Pan hysteresis mouse / touch | 1 / 10 pt | `NSPanGestureRecognizer._defaultMouseHysteresis/_defaultTouchHysteresis` |
| `NSDragCancelLimit` (registered) | 100000 | registration domain |
| `NSScrollAnimationEnabled` (registered) | 1 | registration domain |
| `AppleActionOnDoubleClick` | Maximize | global domain |

### Drag threshold
Source: runtime probe; HIG context: [Drag and drop](https://developer.apple.com/design/human-interface-guidelines/drag-and-drop)
- **A drag begins once the pointer moves 5 pt on either axis.** Both `NSPathControl` and `NSTableView` horizontal returned NO at 4.99 pt and YES at 5 pt. The test is per axis, not Euclidean: (4.5, 4.5) did not start a drag. [Runtime: macOS 27.2.1] [mac]
- **Table rows start a vertical drag sooner: >3 pt.** NSTableView returned NO at dy 3.0 and YES at 3.01. A diagonal (3.5, 3.5) started a drag because the vertical component passed 3. [Runtime: macOS 27.2.1] [mac]
- **Method.** Called the private `-_dragShouldBeginFromMouseDown:` with a synthetic mouse-down, then queued a `leftMouseDragged` at the offset and a mouse-up. No drag session was created. Neither AppKit nor `NSWindow +_mouseHysteresisCheck:…andDistance:` exposes a public constant. [Runtime: macOS 27.2.1] [mac]

### Scrolling
Source: runtime probe; HIG context: [Scroll views](https://developer.apple.com/design/human-interface-guidelines/scroll-views)
- **Overlay scrollers are the default style here.** `NSScroller.preferredScrollerStyle` = overlay, with `AppleShowScrollBars` unset. [Runtime: macOS 27.2.1] [mac]
- **Scroller widths are 17 pt at regular and larger; legacy small and mini are 13.** Overlay small and mini are 15. Content beside a legacy scroller should budget 17 pt. [Runtime: macOS 27.2.1] [mac]
- **A line scroll and the page overlap are both 10 pt.** `lineScroll`, `verticalLineScroll` and `horizontalLineScroll` are 10. `verticalPageScroll`, the amount kept visible when paging, is 10. [Runtime: macOS 27.2.1] [mac]
- **Elasticity is automatic on both axes; predominant-axis scrolling is on.** Elasticity is `.automatic` (0) and `usesPredominantAxisScrolling` is true. Swipe tracking from scroll events and mouse coalescing are enabled. [Runtime: macOS 27.2.1] [mac]
- **Scroll views adjust their insets automatically for titlebars and toolbars.** `automaticallyAdjustsContentInsets` is true on both NSScrollView and NSClipView. `autohidesScrollers` is false, `borderType` is none, and `drawsBackground` is true. Magnification is off by default, with a 0.25–4× range when enabled. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Control size | Legacy scroller | Overlay scroller | Method |
|---|---|---|---|
| mini | 13 | 15 | `NSScroller.scrollerWidth(for:scrollerStyle:)` |
| small | 13 | 15 | 〃 |
| regular | 17 | 17 | 〃 |
| large | 17 | 17 | 〃 |
| extraLarge | 17 | 17 | 〃 |

### Menus
Source: runtime probe; HIG context: [Menus](https://developer.apple.com/design/human-interface-guidelines/menus), [Context menus](https://developer.apple.com/design/human-interface-guidelines/context-menus), [The menu bar](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar)
- **Menu rows are 24 pt, with 5 pt of padding above and below the item list.** `NSMenu.size` is 34 for 1 item, 130 for 5 and 250 for 10, and an empty menu is 16×10. This confirms layout-type.md §7. [Runtime: macOS 27.2.1] [mac]
- **Separators are 11 pt; section headers are 24 pt.** One separator adds 11 and two add 22. `NSMenuItem.sectionHeader(title:)` adds a full 24 pt row. [Runtime: macOS 27.2.1] [mac]
- **macOS 27 hides menu item images unless the item opts in.** With `preferredImageVisibility` `.automatic`, an image adds no width, the same as `.hidden`. `.visible` adds a 21 pt image column. [Runtime: macOS 27.2.1] [mac]
- **Horizontal chrome is about 32 pt around the title.** A "Item" menu (title 26.5 pt) is 59 wide, and a 234.9 pt title gives 267. `showsStateColumn` defaults to true, but the column only takes width once an item has a state: a checkmark adds 14. [Runtime: macOS 27.2.1] [mac]
- **Key equivalents take a ~46 pt column; each extra modifier glyph adds 14.** ⌘X adds 46, and ⌥⇧⌘X adds 74. [Runtime: macOS 27.2.1] [mac]
- **A submenu arrow adds 31 pt, a badge 52 pt, and each indentation level 12 pt.** Measured with `NSMenuItemBadge(count:)` and `indentationLevel = 1`. [Runtime: macOS 27.2.1] [mac]
- **Menu text is the 13 pt system font; `minimumWidth` defaults to 0.** Setting an 11 pt menu font keeps 24 pt rows and only narrows the width. The menu bar font is also 13 pt, and `NSStatusBar.system.thickness` = 22. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Menu content | `NSMenu.size` (w×h) | Derived |
|---|---|---|
| empty | 16×10 | vertical padding 5+5 |
| 1 / 5 / 10 plain items | 59×34 / 59×130 / 59×250 | row 24 |
| 5 + 1 separator / + 2 separators | 59×141 / 59×152 | separator 11 |
| 5 + section header | 74×154 | header row 24 |
| 5 with image, automatic / hidden / visible | 59 / 59 / 80 wide | image column 21 (visible only) |
| 5 with ⌘ key equivalents / ⌥⇧⌘ | 105 / 133 wide | key column ≈46; +14 per modifier |
| 5, one item checked | 73 wide | state column 14 |
| 5, one submenu | 90 wide | arrow +31 |
| 5, one badge (3) | 111 wide | +52 |
| 5, one item indent 1 | 71 wide | +12 per level |
| 1 long title (234.9 pt text) | 267×34 | ≈32 horizontal chrome |
| Font / menu bar font / status bar | system 13 / 13 / 22 pt | `NSMenu.font`, `menuBarFont`, `NSStatusBar.thickness` |

### Buttons
Source: runtime probe; HIG context: [Buttons](https://developer.apple.com/design/human-interface-guidelines/buttons), [Disclosure controls](https://developer.apple.com/design/human-interface-guidelines/disclosure-controls), [Toggles](https://developer.apple.com/design/human-interface-guidelines/toggles)
- **Push buttons size to their title with about half the control height as padding per side.** Padding per side: mini ≈8.4, small ≈10, regular ≈12.3, large ≈14.3, extraLarge ≈18.3 (fitting width minus title width, ÷2). The "OK" and "Cancel" titles get the same padding. [Runtime: macOS 27.2.1] [mac]
- **There is no minimum push-button width beyond the padding.** A title-less push button is 34 wide at regular and "A" is 33, so "OK" fits in 43 pt. A minimum width is a layout decision, not an AppKit floor (NSAlert applies its own; see Alerts). [Runtime: macOS 27.2.1] [mac]
- **Push, glass, automatic, flexible-push, accessory-bar and accessory-bar-action buttons all share the same metrics.** "Tag" measures 32×16, 39×20, 46×24, 50×28 and 58×36 in every one of those styles. Exception: flexible push and glass are 13 tall at mini. [Runtime: macOS 27.2.1] [mac]
- **Toolbar-style (textured) buttons stop growing at regular.** They are 38×23 from regular up, with alignment insets of 1 top, 1 left, 2 bottom and 1 right. An image-only toolbar button is 26×23. [Runtime: macOS 27.2.1] [mac]
- **Checkboxes and radio buttons are 12/14/16/18/18 squares.** The title starts about 6 pt after the box at regular and large, and about 4 pt at small and mini. [Runtime: macOS 27.2.1] [mac]
- **The help button is a circle as tall as the control height.** It is 16/20/24/28/36. Push-disclosure squares are the same, while the disclosure triangle stays 13×13 at every size. [Runtime: macOS 27.2.1] [mac]
- **Badge (formerly inline) buttons are fixed at 28×18 and ignore the control size.** [Runtime: macOS 27.2.1] [mac]
- **Sizes don't change between Light and Dark.** Push buttons and switches gave identical fitting sizes under `.aqua` and `.darkAqua`. [Runtime: macOS 27.2.1] [mac]
- **Defaults: `focusRingType` `.default`, `borderShape` `.automatic`, `bezelStyle` resolving to push.** [Runtime: macOS 27.2.1] [mac]

#### Specs
Fitting size w×h (pt); alignment insets are 0 unless given as t,l,b,r. Titles use `systemFont(ofSize: systemFontSize(for:))` (9/11/13/13/13). Method: `fittingSize`, `intrinsicContentSize`, `alignmentRectInsets` in an unshown window.

| Button | mini | small | regular | large | extraLarge |
|---|---|---|---|---|---|
| push "OK" | 30×16 | 36×20 | 43×24 | 47×28 | 55×36 |
| push "Cancel" | 47×16 | 56×20 | 66×24 | 70×28 | 78×36 |
| push "Save to Another Location…" | 134×16 | 161×20 | 187×24 | 191×28 | 199×36 |
| push (no title) | 26×16 | 30×20 | 34×24 | 38×28 | 46×36 |
| push, SF Symbol only | 26×16 | 31×20 | 39×24 | 43×28 | 51×36 |
| glass / automatic / accessoryBar(Action) "Tag" | 32×16 | 39×20 | 46×24 | 50×28 | 58×36 |
| toolbar "Tag" (insets 1,1,2,1) | 28×16 | 33×19 | 38×23 | 38×23 | 38×23 |
| toolbar, image only | 18×16 | 22×19 | 26×23 | 26×23 | 26×23 |
| checkbox / radio, no title | 12×12 | 14×14 | 16×16 | 18×18 | 18×18 |
| checkbox / radio "Tag" | 32×12 | 37×14 | 44×16 | 46×18 | 46×18 |
| help | 16×16 | 20×20 | 24×24 | 28×28 | 36×36 |
| push disclosure | 16×16 | 20×20 | 24×24 | 28×28 | 36×36 |
| disclosure triangle | 13×13 | 13×13 | 13×13 | 13×13 | 13×13 |
| badge (inline) "Tag" | 28×18 | 28×18 | 28×18 | 28×18 | 28×18 |
| small square, image (insets 1,0,1,0) | 12×13 | 14×14 | 16×15 | 16×15 | 16×15 |
| circular, image | 12×8 | 17×14 | 23×17 | 27×21 | 35×29 |
| Title widths "OK"/"Cancel" | 13.2/30.1 | 15.9/36.0 | 18.4/41.6 | 18.4/41.6 | 18.4/41.6 |

### Pop-up buttons and segmented controls
Source: runtime probe; HIG context: [Pop-up buttons](https://developer.apple.com/design/human-interface-guidelines/pop-up-buttons), [Pull-down buttons](https://developer.apple.com/design/human-interface-guidelines/pull-down-buttons), [Segmented controls](https://developer.apple.com/design/human-interface-guidelines/segmented-controls)
- **The pop-up arrow area adds 16/20/24/28/34 pt over a push button with the same title.** Pop-up "A" is 39/48/57/65/79 wide against push "A" at 23/28/33/37/45. Pull-downs measure the same. [Runtime: macOS 27.2.1] [mac]
- **Each segment is as wide as a push button with that label.** A one-segment "X" control equals push "X" (23/28/33/37/45), and widths add per segment (two segments are 46/56/66/74/90). [Runtime: macOS 27.2.1] [mac]
- **All segment styles measure the same in macOS 27.** Automatic, separated, capsule, roundRect and texturedRounded all gave identical sizes. [Runtime: macOS 27.2.1] [mac]
- **An image pull-down in a toolbar is 145×24 at regular.** It uses the toolbar bezel with a `gear` symbol and grows 8 pt per size step. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Control | mini | small | regular | large | extraLarge |
|---|---|---|---|---|---|
| Pop-up / pull-down "A" | 39×16 | 48×20 | 57×24 | 65×28 | 79×36 |
| Arrow area (pop-up − push) | 16 | 20 | 24 | 28 | 34 |
| Segmented 1 / 2 / 3 × "X" | 23/46/69 ×16 | 28/56/84 ×20 | 33/66/99 ×24 | 37/74/111 ×28 | 45/90/135 ×36 |

### Sliders, steppers, switches, progress
Source: runtime probe; HIG context: [Sliders](https://developer.apple.com/design/human-interface-guidelines/sliders), [Steppers](https://developer.apple.com/design/human-interface-guidelines/steppers), [Toggles](https://developer.apple.com/design/human-interface-guidelines/toggles), [Progress indicators](https://developer.apple.com/design/human-interface-guidelines/progress-indicators)
- **Switches scale with control size, at a 2.25:1 aspect.** They are 36×16, 44×20, 54×24, 64×28 and 80×36. This corrects the "54×24 at every size" note in apple-evidence.md §2.3: setting `controlSize` before measuring changes the size. [Runtime: macOS 27.2.1] [mac]
- **Slider tracks are 4 pt at mini and small and 6 pt from regular up; knobs are horizontal capsules.** The knob is 16×12, 18×14, 20×16, 24×20 and 24×20 (`knobRect(flipped:)`). The large and extraLarge knob overhangs its 20 pt frame by 2 pt. [Runtime: macOS 27.2.1] [mac]
- **Tick marks turn small sliders' knobs into narrow pointers.** At mini and small the knob becomes 8×16 and 10×18, and the height grows to 16 and 18. From regular up the knob is unchanged. Ticks are 2×2 pt dots. [Runtime: macOS 27.2.1] [mac]
- **Circular sliders follow the control height.** They are 16, 20, 24, 28 and 36 square, and vertical sliders are 12, 14, 16, 20 and 20 wide. [Runtime: macOS 27.2.1] [mac]
- **Steppers are 13×16, 17×20, 20×24, 23×28 and 30×36.** [Runtime: macOS 27.2.1] [mac]
- **Bar progress indicators are 12 pt (mini, small) or 20 pt (regular+) tall; spinners are 10, 16 or 32 pt.** Large and extraLarge spinners stay 32. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Control | mini | small | regular | large | extraLarge | Method |
|---|---|---|---|---|---|---|
| Switch | 36×16 | 44×20 | 54×24 | 64×28 | 80×36 | `fittingSize` |
| Slider height, no ticks / with ticks | 12 / 16 | 14 / 18 | 16 / 16 | 20 / 20 | 20 / 20 | `fittingSize` |
| Slider knob, no ticks | 16×12 | 18×14 | 20×16 | 24×20 | 24×20 | `NSSliderCell.knobRect(flipped:)` |
| Slider knob, ticks | 8×16 | 10×18 | 20×16 | 24×20 | 24×20 | 〃 |
| `knobThickness` (no ticks / ticks) | 16 / 8 | 18 / 10 | 20 / 20 | 24 / 24 | 24 / 24 | `NSSlider.knobThickness` |
| Track thickness | 4 | 4 | 6 | 6 | 6 | `barRect(flipped:)` |
| Tick mark | 2×2 | 2×2 | 2×2 | 2×2 | 2×2 | `rectOfTickMark(at:)` |
| Circular slider | 16 | 20 | 24 | 28 | 36 | `fittingSize` |
| Stepper | 13×16 | 17×20 | 20×24 | 23×28 | 30×36 | `fittingSize` |
| Progress bar height | 12 | 12 | 20 | 20 | 20 | `fittingSize` |
| Spinner | 10 | 16 | 32 | 32 | 32 | `fittingSize` |

### Text-entry controls, pickers, wells, paths, levels
Source: runtime probe; HIG context: [Text fields](https://developer.apple.com/design/human-interface-guidelines/text-fields), [Search fields](https://developer.apple.com/design/human-interface-guidelines/search-fields), [Combo boxes](https://developer.apple.com/design/human-interface-guidelines/combo-boxes), [Token fields](https://developer.apple.com/design/human-interface-guidelines/token-fields), [Pickers](https://developer.apple.com/design/human-interface-guidelines/pickers), [Color wells](https://developer.apple.com/design/human-interface-guidelines/color-wells), [Path controls](https://developer.apple.com/design/human-interface-guidelines/path-controls), [Gauges](https://developer.apple.com/design/human-interface-guidelines/gauges), [Rating indicators](https://developer.apple.com/design/human-interface-guidelines/rating-indicators)
- **Search fields and combo boxes follow button heights; text fields cap at 24.** Search and combo are 16/20/24/28/36. Text, secure and rounded-bezel fields are 20/22/24/24/24 with the matching font set. The token field is 19/22/24/24/24, which matches layout-type.md §7's 19 at mini. [Runtime: macOS 27.2.1] [mac]
- **Labels carry 2 pt horizontal alignment insets.** `NSTextField(labelWithString:)` has insets 0,2,0,2 (t,l,b,r), so its frame is 4 pt wider than its text. Label heights are 11/14/16. [Runtime: macOS 27.2.1] [mac]
- **Date pickers in text-and-stepper style match button heights, with uneven insets.** They are 117×16, 140×20, 161×24, 164×28 and 171×36, with alignment insets up to 4,0,0,3. The text-only style is 16/19/21/21/21 tall. The clock-and-calendar style is fixed at 277×148. [Runtime: macOS 27.2.1] [mac]
- **Color wells are 2:1 (default, minimal) or 3:1 (expanded) at the control height.** Default and minimal: 32×16, 40×20, 48×24, 56×28, 72×36. Expanded: 48×16, 60×20, 72×24, 84×28, 108×36. [Runtime: macOS 27.2.1] [mac]
- **Path controls are 18/20/22 tall; large and extraLarge reuse 22.** The pop-up path style is 16/22/25/25 with alignment insets up to 2,3,4,3. At extraLarge it reported a height of 0 (unsupported). [Runtime: macOS 27.2.1] [mac]
- **Level indicators ignore the control size.** Capacity styles are 18 tall (16 plus a 2 pt bottom inset), relevancy is 12, and rating is 60×12 (five 12 pt stars). [Runtime: macOS 27.2.1] [mac]

#### Specs
Heights in pt; widths where intrinsic. Method: `fittingSize` with `controlSize` and the matching system font.

| Control | mini | small | regular | large | extraLarge |
|---|---|---|---|---|---|
| NSTextField / secure / rounded bezel | 20 | 22 | 24 | 24 | 24 |
| NSTokenField | 19 | 22 | 24 | 24 | 24 |
| NSSearchField | 16 | 20 | 24 | 28 | 36 |
| NSComboBox | 16 | 20 | 24 | 28 | 36 |
| Label (insets 0,2,0,2) | 11 | 14 | 16 | 16 | 16 |
| Date picker, text+stepper | 117×16 | 140×20 | 161×24 | 164×28 | 171×36 |
| Date picker, text | 104×16 | 123×19 | 141×21 | 141×21 | 141×21 |
| Date picker, clock+calendar | 277×148 | = | = | = | = |
| Color well default / minimal | 32×16 | 40×20 | 48×24 | 56×28 | 72×36 |
| Color well expanded | 48×16 | 60×20 | 72×24 | 84×28 | 108×36 |
| Path control standard (/Users/Shared) | 253×18 | 259×20 | 265×22 | 265×22 | 265×22 |
| Path control pop-up | 122×16 | 125×22 | 130×25 | 130×25 | (0) |
| Level indicator capacity / relevancy / rating | 18 / 12 / 60×12 | = | = | = | = |

### Tables and outlines
Source: runtime probe; HIG context: [Lists and tables](https://developer.apple.com/design/human-interface-guidelines/lists-and-tables), [Outline views](https://developer.apple.com/design/human-interface-guidelines/outline-views), [Sidebars](https://developer.apple.com/design/human-interface-guidelines/sidebars)
- **Table rows are 24 pt in the automatic, inset and full-width styles, whatever the row-size style.** Small, medium and large all gave 24. A programmatic `NSTableView()` defaults to `rowSizeStyle` `.custom` with `rowHeight` 24. [Runtime: macOS 27.2.1] [mac]
- **Only source lists switch rows to 24/32/40 for small/medium/large.** `.default` resolves to medium, so 32. This confirms layout-type.md §7. [Runtime: macOS 27.2.1] [mac]
- **The plain style keeps legacy 17 pt rows once a row-size style is set.** It is 24 with `.custom`. [Runtime: macOS 27.2.1] [mac]
- **Inset and automatic tables add 10 pt above the first row and start cell content 16 pt in.** Full-width starts cells at 6 and plain at 8, with no top inset. [Runtime: macOS 27.2.1] [mac]
- **Intercell spacing is 17×0 and the header is 28 tall.** Selection highlight is `.regular` (`.sourceList` for source lists), with no grid lines and no alternating rows by default. [Runtime: macOS 27.2.1] [mac]
- **Outline indentation is 13 pt per level, 12 in a source list.** `indentationMarkerFollowsCell` is true. [Runtime: macOS 27.2.1] [mac]
- **Group rows are 28 pt in tables and 19 pt in source lists, with extra space above later groups.** In source lists the second group starts 13 pt below the last child, and in automatic or inset outlines 20 pt below. [Runtime: macOS 27.2.1] [mac]
- **The source-list selection is an accent-colored pill inset 10 pt on each side.** It spans the full 24 pt row with a corner radius of ≈8 pt (7.7 measured at 4×, ±0.9). It rendered as `#0070F5` in Light and `#007AFF` in Dark. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Style | Default row | small / medium / large | Row 0 y | Cell x | Group row | Method |
|---|---|---|---|---|---|---|
| automatic | 24 | 24 / 24 / 24 | 10 | 16 | 28 | `rect(ofRow:)`, `view(atColumn:row:)` |
| inset | 24 | 24 / 24 / 24 | 10 | 16 | 28 | 〃 |
| fullWidth | 24 | 24 / 24 / 24 | 0 | 6 | — | 〃 |
| sourceList | 24 (custom), 32 (default) | 24 / 32 / 40 | 10 | 16 | 19 | 〃 |
| plain | 24 (custom) | 17 / 17 / 17 | 0 | 8 | — | 〃 |
| All | intercell 17×0 · header 28 · indent 13 (source list 12) | | | | | `intercellSpacing`, `headerView.frame`, `indentationPerLevel` |

### Layout, spacing and layout regions
Source: runtime probe; HIG context: [Layout](https://developer.apple.com/design/human-interface-guidelines/layout), [Split views](https://developer.apple.com/design/human-interface-guidelines/split-views), [Boxes](https://developer.apple.com/design/human-interface-guidelines/boxes)
- **Standard spacing is 8 pt between controls, horizontally and vertically, at every control size.** Measured with `constraint(equalToSystemSpacingAfter:)` and `…Below:` (multiplier 1) between views, regular buttons and small buttons. [Runtime: macOS 27.2.1] [mac]
- **A label sits 6 pt before its text field.** System spacing from a label to an `NSTextField` resolved to 6 horizontally (8 vertically). [Runtime: macOS 27.2.1] [mac]
- **The window edge margin is 20 pt.** The VFL `|-[a]-[b]` gave a leading inset of 20 and a gap of 8, and `V:|-[a]` gave a top inset of 20. `NSStackView` spacing is 8 with zero edge insets, and `NSGridView` row and column spacing are 6. These confirm layout-type.md §6. [Runtime: macOS 27.2.1] [mac]
- **Layout-region margins are 20 pt on the sides and bottom, and corner adaptation adds the 16 pt window radius.** The `.margins` region is inset 20 at the sides and bottom. `cornerAdaptation: .horizontal` makes the sides 36, and `.vertical` makes the bottom 36. `.safeArea` with adaptation insets 16. [Runtime: macOS 27.2.1] [mac]
- **With full-size content, the safe area top is the titlebar (32) and the horizontal corner adaptation clears the traffic lights.** The safe area becomes left 78 and right 16. Margins add 10 below the titlebar (top 42). In a titled window without full-size content, the margins' top inset is 10. [Runtime: macOS 27.2.1] [mac]
- **The titlebar is 32 pt for standard windows, 24 for utility panels and 19 for HUD panels.** Measured with `NSWindow.frameRect(forContentRect:styleMask:)`. [Runtime: macOS 27.2.1] [mac]
- **Split-view dividers are thick 9, thin 1 and pane splitter 10.** A bare `NSSplitView` defaults to thick, while `NSSplitViewController` defaults to thin. [Runtime: macOS 27.2.1] [mac]
- **Split items: the sidebar minimum is 144, the inspector is fixed at 270, and holding priorities are 260, 261 and 250.** Sidebar 260, inspector 261, content 250. Sidebars and inspectors can collapse, and sidebars allow full-height layout. This confirms layout-type.md §8. [Runtime: macOS 27.2.1] [mac]
- **NSBox titles use the 11 pt system font and contents sit 5 pt inside.** `contentViewMargins` is 5×5, the title rect is 14 tall at x 7, and the box type is primary. A separator box's fitting height is 5. [Runtime: macOS 27.2.1] [mac]
- **New windows default to a 0×32 `minSize`.** `contentMinSize` is 0×0, the titlebar separator style is automatic, and the toolbar style is automatic. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Item | Value | Method |
|---|---|---|
| System spacing (views, buttons, small buttons) | 8 h / 8 v | `equalToSystemSpacingAfter/Below` |
| System spacing label → field | 6 h / 8 v | same |
| VFL edge / sibling / top | 20 / 8 / 20 | `constraints(withVisualFormat:)` |
| NSStackView / NSGridView | 8 / 6×6 | `spacing`, `rowSpacing`, `columnSpacing` |
| Margins region, titled window | t10 l20 b20 r20 (h-adapt l/r 36; v-adapt b 36) | `edgeInsets(for: .margins(cornerAdaptation:))` |
| Safe region, titled window | 0 (h-adapt l/r 16; v-adapt b 16) | `edgeInsets(for: .safeArea(…))` |
| Full-size content: safe / margins top | 32 / 42; h-adapt safe l78 r16, margins l98 r36 | same |
| Full-size + empty unified toolbar: safe / margins top | 66 / 79; h-adapt safe l88, margins l108 | same (unshown window) |
| Titlebar height titled / utility / HUD | 32 / 24 / 19 | `frameRect(forContentRect:styleMask:)` |
| Split divider thick / thin / paneSplitter | 9 / 1 / 10 | `dividerThickness` |
| Sidebar / inspector / content items | min 144 · 270=270 · −1; holding 260 / 261 / 250 | `NSSplitViewItem` |
| NSBox | title 11 pt, margins 5×5, title rect h 14 at x 7, radius 0 | `titleFont`, `contentViewMargins`, `titleRect` |

### Focus ring and caret
Source: runtime probe; HIG context: [Focus and selection](https://developer.apple.com/design/human-interface-guidelines/focus-and-selection), [Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility)
- **The keyboard focus ring sits 3 pt outside the shape with a 0.5 pt overlap inside.** It is a flat band at 50% alpha with no feathering. Measured by filling a rect, and a 6 pt-radius rounded rect, with `NSFocusRingPlacement.only` into a 2× bitmap: the band covers 6 px outside and 1 px inside the edge, and the interior stays clear. [Runtime: macOS 27.2.1] [mac]
- **The ring color is `keyboardFocusIndicatorColor`.** Light `#0067F4` and Dark `#1AA9FF`, both at α 0.498. The ring geometry is the same in both appearances. [Runtime: macOS 27.2.1] [mac]
- **Views get `focusRingType` `.default` unless they opt out.** `focusRingMaskBounds` read 0 on unshown controls, so use the drawing measurement above. [Runtime: macOS 27.2.1] [mac]
- **The text caret is a 2 pt-wide bar with 1.1 pt corner radius, drawn in `textInsertionPointColor` (#007AFF).** It is an `NSTextInsertionIndicator`, 2×17 for a 17 pt line, with automatic mode options by default. [Runtime: macOS 27.2.1] [mac]

### Alerts, popovers, titlebar accessories
Source: runtime probe; HIG context: [Alerts](https://developer.apple.com/design/human-interface-guidelines/alerts), [Popovers](https://developer.apple.com/design/human-interface-guidelines/popovers), [Windows](https://developer.apple.com/design/human-interface-guidelines/windows)
A later sweep on the same build (`apple-layout.md` §3) found the 260 pt layout for every message, button and accessory combination it tried, with the icon always above the text; the 520 pt layout below is the legacy path some long-message, three-button alerts still take.
- **Short alerts use a compact 260 pt-wide centered layout.** The 64 pt icon is centered at the top (`alert.icon` is a 128 pt image drawn at 64), and text runs 220 wide at x 20. The window is 176 tall for the message alone and 202 with informative text. [Runtime: macOS 27.2.1] [mac]
- **In compact alerts, two buttons split the width.** Each is 110×28 with an 8 pt gap and 16 pt insets. Three or more buttons stack vertically at full width (228×28, 6 pt gap). A single button is 228 wide. [Runtime: macOS 27.2.1] [mac]
- **Long alerts switch to a 520 pt-wide layout with the icon on the left.** The icon is 64 pt at x 20, text is 408 wide at x 92, and buttons are right-aligned 16 pt from the edge with 8 pt gaps. "Don't Save" moves to the leading side at x 88. The switch was triggered here by a long message with three buttons [INFERENCE: text length decides]. [Runtime: macOS 27.2.1] [mac]
- **Alert buttons are large size (28 pt), with a ≈91 pt minimum width in the wide layout.** "Save" measured 91, "Cancel" 96 and "Don't Save" 120 [INFERENCE: minimum from "Save"]. The first button gets Return, Cancel gets Esc, and Don't Save gets ⌘D (`keyEquivalent` "d"). [Runtime: macOS 27.2.1] [mac]
- **The alert message is bold 13 pt, and informative text and buttons are regular 13 pt.** (`.SFNS-Bold` / `.SFNS-Regular`.) [Runtime: macOS 27.2.1] [mac]
- **Popovers inherit their appearance, animate by default and are application-defined.** `appearance` is nil, `animates` true, `behavior` `.applicationDefined`, `contentSize` 0×0 and `hasFullSizeContent` false. [Runtime: macOS 27.2.1] [mac]
- **Titlebar accessories default to `.bottom`, auto-size, and have no full-screen minimum height.** `fullScreenMinHeight` is 0. [Runtime: macOS 27.2.1] [mac]

#### Specs
| Alert | Window (w×h) | Icon | Buttons |
|---|---|---|---|
| "Delete?" + OK/Cancel | 260×176 | 64 at top center | 2 × 110×28, gap 8, inset 16 |
| + informative line | 260×202 | 〃 | 〃 |
| one button | 260×176 | 〃 | 228×28 |
| four buttons | 260×278 | 〃 | stacked 228×28, gap 6 |
| long message + Save/Cancel/Don't Save | 520×222 | 64 at left (x 20) | Save 91, Cancel 96 (right, gap 8, inset 16); Don't Save 120 at x 88 |

### System colors (macOS)
Source: runtime probe; HIG context: [Color](https://developer.apple.com/design/human-interface-guidelines/color), [Dark mode](https://developer.apple.com/design/human-interface-guidelines/dark-mode)
- **System hues are lighter and more saturated in Dark.** For example, systemRed is `#FF383C` → `#FF4245` and systemBlue `#0088FF` → `#0091FF`. Resolve them at draw time and never cache one appearance's value. [Runtime: macOS 27.2.1] [mac]
- **`controlAccentColor` (`#007AFF`, Multicolor accent) is not `systemBlue` (`#0088FF`) in macOS 27.** Use the accent for selection and emphasis, and systemBlue only as a hue. [Runtime: macOS 27.2.1] [mac]
- **macOS has no `systemGray2`–`systemGray6`.** NSColor exposes only `systemGray`. The grays 2–6 are iOS-only. [Runtime: macOS 27.2.1] [mac]
- **Label and fill tiers are one ink at falling alpha.** Light uses black at 0.847, 0.498, 0.259, 0.098 and 0.047. Dark uses white at 0.847, 0.549, 0.247, 0.098 and 0.047. See appearance.md §1. [Runtime: macOS 27.2.1] [mac]
- **The emphasized selection is `#0064E1` in Light and `#0059D1` in Dark; unemphasized is `#DCDCDC` / `#464646`.** [Runtime: macOS 27.2.1] [mac]

#### Specs
Method: `NSAppearance(named:).performAsCurrentDrawingAppearance { color.usingColorSpace(.sRGB) }`. Hex is rounded sRGB; α is listed when below 1. Multicolor accent. The high-contrast appearances, resolved by name, returned the same values, so they are omitted.

| Color | Light (Aqua) | Dark (DarkAqua) |
|---|---|---|
| systemRed | #FF383C | #FF4245 |
| systemOrange | #FF8D28 | #FF9230 |
| systemYellow | #FFCC00 | #FFD600 |
| systemGreen | #34C759 | #30D158 |
| systemMint | #00C8B3 | #00DAC3 |
| systemTeal | #00C3D0 | #00D2E0 |
| systemCyan | #00C0E8 | #3CD3FE |
| systemBlue | #0088FF | #0091FF |
| systemIndigo | #6155F5 | #6D7CFF |
| systemPurple | #CB30E0 | #DB34F2 |
| systemPink | #FF2D55 | #FF375F |
| systemBrown | #AC7F5E | #B78A66 |
| systemGray | #8E8E93 | #98989D |
| systemGray2–6 | not on macOS | not on macOS |
| controlAccentColor | #007AFF | #007AFF |
| labelColor | #000000 α0.847 | #FFFFFF α0.847 |
| secondaryLabelColor | #000000 α0.498 | #FFFFFF α0.549 |
| tertiaryLabelColor | #000000 α0.259 | #FFFFFF α0.247 |
| quaternaryLabelColor | #000000 α0.098 | #FFFFFF α0.098 |
| quinaryLabelColor | #000000 α0.047 | #FFFFFF α0.047 |
| separatorColor | #000000 α0.100 | #FFFFFF α0.120 |
| systemFill / secondary / tertiary / quaternary / quinary | #000000 α0.098 / 0.078 / 0.047 / 0.027 / 0.008 | #FFFFFF α0.098 / 0.078 / 0.047 / 0.027 / 0.008 |
| selectedContentBackgroundColor | #0064E1 | #0059D1 |
| unemphasizedSelectedContentBackgroundColor | #DCDCDC | #464646 |
| selectedTextBackgroundColor | #B3D7FF | #3F638B |
| windowBackgroundColor | #FFFFFF | #1E1E1E |
| controlBackgroundColor | #FFFFFF | #1E1E1E |
| textBackgroundColor | #FFFFFF | #1E1E1E |
| underPageBackgroundColor | #F6F6F6 | #282828 |
| alternatingContentBackgroundColors | #FFFFFF, #F4F5F5 | #1E1E1E, #FFFFFF α0.047 |
| controlColor | #FFFFFF | #FFFFFF α0.247 |
| controlTextColor | #000000 α0.847 | #FFFFFF α0.847 |
| placeholderTextColor | #000000 α0.498 | #FFFFFF α0.549 |
| gridColor | #E6E6E6 | #1A1A1A |
| linkColor | #0068DA | #419CFF |
| findHighlightColor | #FFFF00 | #FFFF00 |
| keyboardFocusIndicatorColor | #0067F4 α0.498 | #1AA9FF α0.498 |
| textInsertionPointColor | #007AFF | #007AFF |

#### Gaps
- **Text-caret blink timing.** `NSTextInsertionPointBlinkPeriodOn/Off` are unset and not in the registration domain. A standalone `NSTextInsertionIndicator` ran no animations in an unshown, non-key window, and a key window would need the app shown and activated, which the probe rules forbid.
- **Menu item selection flash.** There is no public API. The private `-[NSMenu _performActionWithHighlightingForItemAtIndex:…]` exists, but its timing isn't readable without showing a menu.
- **Inset, full-width and plain table selection shape.** Their selection didn't render through `cacheDisplay` in an unshown window (only source lists drew), so the radius and insets for those styles are not established.
- **Popover arrow size and sheet default widths.** Both need a presented window on screen.
- **Toolbar heights.** The 66 pt full-size-plus-toolbar inset came from an empty, never-shown `NSToolbar`. For real heights see layout-type.md §8 (52 unified / 40 compact / 68 expanded).
- **High-contrast colors.** Resolving under `.accessibilityHighContrast(Dark)Aqua` returned the standard values. The true Increase Contrast values need the system setting turned on, which is a user-defaults change.
- **Factory key-repeat values.** NSEvent returns this user's settings (15 / 2 ticks), and the factory defaults weren't readable without changing defaults.
- **`focusRingMaskBounds`.** It returned 0 on unshown controls, so the ring geometry above comes from drawing instead.

## 18. Where Stencil departs from this

A review list, not a ruling: each item names an Apple practice from this file, where Stencil's current convention (SKILL.md, kit, Tern) differs, and what to weigh. Some departures are deliberate (a terminal is not a document app); decide each one explicitly and record the decision in SKILL.md.

| Apple practice | Stencil today | Weigh |
|---|---|---|
| Menu items and buttons use title-style capitalization (§9 Menus, Buttons) | Kit menus, palette commands and buttons are sentence case ("Split right", "Move pane to tab…"); only native menu-bar items are Title Case (SKILL §3) | The HIG lets an app pick a style if it's consistent (§8 Writing), but asks for title case in menus specifically. Our context menus sit beside native ones on macOS |
| Context menus hide unavailable items; the menu bar dims them (§9) | Kit `Menu` supports dimmed rows (`MenuItem::disabled`) in any menu, context menus included | Audit context menus for dimmed rows; hide them instead (Cut/Copy/Paste excepted on macOS) |
| A context menu has about three groups at most; icons for all items of a group or none, used sparingly (§9) | Tern's pane menu has four groups with an icon on every row | Trim groups; consider icons only on the groups that need scanning |
| Tooltips explain the action, start with a verb, don't repeat the control's name, ≤60–75 characters, sentence case, no period (§14 Offering help) | Tooltips are `"Label  ⌘B"`: the control's name plus its shortcut (SKILL §7) | The name-only form repeats the label for labeled controls; for icon-only buttons it is the label. Keep the keycap; write a verb phrase where the name alone doesn't explain |
| macOS: checkbox for a single setting, switch only for emphasized or group settings (§12 Toggles) | Settings toggles are iOS-style switches (SKILL §5) | Our settings follow System Settings' grouped-form look, where the HIG allows mini switches in single rows; checkboxes elsewhere |
| Settings open from the App menu and ⌘, in a settings window titled after its pane, never from a toolbar button (§14 Settings) | Tern's settings are a sheet over the panel; the studio layout puts a Preferences gear beside the tab filter (SKILL §1) | The sheet is a deliberate design; the toolbar gear is the clearer departure |
| Avoid controls or critical information at the bottom of a window [mac] (§3 Layout) | The dock layout puts the tab bar, command field and bell at the window's foot (SKILL §1, dock.css) | The dock layout is opt-in; keep every dock command reachable from the menu bar and palette |
| Keyboard focus only for content (fields, list items); Full Keyboard Access reaches buttons (§7 Focus) | `:focus-visible` rings on any focusable control after keyboard use (SKILL §5) | Consistent with web-style navigation; check that list rows use a row highlight, not a ring |
| Sidebar icons follow the system accent color [mac] (§11 Sidebars) | Nav-row icons are ink (`--t3`/`--t2`), the active row a lifted card | Deliberate monochrome; revisit if sidebars should read as native source lists |
| Spinners never become bars; background-work spinners go unlabelled [mac] (§13 Progress) | Busy state shows in place with a label ("Committing…") (SKILL §5) | In-place labels are for foreground actions people started; keep background work unlabelled |
| Hierarchy by weight at the same size; avoid light weights (§3) | Weights 400/500/550, emphasis 400→550 at the same size (SKILL §3) | Aligned |
| Sans for all interface text; SF Mono only for code and terminal content (§3, apple-evidence §3.4) | Geist for all interface text, Ioskeley Mono Term for code and terminal content only (SKILL §3) | Aligned on roles; the face is the next row |
| Prefer the system font; SF Pro is the system font on macOS; use a custom font sparingly (§3 Typography — system fonts, §15 Widgets) | Geist on every platform, macOS included, never `system-ui`/SF (SKILL §3) | Deliberate: Geist is the house face, chosen for its look. Geist 13px matches SF 13pt in width, x-height and cap height (layout-type), so AppKit's sizes carry over; tracking is set per role, since Geist has no tracking table |
| Use readability margins to limit line length; the measure scales with text size (§1 WWDC17 812) | Copy blocks cap at ~66ch; omp's chat reads on an 880px measure at 14px (Reader; Wide 1000px, Full the pane's), its composer 736px, Spine 760px prose in a 920px column (SKILL §3, layout-type §2) | Deliberate for the chat transcript, ~95–100 characters a line `~`; keep the cap on other reading copy |
| Support Reduce Motion and Reduce Transparency (§0 Accessibility and adaptivity, §8 Accessibility) | Tern, Reel and stencil-app honor neither: no reduced-motion paths and no opaque variants; the engine keeps both capabilities for other hosts, and Increase Contrast is routed (SKILL §6, §8) | Deliberate; motion must still never be the only channel (touches §10) |
| Avoid adding motion to frequent interactions; SwiftUI's springs last .5 s (§6 Motion principles; apple-craft §9) | Tern's pane rearrangements animate: split and close 180 ms, move 250 ms, zoom 310 ms, each critically damped and 97% there by then; a shrinking pane's grid rewraps frame by frame; only the tab carousel keeps .42 s (SKILL §6, touches §2) | Deliberate: the motion shows where panes went, kept short enough that no key waits on it and free of overshoot or a landing snap |
| Keyboard focus: a ring for a text or search field, a highlight in a list (§7 Focus and selection) | A Tern pane's focus is the 1px `--grad` stripe along its top in every layout, filling in from the side focus came from while the old one drains (.26 s); cards wear no accent ring (SKILL §1, §6) | Deliberate: the practice covers fields and list items, not panes; the travelling stripe tells where focus landed, keyboard moves included |
| Apply color sparingly on glass, reserving it for status and primary actions (§4 Liquid Glass color, Color: best practices) | omp's thinking level heats through a hue per level with a flowing texture, a breathing glow from high and a flicker at max; the composer's effort ring keeps omp's level colors (touches §9) | Deliberate exception to color-for-meaning-only and the no-colored-glow rule; the shadow lint's `allow` marks the glow. Keep it to the level control |
| In menus a symbol introduces a group and text does the rest; icons for all items of a group or none (§9 Menus) | A Tern tab shows one icon per block, in order, the focused one beside the title and each in its own state; working ones pulse as a wave into the title (SKILL §1) | Deliberate: the ordered stack shows a split tab's blocks and their states at a glance; never one icon and a count |
| An alert's corner radius is 26 pt with buttons 16 pt in [Runtime] (apple-layout §3) | `.mdl-alert` radius is 16 + `--ctl-h` / 2 = 30, concentric with its 28px capsules (SKILL §5 Modal composition) | Deliberate: the house nesting rule (inner = outer − inset) and Apple's own concentricity guidance for buttons in a sheet's corners (WWDC25 323 @17:09) over the measured 26; revisit if 30 reads soft beside native alerts |
| Alert message 13 pt bold; Save-dialog title 14 pt bold (apple-layout §3, §4) | Modal titles `.mdl-t` 15/550 (SKILL §3 titles 15–17 at 550) | Deliberate: the house title step (15–17 at 550, no weight above 550) holds in every modal; size and weight together carry what Apple does with weight alone |
| Compact alerts center their text under a centered icon [Runtime] (apple-layout §3) | Alerts are always left-aligned and have no icon (SKILL §5) | Aligned with the iconless sheet alert and the kit, which draws every alert left; nothing is left to center on |
| No keyboard shortcuts on dialog buttons beyond Return and Esc [HIG archive] (apple-layout §4.2) | The form dialog's primary carries its `⌘⏎` keycap (SKILL §5, §7) | Deliberate: keys are visible in this house; alerts show none |
| A sheet attaches to its parent; a free window sits visually centered (apple-layout §4.4) | Scope-modal dialogs hang from one top offset (14% of the scope, at least 48px); alerts sit a third down (SKILL §5) | Deliberate: a dialog keeps its top edge as it grows (SKILL §6) |
| Popovers have a 20 pt radius [Kit] (apple-layout §7) | Popovers take `--r-panel` 16; menus `--r-card` 12 (SKILL §5) | One shell radius for sheets, windows and popovers instead of a new token; revisit if popovers read too square beside native ones |
| Grouped-form rows inset their text 10 pt in a flat 3% card with no border (apple-layout §5.2) | Prefs rows inset 16 in a `--card` with a 1px `--l2` ring (SKILL §5 Preferences) | Deliberate: house cards are lifted, and our rows carry a help line that wants the wider inset; section rhythm (10 / 30) and 13px headers follow Apple |
| iOS medium-detent sheets: radius 34, inset 8; grabber 60 × 4 [Kit] (apple-layout §13.2) | `--ph-sheet-r` 47 (the screen's corner less the 8px inset), grabber 36 × 5 (SKILL §1 Phone shell) | Deliberate: concentric with the display, as WWDC25 323 @6:12 describes; check the grabber against the kit's 60 × 4 |
| iOS alerts: 300 wide, radius 34, padding 14 [Kit] (apple-layout §13.1) | The phone alert takes 300 and 14 with radius 38, concentric with its 48px capsules (SKILL §5) | As the macOS alert: concentric over the drawn value |
| iOS: switches only in list rows; 44×44 pt targets; floating 62 pt tab bar, 54 pt navigation bar on iOS 26 (§12, §16) | Tern's phone shell: 52 px top bar, a drawer instead of a tab bar, the chat composer as a pill over the home indicator (SKILL §1 Phone shell) | Compare the top bar against 54 pt; check the composer pill against the home indicator's zone (§16 Status bar and home indicator) |

Sources: [Apple Human Interface Guidelines](https://developer.apple.com/design/human-interface-guidelines) (all 173 pages, read 2026-11-28 through developer.apple.com's DocC JSON) · WWDC sessions linked per bullet in §1 · Apple developer documentation linked per bullet · community measurements linked per bullet in §16 · AppKit measured live on macOS 27.2.1 (26B131), §17 · evidence and engine mapping: `apple-evidence.md`, `apple-craft.md`.
