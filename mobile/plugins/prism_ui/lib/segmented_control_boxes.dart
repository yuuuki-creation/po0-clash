import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:prism_ui/shape.dart';

/// The control's box, sized by its constraints alone: its lens repaints and
/// lays out every frame, and a box that is sized by its parent keeps both
/// inside it instead of passing them on to what the control sits in.
class ControlBox extends SingleChildRenderObjectWidget {
  const ControlBox({super.key, required this.height, super.child});

  final double height;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      RenderControlBox(height);

  @override
  void updateRenderObject(BuildContext context, RenderControlBox renderObject) {
    renderObject.height = height;
  }
}

class RenderControlBox extends RenderProxyBox {
  RenderControlBox(this._height);

  double _height;

  set height(double value) {
    if (value != _height) {
      _height = value;
      markNeedsLayoutForSizedByParentChange();
    }
  }

  @override
  bool get sizedByParent => true;

  @override
  Size computeDryLayout(BoxConstraints constraints) {
    return constraints.constrain(Size(constraints.maxWidth, _height));
  }

  @override
  void performLayout() {
    child?.layout(BoxConstraints.tight(size));
  }
}

/// Paints its child everywhere but under the lens, which draws the labels it
/// covers itself in the chosen weight; a touch still reaches the child under
/// the lens, which a [ClipPath] would refuse while the lens slides.
class OutsideLens extends SingleChildRenderObjectWidget {
  const OutsideLens({
    super.key,
    required this.lens,
    required this.repaint,
    super.child,
  });

  final Rect? Function() lens;
  final Listenable repaint;

  @override
  RenderObject createRenderObject(BuildContext context) =>
      RenderOutsideLens(lens, repaint);

  @override
  void updateRenderObject(
    BuildContext context,
    RenderOutsideLens renderObject,
  ) {
    renderObject
      ..lens = lens
      ..repaint = repaint;
  }
}

class RenderOutsideLens extends RenderProxyBox {
  RenderOutsideLens(this.lens, this._repaint);

  Rect? Function() lens;
  Listenable _repaint;

  set repaint(Listenable value) {
    if (value == _repaint) {
      return;
    }
    if (attached) {
      _repaint.removeListener(markNeedsPaint);
      value.addListener(markNeedsPaint);
    }
    _repaint = value;
  }

  @override
  void attach(PipelineOwner owner) {
    super.attach(owner);
    _repaint.addListener(markNeedsPaint);
  }

  @override
  void detach() {
    _repaint.removeListener(markNeedsPaint);
    super.detach();
  }

  @override
  bool get alwaysNeedsCompositing => child != null;

  @override
  void paint(PaintingContext context, Offset offset) {
    if (child == null) {
      return;
    }
    final hole = lens();
    if (hole == null) {
      layer = null;
      super.paint(context, offset);
      return;
    }
    final outside = Path.combine(
      ui.PathOperation.difference,
      Path()
        ..addRect(Rect.fromLTRB(-64, -64, size.width + 64, size.height + 64)),
      AppShape.full.getOuterPath(hole),
    );
    layer = context.pushClipPath(
      needsCompositing,
      offset,
      Offset.zero & size,
      outside,
      super.paint,
      oldLayer: layer as ClipPathLayer?,
    );
  }
}
