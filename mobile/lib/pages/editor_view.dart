import 'dart:async';

import 'package:code_forge/code_forge.dart'
    show
        CodeForge,
        CodeForgeCompletionSource,
        CodeForgeContextMenuRequest,
        CodeForgeController,
        CodeForgeDocument,
        CodeSelectionStyle,
        FindController,
        UndoRedoController;
import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/features/editor/editor.dart';
import 'package:fl_clash/l10n/l10n.dart';
import 'package:fl_clash/providers/config.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:re_highlight/languages/ini.dart';
import 'package:re_highlight/languages/javascript.dart';
import 'package:re_highlight/languages/json.dart';
import 'package:re_highlight/languages/plaintext.dart';
import 'package:re_highlight/languages/xml.dart';
import 'package:re_highlight/languages/yaml.dart';
import 'package:re_highlight/styles/atom-one-dark.dart';
import 'package:re_highlight/styles/atom-one-light.dart';
import 'package:native/native.dart' show isRustLibInitialized;

import 'editor_find_panel.dart';

/// Whether `main` initialised `RustLib`, which a test that needs it missing
/// cannot undo once another test in its isolate has.
@visibleForTesting
bool Function() editorNativeReady = () => isRustLibInitialized;

bool get isEditorNativeReady => editorNativeReady();

/// The code editor without page chrome, so it can fill a page or one pane
/// of it. It shows its unavailable state when `main` did not initialise
/// `RustLib`.
class EditorView extends ConsumerStatefulWidget {
  final CodeForgeDocument? document;
  final Language language;
  final EditorSchema schema;
  final bool readOnly;
  final UndoRedoController? undoController;
  final VoidCallback? onReady;

  const EditorView({
    super.key,
    required this.document,
    this.language = Language.yaml,
    this.schema = EditorSchema.config,
    this.readOnly = false,
    this.undoController,
    this.onReady,
  });

  @override
  ConsumerState<EditorView> createState() => EditorViewState();
}

class EditorViewState extends ConsumerState<EditorView> {
  CodeForgeController? _controller;
  FindController? _findController;
  UndoRedoController? _ownedUndoController;
  Object? _initError;

  CodeForgeController? get controller => _controller;

  UndoRedoController get _undoController =>
      widget.undoController ?? (_ownedUndoController ??= UndoRedoController());

  @override
  void initState() {
    super.initState();
    if (!editorNativeReady()) {
      _initError = StateError('RustLib is not initialized');
      return;
    }
    _show(widget.document);
  }

  @override
  void didUpdateWidget(covariant EditorView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_initError == null && !identical(widget.document, oldWidget.document)) {
      _show(widget.document);
    }
  }

  // The first document fills the controller before CodeForge mounts, which
  // spares it laying out an empty one. A later one waits for the frame,
  // since loading notifies the page, which no build in progress may set.
  void _show(CodeForgeDocument? document) {
    if (document == null) {
      return;
    }
    final controller = _controller;
    if (controller == null) {
      _controller = _load(CodeForgeController(), document)
        ..setUndoController(_undoController);
      _findController = FindController(_controller!);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          widget.onReady?.call();
        }
      });
      return;
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      final document = widget.document;
      if (mounted && document != null) {
        _load(controller, document);
        _undoController.clear();
      }
    });
  }

  @override
  void dispose() {
    _findController?.dispose();
    _controller?.dispose();
    _ownedUndoController?.dispose();
    super.dispose();
  }

  CodeForgeController _load(
    CodeForgeController controller,
    CodeForgeDocument document,
  ) => controller
    ..load(document)
    ..selection = const TextSelection.collapsed(offset: 0);

  bool get isSearching => _findController?.isActive ?? false;

  void search({bool replace = false, String? query}) {
    _findController?.show(replace: replace && !widget.readOnly, query: query);
  }

  void closeSearch() => _findController?.hide();

  @override
  Widget build(BuildContext context) {
    final controller = _controller;
    return _EditorBody(
      controller: controller,
      findController: _findController,
      undoController: _undoController,
      readOnly: widget.readOnly,
      language: widget.language,
      schema: widget.schema,
      error: _initError,
      isLoading: _initError == null && controller == null,
    );
  }
}

class _EditorBody extends StatelessWidget {
  const _EditorBody({
    required this.controller,
    required this.findController,
    required this.undoController,
    required this.readOnly,
    required this.language,
    required this.schema,
    required this.error,
    required this.isLoading,
  });

  final CodeForgeController? controller;
  final FindController? findController;
  final UndoRedoController undoController;
  final bool readOnly;
  final Language language;
  final EditorSchema schema;
  final Object? error;
  final bool isLoading;

  @override
  Widget build(BuildContext context) {
    final controller = this.controller;
    final findController = this.findController;
    final error = this.error;
    return NullStatusSwitcher(
      isLoading: isLoading,
      child: error != null
          ? NullStatus(
              label: context.appLocalizations.editorUnavailable,
              description: '$error',
              illustration: NullStatusIllustration.error,
            )
          : controller != null && findController != null
          ? _CodeEditor(
              controller: controller,
              findController: findController,
              undoController: undoController,
              readOnly: readOnly,
              language: language,
              schema: schema,
            )
          : const SizedBox.shrink(),
    );
  }
}

class _CodeEditor extends ConsumerStatefulWidget {
  const _CodeEditor({
    required this.controller,
    required this.findController,
    required this.undoController,
    required this.readOnly,
    required this.language,
    required this.schema,
  });

  final CodeForgeController controller;
  final FindController findController;
  final UndoRedoController undoController;
  final bool readOnly;
  final Language language;
  final EditorSchema schema;

  @override
  ConsumerState<_CodeEditor> createState() => _CodeEditorState();
}

class _CodeEditorState extends ConsumerState<_CodeEditor> {
  // CodeForge compares these by identity and rebuilds its whole layout and
  // highlighter on any change, so each is rebuilt only when its inputs change.
  ColorScheme? _colorScheme;
  Map<String, TextStyle> _editorTheme = const {};
  CodeSelectionStyle? _selectionStyle;
  TextStyle? _textStyle;
  TextStyle? _lineNumberStyle;
  EdgeInsets _innerPadding = const EdgeInsets.only(right: 16);
  late bool _findActive = widget.findController.isActive;
  late CodeForgeCompletionSource? _completionSource = editorCompletionSource(
    widget.language,
    widget.schema,
  );
  late final ScrollController _verticalController;

  @override
  void initState() {
    super.initState();
    _verticalController = sheetScrollController(context);
    widget.findController.addListener(_handleFindChanged);
  }

  @override
  void didUpdateWidget(covariant _CodeEditor oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.findController != widget.findController) {
      oldWidget.findController.removeListener(_handleFindChanged);
      widget.findController.addListener(_handleFindChanged);
      _handleFindChanged();
    }
    if (oldWidget.language != widget.language ||
        oldWidget.schema != widget.schema) {
      _completionSource = editorCompletionSource(
        widget.language,
        widget.schema,
      );
    }
  }

  @override
  void dispose() {
    widget.findController.removeListener(_handleFindChanged);
    _verticalController.dispose();
    super.dispose();
  }

  void _handleFindChanged() {
    final isActive = widget.findController.isActive;
    if (isActive != _findActive) {
      setState(() {
        _findActive = isActive;
      });
    }
  }

  // The bar floats over the text, which scrolls under it from a first line
  // held clear of it; an open find panel takes that clearance instead.
  void _updateInnerPadding(BuildContext context) {
    final padding = EdgeInsets.only(
      top: _findActive ? editorFindRowGap : context.appBarInset,
      right: 16,
      bottom: context.bottomInset,
    );
    if (padding != _innerPadding) {
      _innerPadding = padding;
    }
  }

  void _updateStyles(BuildContext context, EditorFontSize fontSize) {
    final colorScheme = context.colorScheme;
    final schemeChanged = colorScheme != _colorScheme;
    if (schemeChanged) {
      _colorScheme = colorScheme;
      _editorTheme = _highlightTheme(colorScheme, widget.language);
      _selectionStyle = CodeSelectionStyle(
        cursorColor: colorScheme.primary,
        selectionColor: textSelectionColorOf(colorScheme),
        cursorBubbleColor: colorScheme.primary,
      );
    }
    final appFont = AppTextStyle.footnote.of(context);
    final textStyle = TextStyle(
      fontSize: fontSize.value,
      fontFamily: FontFamily.jetBrainsMono.value,
      fontFamilyFallback: [
        FontFamily.twEmoji.value,
        ?appFont.fontFamily,
        ...?appFont.fontFamilyFallback,
      ],
    );
    if (textStyle != _textStyle) {
      _textStyle = textStyle;
    }
    _lineNumberStyle = TextStyle(
      fontSize: 12,
      fontFamily: appFont.fontFamily,
      fontFamilyFallback: appFont.fontFamilyFallback,
      fontFeatures: const [FontFeature.tabularFigures()],
    );
  }

  void _showClipboardWriteFailed() {
    if (!mounted) {
      return;
    }
    dialogs.showBanner(
      context.appLocalizations.clipboardWriteFailed,
      level: BannerLevel.error,
    );
  }

  List<PopupMenuItem> _buildContextMenuItems(
    AppLocalizations appLocalizations,
    CodeForgeContextMenuRequest request, {
    required VoidCallback onClose,
    required VoidCallback onSelectAll,
  }) => [
    if (request.hasSelection && !request.readOnly)
      PopupMenuItem(
        glyph: AppGlyphs.cut,
        label: appLocalizations.cut,
        onPressed: () {
          request.cut();
          onClose();
        },
      ),
    if (request.hasSelection)
      PopupMenuItem(
        glyph: AppGlyphs.copy,
        label: appLocalizations.copy,
        onPressed: () {
          request.copy();
          onClose();
        },
      ),
    if (!request.readOnly)
      PopupMenuItem(
        glyph: AppGlyphs.paste,
        label: appLocalizations.paste,
        onPressed: () {
          request.paste();
          onClose();
        },
      ),
    if (!request.isAllSelected)
      PopupMenuItem(
        glyph: AppGlyphs.selectAll,
        label: appLocalizations.selectAll,
        onPressed: onSelectAll,
      ),
  ];

  void _showContextMenu(
    BuildContext context,
    CodeForgeContextMenuRequest request, {
    bool follows = false,
  }) {
    final appLocalizations = context.appLocalizations;
    final navigator = Navigator.of(context);
    final navigatorBox = navigator.context.findRenderObject();
    if (navigatorBox is! RenderBox) {
      return;
    }
    final point = navigatorBox.globalToLocal(request.globalPosition);
    final controller = widget.controller;
    late final PopupRoute<void> route;
    final selection = controller.selection;

    void close() {
      if (route.isCurrent) navigator.pop();
    }

    Rect anchorRect() {
      final rect = request.selectionRect;
      return rect == null
          ? point & Size.zero
          : Rect.fromPoints(
              navigatorBox.globalToLocal(rect.topLeft),
              navigatorBox.globalToLocal(rect.bottomRight),
            );
    }

    final menuItems = _buildContextMenuItems(
      appLocalizations,
      request,
      onClose: close,
      onSelectAll: () {
        // A desktop menu has closed itself by now. The edit menu leaves too,
        // and another follows it, as on iOS.
        final replaced = route.isCurrent;
        close();
        request.selectAll();
        if (!replaced) return;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (context.mounted) {
            _showContextMenu(context, request, follows: true);
          }
        });
      },
    );
    if (menuItems.isEmpty) {
      return;
    }
    final items = ValueNotifier(menuItems);
    final anchor = ValueNotifier(anchorRect());
    route = isDesktopPlatform
        ? AnchoredPopupRoute<void>(
            barrierLabel: UiLocalizations.of(context).close,
            placement: PopupPlacement.belowPoint,
            modal: false,
            anchorOf: () => point & Size.zero,
            builder: (_) => PopupMenu(items: items.value),
          )
        : EditMenuRoute(
            barrierLabel: UiLocalizations.of(context).close,
            items: items,
            selection: anchor,
            follows: follows,
          );
    final version = controller.contentVersion;
    final composition = controller.imeComposition;
    final focusNode = controller.focusNode;
    final hadFocus = focusNode?.hasFocus ?? false;
    // Typing or a focus change reaches the editor with no pointer down.
    void closeOnceOutdated() {
      final outdated =
          controller.selection != selection ||
          controller.contentVersion != version ||
          controller.imeComposition != composition ||
          hadFocus && !focusNode!.hasFocus;
      if (outdated) close();
    }

    controller.addListener(closeOnceOutdated);
    focusNode?.addListener(closeOnceOutdated);
    navigator.push(route).whenComplete(() {
      controller.removeListener(closeOnceOutdated);
      focusNode?.removeListener(closeOnceOutdated);
    });
    unawaited(
      route.completed.whenComplete(() {
        items.dispose();
        anchor.dispose();
      }),
    );
  }

  @override
  Widget build(BuildContext context) {
    _updateStyles(
      context,
      ref.watch(appSettingProvider.select((state) => state.editorFontSize)),
    );
    _updateInnerPadding(context);
    final lineWrap = ref.watch(
      appSettingProvider.select((state) => state.editorLineWrap),
    );
    widget.controller
      ..enableLocalSuggestions = !widget.readOnly
      ..completionSource = widget.readOnly ? null : _completionSource
      ..onClipboardWriteFailed = _showClipboardWriteFailed;
    return CodeForge(
      controller: widget.controller,
      findController: widget.findController,
      undoController: widget.undoController,
      verticalScrollController: _verticalController,
      readOnly: widget.readOnly,
      language: switch (widget.language) {
        Language.yaml => langYaml,
        Language.javaScript => langJavascript,
        Language.json => langJson,
        Language.ini => langIni,
        Language.xml => langXml,
        Language.text => langPlaintext,
      },
      editorTheme: _editorTheme,
      tabSize: 2,
      useSpaceAsTab: true,
      selectionStyle: _selectionStyle,
      suggestionPopupBuilder: (_, details) => CustomSingleChildLayout(
        delegate: CaretPopupLayout(
          caretRect: details.caretRect,
          padding: EdgeInsets.only(top: _innerPadding.top),
        ),
        child: EditorCompletionPopup(details: details, textStyle: _textStyle!),
      ),
      magnifierBuilder: (context, controller, magnifierInfo) =>
          TextLoupe(controller: controller, magnifierInfo: magnifierInfo),
      textStyle: _textStyle,
      lineWrap: lineWrap,
      lineNumberStyle: _lineNumberStyle,
      innerPadding: _innerPadding,
      onContextMenu: _showContextMenu,
      scrollbarBuilder: (context, details, child) => FloatingScrollbar(
        controller: details.controller,
        thumbVisibility: true,
        hintBuilder: (_) =>
            '${details.firstVisibleLine.value} / ${widget.controller.lineCount}',
        child: _NoMouseDragScroll(child: child),
      ),
      finderBuilder: (context, findController) => FindPanel(
        controller: findController,
        topInset: context.appBarInset,
        readOnly: widget.readOnly,
      ),
    );
  }
}

// The app's desktop behavior would also pan the view on a mouse drag-select.
class _NoMouseDragScroll extends StatelessWidget {
  const _NoMouseDragScroll({required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    final behavior = ScrollConfiguration.of(context);
    return ScrollConfiguration(
      behavior: behavior.copyWith(
        dragDevices: {...behavior.dragDevices}..remove(PointerDeviceKind.mouse),
      ),
      child: child,
    );
  }
}

// atom-one colours keys and numbers alike and has no entry for several scopes
// highlight.js emits, which then render as plain text. Mapping them onto the
// palette gives each kind of token one colour in every language.
Map<String, TextStyle> _highlightTheme(
  ColorScheme colorScheme,
  Language language,
) {
  final palette = colorScheme.brightness == Brightness.dark
      ? atomOneDarkTheme
      : atomOneLightTheme;
  return {
    ...palette,
    'attr': palette['name']!,
    'property': palette['name']!,
    'title.function': palette['title']!,
    'title.class': palette['title.class_']!,
    'title.class.inherited': palette['title.class_']!,
    'variable.language': palette['built_in']!,
    // The JSON grammar nests `true`, `false` and `null` as keywords in a literal.
    if (language == Language.json) 'keyword': palette['literal']!,
    'root': TextStyle(
      color: colorScheme.onSurface,
      backgroundColor: colorScheme.surface,
    ),
  };
}
