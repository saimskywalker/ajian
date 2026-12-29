import 'dart:async';

import 'package:desktop_drop/desktop_drop.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/empty_engine.dart';
import '../../engine/models.dart';
import '../../platform/drives.dart';
import '../../platform/pickers.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../scan/session_controller.dart';
import 'copy_controller.dart';
import 'direct_controller.dart';
import 'drive_card.dart';
import 'home_controller.dart';

/// The file endings taken as raw disk images.
const imageExtensions = ['img', 'dd', 'iso', 'bin', 'dmg'];

bool isImageFile(String path) {
  final dot = path.lastIndexOf('.');
  return dot >= 0 &&
      imageExtensions.contains(path.substring(dot + 1).toLowerCase());
}

/// What can really be scanned: on macOS and Windows an external drive, read directly
/// after the system's administrator prompt or by way of a copy, and an
/// image file.
class RealSources extends ConsumerStatefulWidget {
  const RealSources({super.key});

  @override
  ConsumerState<RealSources> createState() => _RealSourcesState();
}

class _RealSourcesState extends ConsumerState<RealSources>
    with WidgetsBindingObserver {
  bool _hovering = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // A card was probably plugged in while the window was in the back.
    if (state == AppLifecycleState.resumed) ref.invalidate(drivesProvider);
  }

  /// Adds [path] as a source and selects it. Returns it, or `null` after
  /// showing why it could not be opened.
  Future<Source?> _open(String path) async {
    final l = context.l10n;
    if (!isImageFile(path)) {
      setState(() => _error = l.imageWrongType);
      return null;
    }
    try {
      final source = await ref.read(engineProvider).openImage(path);
      if (!mounted) return null;
      ref.read(homeProvider.notifier).select(source.id);
      setState(() => _error = null);
      return source;
    } on Object catch (error) {
      // The error's own words may hold a path.
      debugPrint(
        'Ajian: the image file: ${kDebugMode ? error : error.runtimeType}',
      );
      if (mounted) setState(() => _error = l.imageOpenFailed);
      return null;
    }
  }

  Future<void> _choose() async {
    final path = await ref.read(pickersProvider).pickImageFile();
    if (path != null && mounted) await _open(path);
  }

  Future<void> _scan(Source source) async {
    final l = context.l10n;
    final home = ref.read(homeProvider);
    try {
      await ref
          .read(sessionProvider.notifier)
          .start(
            ScanRequest(
              sourceId: source.id,
              kinds: home.kinds,
              deep: home.deep,
            ),
          );
      if (mounted) context.go(Routes.scan);
    } on Object catch (error) {
      // The error's own words may hold a path.
      debugPrint(
        'Ajian: the start of the scan: ${kDebugMode ? error : error.runtimeType}',
      );
      if (mounted) setState(() => _error = l.scanStartFailed);
    }
  }

  /// Scans [drive] directly, and shows the scan once the system allowed it.
  Future<void> _scanDrive(ExternalDrive drive) async {
    setState(() => _error = null);
    ref.read(copyProvider.notifier).dismiss();
    final home = ref.read(homeProvider);
    final started = await ref
        .read(directProvider.notifier)
        .scan(
          drive,
          kinds: home.kinds,
          deep: home.deep,
          stillHere: () => mounted,
        );
    if (started && mounted) context.go(Routes.scan);
  }

  /// Copies [drive] to an image file, then scans the copy.
  Future<void> _copyAndScan(ExternalDrive drive) async {
    setState(() => _error = null);
    ref.read(directProvider.notifier).dismiss();
    final path = await ref.read(copyProvider.notifier).copy(drive);
    if (path == null || !mounted) return;
    final source = await _open(path);
    if (source != null && mounted) await _scan(source);
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final engine = ref.watch(engineProvider);
    final images = ref.watch(sourcesProvider).value ?? const <Source>[];
    final selected = ref.watch(selectedSourceProvider);
    final copy = ref.watch(copyProvider);
    final error = _error;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (engine is EmptyEngine) ...[
          _Notice(l.engineMissing),
          const SizedBox(height: 12),
        ],
        const _Drives(),
        if (copy != null) ...[
          const SizedBox(height: 12),
          _CopyPanel(copy: copy),
        ] else
          _DriveList(onScan: _scanDrive, onCopy: _copyAndScan),
        const SizedBox(height: 22),
        DropTarget(
          onDragEntered: (_) => setState(() => _hovering = true),
          onDragExited: (_) => setState(() => _hovering = false),
          onDragDone: (details) {
            setState(() => _hovering = false);
            if (details.files.isNotEmpty) {
              unawaited(_open(details.files.first.path));
            }
          },
          child: _ImageChoice(hovering: _hovering, onChoose: _choose),
        ),
        if (images.isNotEmpty) ...[
          const SizedBox(height: 10),
          for (final source in images)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: DriveCard(
                source: source,
                selected: source.id == selected?.id,
                onTap: () => ref.read(homeProvider.notifier).select(source.id),
              ),
            ),
        ],
        if (error != null) ...[const SizedBox(height: 10), _Notice(error)],
      ],
    );
  }
}

/// A message about something that did not work, in plain sight.
class _Notice extends StatelessWidget {
  const _Notice(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Semantics(
    liveRegion: true,
    child: Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      decoration: BoxDecoration(
        color: AjianColors.sidebar,
        border: Border.all(color: AjianColors.warning),
        borderRadius: BorderRadius.circular(12),
      ),
      child: Text(text, style: const TextStyle(fontSize: 14, height: 1.45)),
    ),
  );
}

class _ImageChoice extends StatelessWidget {
  const _ImageChoice({required this.hovering, required this.onChoose});

  final bool hovering;
  final VoidCallback onChoose;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 18),
      decoration: BoxDecoration(
        color: hovering ? AjianColors.primaryTint : AjianColors.ground,
        border: Border.all(
          color: hovering ? AjianColors.primary : AjianColors.line,
          width: hovering ? 2 : 1,
        ),
        borderRadius: BorderRadius.circular(14),
      ),
      child: Wrap(
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 16,
        runSpacing: 12,
        children: [
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 440),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  l.imageChoiceLead,
                  style: const TextStyle(
                    fontSize: 14.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 4),
                Text(
                  hovering ? l.imageDropHere : l.imageChoiceHint,
                  style: const TextStyle(
                    fontSize: 13.5,
                    height: 1.45,
                    color: AjianColors.soft,
                  ),
                ),
              ],
            ),
          ),
          OutlinedButton.icon(
            onPressed: onChoose,
            icon: const Icon(Icons.folder_open_outlined, size: 18),
            label: Text(l.imageChoiceTitle),
          ),
        ],
      ),
    );
  }
}

/// The heading of the drive list, with the button that asks again.
class _Drives extends ConsumerWidget {
  const _Drives();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final service = ref.watch(driveServiceProvider);
    return Row(
      children: [
        if (service.trial) ...[Tag(l.drivesTrial), const SizedBox(width: 8)],
        Expanded(
          child: Semantics(
            header: true,
            child: Text(
              l.drivesTitle,
              style: const TextStyle(
                fontSize: 15,
                fontWeight: FontWeight.w600,
                color: AjianColors.soft,
              ),
            ),
          ),
        ),
        if (service.supported)
          SquareIconButton(
            icon: Icons.refresh,
            label: l.drivesRefresh,
            size: 36,
            outlined: false,
            onPressed: () {
              ref.read(directProvider.notifier).forgetEmptyReader();
              ref.invalidate(drivesProvider);
            },
          ),
      ],
    );
  }
}

class _DriveList extends ConsumerWidget {
  const _DriveList({required this.onScan, required this.onCopy});

  final ValueChanged<ExternalDrive> onScan;
  final ValueChanged<ExternalDrive> onCopy;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final service = ref.watch(driveServiceProvider);
    if (!service.supported) {
      return Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(l.drivesLater, style: AjianText.muted),
      );
    }
    final listed = ref.watch(drivesProvider).value;
    if (listed == null) return const SizedBox(height: 28);
    // An empty reader is not listed on Windows. The one that was just tried
    // stays, with the reason, until the person asks for the list again.
    final direct = ref.watch(directProvider);
    final drives = [
      ...listed,
      if (direct != null &&
          direct.phase == DirectPhase.noCard &&
          !listed.any((drive) => drive.id == direct.drive.id))
        direct.drive,
    ];
    if (drives.isEmpty) {
      return Padding(
        padding: const EdgeInsets.only(top: 6),
        child: Text(
          [
            l.drivesEmpty,
            if (service.prompt == AdminPrompt.windows) l.drivesEmptyWindows,
            l.drivesInternalLater,
          ].join(' '),
          style: AjianText.muted.copyWith(height: 1.5),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 6),
        for (final drive in drives)
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: _DriveRow(
              drive: drive,
              onScan: () => onScan(drive),
              onCopy: () => onCopy(drive),
            ),
          ),
        const SizedBox(height: 2),
        Text(switch (service.prompt) {
          AdminPrompt.macos => l.drivesWhyCopy,
          AdminPrompt.windows => l.drivesWhyWindows,
        }, style: AjianText.muted.copyWith(height: 1.5)),
      ],
    );
  }
}

/// What a drive row shows besides the drive.
enum _RowState {
  ready,
  waiting,
  scanning,
  cancelled,
  refused,
  timedOut,
  replaced,
  noCard,
  stillAsking,
  sessionPlace,
  failed,
}

class _DriveRow extends ConsumerWidget {
  const _DriveRow({
    required this.drive,
    required this.onScan,
    required this.onCopy,
  });

  final ExternalDrive drive;
  final VoidCallback onScan;
  final VoidCallback onCopy;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final service = ref.watch(driveServiceProvider);
    final windows = service.prompt == AdminPrompt.windows;
    final direct = ref.watch(directProvider);
    final active = ref.watch(sessionProvider);
    final mine = direct?.drive.id == drive.id ? direct : null;
    final scanning =
        active != null &&
        active.info.source.devicePath == drive.rawNode &&
        !active.progress.isOver;
    final state = switch (mine?.phase) {
      DirectPhase.waiting => _RowState.waiting,
      DirectPhase.cancelled => _RowState.cancelled,
      DirectPhase.refused => _RowState.refused,
      DirectPhase.timedOut => _RowState.timedOut,
      DirectPhase.replaced => _RowState.replaced,
      DirectPhase.noCard => _RowState.noCard,
      DirectPhase.stillAsking => _RowState.stillAsking,
      DirectPhase.sessionPlace => _RowState.sessionPlace,
      DirectPhase.failed => _RowState.failed,
      null => scanning ? _RowState.scanning : _RowState.ready,
    };
    // One prompt at a time.
    final busy = direct?.phase == DirectPhase.waiting;
    final kind = switch (drive.kind) {
      DriveKind.sdCard => l.driveKindSd,
      DriveKind.usbStick => l.driveKindUsb,
      DriveKind.external => l.driveKindExternal,
    };
    final volume = drive.volumeName;
    final facts = [
      kind,
      fmt.bytes(drive.sizeBytes),
      ?drive.filesystem,
      if (volume != null) l.driveVolume(volume),
      // Only what the system states; no guess for a drive it does not
      // describe.
      if (drive.solidState == true) l.mediumSsd,
      if (drive.solidState == false) l.mediumHdd,
    ].join(' · ');
    final scanLabel = drive.kind == DriveKind.sdCard
        ? l.driveScanCard
        : l.driveScanDrive;
    final problem = switch (state) {
      _RowState.cancelled => l.driveCancelled,
      _RowState.refused => windows ? l.driveRefusedWindows : l.driveRefused,
      _RowState.timedOut => windows ? l.driveTimedOutWindows : l.driveTimedOut,
      _RowState.replaced => l.driveReplaced,
      _RowState.noCard => l.driveNoCard,
      _RowState.stillAsking => l.driveStillAsking,
      _RowState.sessionPlace => l.driveSessionPlace,
      _RowState.failed => l.driveFailed,
      _ => null,
    };
    final actions = switch (state) {
      _RowState.waiting => <Widget>[
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            const SizedBox(
              width: 18,
              height: 18,
              child: CircularProgressIndicator(strokeWidth: 2.4),
            ),
            const SizedBox(width: 10),
            Text(
              l.driveWaiting,
              style: const TextStyle(
                fontSize: 14.5,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
        ),
        OutlinedButton(
          onPressed: () => ref.read(directProvider.notifier).cancel(),
          child: Text(l.cancel),
        ),
      ],
      _RowState.scanning => <Widget>[
        Text(l.driveScanning, style: AjianText.muted),
        OutlinedButton(
          onPressed: () => context.go(Routes.scan),
          child: Text(l.driveShowScan),
        ),
      ],
      _ => <Widget>[
        if (service.copies)
          TextButton(
            onPressed: busy ? null : onCopy,
            style: TextButton.styleFrom(
              textStyle: const TextStyle(fontSize: 13.5),
            ),
            child: Text(l.driveCopy),
          ),
        FilledButton(
          onPressed: busy ? null : onScan,
          child: Text(problem == null ? scanLabel : l.driveRetry),
        ),
      ],
    };
    return Semantics(
      container: true,
      child: Container(
        padding: const EdgeInsets.fromLTRB(16, 12, 12, 12),
        decoration: BoxDecoration(
          color: AjianColors.white,
          border: Border.all(
            color: state == _RowState.waiting
                ? AjianColors.primary
                : AjianColors.line,
            width: state == _RowState.waiting ? 2 : 1,
          ),
          borderRadius: BorderRadius.circular(14),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 12,
              runSpacing: 10,
              children: [
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      drive.kind == DriveKind.sdCard
                          ? Icons.sd_card_outlined
                          : drive.kind == DriveKind.usbStick
                          ? Icons.usb
                          : Icons.save_outlined,
                      size: 22,
                      color: AjianColors.soft,
                    ),
                    const SizedBox(width: 12),
                    Flexible(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Text(
                            drive.name,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              fontSize: 15,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          const SizedBox(height: 3),
                          Text(
                            facts,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                            style: AjianText.muted,
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
                Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 8,
                  runSpacing: 6,
                  children: actions,
                ),
              ],
            ),
            if (state == _RowState.waiting) ...[
              const SizedBox(height: 8),
              Semantics(
                liveRegion: true,
                child: Text(
                  windows ? l.driveWaitingHintWindows : l.driveWaitingHint,
                  style: AjianText.muted.copyWith(height: 1.45),
                ),
              ),
            ],
            if (problem != null) ...[
              const SizedBox(height: 8),
              Semantics(
                liveRegion: true,
                child: Text(
                  problem,
                  style: const TextStyle(
                    fontSize: 14,
                    height: 1.45,
                    color: AjianColors.warning,
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

/// The copy that runs, or why it did not.
class _CopyPanel extends ConsumerWidget {
  const _CopyPanel({required this.copy});

  final CopyState copy;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final controller = ref.read(copyProvider.notifier);
    final progress = copy.progress;
    final problem = copy.problem;
    final done = fmt.bytes(progress?.bytesDone ?? 0);
    final total = fmt.bytes(copy.drive.sizeBytes);
    if (problem != null) {
      final detail = copy.detail;
      final text = switch (problem) {
        CopyProblem.sameDrive => l.copySameDrive,
        CopyProblem.noSpace => l.copyNoSpace(
          fmt.bytes(copy.freeBytes ?? 0),
          total,
        ),
        CopyProblem.notAllowed => l.copyNotAllowed,
        CopyProblem.incomplete => l.copyIncomplete(
          done,
          total,
          copy.imagePath ?? '',
        ),
        CopyProblem.writeFailed => l.copyWriteFailed,
      };
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _Notice(detail == null ? text : '$text\n${l.copySystemSaid(detail)}'),
          const SizedBox(height: 8),
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton(
              onPressed: controller.dismiss,
              child: Text(l.back),
            ),
          ),
        ],
      );
    }
    final started = (progress?.bytesDone ?? 0) > 0;
    return Container(
      padding: const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: AjianColors.white,
        border: Border.all(color: AjianColors.line),
        borderRadius: BorderRadius.circular(14),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l.copyTitle(copy.drive.name),
            style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 10),
          Semantics(
            label: l.copyProgressLabel,
            value: '${((progress?.fraction ?? 0) * 100).round()}%',
            child: ClipRRect(
              borderRadius: BorderRadius.circular(4),
              child: LinearProgressIndicator(
                // Until the first bytes arrive the system's prompt is up.
                value: started ? progress?.fraction : null,
                minHeight: 8,
              ),
            ),
          ),
          const SizedBox(height: 8),
          Text(
            started ? l.copyBytes(done, total) : l.copyAsking,
            style: AjianText.muted,
          ),
          const SizedBox(height: 10),
          OutlinedButton(onPressed: controller.cancel, child: Text(l.cancel)),
        ],
      ),
    );
  }
}
