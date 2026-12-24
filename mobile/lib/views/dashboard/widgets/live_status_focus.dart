import 'package:flutter/widgets.dart';

import 'live_status_card.dart';

class CardPlace extends InheritedWidget {
  CardPlace({super.key, required this.front, required Widget child})
    : super(
        child: ExcludeFocus(excluding: !front, child: child),
      );

  final bool front;

  @override
  bool updateShouldNotify(CardPlace oldWidget) => front != oldWidget.front;
}

/// Tells when this card comes to the front or offers other controls there.
class LandOnArrival extends StatefulWidget {
  const LandOnArrival({super.key, required this.card, required this.onArrival});

  final LiveStatusDeckCard card;
  final VoidCallback onArrival;

  @override
  State<LandOnArrival> createState() => _LandOnArrivalState();
}

class _LandOnArrivalState extends State<LandOnArrival> {
  bool _front = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final place = context.dependOnInheritedWidgetOfExactType<CardPlace>();
    final front = place?.front ?? false;
    if (front && !_front) widget.onArrival();
    _front = front;
  }

  @override
  void didUpdateWidget(LandOnArrival oldWidget) {
    super.didUpdateWidget(oldWidget);
    final before = oldWidget.card;
    final offers =
        before.status != widget.card.status ||
        before.confirming != widget.card.confirming;
    if (_front && offers) widget.onArrival();
  }

  @override
  Widget build(BuildContext context) => widget.card;
}

// A remote has no Tab, so focus has to rest on a control for one to be used.
bool landOnFrontCard(FocusNode deck) {
  final controls = deck.traversalDescendants.toList();
  if (controls.contains(FocusManager.instance.primaryFocus)) return true;
  var target = controls.firstOrNull ?? deck;
  for (final control in controls) {
    if (control.rect.center.dy > target.rect.bottom) target = control;
  }
  if (!target.hasPrimaryFocus) target.requestFocus();
  return controls.isNotEmpty;
}

bool moveWithinFrontCard(FocusNode deck, TraversalDirection direction) {
  final focused = FocusManager.instance.primaryFocus;
  if (focused == null || focused == deck) return false;
  final from = focused.rect;
  double gapTo(Rect rect) => switch (direction) {
    TraversalDirection.down => rect.center.dy - from.bottom,
    TraversalDirection.up => from.top - rect.center.dy,
    TraversalDirection.right => rect.center.dx - from.right,
    TraversalDirection.left => from.left - rect.center.dx,
  };
  bool inRow(Rect rect) => switch (direction) {
    TraversalDirection.up || TraversalDirection.down => true,
    _ => rect.bottom > from.top && rect.top < from.bottom,
  };
  final ahead = deck.traversalDescendants
      .where(
        (node) => node != focused && gapTo(node.rect) >= 0 && inRow(node.rect),
      )
      .toList();
  if (ahead.isEmpty) return false;
  ahead.reduce((a, b) => gapTo(a.rect) <= gapTo(b.rect) ? a : b).requestFocus();
  return true;
}
