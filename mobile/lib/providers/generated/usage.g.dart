// GENERATED CODE - DO NOT MODIFY BY HAND

part of '../usage.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// Only Android records an app by package name, which has a label to show.

@ProviderFor(appLabel)
final appLabelProvider = AppLabelFamily._();

/// Only Android records an app by package name, which has a label to show.

final class AppLabelProvider
    extends $FunctionalProvider<AsyncValue<String?>, String?, FutureOr<String?>>
    with $FutureModifier<String?>, $FutureProvider<String?> {
  /// Only Android records an app by package name, which has a label to show.
  AppLabelProvider._({
    required AppLabelFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'appLabelProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$appLabelHash();

  @override
  String toString() {
    return r'appLabelProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $FutureProviderElement<String?> $createElement($ProviderPointer pointer) =>
      $FutureProviderElement(pointer);

  @override
  FutureOr<String?> create(Ref ref) {
    final argument = this.argument as String;
    return appLabel(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is AppLabelProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$appLabelHash() => r'78ba3331e61912d29337709a7f436c621f06ec13';

/// Only Android records an app by package name, which has a label to show.

final class AppLabelFamily extends $Family
    with $FunctionalFamilyOverride<FutureOr<String?>, String> {
  AppLabelFamily._()
    : super(
        retry: null,
        name: r'appLabelProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// Only Android records an app by package name, which has a label to show.

  AppLabelProvider call(String name) =>
      AppLabelProvider._(argument: name, from: this);

  @override
  String toString() => r'appLabelProvider';
}

/// One sum for each bar of [range].

@ProviderFor(usageBars)
final usageBarsProvider = UsageBarsFamily._();

/// One sum for each bar of [range].

final class UsageBarsProvider
    extends
        $FunctionalProvider<
          AsyncValue<List<UsageSum>>,
          List<UsageSum>,
          Stream<List<UsageSum>>
        >
    with $FutureModifier<List<UsageSum>>, $StreamProvider<List<UsageSum>> {
  /// One sum for each bar of [range].
  UsageBarsProvider._({
    required UsageBarsFamily super.from,
    required UsageRange super.argument,
  }) : super(
         retry: null,
         name: r'usageBarsProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$usageBarsHash();

  @override
  String toString() {
    return r'usageBarsProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $StreamProviderElement<List<UsageSum>> $createElement(
    $ProviderPointer pointer,
  ) => $StreamProviderElement(pointer);

  @override
  Stream<List<UsageSum>> create(Ref ref) {
    final argument = this.argument as UsageRange;
    return usageBars(ref, argument);
  }

  @override
  bool operator ==(Object other) {
    return other is UsageBarsProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$usageBarsHash() => r'819839d369aecbca4d1e6d4c884314f11b20297f';

/// One sum for each bar of [range].

final class UsageBarsFamily extends $Family
    with $FunctionalFamilyOverride<Stream<List<UsageSum>>, UsageRange> {
  UsageBarsFamily._()
    : super(
        retry: null,
        name: r'usageBarsProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// One sum for each bar of [range].

  UsageBarsProvider call(UsageRange range) =>
      UsageBarsProvider._(argument: range, from: this);

  @override
  String toString() => r'usageBarsProvider';
}

@ProviderFor(usageTop)
final usageTopProvider = UsageTopFamily._();

final class UsageTopProvider
    extends
        $FunctionalProvider<AsyncValue<UsageTop>, UsageTop, Stream<UsageTop>>
    with $FutureModifier<UsageTop>, $StreamProvider<UsageTop> {
  UsageTopProvider._({
    required UsageTopFamily super.from,
    required (UsageDimension, int, int) super.argument,
  }) : super(
         retry: null,
         name: r'usageTopProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$usageTopHash();

  @override
  String toString() {
    return r'usageTopProvider'
        ''
        '$argument';
  }

  @$internal
  @override
  $StreamProviderElement<UsageTop> $createElement($ProviderPointer pointer) =>
      $StreamProviderElement(pointer);

  @override
  Stream<UsageTop> create(Ref ref) {
    final argument = this.argument as (UsageDimension, int, int);
    return usageTop(ref, argument.$1, argument.$2, argument.$3);
  }

  @override
  bool operator ==(Object other) {
    return other is UsageTopProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$usageTopHash() => r'18d3f5158da1a33651c8123bb00fc5425bba7799';

final class UsageTopFamily extends $Family
    with
        $FunctionalFamilyOverride<
          Stream<UsageTop>,
          (UsageDimension, int, int)
        > {
  UsageTopFamily._()
    : super(
        retry: null,
        name: r'usageTopProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  UsageTopProvider call(UsageDimension dimension, int from, int to) =>
      UsageTopProvider._(argument: (dimension, from, to), from: this);

  @override
  String toString() => r'usageTopProvider';
}

/// The numbers and rankings are of [from] to [to], one day of [range] or all
/// of it; the bars are always the whole range, which a day's has none of.

@ProviderFor(usageDetail)
final usageDetailProvider = UsageDetailFamily._();

/// The numbers and rankings are of [from] to [to], one day of [range] or all
/// of it; the bars are always the whole range, which a day's has none of.

final class UsageDetailProvider
    extends
        $FunctionalProvider<
          AsyncValue<UsageDetail>,
          UsageDetail,
          Stream<UsageDetail>
        >
    with $FutureModifier<UsageDetail>, $StreamProvider<UsageDetail> {
  /// The numbers and rankings are of [from] to [to], one day of [range] or all
  /// of it; the bars are always the whole range, which a day's has none of.
  UsageDetailProvider._({
    required UsageDetailFamily super.from,
    required (UsageDimension, String, UsageRange, int, int) super.argument,
  }) : super(
         retry: null,
         name: r'usageDetailProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$usageDetailHash();

  @override
  String toString() {
    return r'usageDetailProvider'
        ''
        '$argument';
  }

  @$internal
  @override
  $StreamProviderElement<UsageDetail> $createElement(
    $ProviderPointer pointer,
  ) => $StreamProviderElement(pointer);

  @override
  Stream<UsageDetail> create(Ref ref) {
    final argument =
        this.argument as (UsageDimension, String, UsageRange, int, int);
    return usageDetail(
      ref,
      argument.$1,
      argument.$2,
      argument.$3,
      argument.$4,
      argument.$5,
    );
  }

  @override
  bool operator ==(Object other) {
    return other is UsageDetailProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$usageDetailHash() => r'2906529ef22024b8fcfe805ec8d20e87ed3f0c67';

/// The numbers and rankings are of [from] to [to], one day of [range] or all
/// of it; the bars are always the whole range, which a day's has none of.

final class UsageDetailFamily extends $Family
    with
        $FunctionalFamilyOverride<
          Stream<UsageDetail>,
          (UsageDimension, String, UsageRange, int, int)
        > {
  UsageDetailFamily._()
    : super(
        retry: null,
        name: r'usageDetailProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The numbers and rankings are of [from] to [to], one day of [range] or all
  /// of it; the bars are always the whole range, which a day's has none of.

  UsageDetailProvider call(
    UsageDimension dimension,
    String name,
    UsageRange range,
    int from,
    int to,
  ) => UsageDetailProvider._(
    argument: (dimension, name, range, from, to),
    from: this,
  );

  @override
  String toString() => r'usageDetailProvider';
}

@ProviderFor(usageTotal)
final usageTotalProvider = UsageTotalFamily._();

final class UsageTotalProvider
    extends
        $FunctionalProvider<AsyncValue<UsageSum>, UsageSum, Stream<UsageSum>>
    with $FutureModifier<UsageSum>, $StreamProvider<UsageSum> {
  UsageTotalProvider._({
    required UsageTotalFamily super.from,
    required (int, int) super.argument,
  }) : super(
         retry: null,
         name: r'usageTotalProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$usageTotalHash();

  @override
  String toString() {
    return r'usageTotalProvider'
        ''
        '$argument';
  }

  @$internal
  @override
  $StreamProviderElement<UsageSum> $createElement($ProviderPointer pointer) =>
      $StreamProviderElement(pointer);

  @override
  Stream<UsageSum> create(Ref ref) {
    final argument = this.argument as (int, int);
    return usageTotal(ref, argument.$1, argument.$2);
  }

  @override
  bool operator ==(Object other) {
    return other is UsageTotalProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$usageTotalHash() => r'ae1c28f898fa75c45cb5d0242ffbab8a2007f28c';

final class UsageTotalFamily extends $Family
    with $FunctionalFamilyOverride<Stream<UsageSum>, (int, int)> {
  UsageTotalFamily._()
    : super(
        retry: null,
        name: r'usageTotalProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  UsageTotalProvider call(int from, int to) =>
      UsageTotalProvider._(argument: (from, to), from: this);

  @override
  String toString() => r'usageTotalProvider';
}

/// Domains are searched in the database, which keeps their many names off the
/// UI isolate; apps and nodes are few, and are searched by how they are shown.
/// A failed read stands as an error until the next stored batch reads again.

@ProviderFor(usageNames)
final usageNamesProvider = UsageNamesFamily._();

/// Domains are searched in the database, which keeps their many names off the
/// UI isolate; apps and nodes are few, and are searched by how they are shown.
/// A failed read stands as an error until the next stored batch reads again.

final class UsageNamesProvider
    extends
        $FunctionalProvider<
          AsyncValue<List<UsageRank>>,
          List<UsageRank>,
          Stream<List<UsageRank>>
        >
    with $FutureModifier<List<UsageRank>>, $StreamProvider<List<UsageRank>> {
  /// Domains are searched in the database, which keeps their many names off the
  /// UI isolate; apps and nodes are few, and are searched by how they are shown.
  /// A failed read stands as an error until the next stored batch reads again.
  UsageNamesProvider._({
    required UsageNamesFamily super.from,
    required (UsageDimension, int, int, String) super.argument,
  }) : super(
         retry: _noRetry,
         name: r'usageNamesProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$usageNamesHash();

  @override
  String toString() {
    return r'usageNamesProvider'
        ''
        '$argument';
  }

  @$internal
  @override
  $StreamProviderElement<List<UsageRank>> $createElement(
    $ProviderPointer pointer,
  ) => $StreamProviderElement(pointer);

  @override
  Stream<List<UsageRank>> create(Ref ref) {
    final argument = this.argument as (UsageDimension, int, int, String);
    return usageNames(ref, argument.$1, argument.$2, argument.$3, argument.$4);
  }

  @override
  bool operator ==(Object other) {
    return other is UsageNamesProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$usageNamesHash() => r'bf36eb758bef205f47ef1722e33dd0d79085d657';

/// Domains are searched in the database, which keeps their many names off the
/// UI isolate; apps and nodes are few, and are searched by how they are shown.
/// A failed read stands as an error until the next stored batch reads again.

final class UsageNamesFamily extends $Family
    with
        $FunctionalFamilyOverride<
          Stream<List<UsageRank>>,
          (UsageDimension, int, int, String)
        > {
  UsageNamesFamily._()
    : super(
        retry: _noRetry,
        name: r'usageNamesProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// Domains are searched in the database, which keeps their many names off the
  /// UI isolate; apps and nodes are few, and are searched by how they are shown.
  /// A failed read stands as an error until the next stored batch reads again.

  UsageNamesProvider call(
    UsageDimension dimension,
    int from,
    int to,
    String query,
  ) => UsageNamesProvider._(argument: (dimension, from, to, query), from: this);

  @override
  String toString() => r'usageNamesProvider';
}

@ProviderFor(usageAll)
final usageAllProvider = UsageAllFamily._();

final class UsageAllProvider
    extends
        $FunctionalProvider<
          AsyncValue<UsageAll>,
          AsyncValue<UsageAll>,
          AsyncValue<UsageAll>
        >
    with $Provider<AsyncValue<UsageAll>> {
  UsageAllProvider._({
    required UsageAllFamily super.from,
    required (UsageDimension, int, int, String) super.argument,
  }) : super(
         retry: null,
         name: r'usageAllProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$usageAllHash();

  @override
  String toString() {
    return r'usageAllProvider'
        ''
        '$argument';
  }

  @$internal
  @override
  $ProviderElement<AsyncValue<UsageAll>> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  AsyncValue<UsageAll> create(Ref ref) {
    final argument = this.argument as (UsageDimension, int, int, String);
    return usageAll(ref, argument.$1, argument.$2, argument.$3, argument.$4);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(AsyncValue<UsageAll> value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<AsyncValue<UsageAll>>(value),
    );
  }

  @override
  bool operator ==(Object other) {
    return other is UsageAllProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$usageAllHash() => r'f30b28ced38d3c662f8dbfbd0eb4439833808c95';

final class UsageAllFamily extends $Family
    with
        $FunctionalFamilyOverride<
          AsyncValue<UsageAll>,
          (UsageDimension, int, int, String)
        > {
  UsageAllFamily._()
    : super(
        retry: null,
        name: r'usageAllProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  UsageAllProvider call(
    UsageDimension dimension,
    int from,
    int to,
    String query,
  ) => UsageAllProvider._(argument: (dimension, from, to, query), from: this);

  @override
  String toString() => r'usageAllProvider';
}

/// Today is taken at each read, so a write after midnight starts a new day.

@ProviderFor(usageRecent)
final usageRecentProvider = UsageRecentProvider._();

/// Today is taken at each read, so a write after midnight starts a new day.

final class UsageRecentProvider
    extends
        $FunctionalProvider<
          AsyncValue<UsageRecent>,
          UsageRecent,
          Stream<UsageRecent>
        >
    with $FutureModifier<UsageRecent>, $StreamProvider<UsageRecent> {
  /// Today is taken at each read, so a write after midnight starts a new day.
  UsageRecentProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'usageRecentProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$usageRecentHash();

  @$internal
  @override
  $StreamProviderElement<UsageRecent> $createElement(
    $ProviderPointer pointer,
  ) => $StreamProviderElement(pointer);

  @override
  Stream<UsageRecent> create(Ref ref) {
    return usageRecent(ref);
  }
}

String _$usageRecentHash() => r'230776eea8f0658f6fcd343a2b6e32dfefd322bb';

@ProviderFor(usageRecorded)
final usageRecordedProvider = UsageRecordedProvider._();

final class UsageRecordedProvider
    extends $FunctionalProvider<AsyncValue<bool>, bool, Stream<bool>>
    with $FutureModifier<bool>, $StreamProvider<bool> {
  UsageRecordedProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'usageRecordedProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$usageRecordedHash();

  @$internal
  @override
  $StreamProviderElement<bool> $createElement($ProviderPointer pointer) =>
      $StreamProviderElement(pointer);

  @override
  Stream<bool> create(Ref ref) {
    return usageRecorded(ref);
  }
}

String _$usageRecordedHash() => r'3296ad19de461b2c4fdabab21a063b66a258f3c9';
