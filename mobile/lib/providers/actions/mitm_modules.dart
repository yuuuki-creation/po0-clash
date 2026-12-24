part of '../action.dart';

@Riverpod(keepAlive: true)
class MitmModulesAction extends _$MitmModulesAction {
  final _writes = SerialTaskScheduler();

  @override
  void build() {}

  Future<MitmModule> addFromUrl(String url) async {
    final response = await request.getTextResponseForUrl(url);
    final name = url.urlFileName;
    return _add(
      response.data ?? '',
      basenameWithoutExtension(name.isEmpty ? url : name),
      url: url,
    );
  }

  Future<MitmModule> addFromFile(String text, String fileName) =>
      _add(text, basenameWithoutExtension(fileName));

  Future<MitmModule> create(String text) =>
      _add(text, currentAppLocalizations.mitmModule, first: true);

  Future<MitmModule> _add(
    String text,
    String name, {
    String? url,
    bool first = false,
  }) async {
    final module = MitmModule(
      id: snowflake.id,
      name: name,
      url: url,
      lastUpdateTime: DateTime.now(),
    );
    return await _save(
          module,
          text,
          added: true,
          first: first,
          edited: first,
        ) ??
        module;
  }

  Future<MitmModule?> edit(MitmModule module, String text) =>
      _save(module, text, edited: true);

  Future<MitmModule?> updateModule(MitmModule module) => _refresh(module);

  Future<MitmModule?> changeUrl(MitmModule module, String url) =>
      _refresh(module, moveTo: url);

  Future<MitmModule?> _refresh(MitmModule module, {String? moveTo}) async {
    final keys = ref.read(updatingKeysProvider.notifier);
    final operation = keys.start(module.updatingKey);
    try {
      final url = moveTo ?? module.url;
      final text = url == null
          ? await mitmModuleText(module)
          : (await request.getTextResponseForUrl(url)).data ?? '';
      if (text == null) return null;
      return await _save(module, text, moveTo: moveTo);
    } finally {
      keys.stop(module.updatingKey, operation);
    }
  }

  Future<MitmModule?> _change(
    MitmModule module,
    MitmModule Function(MitmModule) change,
  ) => _writes.run(() async {
    final current = await _current(module);
    if (current == null) return null;
    final changed = change(current);
    if (changed != current) {
      await ref.read(mitmModulesProvider.notifier).change(changed);
    }
    return changed;
  });

  Future<MitmModule?> turnOnWithoutPrompt(MitmModule module) => _change(
    module,
    (current) =>
        current.copyWith(enabled: true, scripts: 0, asksConsent: false),
  );

  Future<bool> recordConsent(MitmModule module, {required bool agreed}) async {
    final saved = await _change(
      module,
      (current) => current.copyWith(enabled: agreed, accepted: agreed),
    );
    return saved != null;
  }

  Future<void> turnOff(MitmModule module) => _change(
    module,
    (current) =>
        current.copyWith(enabled: false, accepted: current.accepted ?? false),
  );

  Future<void> recheckConsent() async {
    for (final module in await database.mitmModulesDao.query().get()) {
      if (!ref.mounted) return;
      await _parse(module);
    }
  }

  Future<MitmModule?> setArguments(
    MitmModule module,
    Map<String, String> arguments,
  ) => _parse(module, Map.unmodifiable(arguments));

  Future<MitmModule?> _parse(
    MitmModule module, [
    Map<String, String>? arguments,
  ]) async {
    MitmModuleDetails? content;
    try {
      final text = await mitmModuleText(module);
      if (text == null && arguments != null) return null;
      if (text != null) {
        final input = arguments == null
            ? module
            : module.copyWith(arguments: arguments);
        content = await readMitmModule(ref, input, text);
      }
    } catch (_) {
      if (arguments != null) rethrow;
    }
    return _change(module, (current) {
      if (content == null) return current.copyWith(asksConsent: true);
      return _withContent(
        arguments == null ? current : current.copyWith(arguments: arguments),
        content,
      );
    });
  }

  Future<void> attach(MitmModule module, String fileName, List<int> bytes) =>
      _writes.run(() async {
        if (bytes.length > maxMitmResourceSize) {
          throw MessageException(
            currentAppLocalizations.mitmFileTooLarge(maxMitmResourceSize >> 20),
          );
        }
        final current = await _current(module);
        if (current == null) return;
        final name = mitmResourceName(fileName, bytes);
        final file = File(join(await appPath.mitmResourcesDirPath, name));
        if (!await file.exists()) await file.safeWriteAsBytes(bytes);
        await ref
            .read(mitmModulesProvider.notifier)
            .change(
              current.copyWith(
                resources: {...current.resources, fileName: name},
              ),
            );
        final replaced = mitmAttachments(current)[fileName];
        if (replaced != null && replaced != name) {
          await _dropAttachments([replaced]);
        }
      });

  Future<void> fetchResources(MitmModule module) async {
    await ref
        .read(coreHandlerProvider)
        .api
        .fetchMitmModule(name: '${module.id}');
    if (ref.mounted) {
      ref.invalidate(mitmModuleStatusProvider);
    }
  }

  Future<void> detach(MitmModule module, String fileName) =>
      _writes.run(() async {
        final current = await _current(module);
        if (current == null) return;
        final resources = {...current.resources}..remove(fileName);
        await ref
            .read(mitmModulesProvider.notifier)
            .change(current.copyWith(resources: resources));
        final stored = mitmAttachments(current)[fileName];
        if (stored != null) await _dropAttachments([stored]);
      });

  Future<void> deleteModule(MitmModule module) => _writes.run(() async {
    final current = await _current(module);
    if (current == null) return;
    final file = File(await _pathOf(current));
    await database.transaction(() async {
      await database.mitmModules.remove((t) => t.id.equals(module.id));
      await file.safeDelete();
    });
    await _dropAttachments(mitmAttachments(current).values);
  });

  Future<void> _dropAttachments(Iterable<String> names) async {
    final directory = await appPath.mitmResourcesDirPath;
    if (names.isEmpty) return;
    final modules = await database.mitmModulesDao.query().get();
    for (final name in names) {
      if (!modules.any(
        (module) => mitmAttachments(module).containsValue(name),
      )) {
        await File(join(directory, name)).safeDelete();
      }
    }
  }

  Future<String> _pathOf(MitmModule module) async =>
      join(await appPath.mitmModulesDirPath, module.fileName);

  Future<MitmModule?> _current(MitmModule module) async {
    final row = await database.mitmModulesDao.get(module.id).getSingleOrNull();
    return ref.mounted && row?.url == module.url ? row : null;
  }

  Future<MitmModule?> _save(
    MitmModule module,
    String text, {
    bool added = false,
    bool first = false,
    bool edited = false,
    String? moveTo,
  }) async {
    final content = await readMitmModule(ref, module, text);
    return _writes.run(() async {
      if (!ref.mounted) return null;
      final file = File(await _pathOf(module));
      final modules = ref.read(mitmModulesProvider.notifier);
      if (added) await ref.read(mitmModulesProvider.future);
      try {
        // Row first: one that is gone, moved or unsaved leaves the file alone.
        final saved = await database.transaction(() async {
          final current = added ? module : await _current(module);
          if (current == null) return null;
          if (content.isEmpty && !edited) {
            throw MessageException(currentAppLocalizations.mitmModuleInvalid);
          }
          final moved = moveTo != null && moveTo != current.url;
          final saved =
              _withContent(
                moved ? current.copyWith(accepted: null) : current,
                content,
              ).copyWith(
                url: moveTo ?? current.url,
                name: content.read.meta.name ?? current.name,
                description: content.read.meta.desc ?? '',
                system: content.read.meta.system,
                resources: mitmAttachments(current),
                lastUpdateTime: DateTime.now(),
              );
          if (added) {
            await modules.add(saved, first: first);
          } else {
            await modules.change(saved, moveTo: moveTo);
          }
          await file.writeAsStringAtomically(text);
          return saved;
        });
        if (saved != null) unawaited(_cleanAfterSave());
        return saved;
      } on FileSystemException {
        ref.invalidate(mitmModulesProvider);
        rethrow;
      }
    });
  }

  MitmModule _withContent(MitmModule current, MitmModuleDetails content) {
    final next = current.copyWith(
      scripts: content.read.declaredScripts.length,
      asksConsent: content.read.asksConsent,
    );
    if (!current.enabled ||
        current.accepted == true ||
        !next.asksBeforeTurningOn) {
      return next;
    }
    return next.copyWith(enabled: false, accepted: null);
  }

  Future<void> _cleanAfterSave() async {
    try {
      await clean();
    } catch (e) {
      if (ref.mounted) {
        commonPrint.log(
          'MITM module clean: ${compactError(e)}',
          logLevel: LogLevel.warning,
        );
      }
    }
  }

  Future<void> clean() => _writes.run(() async {
    final directory = Directory(await appPath.mitmModulesDirPath);
    if (!await directory.exists()) return;
    final names = (await database.mitmModulesDao.query().get())
        .map((m) => m.fileName)
        .toSet();
    await for (final entity in directory.list()) {
      if (!ref.mounted) return;
      if (entity is File && !names.contains(basename(entity.path))) {
        await entity.safeDelete();
      }
    }
  });
}
