import 'dart:convert';
import 'dart:io';

import 'package:archive/archive_io.dart';
import 'package:drift/native.dart';
import 'package:fl_clash/common/constant.dart';
import 'package:fl_clash/common/mitm_module_file.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter/foundation.dart';
import 'package:path/path.dart';

import 'database.dart';
import 'migration.dart';

enum BackupFailure { invalid, newerVersion, tooManyEntries, tooLarge }

const maxBackupEntries = 4096;
const maxBackupExtractedBytes = 512 * 1024 * 1024;

final class BackupException implements Exception {
  final BackupFailure failure;

  const BackupException(this.failure);

  @override
  String toString() => 'BackupException(${failure.name})';
}

/// Archive entries mirror the data directory, so an entry name is also the
/// file's path relative to the home directory.
abstract final class BackupEntries {
  static String profile(Object id) => '$profilesDirectoryName/$id.yaml';

  static String script(Object id) => 'scripts/$id.js';

  static String provider(ClashProvider provider) =>
      '$providersDirectoryName/$rulesProviderDirectoryName/${provider.fileName}';

  static String mitmModule(MitmModule module) =>
      '$mitmDirectoryName/$mitmModulesDirectoryName/${module.fileName}';

  static String mitmResource(String name) =>
      '$mitmDirectoryName/$mitmResourcesDirectoryName/$name';

  /// A remote provider's cache belongs to the Core and downloads again, as
  /// does what a module downloads; only a local module's attachments do not.
  static List<String> of({
    required Iterable<int> profileIds,
    required Iterable<int> scriptIds,
    required Iterable<ClashProvider> providers,
    Iterable<MitmModule> mitmModules = const [],
  }) {
    final localModules = mitmModules.where((item) => !item.isRemote);
    return [
      ...profileIds.map(profile),
      ...scriptIds.map(script),
      ...providers.where((item) => !item.isRemote).map(provider),
      ...localModules.map(mitmModule),
      ...{
        for (final module in localModules) ...mitmAttachments(module).values,
      }.where(_isResourceName).map(mitmResource),
    ];
  }

  static List<String> ofData(DatabaseSnapshot data) {
    return of(
      profileIds: data.profiles.map((item) => item.id),
      scriptIds: data.scripts.map((item) => item.id),
      providers: data.clashProviders,
      mitmModules: data.mitmModules,
    );
  }

  /// One that climbed out of the resources directory could carry the CA key.
  static bool _isResourceName(String name) =>
      name.isNotEmpty &&
      name != '.' &&
      name != '..' &&
      !name.contains('/') &&
      !name.contains(r'\');

  static String resolve(String root, String entry) {
    return joinAll([root, ...posix.split(entry)]);
  }
}

typedef BackupArchiveRequest = ({
  String archivePath,
  Map<String, Object?> configMap,
  String databaseSnapshotPath,
  String homeDirPath,
  List<String> entries,
});

typedef RestoreArchiveRequest = ({
  String archivePath,
  String stagingDirPath,
  bool includeIconSets,
});

Future<void> backupTask(BackupArchiveRequest request) {
  return compute(_backupTask, request);
}

Future<void> _backupTask(BackupArchiveRequest request) {
  return writeBackupArchive(
    archivePath: request.archivePath,
    configMap: request.configMap,
    databaseSnapshotPath: request.databaseSnapshotPath,
    homeDirPath: request.homeDirPath,
    entries: request.entries,
  );
}

Future<MigrationData> restoreTask(RestoreArchiveRequest request) {
  return compute(_restoreTask, request);
}

Future<MigrationData> _restoreTask(RestoreArchiveRequest request) {
  return readBackupArchive(
    archivePath: request.archivePath,
    stagingDirPath: request.stagingDirPath,
    includeIconSets: request.includeIconSets,
  );
}

@visibleForTesting
Future<void> writeBackupArchive({
  required String archivePath,
  required Map<String, Object?> configMap,
  required String databaseSnapshotPath,
  required String homeDirPath,
  required Iterable<String> entries,
}) async {
  final configJson = json.encode(configMap);
  final files = [(backupDatabaseName, File(databaseSnapshotPath))];
  for (final entry in entries) {
    final file = File(BackupEntries.resolve(homeDirPath, entry));
    if (await file.exists()) {
      files.add((entry, file));
    }
  }
  var bytes = utf8.encode(configJson).length;
  for (final (_, file) in files) {
    bytes += await file.length();
  }
  _checkBackupLimits(entries: files.length + 1, bytes: bytes);
  final encoder = ZipFileEncoder()..create(archivePath);
  try {
    encoder.addArchiveFile(ArchiveFile.string(configJsonName, configJson));
    for (final (entry, file) in files) {
      await encoder.addFile(file, entry);
    }
  } finally {
    await encoder.close();
  }
}

void _checkBackupLimits({required int entries, required int bytes}) {
  if (entries > maxBackupEntries) {
    throw const BackupException(BackupFailure.tooManyEntries);
  }
  if (bytes > maxBackupExtractedBytes) {
    throw const BackupException(BackupFailure.tooLarge);
  }
}

/// Writes nothing outside [stagingDirPath]; the files the result names are left
/// there at their [BackupEntries] paths.
@visibleForTesting
Future<MigrationData> readBackupArchive({
  required String archivePath,
  required String stagingDirPath,
  bool includeIconSets = true,
}) async {
  await _extract(archivePath, stagingDirPath);
  final configFile = File(join(stagingDirPath, configJsonName));
  if (!await configFile.exists()) {
    throw const BackupException(BackupFailure.invalid);
  }
  final configMap = _decodeConfig(await configFile.readAsString());
  final version = configMap.containsKey('version') ? configMap['version'] : 0;
  if (version is! int || version < 0) {
    throw const BackupException(BackupFailure.invalid);
  }
  if (version > Migration.currentVersion) {
    throw const BackupException(BackupFailure.newerVersion);
  }
  if (version == 0) {
    return migrateLegacyConfig(
      configMap: configMap,
      sourcePath: stagingDirPath,
      targetPath: stagingDirPath,
    );
  }
  final databaseFile = File(join(stagingDirPath, backupDatabaseName));
  if (!await databaseFile.exists()) {
    return MigrationData(configMap: configMap);
  }
  final schemaVersion = await _readSchemaVersion(databaseFile);
  if (schemaVersion < 1) {
    throw const BackupException(BackupFailure.invalid);
  }
  late final bool readIcons;
  final database = Database(
    NativeDatabase(
      databaseFile,
      setup: (raw) {
        // Drift may create an empty icon_sets while upgrading an older backup.
        readIcons =
            includeIconSets &&
            raw
                .select(
                  "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'icon_sets'",
                )
                .isNotEmpty;
      },
    ),
  );
  try {
    if (schemaVersion > database.schemaVersion) {
      throw const BackupException(BackupFailure.newerVersion);
    }
    return MigrationData(
      configMap: configMap,
      snapshot: await database.transaction(
        () => database.readSnapshot(includeIconSets: readIcons),
      ),
    );
  } finally {
    await database.close();
  }
}

Future<void> _extract(String archivePath, String stagingDirPath) async {
  await Directory(stagingDirPath).create(recursive: true);
  final input = InputFileStream(archivePath);
  try {
    final Archive archive;
    try {
      archive = ZipDecoder().decodeStream(input);
    } on Exception {
      throw const BackupException(BackupFailure.invalid);
    }
    final files = archive.files.where((file) => file.isFile);
    _checkBackupLimits(
      entries: archive.files.length,
      bytes: files.fold(0, (sum, file) => sum + file.size),
    );
    for (final file in files) {
      final outPath = _stagedEntryPath(stagingDirPath, file.name);
      if (outPath == null) {
        continue;
      }
      await Directory(dirname(outPath)).create(recursive: true);
      final output = _DeclaredSizeOutput(OutputFileStream(outPath), file.size);
      try {
        file.writeContent(output);
      } on FormatException {
        throw const BackupException(BackupFailure.invalid);
      } finally {
        await output.close();
      }
    }
  } finally {
    await input.close();
  }
}

/// The limits are checked against the sizes the zip declares, and `archive`
/// lets an entry inflate past its declared size, so the writes are counted.
final class _DeclaredSizeOutput extends OutputStream {
  _DeclaredSizeOutput(this._inner, this._remaining)
    : super(byteOrder: _inner.byteOrder);

  final OutputStream _inner;
  int _remaining;

  void _spend(int bytes) {
    _remaining -= bytes;
    if (_remaining < 0) {
      throw const BackupException(BackupFailure.invalid);
    }
  }

  @override
  int get length => _inner.length;

  @override
  bool get isOpen => _inner.isOpen;

  @override
  Future<void> close() => _inner.close();

  @override
  void closeSync() => _inner.closeSync();

  @override
  void clear() => _inner.clear();

  @override
  void flush() => _inner.flush();

  @override
  void writeByte(int value) {
    _spend(1);
    _inner.writeByte(value);
  }

  @override
  void writeBytes(List<int> bytes, {int? length}) {
    _spend(length ?? bytes.length);
    _inner.writeBytes(bytes, length: length);
  }

  @override
  void writeStream(InputStream stream) {
    _spend(stream.length);
    _inner.writeStream(stream);
  }

  @override
  void writeBackReference(int distance, int count) {
    _spend(count);
    _inner.writeBackReference(distance, count);
  }

  @override
  Uint8List subset(int start, [int? end]) => _inner.subset(start, end);
}

/// `posix.normalize` collapses `a/../b`, but a name that starts with `../`
/// normalizes to itself and an absolute one stays absolute, so either would
/// write wherever the archive asks. A backup file is untrusted input.
String? _stagedEntryPath(String stagingDirPath, String name) {
  final normalized = posix.normalize(name.replaceAll('\\', '/'));
  if (normalized.isEmpty ||
      posix.isAbsolute(normalized) ||
      normalized == '..' ||
      normalized.startsWith('../')) {
    return null;
  }
  final outPath = normalize(BackupEntries.resolve(stagingDirPath, normalized));
  if (!isWithin(stagingDirPath, outPath)) {
    return null;
  }
  return outPath;
}

Map<String, Object?> _decodeConfig(String source) {
  final Object? decoded;
  try {
    decoded = json.decode(source);
  } on FormatException {
    throw const BackupException(BackupFailure.invalid);
  }
  if (decoded is! Map<String, Object?>) {
    throw const BackupException(BackupFailure.invalid);
  }
  return decoded;
}

/// Opening the database through drift would already run its migrations, so the
/// version is read from the file header: SQLite keeps `user_version` as a
/// big-endian integer at byte 60.
Future<int> _readSchemaVersion(File databaseFile) async {
  final handle = await databaseFile.open();
  try {
    final header = await handle.read(64);
    if (header.length < 64) {
      throw const BackupException(BackupFailure.invalid);
    }
    return ByteData.sublistView(header).getInt32(60);
  } finally {
    await handle.close();
  }
}
