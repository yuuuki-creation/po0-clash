import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart' hide FileInfo;
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/widgets/widgets.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'custom_proxy_fields.dart';

/// A certificate or key, too long to show in its row.
class ProxyPemFieldRow extends StatelessWidget {
  final CustomProxy proxy;
  final ProxyField field;
  final String title;
  final String hintText;
  final Widget? leading;

  const ProxyPemFieldRow({
    super.key,
    required this.proxy,
    required this.field,
    required this.title,
    required this.hintText,
    this.leading,
  });

  @override
  Widget build(BuildContext context) {
    final text = proxy.valueOf(field)?.toString().trim() ?? '';
    return ProxyPickerFieldRow(
      title: title,
      value: text.isEmpty ? hintText : context.appLocalizations.valueSet,
      leading: leading,
      onPressed: () => Navigator.of(context).push(
        PagedSheetRoute<void>(
          builder: (_) => ProxyPemView(title: title, field: field),
        ),
      ),
    );
  }
}

/// Writes each change straight into the form, since a sheet page's back
/// button pops it without a result.
class ProxyPemView extends ConsumerStatefulWidget {
  final String title;
  final ProxyField field;

  const ProxyPemView({super.key, required this.title, required this.field});

  @override
  ConsumerState<ProxyPemView> createState() => _ProxyPemViewState();
}

class _ProxyPemViewState extends ConsumerState<ProxyPemView> {
  late final TextEditingController _controller;
  late final ScrollController _scrollController;

  @override
  void initState() {
    super.initState();
    final value = ref.read(customProxyProvider).valueOf(widget.field);
    final text = value?.toString() ?? '';
    _controller = TextEditingController(text: text.trim().isEmpty ? '' : text);
    _scrollController = sheetScrollController(context);
  }

  @override
  void dispose() {
    _scrollController.dispose();
    _controller.dispose();
    super.dispose();
  }

  void _save(String text) {
    final trimmed = text.trim();
    // A single line can be a file path, which the core reads as written.
    final value = trimmed.contains('\n') ? text : trimmed;
    ref
        .read(customProxyProvider.notifier)
        .update((state) => state.withField(widget.field, value));
  }

  void _replace(String text) {
    _controller.text = text;
    _save(text);
  }

  Future<void> _handlePaste() async {
    final data = await Clipboard.getData('text/plain');
    final text = data?.text;
    if (text == null || text.isEmpty || !mounted) {
      return;
    }
    _replace(text.characters.take(widget.field.maxLength).toString());
  }

  @override
  Widget build(BuildContext context) {
    final appLocalizations = context.appLocalizations;
    final isPrivateKey = widget.field.kind == ProxyFieldKind.privateKey;
    return Scaffold(
      title: widget.title,
      iconActions: [
        IconButtonData(
          glyph: AppGlyphs.paste,
          tooltip: appLocalizations.paste,
          onPressed: _handlePaste,
        ),
        IconButtonData(
          glyph: AppGlyphs.clearAll,
          tooltip: appLocalizations.clearText,
          onPressed: () => _replace(''),
        ),
      ],
      body: Padding(
        padding: context.listInsets.page(
          top: context.contentTopPadding,
          bottom: 16 + context.bottomInset,
        ),
        child: FilledInputTheme(
          borderRadius: AppRadius.xl,
          contentPadding: const EdgeInsets.all(16),
          child: TextField(
            controller: _controller,
            scrollController: _scrollController,
            expands: true,
            maxLines: null,
            textAlignVertical: TextAlignVertical.top,
            keyboardType: TextInputType.multiline,
            autocorrect: false,
            enableSuggestions: !isPrivateKey,
            enableIMEPersonalizedLearning: false,
            style: AppTextStyle.footnote.of(context).toJetBrainsMono,
            inputFormatters: TextInputLimits.limit(widget.field.maxLength),
            onChanged: _save,
          ),
        ),
      ),
    );
  }
}
