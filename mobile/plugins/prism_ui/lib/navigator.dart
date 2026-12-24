import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:prism_ui/context.dart';
import 'package:prism_ui/deferred_push.dart';
import 'package:prism_ui/drag_back.dart';
import 'package:prism_ui/keyboard_inset_hold.dart';
import 'package:prism_ui/liquid_glass.dart';
import 'package:prism_ui/page_transition.dart';
import 'package:prism_ui/route_scope.dart';
import 'package:prism_ui/sheet_navigator.dart';

final rootNavigatorKey = GlobalKey<NavigatorState>();

class BaseNavigator {
  static PageRoute<T> _routeOf<T>(BuildContext context, Widget child) {
    if (!context.isMobileView) {
      return FadePageRoute(builder: (context) => child);
    }
    return CardPageRoute(builder: (context) => child);
  }

  /// Over the sheet [context] is in, rather than among that sheet's pages.
  static Future<T?> pushOverSheet<T>(BuildContext context, Widget child) =>
      sheetNavigatorOf(context).push<T>(_routeOf(context, child));

  /// The mobile layout drops a home page's navigator, pages and all, so a
  /// desktop page left open reopens in the mobile form while its opener stays.
  static Future<T?> push<T>(BuildContext context, Widget child) {
    final navigator = Navigator.of(context);
    if (context.isMobileView) {
      return navigator.push<T>(_routeOf(context, child));
    }
    final completer = Completer<T?>();
    var popped = false;
    void reopenIfDropped() {
      if (popped) {
        return;
      }
      WidgetsBinding.instance.addPostFrameCallback((_) {
        completer.complete(context.mounted ? push<T>(context, child) : null);
      });
    }

    final route = FadePageRoute<T>(
      builder: (_) => _DropWatch(onDropped: reopenIfDropped, child: child),
    );
    unawaited(
      navigator.push<T>(route).then((value) {
        popped = true;
        completer.complete(value);
      }),
    );
    return completer.future;
  }
}

class _DropWatch extends StatefulWidget {
  const _DropWatch({required this.onDropped, required this.child});

  final VoidCallback onDropped;
  final Widget child;

  @override
  State<_DropWatch> createState() => _DropWatchState();
}

class _DropWatchState extends State<_DropWatch> {
  @override
  void dispose() {
    widget.onDropped();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

/// A navigator's first page: it never animates itself, and a card route pushed
/// over it drives how it recedes through its delegated transition.
class RootPage<T> extends Page<T> {
  final Widget child;

  const RootPage({required this.child, super.key, super.name});

  @override
  Route<T> createRoute(BuildContext context) => _RootPageRoute<T>(page: this);
}

class _RootPageRoute<T> extends PageRoute<T> {
  _RootPageRoute({required RootPage<T> page}) : super(settings: page);

  @override
  Color? get barrierColor => null;

  @override
  String? get barrierLabel => null;

  @override
  bool get maintainState => true;

  @override
  Duration get transitionDuration => Duration.zero;

  @override
  bool canTransitionTo(TransitionRoute<dynamic> nextRoute) =>
      nextRoute is ModalRoute<dynamic> &&
      nextRoute.delegatedTransition != null &&
      (nextRoute is! PageRoute<dynamic> || !nextRoute.fullscreenDialog);

  @override
  Widget buildPage(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
  ) {
    return Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      child: _StillUnderSheet(
        cover: sheetCoverOfRoute(this),
        child: scopePageRoute(this, (settings as RootPage<T>).child),
      ),
    );
  }
}

/// A card route's snapshot under a moving sheet, for a page that has none.
class _StillUnderSheet extends StatefulWidget {
  const _StillUnderSheet({required this.cover, required this.child});

  final SheetCover cover;
  final Widget child;

  @override
  State<_StillUnderSheet> createState() => _StillUnderSheetState();
}

class _StillUnderSheetState extends State<_StillUnderSheet> {
  final _snapshot = SnapshotController();
  var _glass = false;
  var _touched = false;

  @override
  void initState() {
    super.initState();
    _listen(widget.cover);
  }

  void _listen(SheetCover cover) {
    cover.addStatusListener(_handleCoverStatus);
    cover.betweenDetents.addListener(_update);
  }

  void _unlisten(SheetCover cover) {
    cover.removeStatusListener(_handleCoverStatus);
    cover.betweenDetents.removeListener(_update);
  }

  @override
  void didUpdateWidget(_StillUnderSheet oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.cover != widget.cover) {
      _unlisten(oldWidget.cover);
      _listen(widget.cover);
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _glass = LiquidGlassScope.of(context);
  }

  void _update() {
    _snapshot.allowSnapshotting = widget.cover.snapshotsPage(
      glass: _glass,
      touched: _touched,
    );
  }

  void _handleCoverStatus(AnimationStatus _) {
    _touched = false;
    _update();
  }

  void _handleTouch(PointerEvent _) {
    _touched = true;
    _update();
  }

  @override
  void dispose() {
    _unlisten(widget.cover);
    _snapshot.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    _update();
    return Listener(
      behavior: HitTestBehavior.translucent,
      onPointerDown: _handleTouch,
      onPointerSignal: _handleTouch,
      onPointerPanZoomStart: _handleTouch,
      child: SnapshotWidget(
        controller: _snapshot,
        mode: SnapshotMode.permissive,
        autoresize: true,
        child: widget.child,
      ),
    );
  }
}

class FadePageRoute<T> extends PageRoute<T>
    with DragBackRouteMixin<T>, DeferredPushRouteMixin<T> {
  final Widget Function(BuildContext context) builder;

  FadePageRoute({required this.builder});

  @override
  Color? get barrierColor => null;

  @override
  String? get barrierLabel => null;

  @override
  Widget buildPage(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
  ) {
    return Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      child: KeyboardInsetHold(child: scopePageRoute(this, builder(context))),
    );
  }

  @override
  Widget buildTransitions(
    BuildContext context,
    Animation<double> animation,
    Animation<double> secondaryAnimation,
    Widget child,
  ) {
    return dragBackDetector(
      isDragBackActive
          ? dragBackSlide(context, animation, child)
          : FadeTransition(opacity: animation, child: child),
    );
  }

  @override
  bool get maintainState => true;

  @override
  Duration get transitionDuration => const Duration(milliseconds: 200);

  @override
  Duration get reverseTransitionDuration => const Duration(milliseconds: 200);
}

class CardPageRoute<T> extends PageRoute<T>
    with DragBackRouteMixin<T>, DeferredPushRouteMixin<T>, CardRouteMixin<T> {
  final Widget Function(BuildContext context) builder;

  CardPageRoute({required this.builder, super.settings});

  // HeroController would hold the first frame offstage. Painted at rest off
  // screen instead, the page takes its costly first paint and snapshots there
  // rather than in the first frames it moves in.
  @override
  set offstage(bool value) {}

  @override
  Widget buildCardPage(BuildContext context) {
    return Semantics(
      scopesRoute: true,
      explicitChildNodes: true,
      child: KeyboardInsetHold(child: scopePageRoute(this, builder(context))),
    );
  }
}
