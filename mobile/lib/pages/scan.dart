import 'dart:async';

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/manager/theme_manager.dart';
import 'package:fl_clash/providers/action.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import 'scan_overlay.dart';

const _systemUiOverlayStyle = SystemUiOverlayStyle(
  statusBarColor: Colors.transparent,
  statusBarIconBrightness: Brightness.light,
  statusBarBrightness: Brightness.dark,
  systemNavigationBarColor: Colors.transparent,
  systemNavigationBarDividerColor: Colors.transparent,
  systemNavigationBarIconBrightness: Brightness.light,
  systemNavigationBarContrastEnforced: false,
);

const _invalidHintDuration = Duration(seconds: 2);

const _previewRevealDuration = Duration(milliseconds: 600);
const _previewRevealAwaitingFirstFrame = Interval(
  0.4,
  1,
  curve: Curves.easeOut,
);

class ScanPage extends ConsumerStatefulWidget {
  const ScanPage({super.key});

  @override
  ConsumerState<ScanPage> createState() => _ScanPageState();
}

class _ScanPageState extends ConsumerState<ScanPage>
    with
        WidgetsBindingObserver,
        SingleTickerProviderStateMixin,
        RouteSettledMixin<ScanPage> {
  final _controller = MobileScannerController(
    autoStart: false,
    detectionSpeed: DetectionSpeed.noDuplicates,
    formats: const [BarcodeFormat.qrCode],
  );

  late final AnimationController _effectController = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 4800),
  );

  final _invalidHint = ValueNotifier<bool>(false);

  StreamSubscription<BarcodeCapture>? _subscription;
  Timer? _invalidHintTimer;
  Future<void>? _starting;
  bool _disableAnimations = false;
  bool _leaving = false;
  bool _holdsLastFrame = false;
  bool _picking = false;
  bool _restartAfterSettings = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _controller.addListener(_syncEffect);
    _subscription = _controller.barcodes.listen(
      _handleCapture,
      onError: _handleDetectError,
    );
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _disableAnimations = context.disableAnimations;
    _syncEffect();
  }

  // Android binds and unbinds the camera on the platform thread, which the UI
  // shares, so the camera runs only between the route's transitions.
  @override
  void didSettleRoute() {
    unawaited(_start());
  }

  void _syncEffect() {
    if (_leaving) {
      return;
    }
    if (_disableAnimations || !_controller.value.isRunning) {
      _effectController.reset();
    } else if (!_effectController.isAnimating) {
      _effectController.repeat();
    }
  }

  // The permission dialog makes Android report `inactive` then `resumed` while
  // the first start is still pending, and a second `start` would throw.
  Future<void> _start() async {
    final state = _controller.value;
    if (_leaving || !routeSettled || state.isStarting || state.isRunning) {
      return;
    }
    final starting = _starting = _controller.start();
    try {
      await starting;
    } on MobileScannerException catch (error) {
      if (mounted) {
        commonPrint.log(
          'Failed to start the scanner: ${compactError(error)}',
          logLevel: LogLevel.warning,
        );
      }
    } finally {
      if (identical(_starting, starting)) {
        _starting = null;
      }
    }
  }

  // Pausing, unlike stopping, keeps the preview's last frame.
  Future<void> _release() async {
    _leaving = true;
    _effectController.stop();
    unawaited(_subscription?.cancel());
    _subscription = null;
    await _starting;
    _holdsLastFrame = _controller.value.isRunning;
    try {
      await _controller.pause();
    } on Exception catch (error) {
      commonPrint.log(
        'Failed to pause the scanner: ${compactError(error)}',
        logLevel: LogLevel.warning,
      );
    }
  }

  Future<bool> _handlePop(BuildContext context) async {
    if (_leaving) {
      return false;
    }
    await _release();
    return true;
  }

  void _handleCapture(BarcodeCapture capture) {
    if (_leaving || !mounted || capture.barcodes.isEmpty) {
      return;
    }
    final url = profileUrlFromQrCodes(
      capture.barcodes.map((barcode) => barcode.rawValue),
    );
    if (url == null) {
      _showInvalidHint();
      return;
    }
    unawaited(_leave(url));
  }

  void _handleDetectError(Object error) {
    commonPrint.log(
      'QR code detection failed: ${compactError(error)}',
      logLevel: LogLevel.warning,
    );
  }

  void _showInvalidHint() {
    _invalidHintTimer?.cancel();
    _invalidHint.value = true;
    _invalidHintTimer = Timer(_invalidHintDuration, () {
      _invalidHint.value = false;
    });
  }

  // `pop` takes the top route, which is another one once this page is closing
  // or a dialog covers it, and a closing page stays mounted until it is gone.
  Future<void> _leave([String? url]) async {
    if (_leaving || ModalRoute.isCurrentOf(context) == false) {
      return;
    }
    await _release();
    if (mounted && ModalRoute.isCurrentOf(context) != false) {
      Navigator.of(context).pop<String>(url);
    }
  }

  Future<void> _pickFromAlbum() async {
    if (_picking || _leaving) {
      return;
    }
    _picking = true;
    final String? url;
    try {
      url = await globalState.safeRun<String?>(picker.pickerConfigQRCode);
    } finally {
      _picking = false;
    }
    if (!mounted || _leaving) {
      return;
    }
    if (url != null) {
      await _leave(url);
    } else {
      await _start();
    }
  }

  void _openAppSettings() {
    _restartAfterSettings = true;
    unawaited(ref.read(systemActionProvider.notifier).openAppSettings());
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    super.didChangeAppLifecycleState(state);
    switch (state) {
      case AppLifecycleState.detached:
      case AppLifecycleState.hidden:
      case AppLifecycleState.paused:
        return;
      case AppLifecycleState.resumed:
        if (_picking) {
          return;
        }
        // Retrying a denied permission on every resume would reopen the
        // system dialog as soon as the user dismisses it.
        final denied =
            _controller.value.error?.errorCode ==
            MobileScannerErrorCode.permissionDenied;
        final restart = !denied || _restartAfterSettings;
        _restartAfterSettings = false;
        if (restart) {
          unawaited(_start());
        }
      case AppLifecycleState.inactive:
        unawaited(_controller.stop());
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = watchAppTheme(ref, Brightness.dark);
    final glass = LiquidGlassScope.of(context);
    return Theme(
      data: theme,
      child: AnnotatedRegion<SystemUiOverlayStyle>(
        value: _systemUiOverlayStyle,
        sized: false,
        child: ValueListenableBuilder<MobileScannerState>(
          valueListenable: _controller,
          builder: (context, state, child) => PopGuard(
            onPop: state.isRunning || state.isStarting ? _handlePop : null,
            child: child!,
          ),
          child: Surface(
            color: theme.scaffoldBackgroundColor,
            child: LayoutBuilder(
              builder: (context, constraints) {
                final hintStyle = AppTextStyle.subheadline.of(context);
                final layout = ScanLayout(
                  size: constraints.biggest,
                  padding: MediaQuery.paddingOf(context),
                  hintHeight:
                      MediaQuery.textScalerOf(
                        context,
                      ).scale(hintStyle.fontSize!) *
                      hintStyle.height! *
                      scanHintMaxLines,
                );
                return Stack(
                  children: [
                    Positioned.fill(
                      child: MobileScanner(
                        controller: _controller,
                        errorBuilder: (_, _) => const SizedBox.shrink(),
                      ),
                    ),
                    Positioned.fill(
                      child: ValueListenableBuilder<MobileScannerState>(
                        valueListenable: _controller,
                        builder: (context, state, _) => AnimatedOpacity(
                          opacity:
                              state.isRunning ||
                                  state.error != null ||
                                  _holdsLastFrame
                              ? 0
                              : 1,
                          duration: _disableAnimations || !state.isRunning
                              ? Duration.zero
                              : _previewRevealDuration,
                          curve: _previewRevealAwaitingFirstFrame,
                          child: const ColoredBox(color: Colors.black),
                        ),
                      ),
                    ),
                    Positioned.fill(
                      child: ValueListenableBuilder<MobileScannerState>(
                        valueListenable: _controller,
                        builder: (context, state, _) {
                          final error = state.error;
                          if (error != null) {
                            return ScannerError(
                              errorCode: error.errorCode,
                              onRetry: _start,
                              onOpenSettings: _openAppSettings,
                            );
                          }
                          return _buildScanFrame(theme, layout, hintStyle);
                        },
                      ),
                    ),
                    _buildTopBar(glass: glass),
                    Positioned.fromRect(
                      rect: layout.torch,
                      child: TonalButtonTheme(
                        glass: glass,
                        child: ScanTorchButton(controller: _controller),
                      ),
                    ),
                  ],
                );
              },
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildTopBar({required bool glass}) {
    final appLocalizations = context.appLocalizations;
    return Positioned(
      top: 0,
      left: 0,
      right: 0,
      child: TonalButtonTheme(
        glass: glass,
        child: AppBar(
          systemOverlayStyle: _systemUiOverlayStyle,
          leading: Center(
            child: ElasticPress(
              child: AppBarActionButton(
                data: IconButtonData(
                  glyph: AppGlyphs.close,
                  tooltip: appLocalizations.close,
                  onPressed: _leave,
                ),
              ),
            ),
          ),
          actions: genActions([
            ElasticPress(
              child: AppBarActionButton(
                data: IconButtonData(
                  glyph: AppGlyphs.photos,
                  tooltip: appLocalizations.pickFromAlbum,
                  onPressed: _pickFromAlbum,
                ),
              ),
            ),
          ], edge: AppBarActionEdge.container),
        ),
      ),
    );
  }

  Widget _buildScanFrame(
    ThemeData theme,
    ScanLayout layout,
    TextStyle hintStyle,
  ) {
    final colorScheme = theme.colorScheme;
    final scanWindow = layout.scanWindow;
    final borderRadius = AppCorner.fit(scanWindow.width);
    final appLocalizations = context.appLocalizations;
    return Stack(
      children: [
        Positioned.fill(
          child: CustomPaint(
            painter: ScannerOverlay(
              scanWindow: scanWindow,
              borderRadius: borderRadius,
              color: colorScheme.scrim.opacity60,
            ),
          ),
        ),
        Positioned.fill(
          child: RepaintBoundary(
            child: CustomPaint(
              painter: ScanEffectPainter(
                animation: _effectController,
                scanWindow: scanWindow,
                borderRadius: borderRadius,
                color: colorScheme.primary,
                highlight: colorScheme.primaryFixed,
                contrast: colorScheme.inversePrimary,
              ),
            ),
          ),
        ),
        Positioned.fromRect(
          rect: layout.hint,
          child: ValueListenableBuilder<bool>(
            valueListenable: _invalidHint,
            builder: (context, invalid, _) => Semantics(
              liveRegion: true,
              child: Text(
                invalid
                    ? appLocalizations.invalidProfileQrcode
                    : appLocalizations.qrcodeDesc,
                textAlign: TextAlign.center,
                maxLines: scanHintMaxLines,
                overflow: TextOverflow.ellipsis,
                style: hintStyle.copyWith(
                  color: invalid
                      ? colorScheme.error
                      : colorScheme.onSurfaceVariant,
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  // `StatefulElement.unmount` asserts that `super.dispose()` already ran by the
  // time `dispose()` returns, so nothing here may await first: the controller is
  // torn down in the background instead.
  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _invalidHintTimer?.cancel();
    unawaited(_subscription?.cancel());
    _subscription = null;
    _controller.removeListener(_syncEffect);
    unawaited(_controller.dispose());
    _effectController.dispose();
    _invalidHint.dispose();
    super.dispose();
  }
}
