# flust-sctk

The Wayland backend of Flust, built on [Smithay's client toolkit](https://github.com/Smithay/client-toolkit). It creates the window, passes input to the engine, and presents the frames the engine draws.

## Rendering

The engine draws with OpenGL into a framebuffer (a backing store) that Flust then copies to the window. It can draw with either of Flutter's renderers: Impeller, the default, or Skia.

There is one EGL context for the whole application, which the engine draws in, current without a surface. Each window has only an EGL surface: the context is made current on it to copy a frame to the window and present it, and current without a surface again right after. This is how the engine can draw several windows: it draws every view in the one context it is given, and does not say which view it is drawing. With `FlutterOpenGLTargetType::Surface`, the engine draws straight into the window's surface instead, which the context is made current on for that.

The work on Impeller is tracked in https://forge.lab.vially.dev/vially/flust/issues/8.

### Choosing the renderer

Impeller is the default, as in Flutter's own desktop embedders since Flutter 3.47. To draw with Skia instead:

```rust
use flust::{application::Application, Renderer};

let app = Application::builder()
    .with_renderer(Renderer::Skia)
    .build()?;
```

Or, without rebuilding the app, with the engine switch `--enable-impeller` among the engine arguments (`ApplicationBuilder::with_arg`): `--enable-impeller` or `--enable-impeller=true` for Impeller, `--enable-impeller=false` for Skia. The switch takes precedence over `with_renderer`. The app logs `rendering with Impeller` or `rendering with Skia` when it starts, and the engine logs `Using the Impeller rendering backend (OpenGLES)` when it uses Impeller.

### What changes with Impeller

Impeller draws through its OpenGL ES backend, and needs more from the framebuffers it draws into than Skia does. With Impeller, Flust:

- **Asks for an OpenGL ES context first.** Impeller works on a desktop OpenGL context too, but only antialiases what it draws offscreen (layers, backdrop filters) on OpenGL ES 3.
- **Gives backing stores depth and stencil.** Impeller fills paths with the stencil buffer and clips with the depth buffer. Without them a star is filled as its bounding box, and clips other than rectangles do nothing.
- **Multisamples backing stores (4x).** That is how Impeller antialiases. The copy to the window resolves the samples. This needs OpenGL (ES) 3; with OpenGL ES 2, backing stores get depth and stencil only, and edges are not antialiased.

The app logs which kind of backing store it uses: `backing store framebuffers: Multisampled`, `TextureWithDepthStencil`, or `Texture` (Skia).

With Skia, nothing of this changes.

### Limitations

- **`FlutterOpenGLTargetType::Surface` does not work with Impeller.** The engine can not draw into the window's surface directly with Impeller (https://github.com/flutter/flutter/issues/151670). Creating the window fails with `UnsupportedTargetType`. Use the default, `FlutterOpenGLTargetType::Framebuffer`, or Skia.
- **There is no fallback.** If the engine can not start with Impeller, the app does not start. It does not switch to Skia by itself.
- **External textures** have to be `GL_RGBA8` with Impeller. Give a `TextureFrame` its size with `with_size`; without one, the size the texture is drawn at is used.
- **Vulkan** is not supported, with either renderer.
- **Partial repaint** is not supported: every frame is drawn and presented whole (https://forge.lab.vially.dev/vially/flust/issues/18).
- Upstream rates Impeller through the embedder API with OpenGL as experimental. Flutter's own Linux embedder renders with Impeller through the same path by default, but Flust has only been tried with Mesa's `radeonsi` driver so far.

### Testing

The end-to-end tests run with either renderer: `tests/e2e/run.py` for Impeller, `tests/e2e/run.py --skia` for Skia. The `shapes` scenario checks that paths, clips and antialiasing come out right. See [`tests/e2e/README.md`](../tests/e2e/README.md).

## Scale

A window is drawn at the scale of the outputs it is on, as the compositor
says.
- **Fractional scales:** where the compositor has `wp_fractional_scale_manager_v1` and `wp_viewporter`, a window takes its scale from `wp_fractional_scale_v1.preferred_scale`, in 120ths.
  - **Buffer:** at a fractional scale such as 1.25 or 1.5, the buffer is the window's logical size times the scale, rounded half away from zero, with buffer scale 1.
  - **Viewport:** its destination is the logical size.
  - **Engine:** gets the fractional scale as the device pixel ratio.
- **Integer scales:** a whole scale (1, 2) is drawn with `wl_surface.set_buffer_scale`, as without those globals, where the scale is always a whole number.

A new scale reaches the compositor in the same commit as the first buffer drawn for it, like a new size: see `SurfaceGeometry` in `src/sync.rs`.

### Testing

The `scale-fractional` scenario runs on an output at scale 1.5. The `scale-change-fractional` scenario changes the scale from 1 to 1.25, then 2, then back to 1 while the app runs. See [`tests/e2e/README.md`](../tests/e2e/README.md).

## Windows

By default, Flust creates one window when the app starts, for Flutter's implicit view. An app that wants more windows creates all of them itself, from Dart, with Flutter's windowing API (`WindowController`, the `Window` widget, `WindowManager`), and is started without a window of its own:

```rust
use flust::application::Application;

let app = Application::builder()
    .with_startup_window(false)
    .build()?;
```

Flutter does not combine a window the embedder creates with windows created from Dart, and neither does Flust: in an app with a startup window, creating a window fails.

The startup window can start fullscreen:

```rust
let app = Application::builder()
    .with_fullscreen(true)
    .build()?;
```

It asks for that with `xdg_toplevel.set_fullscreen` before its initial commit, so the compositor can answer with the size of the output in the first configure, and the first frame is drawn at that size. A compositor that shows one window at a time, such as gamescope, only sizes a window to the output if it asks for this. Sway answers the initial commit with no size and makes the window fullscreen when it is mapped, but holds that back until the app has drawn for it, so the window is not seen at another size there either.

The windowing API is experimental, on Flutter's master channel only, and needs the windowing feature (`flutter config --enable-windowing`, or `FLUTTER_WINDOWING=true` in the environment of the build). Flutter's own windowing for Linux calls GTK, so a Flust app installs Flust's with the `flust_windowing` package ([`packages/flust_windowing`](../packages/flust_windowing)) before it creates a window:

```dart
Future<void> main() async {
  await FlustWindowing.ensureInitialized();
  runWidget(...);
}
```

Creating a window is synchronous in the API: the window's view exists when the call returns. Dart runs on the platform thread, so Dart calls Flust's functions directly, on that thread, while Flust is in a call into the engine (`src/windowing.rs`). Dart gets their addresses over the `flust/windowing` channel when it installs the package, and hears about close requests and changes of a window's state over the same channel.

A dialog (`DialogWindowController`) with a parent is modal: it gets the parent with `xdg_toplevel.set_parent`, and is marked modal with `xdg_dialog_v1` where the compositor offers it. Keeping input from the parent is up to the app on Wayland, so Flust does it whether the compositor offers xdg-dialog or not: while a window has a modal dialog open, its presses, scrolling and keys are dropped. A dialog is destroyed with its parent, before it, as on Flutter's other platforms. A dialog without a parent is a regular window on Wayland.

Popups and tooltips (`PopupWindowController`, `TooltipWindowController`) are `xdg_popup`s:
- **Placement:** the compositor places them against a rectangle of their parent, as Flutter's `WindowPositioner` says. It was modelled on `xdg_positioner`, so the anchors, offset, and flip, slide and resize adjustments map onto it one to one.
- **Moving:** `updatePosition` moves them with `xdg_popup.reposition` (xdg-shell version 3), which also places them again whenever they change size. GTK can only place a popup once.
- **Size:** they are sized to their content. The engine lays the view out within its constraints, and when a frame comes at a size the popup doesn't have, Flust gives the popup that size first, then shows the next frame of it.

A popup takes input:
- **Grab:** when it's opened by the user's input (a press, a touch or a key), it takes an explicit grab, and with it the keyboard focus.
- **Dismissed:** a click outside of it dismisses and destroys it. That's either the compositor (`popup_done`) or Flust itself, for a click into another of the app's windows, which the grab still lets through. That click goes no further.
- **One menu at a time:** opening a popup dismisses the open popups that aren't its parent's.

A tooltip takes no input: its input region is empty.

Both are destroyed with their parent, the topmost first, as xdg-shell requires.

The work is tracked in https://forge.lab.vially.dev/vially/flust/issues/7.

### Limitations

- **No satellite windows**: they throw `UnimplementedError`, as on Flutter's own Linux embedder.
- **Regular windows and dialogs are not sized to their content** (`shrinkWrap`): they get the app's default size, as with Flutter's own Linux embedder. Popups and tooltips are.
- **A popup is not resized to fit.** A compositor that shrinks a popup to fit on the output (the positioner's resize adjustment) gets the size of its content anyway.
- **A popup wants the user's input to open.** Its grab takes the serial of the user's last press, touch or key, and a compositor may refuse a grab with a serial that is not recent: the popup is dismissed right away then.
- **Compositors may dismiss tooltips.** sway dismisses every popup of a window that loses the focus, tooltips too, and Flust destroys them then.
- **Activating a window does nothing.** Wayland only lets a window be activated with a token from the window that has the focus (`xdg_activation_v1`), which Flust does not ask for yet.
- **Minimizing can not be undone, and is not reported.** Wayland has no way for an app to bring a minimized window back, and compositors do not say whether a window is minimized.
- **The compositor decides about sizes.** A size asked for with `setSize` does not change a maximized, fullscreen or tiled window, and the size limits are hints.
- **Windows created from Dart can not be drawn into straight**: they need the default `FlutterOpenGLTargetType::Framebuffer`.
- **Ahead-of-time builds need the feature passed by hand.** `flutter run` and `flutter build bundle` compile the app with the windowing feature (as the `FLUTTER_ENABLED_FEATURE_FLAGS` Dart define), but `flutter assemble`, which builds an AOT `libapp.so`, only compiles with the defines it is given: add `-dDartDefines=$(printf FLUTTER_ENABLED_FEATURE_FLAGS=windowing | base64)`. Without it, the app throws an `UnsupportedError` when it creates a window. Flutter publishes no AOT engine library of a master commit for embedders either.

## Keys and text

The app gets one key event at a time: the next one is sent when it has answered the one before. The answer says whether the app has handled the key, and only if it has not is the key's character written into the text field. So a key that is a shortcut writes nothing, and a character typed right after a shortcut that changes the text, or moves to another field, goes into the new text. See `src/key_queue.rs`.

- **Order:** clicks, scrolling, focus changes and the request to close a window wait for the keys before them.
- **No answer:** if nothing comes for a second although the app is not busy, the key counts as not handled, the app logs a warning, and nothing waits until the app answers again.
- **Repeats** of a held key are left out while the app is too slow for them, so that they stop when the key is up.
- **Home and End** are handled by Flutter in a text field: they go to the start and the end of the line.

### Limitations

- **No input methods** (`zwp_text_input_v3`): text comes from the keys, with the compose key and dead keys of the keyboard layout.
- **Touches do not wait for keys.** If the app was busy, a touch may reach it before a key that was pressed earlier (https://forge.lab.vially.dev/vially/flust/issues/67).

### Testing

The `keys` scenario types while the app is stopped, so that everything arrives at once. See [`tests/e2e/README.md`](../tests/e2e/README.md).

## Touchscreens

Touches (`wl_touch`) reach the app as pointer events of the kind `PointerDeviceKind.touch`, one device per finger, so Flutter's gestures work as on a phone: a swipe scrolls a list, and two fingers pinch.

- **Window:** a finger stays with the window it went down on, also when it moves out of it.
- **Popups and dialogs:** a touch does what a click does. Outside of the open popups it dismisses them and goes no further, and a window with a modal dialog open takes no new touches.
- **Cancel:** touches are cancelled, not lifted, when the compositor takes them over (for a gesture of its own), when their window is destroyed, and when the touchscreen goes away. No tap comes of them.
- **Frames:** what a compositor puts in one `wl_touch.frame` reaches the app together. gamescope does not send that event before 3.17.1, so nothing waits for it: see `src/application/touch.rs`.
- **Times:** touches have the compositor's times, so a list that is flicked goes on with the speed of the finger, also when the app was busy meanwhile. The same goes for the mouse.

gamescope turns touches into clicks by default. The app only gets touches with `--default-touch-mode 4`. In the Steam Deck's Gaming Mode, Steam sets that mode of the session's gamescope for every game (`STEAM_TOUCH_CLICK_MODE`), and may set another one.

### Limitations

- **No shape or orientation** of a touch: Flutter's embedder API has nothing for them.
- **No styluses, tablets or touchpad gestures.** Those are other Wayland protocols.
- **Speeds are less exact in a gamescope that runs in a window** (nested, with its SDL or Wayland backend). It counts events instead of giving them a time. Touches that come in together, because the app was busy, are then spread out over the time since the last ones: in the end-to-end tests, a flick is up to a third too fast or too slow, but goes the right way. The mouse only gets the time at which the app handles it there.
- **Tried on one touchscreen** so far, a Steam Deck's, in a nested gamescope 3.16.30. Otherwise only with a simulated one.

### Testing

The `touch`, `touch-no-frames`, `touch-flick`, `touch-flick-no-times` and `windowing-touch` scenarios put a touchscreen between the app and the compositor. See [`tests/e2e/README.md`](../tests/e2e/README.md).

## Clipboard

Flutter's `Clipboard`, and with it text fields, copy and paste text through the compositor's clipboard (`wl_data_device`): see `src/clipboard.rs`.

- **A copy can fail.** Wayland only lets an app copy while it has the keyboard focus, and in response to input. If the app does not, or the compositor ignores the request, `Clipboard.setData` throws a `PlatformException` with the code `copy-failed`. A compositor does not say that it ignores a request: Flust waits up to a second for it to offer the text back. Flutter's own Linux embedder always reports success.
- **What counts as input** is up to the compositor. Getting the focus usually does, but not once another program has copied since. A game controller does not: the compositor knows nothing about it.
- **A paste does not block the app.** The text comes from the program that copied it. If nothing comes for five seconds, `Clipboard.getData` returns null, as it does if there is no text or the app does not have the focus.
- **The primary selection**, which a click of the middle button pastes, is left alone. Flutter has no API for it.

To tell the user when nothing was copied:

```dart
try {
  await Clipboard.setData(ClipboardData(text: text));
  showMessage('Copied');
} on PlatformException {
  showMessage('Could not copy');
}
```

### Limitations

- **Text only**, as in Flutter.
- **What was copied is gone when the app exits**, unless the desktop has a clipboard manager that keeps it.
- **Copying fails in gamescope before 3.17.1**, and with it in the Steam Deck's Gaming Mode as of SteamOS's gamescope 3.16.30: it ignores the request.
- **Tried on** sway, Hyprland 0.57 and, copying only, a gamescope 3.17.4 that runs in a window. The compositor has to offer the app what it copied with all of its types: that is how Flust recognizes it.

### Testing

The `clipboard` scenario copies and pastes between the app and another program. See [`tests/e2e/README.md`](../tests/e2e/README.md).

## Game controllers

Wayland has no protocol for game controllers, so Flust reads them itself, with [gilrs](https://gitlab.com/gilrs-project/gilrs), and sends their buttons to the app as key events. Controllers can be plugged in and out while the app runs. The app needs no code for that to be of use: Flutter's default shortcuts move the focus with the arrow keys and activate what has it with `gameButtonA`.

This is behind the `gamepad` feature, which is off by default, because it needs libudev to build (`libudev-dev` on Debian and Ubuntu) and to run:

```toml
[dependencies]
flust = { path = "<flust checkout>/flust", features = ["gamepad"] }
```

| Control | `LogicalKeyboardKey` | `PhysicalKeyboardKey` |
| --- | --- | --- |
| Bottom, right, left and top button | `gameButtonA`, `gameButtonB`, `gameButtonX`, `gameButtonY` | same |
| Shoulder buttons | `gameButtonLeft1`, `gameButtonRight1` | same |
| Triggers, pressed halfway | `gameButtonLeft2`, `gameButtonRight2` | same |
| Stick clicks | `gameButtonThumbLeft`, `gameButtonThumbRight` | same |
| Select, start, guide | `gameButtonSelect`, `gameButtonStart`, `gameButtonMode` | same |
| D-pad and left stick | `arrowUp`, `arrowDown`, `arrowRight`, `arrowLeft` | the D-pad of USB HID: `0x00010090` to `0x00010093`, in this order |

Buttons are named by their position, as on an Xbox controller: `gameButtonA` is the bottom one, whatever is printed on it.

- **Focus:** the window with the keyboard focus gets the keys. If the compositor has no keyboard at all, the activated window does. A window with a modal dialog open gets none.
- **Release:** every key that goes down goes up again. If the window loses the focus while a button is held, the app gets a `synthesized` release right then, and the button does nothing until it is pressed again.
- **Repeat:** a held direction repeats after 400 ms, then every 100 ms, as `KeyRepeatEvent`s. Other buttons don't repeat.
- **Several controllers** act as one.
- **Ignored controllers:** Flust leaves out the controllers that the environment asks games to ignore, see below.

Nothing goes back by default: Flutter has no shortcut for `gameButtonB`. To have it close the dialog or page on top:

```dart
final navigatorKey = GlobalKey<NavigatorState>();

MaterialApp(
  navigatorKey: navigatorKey,
  builder: (context, child) => CallbackShortcuts(
    bindings: {
      const SingleActivator(LogicalKeyboardKey.gameButtonB): () =>
          navigatorKey.currentState?.maybePop(),
    },
    child: child!,
  ),
  // ...
);
```

### Ignored controllers

Steam presents a controller of its own (`28de:11ff`) in place of the ones it handles, and lists those for games to ignore. An app that reads both also gets the presses that are meant for Steam's on-screen keyboard. Flust follows the variables as SDL does:

- **`SDL_GAMECONTROLLER_IGNORE_DEVICES`** lists the controllers to ignore, as `0xVVVV/0xPPPP` (vendor and product in hexadecimal), separated by commas.
- **`SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT`** lists the only ones not to ignore. The other list does nothing then.
- Either can be `@` and the path of a file with the list.

Entries that are not valid are left out, with a warning. Without the variables, no controller is ignored. The app logs `gamepad N ignored` instead of `gamepad N connected` for those that are.

Steam's own controller is always read, whatever the lists say. SDL only reads it if `SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD` is set, which Flust does not look at.

### Another input library

An app can read controllers with a library of its own instead, or next to Flust, for example one that comes with a game platform's SDK. Such a library goes in a [plugin](../flust-engine/src/plugins.rs) that the app adds with `Application::add_plugin`; Flust has none itself.

- **Don't have both read the same presses**, or each arrives twice. Leave the `gamepad` feature off if the app never wants Flust's reading. To decide when the app starts, for example to use Flust's only where the library is not available, turn the feature on and set:

  ```rust
  let app = Application::builder()
      .with_gamepad_input(false)
      .build()?;
  ```

- **Call Dart from a thread.** `MethodChannel::sender` returns a `MethodChannelSender`, which can be moved to the thread that polls the library or gets its callbacks. The end-to-end tests have [a small plugin](../tests/e2e/app/src/plugin.rs) that does this.

### Limitations

- **`KeyEvent.deviceType` is always `keyboard`.** Flust tells the engine whether a key is from a `gamepad`, `directionalPad` or `joystick`, but Flutter drops it before it gets to the app (https://github.com/flutter/flutter/issues/168886, with a fix in https://github.com/flutter/flutter/pull/198446). Until then, tell the directions of a controller from the arrow keys of a keyboard by their physical key.
- **Buttons only.** The positions of the sticks and triggers, the right stick, rumble, and which controllers there are, are not available to the app.
- **The arrow keys move the cursor in a text field**, so the D-pad does not leave one, as with a keyboard.
- **A popup window may be dismissed right away** when a controller's button opens it: a compositor wants recent input for its grab (see above), and does not know about controllers.

### Testing

The `gamepad` scenarios use a virtual controller, which the whole machine sees: `tests/e2e/run.py --gamepad gamepad gamepad-off gamepad-ignored`. The unit tests only run with the feature: `cargo test -p flust-sctk --features gamepad`. See [`tests/e2e/README.md`](../tests/e2e/README.md).
