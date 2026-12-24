// GENERATED CODE - DO NOT MODIFY BY HAND

part of '../tailnet.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning

@ProviderFor(tailnetEnabled)
final tailnetEnabledProvider = TailnetEnabledProvider._();

final class TailnetEnabledProvider extends $FunctionalProvider<bool, bool, bool>
    with $Provider<bool> {
  TailnetEnabledProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetEnabledProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetEnabledHash();

  @$internal
  @override
  $ProviderElement<bool> $createElement($ProviderPointer pointer) =>
      $ProviderElement(pointer);

  @override
  bool create(Ref ref) {
    return tailnetEnabled(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(bool value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<bool>(value),
    );
  }
}

String _$tailnetEnabledHash() => r'e8ecc083913e6f24a28d3cbf92bd76cc1207094c';

/// The outbounds the Core adds for the joined networks.

@ProviderFor(meshOutbounds)
final meshOutboundsProvider = MeshOutboundsProvider._();

/// The outbounds the Core adds for the joined networks.

final class MeshOutboundsProvider
    extends $FunctionalProvider<List<String>, List<String>, List<String>>
    with $Provider<List<String>> {
  /// The outbounds the Core adds for the joined networks.
  MeshOutboundsProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'meshOutboundsProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$meshOutboundsHash();

  @$internal
  @override
  $ProviderElement<List<String>> $createElement($ProviderPointer pointer) =>
      $ProviderElement(pointer);

  @override
  List<String> create(Ref ref) {
    return meshOutbounds(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(List<String> value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<List<String>>(value),
    );
  }
}

String _$meshOutboundsHash() => r'7ae4e74db20df21346d051caa0a97d397444b15d';

@ProviderFor(ruleBaseTargets)
final ruleBaseTargetsProvider = RuleBaseTargetsProvider._();

final class RuleBaseTargetsProvider
    extends $FunctionalProvider<List<String>, List<String>, List<String>>
    with $Provider<List<String>> {
  RuleBaseTargetsProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'ruleBaseTargetsProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$ruleBaseTargetsHash();

  @$internal
  @override
  $ProviderElement<List<String>> $createElement($ProviderPointer pointer) =>
      $ProviderElement(pointer);

  @override
  List<String> create(Ref ref) {
    return ruleBaseTargets(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(List<String> value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<List<String>>(value),
    );
  }
}

String _$ruleBaseTargetsHash() => r'7db071bb11a2d79ce95a48f428cc3da193d6364e';

@ProviderFor(tailnetDefaultHostname)
final tailnetDefaultHostnameProvider = TailnetDefaultHostnameProvider._();

final class TailnetDefaultHostnameProvider
    extends $FunctionalProvider<AsyncValue<String>, String, FutureOr<String>>
    with $FutureModifier<String>, $FutureProvider<String> {
  TailnetDefaultHostnameProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetDefaultHostnameProvider',
        isAutoDispose: false,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetDefaultHostnameHash();

  @$internal
  @override
  $FutureProviderElement<String> $createElement($ProviderPointer pointer) =>
      $FutureProviderElement(pointer);

  @override
  FutureOr<String> create(Ref ref) {
    return tailnetDefaultHostname(ref);
  }
}

String _$tailnetDefaultHostnameHash() =>
    r'f40ee5238b95e9bfe3168ec16d2465c9dcc6f0f1';

@ProviderFor(tailnetApplied)
final tailnetAppliedProvider = TailnetAppliedProvider._();

final class TailnetAppliedProvider extends $FunctionalProvider<bool, bool, bool>
    with $Provider<bool> {
  TailnetAppliedProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetAppliedProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetAppliedHash();

  @$internal
  @override
  $ProviderElement<bool> $createElement($ProviderPointer pointer) =>
      $ProviderElement(pointer);

  @override
  bool create(Ref ref) {
    return tailnetApplied(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(bool value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<bool>(value),
    );
  }
}

String _$tailnetAppliedHash() => r'e223c106b3a01b7e2bb84a996a399672b6df79ca';

@ProviderFor(tailnetStatus)
final tailnetStatusProvider = TailnetStatusProvider._();

final class TailnetStatusProvider
    extends
        $FunctionalProvider<
          AsyncValue<MeshStatus?>,
          MeshStatus?,
          Stream<MeshStatus?>
        >
    with $FutureModifier<MeshStatus?>, $StreamProvider<MeshStatus?> {
  TailnetStatusProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetStatusProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetStatusHash();

  @$internal
  @override
  $StreamProviderElement<MeshStatus?> $createElement(
    $ProviderPointer pointer,
  ) => $StreamProviderElement(pointer);

  @override
  Stream<MeshStatus?> create(Ref ref) {
    return tailnetStatus(ref);
  }
}

String _$tailnetStatusHash() => r'ff304d55742184f977e6d3f830bd55baf26dbf76';

@ProviderFor(TailnetSignIn)
final tailnetSignInProvider = TailnetSignInProvider._();

final class TailnetSignInProvider
    extends $NotifierProvider<TailnetSignIn, bool> {
  TailnetSignInProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetSignInProvider',
        isAutoDispose: false,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetSignInHash();

  @$internal
  @override
  TailnetSignIn create() => TailnetSignIn();

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(bool value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<bool>(value),
    );
  }
}

String _$tailnetSignInHash() => r'49850f5e78569103300e6f93be8deabd5ced2d62';

abstract class _$TailnetSignIn extends $Notifier<bool> {
  bool build();
  @$mustCallSuper
  @override
  WhenComplete runBuild() {
    final ref = this.ref as $Ref<bool, bool>;
    final element =
        ref.element
            as $ClassProviderElement<
              AnyNotifier<bool, bool>,
              bool,
              Object?,
              Object?
            >;
    return element.handleCreate(ref, build);
  }
}

@ProviderFor(TailnetExit)
final tailnetExitProvider = TailnetExitProvider._();

final class TailnetExitProvider
    extends $NotifierProvider<TailnetExit, String?> {
  TailnetExitProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetExitProvider',
        isAutoDispose: false,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetExitHash();

  @$internal
  @override
  TailnetExit create() => TailnetExit();

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(String? value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<String?>(value),
    );
  }
}

String _$tailnetExitHash() => r'9004c639b698316061b199f6e9e89199cfefd7bf';

abstract class _$TailnetExit extends $Notifier<String?> {
  String? build();
  @$mustCallSuper
  @override
  WhenComplete runBuild() {
    final ref = this.ref as $Ref<String?, String?>;
    final element =
        ref.element
            as $ClassProviderElement<
              AnyNotifier<String?, String?>,
              String?,
              Object?,
              Object?
            >;
    return element.handleCreate(ref, build);
  }
}

@ProviderFor(tailnetPhase)
final tailnetPhaseProvider = TailnetPhaseProvider._();

final class TailnetPhaseProvider
    extends $FunctionalProvider<TailnetPhase, TailnetPhase, TailnetPhase>
    with $Provider<TailnetPhase> {
  TailnetPhaseProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetPhaseProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetPhaseHash();

  @$internal
  @override
  $ProviderElement<TailnetPhase> $createElement($ProviderPointer pointer) =>
      $ProviderElement(pointer);

  @override
  TailnetPhase create(Ref ref) {
    return tailnetPhase(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(TailnetPhase value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<TailnetPhase>(value),
    );
  }
}

String _$tailnetPhaseHash() => r'c06bf62f71d692eca4bfb9de15dceca98228d53c';

@ProviderFor(tailnetLive)
final tailnetLiveProvider = TailnetLiveProvider._();

final class TailnetLiveProvider extends $FunctionalProvider<bool, bool, bool>
    with $Provider<bool> {
  TailnetLiveProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'tailnetLiveProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$tailnetLiveHash();

  @$internal
  @override
  $ProviderElement<bool> $createElement($ProviderPointer pointer) =>
      $ProviderElement(pointer);

  @override
  bool create(Ref ref) {
    return tailnetLive(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(bool value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<bool>(value),
    );
  }
}

String _$tailnetLiveHash() => r'7649f71454c6d043c56af22aa56dbb93e06a19e1';
