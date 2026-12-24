import 'package:fl_clash/enum/enum.dart';

/// A calendar day as `yyyymmdd`, in the zone the traffic was recorded in.
int usageDay(DateTime time) => time.year * 10000 + time.month * 100 + time.day;

class UsageRange {
  factory UsageRange(UsagePeriod period, int offset, DateTime today) {
    final (year, month, day) = (today.year, today.month, today.day);
    // Built from calendar fields, so a daylight saving day does not shift it.
    final (first, last) = switch (period) {
      UsagePeriod.day => (
        DateTime(year, month, day - offset),
        DateTime(year, month, day - offset),
      ),
      UsagePeriod.week => (
        DateTime(year, month, day - today.weekday + 1 - 7 * offset),
        DateTime(year, month, day - today.weekday + 7 - 7 * offset),
      ),
      UsagePeriod.month => (
        DateTime(year, month - offset),
        DateTime(year, month - offset + 1, 0),
      ),
    };
    return UsageRange._(period, offset, first, last);
  }

  const UsageRange._(this.period, this.offset, this.first, this.last);

  final UsagePeriod period;
  final int offset;
  final DateTime first;
  final DateTime last;

  int get from => usageDay(first);
  int get to => usageDay(last);

  int get barCount => switch (period) {
    UsagePeriod.day => 24,
    UsagePeriod.week => 7,
    UsagePeriod.month => last.day,
  };

  DateTime dateOfBar(int index) => period == UsagePeriod.day
      ? first
      : DateTime(first.year, first.month, first.day + index);

  @override
  bool operator ==(Object other) =>
      other is UsageRange &&
      other.period == period &&
      other.offset == offset &&
      other.first == first;

  @override
  int get hashCode => Object.hash(period, offset, first);
}
