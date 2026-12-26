// The app the end-to-end tests drive. Every frame it draws says, in pixels a
// script can read back from a screen recording, what the frame is:
//
// - a square of a different colour in each corner, so a frame that is
//   offset, cropped or stretched in its window shows up as a corner that is
//   not where the window's corner is;
// - the size the frame was laid out for, as a row of black and white cells;
// - how many frames have been painted and how many taps were received, as a
//   second row.
//
// Everything is drawn on whole physical pixels, without anti-aliasing. The
// rows and the corners need a window at least 264 pixels wide. The
// layout is described in `tests/e2e/README.md` and read back by
// `tests/e2e/analyzers/probe.py`: change them together.
//
// Environment:
//
// - `PROBE_ANIMATE=1`: paint a new frame on every vsync. Without it a frame
//   is painted only when something changes (the size, a tap).
// - `PROBE_SEMANTICS=1`: show a few controls instead, for the tests that read
//   the app through the accessibility API of the platform.
// - `PROBE_SHAPES=1`: draw shapes instead, for the test of what the renderer
//   draws (`ShapesPainter`).
// - `PROBE_EXIT=1`: cancel every request to exit (a close of the window),
//   and exit with code 3 on a tap, for the test of the exit protocol.
// - `PROBE_WINDOWS=1`: start without a window, and open two, each with a
//   probe of its own, through Flust's test hook for windows
//   (`flust-sctk/src/testing.rs`). A window that is asked to close is
//   destroyed, and the app exits when none is left. The runner starts the
//   app without a window then.
// - `PROBE_WINDOWS=startup`: the usual probe, in the startup window, which
//   also tries to open a window, and prints how that was refused.
// - `PROBE_GAMEPAD=1`: show three buttons in a row instead, and print the
//   key events, for the tests of game controllers. With
//   `PROBE_GAMEPAD=off`, the runner has Flust leave controllers alone.
// - `PROBE_TOUCH=1`: show a list and an area for gestures instead, and print
//   what fingers do, for the tests of touchscreens. With
//   `PROBE_TOUCH_STALL=100`, the app is busy for 100 ms late in each swipe,
//   from the tenth move of a finger on.
// - `PROBE_CLIPBOARD=1`: show a text field and an area to tap instead, and
//   copy and paste, on input and without any, for the test of the clipboard
//   (`ClipboardProbe`).
// - `PROBE_KEYS=1`: show two text fields instead, and keys that change them or
//   keep the app from answering, for the test of keys and the text that they
//   write (`KeysProbe`).
// - `PROBE_PLUGIN=1`: have the runner's own plugin call this app from a
//   thread, and print the calls.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/gestures.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

void main() {
  if (Platform.environment['PROBE_WINDOWS'] == '1') {
    runWidget(const WindowsProbe());
    return;
  }
  if (Platform.environment.containsKey('PROBE_GAMEPAD')) {
    runApp(
      WidgetsApp(
        color: backgroundColor,
        builder: (BuildContext context, _) => const GamepadProbe(),
      ),
    );
    return;
  }
  if (Platform.environment['PROBE_TOUCH'] == '1') {
    _printTouches();
    runApp(const TouchProbe());
    return;
  }
  if (Platform.environment['PROBE_CLIPBOARD'] == '1') {
    runApp(
      WidgetsApp(
        color: backgroundColor,
        builder: (BuildContext context, _) => const ClipboardProbe(),
      ),
    );
    return;
  }
  if (Platform.environment['PROBE_KEYS'] == '1') {
    runApp(
      WidgetsApp(
        color: backgroundColor,
        builder: (BuildContext context, _) => const KeysProbe(),
      ),
    );
    return;
  }
  if (Platform.environment['PROBE_PLUGIN'] == '1') {
    _listenToPlugin();
  }
  if (Platform.environment['PROBE_SEMANTICS'] == '1') {
    runApp(const SemanticsProbe());
  } else if (Platform.environment['PROBE_SHAPES'] == '1') {
    runApp(const SizedBox.expand(child: CustomPaint(painter: ShapesPainter())));
  } else {
    runApp(const Probe());
  }
}

/// Prints what the runner's plugin (`src/plugin.rs`) calls, once it is told to
/// start.
void _listenToPlugin() {
  WidgetsFlutterBinding.ensureInitialized();
  const MethodChannel channel = MethodChannel('flust-e2e/plugin');
  channel.setMethodCallHandler((MethodCall call) async {
    print('probe: plugin ${call.method} ${call.arguments}');
  });
  channel.invokeMethod<void>('start');
}

/// Prints what fingers do, a line for each packet that the engine sends:
/// what the compositor says happened at once is to be in one packet.
void _printTouches() {
  final ui.PlatformDispatcher dispatcher =
      WidgetsFlutterBinding.ensureInitialized().platformDispatcher;
  final ui.PointerDataPacketCallback? handle = dispatcher.onPointerDataPacket;
  final int stall = int.parse(
    Platform.environment['PROBE_TOUCH_STALL'] ?? '0',
  );
  int moves = 0;
  dispatcher.onPointerDataPacket = (ui.PointerDataPacket packet) {
    final List<String> touches = <String>[
      for (final ui.PointerData data in packet.data)
        if (data.kind == ui.PointerDeviceKind.touch)
          // Flust numbers the devices of fingers from here.
          '${data.change.name} ${data.device - (2 << 28)} at '
              '${data.physicalX.round()},${data.physicalY.round()}',
    ];
    if (touches.isNotEmpty) {
      print('probe: touch ${touches.join('; ')}');
    }
    handle?.call(packet);

    for (final ui.PointerData data in packet.data) {
      if (data.change == ui.PointerChange.down) {
        moves = 0;
      } else if (data.change == ui.PointerChange.move && ++moves == 10) {
        sleep(Duration(milliseconds: stall));
      }
    }
  };
}

/// A list in the left half, and an area that takes taps and pinches in the
/// right one. Prints where the list is once it is still, and the gestures.
class TouchProbe extends StatelessWidget {
  const TouchProbe({super.key});

  @override
  Widget build(BuildContext context) {
    return Directionality(
      textDirection: TextDirection.ltr,
      child: MediaQuery.fromView(
        view: View.of(context),
        child: ColoredBox(
          color: backgroundColor,
          child: Row(
            children: <Widget>[
              Expanded(
                child: NotificationListener<ScrollEndNotification>(
                  onNotification: (ScrollEndNotification notification) {
                    print('probe: list at '
                        '${notification.metrics.pixels.round()}');
                    return false;
                  },
                  child: ListView.builder(
                    physics: const _PrintingScrollPhysics(),
                    itemExtent: 50,
                    itemCount: 100,
                    itemBuilder: (_, int i) => ColoredBox(
                      color: i.isEven ? barColor : backgroundColor,
                      child: Text('Item $i'),
                    ),
                  ),
                ),
              ),
              Expanded(
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTapUp: (TapUpDetails details) =>
                      print('probe: tapped by ${details.kind.name}'),
                  onTapCancel: () => print('probe: tap cancelled'),
                  onScaleUpdate: (ScaleUpdateDetails details) {
                    if (details.pointerCount > 1) {
                      print('probe: scale ${details.scale.toStringAsFixed(2)}');
                    }
                  },
                  onScaleEnd: (_) => print('probe: scale ended'),
                  child: const SizedBox.expand(),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Prints how fast a list goes on when the finger is up, in logical pixels
/// per second.
class _PrintingScrollPhysics extends ClampingScrollPhysics {
  const _PrintingScrollPhysics({super.parent});

  @override
  _PrintingScrollPhysics applyTo(ScrollPhysics? ancestor) =>
      _PrintingScrollPhysics(parent: buildParent(ancestor));

  @override
  Simulation? createBallisticSimulation(
    ScrollMetrics position,
    double velocity,
  ) {
    if (velocity != 0) {
      print('probe: list let go at speed ${velocity.round()}');
    }
    return super.createBallisticSimulation(position, velocity);
  }
}

/// A text field in the top half, with the focus, and an area below it that
/// copies when it is tapped, and copies a long text when it is tapped with the
/// right button. Prints what becomes of every copy and paste, and what is in
/// the text field.
///
/// Signals have it use the clipboard without any input: SIGUSR1 copies, and
/// SIGUSR2 pastes. While it waits for what it pastes, it says that it is alive
/// twice a second.
class ClipboardProbe extends StatefulWidget {
  const ClipboardProbe({super.key});

  @override
  State<ClipboardProbe> createState() => _ClipboardProbeState();
}

class _ClipboardProbeState extends State<ClipboardProbe> {
  final TextEditingController _text = TextEditingController();
  final FocusNode _textFocus = FocusNode();
  final List<StreamSubscription<ProcessSignal>> _signals =
      <StreamSubscription<ProcessSignal>>[];
  late final Timer _alive;
  int _copies = 0;
  int _pastes = 0;

  /// Whether the last paste has no answer yet.
  bool _pasting = false;

  @override
  void initState() {
    super.initState();
    _text.addListener(() => print('probe: text "${_text.text}"'));
    _signals.add(ProcessSignal.sigusr1.watch().listen((_) => _copy()));
    _signals.add(ProcessSignal.sigusr2.watch().listen((_) => _paste()));
    _alive = Timer.periodic(const Duration(milliseconds: 500), (_) {
      if (_pasting) {
        print('probe: alive during paste $_pastes');
      }
    });
    print('probe: clipboard ready');
  }

  @override
  void dispose() {
    _alive.cancel();
    for (final StreamSubscription<ProcessSignal> signal in _signals) {
      signal.cancel();
    }
    _text.dispose();
    _textFocus.dispose();
    super.dispose();
  }

  Future<void> _copy({bool long = false}) async {
    final int copy = ++_copies;
    final String text = long ? 'copy $copy ' * 50000 : 'copy $copy';
    try {
      await Clipboard.setData(ClipboardData(text: text));
      print('probe: copy $copy done');
    } on PlatformException catch (error) {
      print('probe: copy $copy failed: ${error.code}: ${error.message}');
    }
  }

  Future<void> _paste() async {
    final int paste = ++_pastes;
    _pasting = true;
    try {
      print('probe: has text ${await Clipboard.hasStrings()}');
      final ClipboardData? data = await Clipboard.getData(Clipboard.kTextPlain);
      final String? text = data?.text;
      final String pasted = switch (text) {
        null => 'nothing',
        String(length: > 100) => '${text.length} characters',
        _ => '"$text"',
      };
      print('probe: paste $paste $pasted');
    } on PlatformException catch (error) {
      print('probe: paste $paste failed: ${error.code}: ${error.message}');
    } finally {
      _pasting = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    return ColoredBox(
      color: backgroundColor,
      child: Column(
        children: <Widget>[
          Expanded(
            child: EditableText(
              controller: _text,
              focusNode: _textFocus,
              autofocus: true,
              style: const TextStyle(color: oneColor, fontSize: 20),
              cursorColor: oneColor,
              backgroundCursorColor: barColor,
            ),
          ),
          Expanded(
            // Tapping it does not take the focus from the text field.
            child: TextFieldTapRegion(
              child: GestureDetector(
                onTap: _copy,
                onSecondaryTap: () => _copy(long: true),
                child: const ColoredBox(
                  color: barColor,
                  child: SizedBox.expand(),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// Prints a key event, and leaves it to others.
bool _printKeyEvent(KeyEvent event) {
  final String kind = switch (event) {
    KeyDownEvent() => 'down',
    KeyRepeatEvent() => 'repeat',
    _ => 'up',
  };
  final String synthesized = event.synthesized ? ', synthesized' : '';
  final String physical = event.physicalKey.usbHidUsage.toRadixString(16);
  print('probe: key $kind ${event.logicalKey.keyLabel} '
      '($physical$synthesized)');
  return false;
}

/// Two text fields, the first with "6060" in it and the focus. Prints every key
/// event, and the text of a field when it changes (`text 1 "..."`).
///
/// Some keys are for the app:
///
/// - Down writes "100" into the first field.
/// - X, which would write a character, only prints `shortcut x`.
/// - F2 moves to the second field, which takes several lines.
/// - F5 keeps the app busy for half a second.
/// - F6 never gets an answer.
class KeysProbe extends StatefulWidget {
  const KeysProbe({super.key});

  @override
  State<KeysProbe> createState() => _KeysProbeState();
}

class _KeysProbeState extends State<KeysProbe> {
  final List<TextEditingController> _texts = <TextEditingController>[
    TextEditingController(text: '6060'),
    TextEditingController(),
  ];
  final List<FocusNode> _focus = <FocusNode>[FocusNode(), FocusNode()];

  /// Whether the key event that is being handled gets no answer.
  bool _forget = false;

  @override
  void initState() {
    super.initState();
    HardwareKeyboard.instance.addHandler(_printKeyEvent);
    for (final (int i, TextEditingController text) in _texts.indexed) {
      String last = text.text;
      text.addListener(() {
        if (text.text != last) {
          last = text.text;
          print('probe: text ${i + 1} ${jsonEncode(last)}');
        }
      });
    }
    _wrapAnswers();
  }

  Future<void> _wrapAnswers() async {
    // The framework sets its own handler after it has asked for the pressed
    // keys. Once this second question is answered, so is that one.
    await HardwareKeyboard.instance.syncKeyboardState();
    SystemChannels.keyEvent.setMessageHandler((Object? message) {
      _forget = false;
      final Future<Object?> answer = ServicesBinding.instance.keyEventManager
          .handleRawKeyMessage(message);
      return _forget ? Completer<Object?>().future : answer;
    });
    print('probe: keys ready');
  }

  @override
  void dispose() {
    HardwareKeyboard.instance.removeHandler(_printKeyEvent);
    for (final TextEditingController text in _texts) {
      text.dispose();
    }
    for (final FocusNode focus in _focus) {
      focus.dispose();
    }
    super.dispose();
  }

  KeyEventResult _handleKey(FocusNode node, KeyEvent event) {
    if (event is KeyUpEvent) {
      return KeyEventResult.ignored;
    }
    switch (event.logicalKey) {
      case LogicalKeyboardKey.arrowDown:
        _texts[0].value = const TextEditingValue(
          text: '100',
          selection: TextSelection.collapsed(offset: 3),
        );
      case LogicalKeyboardKey.keyX:
        print('probe: shortcut x');
      case LogicalKeyboardKey.f2:
        _edit(1);
      case LogicalKeyboardKey.f5:
        sleep(const Duration(milliseconds: 500));
      case LogicalKeyboardKey.f6:
        _forget = true;
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  void _edit(int i) {
    _focus[i].requestFocus();
    _texts[i].selection = TextSelection.collapsed(
      offset: _texts[i].text.length,
    );
  }

  @override
  Widget build(BuildContext context) {
    return ColoredBox(
      color: backgroundColor,
      child: Focus(
        canRequestFocus: false,
        onKeyEvent: _handleKey,
        child: Column(
          children: <Widget>[
            for (int i = 0; i < 2; i++)
              Expanded(
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  onTapDown: (_) => _edit(i),
                  child: EditableText(
                    controller: _texts[i],
                    focusNode: _focus[i],
                    autofocus: i == 0,
                    maxLines: i == 0 ? 1 : null,
                    style: const TextStyle(color: oneColor, fontSize: 20),
                    cursorColor: oneColor,
                    backgroundCursorColor: barColor,
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// Three buttons in a row, the first with the focus. Prints every key event,
/// and which button gets the focus or is activated. The physical key says
/// which device a key event is from: Flutter has all of them come from a
/// keyboard (https://github.com/flutter/flutter/issues/168886).
///
/// There is nothing here about game controllers: what they do is what
/// Flutter's default shortcuts have their keys do.
class GamepadProbe extends StatefulWidget {
  const GamepadProbe({super.key});

  @override
  State<GamepadProbe> createState() => _GamepadProbeState();
}

class _GamepadProbeState extends State<GamepadProbe> {
  int _focused = 0;

  @override
  void initState() {
    super.initState();
    HardwareKeyboard.instance.addHandler(_printKeyEvent);
  }

  @override
  void dispose() {
    HardwareKeyboard.instance.removeHandler(_printKeyEvent);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ColoredBox(
      color: backgroundColor,
      child: Row(
        mainAxisAlignment: MainAxisAlignment.center,
        spacing: 16,
        children: <Widget>[
          for (int i = 1; i <= 3; i++)
            FocusableActionDetector(
              autofocus: i == 1,
              onFocusChange: (bool focused) {
                if (focused) {
                  print('probe: focus $i');
                  setState(() => _focused = i);
                }
              },
              actions: <Type, Action<Intent>>{
                ActivateIntent: CallbackAction<ActivateIntent>(
                  onInvoke: (_) => print('probe: activate $i'),
                ),
              },
              child: ColoredBox(
                color: i == _focused ? oneColor : barColor,
                child: const SizedBox.square(dimension: 100),
              ),
            ),
        ],
      ),
    );
  }
}

/// A heading, a button that counts how often it was activated, the count as
/// a live region, a checkbox, a text field, a group with text and a heading in
/// it, and text that can be tapped. Activating the button also announces the
/// count. What happens to them is printed, so a test can tell that an action
/// arrived.
class SemanticsProbe extends StatefulWidget {
  const SemanticsProbe({super.key});

  @override
  State<SemanticsProbe> createState() => _SemanticsProbeState();
}

class _SemanticsProbeState extends State<SemanticsProbe>
    with WidgetsBindingObserver {
  int _count = 0;
  bool _checked = false;
  final TextEditingController _text = TextEditingController(text: 'Hello');
  final FocusNode _textFocus = FocusNode();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _text.addListener(() {
      print('probe: semantics text "${_text.text}" selection '
          '${_text.selection.baseOffset},${_text.selection.extentOffset}');
    });
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _text.dispose();
    _textFocus.dispose();
    super.dispose();
  }

  @override
  void didChangeAccessibilityFeatures() {
    final ui.AccessibilityFeatures features =
        WidgetsBinding.instance.platformDispatcher.accessibilityFeatures;
    print('probe: semantics accessible navigation '
        '${features.accessibleNavigation}');
  }

  void _increment() {
    setState(() => _count++);
    print('probe: semantics count $_count');
    SemanticsService.sendAnnouncement(
      View.of(context),
      'Counted to $_count',
      TextDirection.ltr,
    );
  }

  void _toggle() {
    setState(() => _checked = !_checked);
    print('probe: semantics checked $_checked');
  }

  @override
  Widget build(BuildContext context) {
    const TextStyle style = TextStyle(color: oneColor, fontSize: 20);
    return Directionality(
      textDirection: TextDirection.ltr,
      child: ColoredBox(
        color: backgroundColor,
        child: Padding(
          padding: const EdgeInsets.all(32),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 16,
            children: <Widget>[
              Semantics(
                header: true,
                headingLevel: 1,
                child: const Text('Semantics probe', style: style),
              ),
              Semantics(
                button: true,
                identifier: 'increment',
                hint: 'Adds one to the count',
                child: GestureDetector(
                  onTap: _increment,
                  child: const ColoredBox(
                    color: barColor,
                    child: Padding(
                      padding: EdgeInsets.all(12),
                      child: Text('Increment', style: style),
                    ),
                  ),
                ),
              ),
              Semantics(
                liveRegion: true,
                child: Text('Count: $_count', style: style),
              ),
              Semantics(
                checked: _checked,
                identifier: 'notify',
                child: GestureDetector(
                  onTap: _toggle,
                  child: Text(
                    _checked ? '[x] Notify' : '[ ] Notify',
                    style: style,
                  ),
                ),
              ),
              Semantics(
                label: 'Message',
                identifier: 'message',
                child: EditableText(
                  controller: _text,
                  focusNode: _textFocus,
                  autofocus: true,
                  style: style,
                  cursorColor: oneColor,
                  backgroundCursorColor: barColor,
                ),
              ),
              // Only the heading has a node of its own: the text is the
              // label of the group.
              Semantics(
                container: true,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    const Text('Two unread messages', style: style),
                    Semantics(
                      container: true,
                      header: true,
                      child: const Text('Today', style: style),
                    ),
                  ],
                ),
              ),
              // Nothing says that this is a button.
              GestureDetector(
                onTap: () => print('probe: semantics text tapped'),
                child: const Text('Show more', style: style),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Side of a corner marker, in physical pixels.
const int cornerSize = 16;

/// Side of a code cell, in physical pixels.
const int cellSize = 8;

/// Where the first code row starts, in physical pixels from the top-left.
const int codeLeft = 24;
const int codeTop = 4;

const int sizeBits = 13;
const int frameBits = 16;
const int tapBits = 8;

const Color backgroundColor = Color(0xFF282830);
const Color topLeftColor = Color(0xFFFF0000);
const Color topRightColor = Color(0xFF0000FF);
const Color bottomLeftColor = Color(0xFFFFFF00);
const Color bottomRightColor = Color(0xFF00FFFF);
const Color syncColor = Color(0xFFFF8000);
const Color oneColor = Color(0xFFFFFFFF);
const Color zeroColor = Color(0xFF000000);
const Color barColor = Color(0xFF5080C0);

class Probe extends StatefulWidget {
  const Probe({super.key, this.log = 'probe'});

  /// What the lines it prints start with.
  final String log;

  @override
  State<Probe> createState() => _ProbeState();
}

class _ProbeState extends State<Probe> with SingleTickerProviderStateMixin {
  final bool _animate = Platform.environment['PROBE_ANIMATE'] == '1';
  final bool _exit = Platform.environment['PROBE_EXIT'] == '1';
  late final ProbeState _state = ProbeState(widget.log);
  Ticker? _ticker;
  Timer? _alive;
  AppLifecycleListener? _lifecycle;

  @override
  void initState() {
    super.initState();
    print('${widget.log}: started animate=$_animate');
    if (_animate) {
      _ticker = createTicker((_) => _state.requestFrame())..start();
    }
    if (_exit) {
      _lifecycle = AppLifecycleListener(
        onExitRequested: () async {
          print('probe: exit requested, cancelling');
          return ui.AppExitResponse.cancel;
        },
      );
    }
    // A timer does not depend on vsync, so this keeps printing while the
    // window is hidden and no frames are produced.
    if (Platform.environment['PROBE_WINDOWS'] == 'startup') {
      _tryToOpenWindow();
    }
    _alive = Timer.periodic(const Duration(milliseconds: 500), (_) {
      print('${widget.log}: alive frames=${_state.frames}');
    });
  }

  /// An app with a startup window can not open others.
  Future<void> _tryToOpenWindow() async {
    try {
      await const MethodChannel('flust/testing/windows', JSONMethodCodec())
          .invokeMethod<int>('createWindow', <String, Object>{'title': 'probe 2'});
      print('${widget.log}: window opened');
    } on PlatformException catch (error) {
      print('${widget.log}: window refused: ${error.code}: ${error.message}');
    }
  }

  @override
  void dispose() {
    _ticker?.dispose();
    _alive?.cancel();
    _lifecycle?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final double devicePixelRatio = MediaQuery.devicePixelRatioOf(context);
    return Listener(
      behavior: HitTestBehavior.opaque,
      onPointerDown: (PointerDownEvent event) {
        _state.tap();
        final Offset at = event.localPosition;
        print('${widget.log}: tap ${_state.taps} at '
            '${at.dx.round()},${at.dy.round()}');
        if (_exit) {
          print('probe: exiting with code 3');
          ServicesBinding.instance.exitApplication(ui.AppExitType.required, 3);
        }
      },
      child: SizedBox.expand(
        child: CustomPaint(
          painter: ProbePainter(_state, devicePixelRatio),
        ),
      ),
    );
  }
}

class ProbeState extends ChangeNotifier {
  ProbeState(this.log);

  /// What the lines it prints start with.
  final String log;

  /// Frames painted so far.
  int frames = 0;
  int taps = 0;
  ui.Size? _lastSize;

  void requestFrame() => notifyListeners();

  void tap() {
    taps++;
    notifyListeners();
  }

  void painted(int width, int height, double devicePixelRatio) {
    frames++;
    final ui.Size size = ui.Size(width.toDouble(), height.toDouble());
    if (size != _lastSize) {
      _lastSize = size;
      print('$log: size ${width}x$height dpr $devicePixelRatio');
    }
  }
}

class ProbePainter extends CustomPainter {
  ProbePainter(this.state, this.devicePixelRatio) : super(repaint: state);

  final ProbeState state;
  final double devicePixelRatio;

  @override
  void paint(Canvas canvas, Size size) {
    // Draw in physical pixels.
    final int width = (size.width * devicePixelRatio).round();
    final int height = (size.height * devicePixelRatio).round();
    state.painted(width, height, devicePixelRatio);
    canvas.scale(1 / devicePixelRatio);

    final Paint paint = Paint()..isAntiAlias = false;
    void fill(int x, int y, int w, int h, Color color) {
      paint.color = color;
      canvas.drawRect(
        Rect.fromLTWH(x.toDouble(), y.toDouble(), w.toDouble(), h.toDouble()),
        paint,
      );
    }

    fill(0, 0, width, height, backgroundColor);

    // Something that visibly moves from one frame to the next, for a person
    // looking at the recording. The scripts read the frame counter instead.
    const int barWidth = 48;
    final int barTravel = width - barWidth;
    if (barTravel > 0) {
      final int phase = (state.frames * 4) % (2 * barTravel);
      final int x = phase < barTravel ? phase : 2 * barTravel - phase;
      fill(x, height ~/ 2 - 12, barWidth, 24, barColor);
    }

    // First row: sync, width, height, sync.
    int x = codeLeft;
    void cell(int row, Color color) {
      fill(x, codeTop + row * (cellSize + 4), cellSize, cellSize, color);
      x += cellSize;
    }

    void bits(int row, int value, int count) {
      for (int bit = count - 1; bit >= 0; bit--) {
        cell(row, (value >> bit) & 1 == 1 ? oneColor : zeroColor);
      }
    }

    cell(0, syncColor);
    bits(0, width, sizeBits);
    bits(0, height, sizeBits);
    cell(0, syncColor);

    // Second row: sync, frame counter, tap counter, sync.
    x = codeLeft;
    cell(1, syncColor);
    bits(1, state.frames, frameBits);
    bits(1, state.taps, tapBits);
    cell(1, syncColor);

    // The same in words, for a person.
    final TextPainter label = TextPainter(
      text: TextSpan(
        text: '${width}x$height  frame ${state.frames}  taps ${state.taps}',
        style: const TextStyle(color: Color(0xFFD0D0D0), fontSize: 14),
      ),
      textDirection: TextDirection.ltr,
    )..layout();
    canvas.save();
    canvas.scale(devicePixelRatio);
    label.paint(canvas, Offset(codeLeft / devicePixelRatio, 36));
    canvas.restore();
    label.dispose();

    // The corners last, so nothing covers them.
    fill(0, 0, cornerSize, cornerSize, topLeftColor);
    fill(width - cornerSize, 0, cornerSize, cornerSize, topRightColor);
    fill(0, height - cornerSize, cornerSize, cornerSize, bottomLeftColor);
    fill(width - cornerSize, height - cornerSize, cornerSize, cornerSize,
        bottomRightColor);
  }

  @override
  bool shouldRepaint(ProbePainter oldDelegate) =>
      oldDelegate.devicePixelRatio != devicePixelRatio;
}

/// Shapes that a renderer can get wrong without anything failing: paths that
/// are not convex, clips that are not rectangles, and edges that should be
/// antialiased, once directly and once in a layer (drawn offscreen and then
/// composited). `analyzers/shapes.py` reads them back: the positions and
/// colours there mirror the ones here.
///
/// Everything is in physical pixels, on a white background, from the top
/// left corner of the window.
class ShapesPainter extends CustomPainter {
  const ShapesPainter();

  static const Color white = Color(0xFFFFFFFF);
  static const Color blue = Color(0xFF0000FF);
  static const Color red = Color(0xFFFF0000);
  static const Color green = Color(0xFF008000);
  static const Color purple = Color(0xFF800080);
  static const Color black = Color(0xFF000000);

  /// A five-pointed star, drawn in one stroke, so that it crosses itself.
  static Path star(Rect bounds) {
    final Path path = Path();
    for (int i = 0; i < 5; i++) {
      final double angle = -math.pi / 2 + i * 4 * math.pi / 5;
      final Offset point = bounds.center +
          Offset(math.cos(angle), math.sin(angle)) * bounds.shortestSide / 2;
      i == 0
          ? path.moveTo(point.dx, point.dy)
          : path.lineTo(point.dx, point.dy);
    }
    return path..close();
  }

  /// A 160x160 square, rotated by 30 degrees about the centre of `bounds`.
  static void rotatedSquare(Canvas canvas, Rect bounds, Paint paint) {
    canvas.save();
    canvas.translate(bounds.center.dx, bounds.center.dy);
    canvas.rotate(math.pi / 6);
    canvas.drawRect(
        Rect.fromCenter(center: Offset.zero, width: 160, height: 160), paint);
    canvas.restore();
  }

  @override
  void paint(Canvas canvas, Size size) {
    final double devicePixelRatio =
        WidgetsBinding.instance.platformDispatcher.views.first.devicePixelRatio;
    canvas.scale(1 / devicePixelRatio);
    print('probe: shapes');

    canvas.drawPaint(Paint()..color = white);

    // A star filled with the non-zero rule: all of it, the middle too.
    canvas.drawPath(
        star(const Rect.fromLTWH(20, 20, 120, 120)), Paint()..color = blue);

    // The same with the even-odd rule: the middle is left out.
    canvas.drawPath(
        star(const Rect.fromLTWH(160, 20, 120, 120))
          ..fillType = PathFillType.evenOdd,
        Paint()..color = red);

    // A square clipped to a rounded rectangle: the corners are left out.
    canvas.save();
    canvas.clipRRect(RRect.fromRectAndRadius(
        const Rect.fromLTWH(300, 20, 120, 120), const Radius.circular(40)));
    canvas.drawPaint(Paint()..color = green);
    canvas.restore();

    // A square clipped to a circle, through a path.
    canvas.save();
    canvas.clipPath(Path()..addOval(const Rect.fromLTWH(440, 20, 120, 120)));
    canvas.drawPaint(Paint()..color = purple);
    canvas.restore();

    // Squares with slanted edges, which antialiasing blends into the
    // background: one drawn directly, one in a layer.
    rotatedSquare(
        canvas, const Rect.fromLTWH(20, 180, 240, 240), Paint()..color = black);
    canvas.saveLayer(const Rect.fromLTWH(300, 180, 240, 240),
        Paint()..color = const Color(0xFE000000));
    rotatedSquare(canvas, const Rect.fromLTWH(300, 180, 240, 240),
        Paint()..color = black);
    canvas.restore();
  }

  @override
  bool shouldRepaint(ShapesPainter oldDelegate) => false;
}

/// Opens two windows, `probe 1` and `probe 2`, each a [Probe] that prints
/// with its name, and closes them when they are asked to. Exits when no
/// window is left. Each prints the keys it receives (`probe 1: key A`).
class WindowsProbe extends StatefulWidget {
  const WindowsProbe({super.key});

  @override
  State<WindowsProbe> createState() => _WindowsProbeState();
}

class _WindowsProbeState extends State<WindowsProbe> {
  static const MethodChannel _windows =
      MethodChannel('flust/testing/windows', JSONMethodCodec());

  /// The probe name of each open window, by view id.
  final Map<int, String> _names = <int, String>{};

  @override
  void initState() {
    super.initState();
    _windows.setMethodCallHandler(_handle);
    _open('probe 1', 624, 464);
    _open('probe 2', 400, 300);
  }

  Future<void> _open(String name, int width, int height) async {
    final int? viewId = await _windows.invokeMethod<int>(
      'createWindow',
      <String, Object>{'title': name, 'width': width, 'height': height},
    );
    print('$name: window created, view $viewId');
    setState(() => _names[viewId!] = name);
  }

  Future<Object?> _handle(MethodCall call) async {
    final int viewId = (call.arguments as Map<Object?, Object?>)['viewId']! as int;
    final String name = _names[viewId] ?? 'view $viewId';
    switch (call.method) {
      case 'onWindowCloseRequested':
        print('$name: close requested');
        await _windows.invokeMethod<void>('destroyWindow', <String, Object>{'viewId': viewId});
      case 'onWindowDestroyed':
        print('$name: window destroyed');
        setState(() => _names.remove(viewId));
        if (_names.isEmpty) {
          print('probe: no window left, exiting');
          ServicesBinding.instance.exitApplication(ui.AppExitType.required);
        }
    }
    return null;
  }

  @override
  Widget build(BuildContext context) {
    final ui.PlatformDispatcher dispatcher = WidgetsBinding.instance.platformDispatcher;
    return ViewCollection(
      views: <Widget>[
        for (final MapEntry<int, String> window in _names.entries)
          if (dispatcher.view(id: window.key) case final ui.FlutterView view)
            View(
              key: ValueKey<int>(window.key),
              view: view,
              // Keys name no window: they go to the one that has focus.
              child: Focus(
                autofocus: true,
                onKeyEvent: (FocusNode node, KeyEvent event) {
                  if (event is KeyDownEvent) {
                    print('${window.value}: key ${event.logicalKey.keyLabel}');
                  }
                  return KeyEventResult.handled;
                },
                child: Probe(log: window.value),
              ),
            ),
      ],
    );
  }
}
