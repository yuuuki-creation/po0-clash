import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_ui/text.dart';

class _CountingPattern implements Pattern {
  _CountingPattern(this.inner);

  final Pattern inner;
  var allMatchesCalls = 0;

  @override
  Iterable<Match> allMatches(String string, [int start = 0]) {
    allMatchesCalls++;
    return inner.allMatches(string, start);
  }

  @override
  Match? matchAsPrefix(String string, [int start = 0]) =>
      inner.matchAsPrefix(string, start);
}

void main() {
  final emojiRegex = RegExp(
    r'[\u{1F1E6}-\u{1F1FF}]{2}|[#*0-9]\uFE0F?\u20E3|[\u{1F300}-\u{1FAFF}]',
    unicode: true,
  );

  testWidgets('pure ASCII text bypasses the emoji pattern match', (
    tester,
  ) async {
    final pattern = _CountingPattern(emojiRegex);
    double? measured;
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: EmojiFont(
          family: 'TwEmoji',
          pattern: pattern,
          child: Builder(
            builder: (context) {
              measured = EmojiText.widthOf(
                context,
                'HK-Node-01 DIRECT #123',
                const TextStyle(fontSize: 14),
              );
              return const EmojiText('HK-Node-01 DIRECT #123');
            },
          ),
        ),
      ),
    );

    expect(pattern.allMatchesCalls, 0);
    expect(measured, greaterThan(0));
    final span = tester.widget<Text>(find.byType(Text)).textSpan! as TextSpan;
    expect(span.children, isNull);
    expect(span.text, 'HK-Node-01 DIRECT #123');
  });

  testWidgets('non-ASCII text without emoji returns a single TextSpan', (
    tester,
  ) async {
    final pattern = _CountingPattern(emojiRegex);
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: EmojiFont(
          family: 'TwEmoji',
          pattern: pattern,
          child: const EmojiText('香港节点'),
        ),
      ),
    );

    expect(pattern.allMatchesCalls, 1);
    final span = tester.widget<Text>(find.byType(Text)).textSpan! as TextSpan;
    expect(span.children, isNull);
    expect(span.text, '香港节点');
  });

  testWidgets('emoji and keycap sequences use the emoji font family', (
    tester,
  ) async {
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: EmojiFont(
          family: 'TwEmoji',
          pattern: emojiRegex,
          child: const EmojiText('HK 🇭🇰 1️⃣'),
        ),
      ),
    );

    final span = tester.widget<Text>(find.byType(Text)).textSpan! as TextSpan;
    final children = span.children!.cast<TextSpan>();
    expect(children.map((s) => s.text), ['HK ', '🇭🇰', ' ', '1️⃣']);
    expect(children[0].style?.fontFamily, isNull);
    expect(children[1].style?.fontFamily, 'TwEmoji');
    expect(children[2].style?.fontFamily, isNull);
    expect(children[3].style?.fontFamily, 'TwEmoji');
  });
}
