part of '../action.dart';

@Riverpod(keepAlive: true)
class ClashProvidersAction extends _$ClashProvidersAction {
  @override
  void build() {}

  CoreController get _core => ref.read(coreHandlerProvider);

  Future<ClashProvider> putProvider(
    ClashProvider provider, {
    ClashProvider? previous,
    List<int>? content,
  }) async {
    final before = await _stored(provider.id);
    final download =
        provider.isRemote && provider.fileName != previous?.fileName;
    final read = switch (content) {
      final content? => await _writeContent(provider, content),
      null when download => provider.withInfo(await _download(provider)),
      null => provider,
    };
    final latest = before == null ? null : await _stored(provider.id);
    if (before != null &&
        (latest == null || latest.fileName != before.fileName)) {
      if (latest?.fileName != read.fileName) {
        unawaited(_clearCache(read));
      }
      return latest ?? read;
    }
    final next = switch ((before, latest)) {
      (final before?, final latest?) => latest.copyWith(
        label: read.label == before.label ? latest.label : read.label,
        url: read.url,
        behavior: read.behavior,
        format: read.format,
      ),
      _ => read,
    };
    ref.read(clashProvidersProvider.notifier).put(next);
    if (previous != null && previous.fileName != next.fileName) {
      unawaited(_clearCache(previous));
    }
    final reread = content != null || download;
    if (reread &&
        next.label == before?.label &&
        next.fileName == before?.fileName) {
      unawaited(_reloadIfReferenced(next));
    } else {
      unawaited(
        applyIfReferenced(ProviderKind.rule, {
          next.label,
          ?previous?.label,
        }, force: reread),
      );
    }
    return next;
  }

  /// Downloads outlast edits, so a result lands on the set as it is by then.
  Future<ClashProvider?> _stored(int id) async {
    final rows =
        ref.read(clashProvidersProvider).value ??
        await database.clashProvidersDao.query().get();
    return rows.where((item) => item.id == id).firstOrNull;
  }

  Future<RuleSetInfo> _download(ClashProvider provider) async {
    // Made here, or a Core running as root would create it as its own.
    await File(await provider.path).parent.create(recursive: true);
    return _core.api.inspectRules(provider.fileName, url: provider.url);
  }

  Future<ClashProvider> _writeContent(
    ClashProvider provider,
    List<int> content,
  ) async {
    final stagedName = '${provider.fileName}.new';
    final staged = await appPath.getProviderCachePath(stagedName);
    try {
      await File(staged).safeWriteAsBytes(content);
      final next = provider.withInfo(await _core.api.inspectRules(stagedName));
      await File(staged).rename(await next.path);
      return next;
    } finally {
      await File(staged).safeDelete();
    }
  }

  /// A subscription's set can share the name, so match by path.
  Future<ClashProvider?> remoteProviderOf(ExternalProvider external) async {
    final path = external.path;
    if (external.type != 'Rule' ||
        external.vehicleType != 'File' ||
        path == null) {
      return null;
    }
    for (final provider in await database.clashProvidersDao.query().get()) {
      if (provider.isRemote && await provider.path == path) {
        return provider;
      }
    }
    return null;
  }

  Future<void> refreshProvider(ClashProvider provider) async {
    final saved = await syncRemote(provider);
    if (saved != null) unawaited(_reloadIfReferenced(saved));
  }

  Future<ClashProvider?> syncRemote(ClashProvider provider) async {
    final info = await _download(provider);
    final saved = await database.clashProvidersDao.refresh(provider, info);
    if (saved == null) await _clearCache(provider);
    return saved;
  }

  /// Backups leave remote sets out.
  Future<ClashProvider> prepare(ClashProvider provider) async {
    if (await File(await provider.path).exists()) {
      await _dropLegacyCompiled(provider);
      return provider;
    }
    if (!provider.isRemote) {
      return provider;
    }
    try {
      return await syncRemote(provider) ?? provider;
    } catch (e) {
      commonPrint.log(
        'prepare rule set ${provider.label}: $e',
        logLevel: LogLevel.warning,
      );
      return provider;
    }
  }

  /// The Core never reads it, so a failure must not keep the config from building.
  Future<void> _dropLegacyCompiled(ClashProvider provider) async {
    try {
      await File(await provider.legacyCompiledPath).safeDelete();
    } on FileSystemException catch (e) {
      commonPrint.log(
        'drop old mrs of ${provider.label}: $e',
        logLevel: LogLevel.warning,
      );
    }
  }

  void delProvider(ClashProvider provider) {
    ref.read(clashProvidersProvider.notifier).del(provider.id);
    unawaited(_clearCache(provider));
  }

  Future<List<Profile>> profilesUsing(ClashProvider provider) {
    return profilesReferencing(ProviderKind.rule, provider.label);
  }

  Future<List<Profile>> profilesReferencing(
    ProviderKind kind,
    String name,
  ) async {
    final ids = switch (kind) {
      ProviderKind.proxy => await database.proxyGroupsDao.profileIdsUsing(name),
      ProviderKind.rule => await database.rulesDao.profileIdsUsingRuleProvider(
        name,
      ),
    };
    return [
      for (final profile in ref.read(profilesProvider))
        if (ids.contains(profile.id) ||
            kind == ProviderKind.rule &&
                profile.type == ProfileType.custom &&
                profile.overrides.ruleSets.contains(name))
          profile,
    ];
  }

  Future<void> _clearCache(ClashProvider provider) async {
    await File(await provider.path).safeDelete();
    await File(await provider.legacyCompiledPath).safeDelete();
  }

  Future<bool> _isReferenced(
    int profileId,
    ProviderKind kind,
    Set<String> labels,
  ) async {
    return switch (kind) {
      ProviderKind.proxy =>
        (await database.proxyGroupsDao.query(profileId).get()).any(
          (group) => group.use?.any(labels.contains) ?? false,
        ),
      ProviderKind.rule =>
        (ref
                    .read(profilesProvider)
                    .getProfile(profileId)
                    ?.overrides
                    .ruleSets
                    .any(labels.contains) ??
                false) ||
            (await database.rulesDao.queryProfileRules(profileId).get()).any(
              (rule) => rule.ruleSets.any(labels.contains),
            ),
    };
  }

  /// [force] reapplies a provider whose content changed under the same path,
  /// which leaves the generated config unchanged.
  Future<void> applyIfReferenced(
    ProviderKind kind,
    Set<String> labels, {
    bool force = false,
  }) => _applyIf(
    (profileId) => _isReferenced(profileId, kind, labels),
    force: force,
  );

  Future<void> applyIfProxiesNamed(Set<String> names) => _applyIf(
    (profileId) async => (await database.proxyGroupsDao.query(profileId).get())
        .any((group) => group.proxies?.any(names.contains) ?? false),
  );

  Future<void> _applyIf(
    Future<bool> Function(int profileId) isReferenced, {
    bool force = false,
  }) async {
    if (!await _currentUses(isReferenced)) {
      return;
    }
    ref
        .read(setupActionProvider.notifier)
        .applyProfileDebounce(silence: true, force: force);
  }

  /// A reapply would close every connection and reset the route.
  Future<void> _reloadIfReferenced(ClashProvider provider) async {
    if (!await _currentUses(
      (profileId) =>
          _isReferenced(profileId, ProviderKind.rule, {provider.label}),
    )) {
      return;
    }
    try {
      await _core.api.updateProvider(provider.label);
      return;
    } catch (error) {
      commonPrint.log(
        'reload ${provider.label} failed: $error',
        logLevel: coreFailureLogLevel(error),
      );
    }
    ref
        .read(setupActionProvider.notifier)
        .applyProfileDebounce(silence: true, force: true);
  }

  Future<bool> _currentUses(
    Future<bool> Function(int profileId) isReferenced,
  ) async {
    final profile = ref.read(currentProfileProvider);
    return profile != null &&
        profile.type == ProfileType.custom &&
        await isReferenced(profile.id);
  }
}
