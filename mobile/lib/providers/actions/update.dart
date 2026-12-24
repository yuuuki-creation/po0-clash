part of '../action.dart';

@Riverpod(keepAlive: true)
class UpdateAction extends _$UpdateAction {
  CancelToken? _cancelToken;

  @override
  void build() {}

  UpdateState get _state => ref.read(appUpdateStateProvider);

  set _state(UpdateState value) =>
      ref.read(appUpdateStateProvider.notifier).value = value;

  /// The only way in: whatever is already going on answers it, so there is
  /// never a second request, prompt or download.
  Future<UpdateCheckOutcome> checkUpdate({bool user = false}) {
    switch (_state) {
      case UpdateChecking(user: final asked):
        if (user && !asked) {
          _state = const UpdateChecking(user: true);
        }
        return Future.value(UpdateCheckOutcome.settled);
      case UpdatePrompted():
        return Future.value(UpdateCheckOutcome.settled);
      case UpdateDownload():
        return Future.value(
          user ? UpdateCheckOutcome.downloading : UpdateCheckOutcome.settled,
        );
      case UpdateIdle():
        break;
    }
    if (!user && !ref.read(appSettingProvider).autoCheckUpdate) {
      return Future.value(UpdateCheckOutcome.settled);
    }
    _state = UpdateChecking(user: user);
    return _check();
  }

  Future<UpdateCheckOutcome> _check() async {
    Map<String, dynamic>? release;
    try {
      release = await request.checkForUpdate(
        ref.read(appSettingProvider).updateChannel,
        installedVersion: globalState.packageInfo.version,
      );
    } catch (error) {
      commonPrint.log(
        'checkForUpdate failed: ${compactError(error)}',
        logLevel: LogLevel.warning,
      );
      if (_askedByUser) {
        _report(currentAppLocalizations.checkUpdate, error);
      }
      _state = const UpdateIdle();
      return UpdateCheckOutcome.settled;
    }
    if (release == null) {
      if (_askedByUser) {
        unawaited(
          dialogs.showAlert(
            title: currentAppLocalizations.checkUpdate,
            message: TextSpan(text: currentAppLocalizations.checkUpdateError),
          ),
        );
      }
      _state = const UpdateIdle();
      return UpdateCheckOutcome.settled;
    }
    return _prompt(release);
  }

  bool get _askedByUser => switch (_state) {
    UpdateChecking(:final user) => user,
    _ => false,
  };

  Future<UpdateCheckOutcome> _prompt(Map<String, dynamic> release) async {
    final user = _askedByUser;
    final tag = release['tag_name'] as String;
    final asset = selfUpdateAsset;
    // Background checks download and verify the APK silently, then show the ready-to-install banner.
    if (!user && asset != null) {
      unawaited(_download(tag, updateAssetName(tag, asset), silent: true));
      return UpdateCheckOutcome.settled;
    }
    _state = const UpdatePrompted();
    bool? accepted;
    try {
      accepted = await _ask(
        title: currentAppLocalizations.discoverNewVersion,
        message: _releaseSpan(
          globalState.navigatorKey.currentContext!,
          tag,
          release['body'] as String?,
        ),
        confirmText: asset == null
            ? currentAppLocalizations.goDownload
            : currentAppLocalizations.update,
        cancelText: user ? null : currentAppLocalizations.noLongerRemind,
      );
    } finally {
      _state = const UpdateIdle();
    }
    if (accepted == true) {
      if (asset == null) {
        _openReleasePage(tag);
      } else {
        unawaited(_download(tag, updateAssetName(tag, asset)));
      }
    } else if (!user && accepted == false) {
      ref
          .read(appSettingProvider.notifier)
          .update((state) => state.copyWith(autoCheckUpdate: false));
    }
    return UpdateCheckOutcome.settled;
  }

  void _report(String title, Object error) {
    unawaited(
      dialogs.showAlert(
        title: title,
        message: TextSpan(
          text: userFacingErrorMessage(error, currentAppLocalizations),
        ),
      ),
    );
  }

  /// Downloads the latest release for this build even when it is not newer.
  Future<void> testDownload() async {
    final asset = selfUpdateAsset;
    if (asset == null || _state is! UpdateIdle) return;
    _state = const UpdateChecking(user: true);
    final String tag;
    try {
      final release = await request.newestRelease(
        ref.read(appSettingProvider).updateChannel,
      );
      tag = release['tag_name'] as String;
    } catch (error) {
      commonPrint.log(
        'update download test failed: ${compactError(error)}',
        logLevel: LogLevel.warning,
      );
      _report(currentAppLocalizations.updateDownloadTest, error);
      _state = const UpdateIdle();
      return;
    }
    unawaited(_download(tag, updateAssetName(tag, asset)));
  }

  TextSpan _releaseSpan(BuildContext context, String tagName, String? body) {
    final version = parseReleaseChangelog(body);
    return TextSpan(
      text: '$tagName \n',
      style: AppTextStyle.title2.of(context),
      children: version == null
          ? [
              TextSpan(text: '\n', style: AppTextStyle.subheadline.of(context)),
              for (final submit in parseReleaseBody(body))
                TextSpan(
                  text: '- $submit \n',
                  style: AppTextStyle.subheadline.of(context),
                ),
            ]
          : _changelogSpans(context, version),
    );
  }

  List<TextSpan> _changelogSpans(
    BuildContext context,
    ChangelogVersion version,
  ) {
    return [
      for (final group in version.visibleGroups) ...[
        TextSpan(
          text:
              '\n${changelogGroupTitle(currentAppLocalizations, group.type)}\n',
          style: AppTextStyle.subheadline
              .of(context, emphasized: true)
              .copyWith(
                color: group.type == ChangelogType.breaking
                    ? context.colorScheme.error
                    : context.colorScheme.primary,
              ),
        ),
        for (final entry in group.entries)
          TextSpan(
            text: '• ${entry.text}\n',
            style: AppTextStyle.subheadline.of(context),
          ),
      ],
    ];
  }

  void _openReleasePage(String tag) {
    unawaited(openReleasePage(tag));
  }

  /// Called only from `Idle`, or from the test fetch that holds `Checking`.
  Future<void> _download(String tag, String name, {bool silent = false}) async {
    final cancelToken = CancelToken();
    _cancelToken = cancelToken;
    _state = UpdateDownloading(tag);
    if (!silent) {
      dialogs.showBanner(currentAppLocalizations.updateDownloadStarted);
    }
    try {
      final directory = await appPath.updateDirPath;
      await clearUpdateDownloads();
      await Directory(directory).create(recursive: true);
      var shown = 0;
      final path = await request.downloadVerifiedRelease(
        tag: tag,
        name: name,
        directory: directory,
        cancelToken: cancelToken,
        onReceiveProgress: (received, total) {
          // Every chunk would otherwise rebuild the status on its own frame.
          final step = total > 0 ? total / 100 : 1 << 20;
          if (received - shown < step && received != total) return;
          shown = received;
          _state = UpdateDownloading(tag, received: received, total: total);
        },
      );
      final ready = switch (macosAppUpdate) {
        final macos? => await macos.stage(path, directory),
        null => path,
      };
      if (cancelToken.cancelError case final cancelled?) throw cancelled;
      _state = UpdateReady(tag, ready);
      dialogs.showBanner(
        currentAppLocalizations.updateReadyTip,
        level: BannerLevel.success,
        onTap: () => unawaited(install()),
      );
    } catch (error) {
      _state = const UpdateIdle();
      await clearUpdateDownloads();
      if (error is DioException && CancelToken.isCancel(error)) {
        return;
      }
      if (error is ReleaseFileMissingException) {
        _openReleasePage(tag);
        dialogs.showBanner(currentAppLocalizations.updateFileMissing);
        return;
      }
      commonPrint.log(
        'Update download failed: ${compactError(error)}',
        logLevel: LogLevel.warning,
      );
      await _showUpdateFailure(
        tag,
        userFacingErrorMessage(error, currentAppLocalizations),
      );
    } finally {
      if (identical(_cancelToken, cancelToken)) {
        _cancelToken = null;
      }
    }
  }

  void cancelDownload() {
    _cancelToken?.cancel();
  }

  Future<void> discard() async {
    if (_state is! UpdateReady) return;
    _state = const UpdateIdle();
    await clearUpdateDownloads();
  }

  Future<void> install() async {
    final download = _state;
    if (download is! UpdateReady) return;
    if (apkInstaller case final android?) {
      await _installApk(android, download);
      return;
    }
    if (macosAppUpdate case final macos?) {
      await _installMacosUpdate(macos, download);
      return;
    }
    if (windows case final win?) {
      final exitCode = await win.runas(
        download.path,
        windowsUpdateArguments(pid),
      );
      if (exitCode != null) {
        await ref.read(systemActionProvider.notifier).handleExit();
      } else {
        await _showUpdateFailure(
          download.tag,
          currentAppLocalizations.updateInstallFailed,
        );
      }
    }
  }

  /// Holds [download] until it is settled. `Prompted` turns away checks,
  /// downloads, installs and discards in the meantime.
  Future<void> _installApk(App android, UpdateReady download) async {
    _state = const UpdatePrompted();
    if (!await _mayInstallApk(android, download.tag)) {
      _state = download;
      return;
    }
    var failed = false;
    try {
      final status = await android.installPackage(download.path);
      if (packageInstallAborted(status)) {
        _state = download;
        return;
      }
      failed = status != null && packageInstallFailed(status);
    } catch (error) {
      _logInstallFailure(error);
      failed = true;
    }
    await clearUpdateDownloads();
    _state = const UpdateIdle();
    if (failed) {
      await _showUpdateFailure(
        download.tag,
        currentAppLocalizations.updateInstallFailed,
      );
    }
  }

  Future<bool> _mayInstallApk(App android, String tag) async {
    try {
      if (await android.canRequestPackageInstalls()) return true;
      final open = await _ask(
        title: currentAppLocalizations.updateInstallPermissionRequired,
        message: TextSpan(
          text: currentAppLocalizations.updateInstallPermissionDesc,
        ),
        confirmText: currentAppLocalizations.openSettings,
      );
      if (open != true || await android.openInstallPermissionSettings()) {
        return false;
      }
    } catch (error) {
      _logInstallFailure(error);
    }
    unawaited(
      _showUpdateFailure(tag, currentAppLocalizations.updateInstallFailed),
    );
    return false;
  }

  void _logInstallFailure(Object error) {
    commonPrint.log(
      'Update install failed: ${compactError(error)}',
      logLevel: LogLevel.warning,
    );
  }

  Future<void> _installMacosUpdate(
    MacosAppUpdate macos,
    UpdateReady download,
  ) async {
    try {
      final started = await macos.install(
        staged: download.path,
        tag: download.tag,
        marker: await macosInstallFailurePath,
      );
      if (!started) return;
    } catch (error) {
      _logInstallFailure(error);
      await _showUpdateFailure(
        download.tag,
        currentAppLocalizations.updateInstallFailed,
      );
      return;
    }
    await ref.read(systemActionProvider.notifier).handleExit();
  }

  /// Clears what an earlier update left behind and reports a macOS install
  /// that could not finish after the app quit.
  Future<void> settle() async {
    final failure = system.isMacOS
        ? await takeMacosInstallFailure(await macosInstallFailurePath)
        : null;
    await clearUpdateDownloads();
    if (failure == null) return;
    commonPrint.log(
      'Update install failed: ${failure.reason}',
      logLevel: LogLevel.warning,
    );
    await _showUpdateFailure(
      failure.tag,
      currentAppLocalizations.updateInstallFailed,
    );
  }

  Future<void> _showUpdateFailure(String tag, String message) async {
    final res = await _ask(
      title: currentAppLocalizations.updateFailed,
      message: TextSpan(text: message),
      confirmText: currentAppLocalizations.goDownload,
    );
    if (res == true) {
      _openReleasePage(tag);
    }
  }

  /// On a remote, opens on confirm: cancel on an automatic check stops checks.
  Future<bool?> _ask({
    required String title,
    required InlineSpan message,
    required String confirmText,
    String? cancelText,
  }) {
    return dialogs.showMessage(
      title: title,
      message: message,
      confirmText: confirmText,
      cancelText: cancelText,
      autofocusConfirm: true,
    );
  }
}
