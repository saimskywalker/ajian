import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/engine.dart';
import '../../engine/native_bridge.dart';
import '../../platform/drives.dart';
import '../../state/providers.dart';
import '../scan/session_controller.dart';

/// Where a direct scan of a drive is, before its scan screen takes over.
enum DirectPhase {
  /// The system's administrator prompt is up.
  waiting,

  /// The prompt was cancelled.
  cancelled,

  /// The system did not allow it.
  refused,

  /// The prompt was not answered in time.
  timedOut,

  /// The drive could not be opened.
  failed,
}

/// A drive being opened for a scan, or why it was not.
class DirectScan {
  const DirectScan({required this.drive, required this.phase, this.detail});

  final ExternalDrive drive;
  final DirectPhase phase;

  /// What the engine or the system said, for [DirectPhase.failed].
  final String? detail;
}

/// [drive] as a source the engine reads directly, by its raw device node.
Source driveSource(ExternalDrive drive) => Source(
  id: 'drive:${drive.rawNode}',
  kind: switch (drive.kind) {
    DriveKind.sdCard => SourceKind.sdCard,
    DriveKind.usbStick => SourceKind.flashDrive,
    DriveKind.external => SourceKind.externalDrive,
  },
  // Only what the system states; a card or stick is flash.
  medium: drive.solidState == false
      ? Medium.hdd
      : drive.kind == DriveKind.external && drive.solidState == true
      ? Medium.ssd
      : Medium.flash,
  model: drive.name,
  sizeBytes: drive.sizeBytes,
  chance: Chance.unknown,
  label: drive.volumeName,
  filesystem: drive.filesystem,
  mountPoints: drive.mountPoints,
  devicePath: drive.rawNode,
);

/// Scans a drive directly: the system asks for permission once, and the
/// scan screen shows the scan as soon as it was given.
class DirectScanController extends Notifier<DirectScan?> {
  /// The session whose prompt is up, once the engine has named it.
  String? _asking;
  bool _givenUp = false;

  @override
  DirectScan? build() => null;

  /// Starts a scan of [drive] and waits until the system's prompt is
  /// answered. Returns `true` when the scan runs and is the session on
  /// screen; otherwise the state says why not.
  Future<bool> scan(
    ExternalDrive drive, {
    required Set<Kind> kinds,
    required bool deep,
  }) async {
    if (state?.phase == DirectPhase.waiting) return false;
    state = DirectScan(drive: drive, phase: DirectPhase.waiting);
    _asking = null;
    _givenUp = false;
    try {
      final engine = ref.read(engineProvider);
      final source = await engine.addDrive(driveSource(drive));
      final request = ScanRequest(
        sourceId: source.id,
        kinds: kinds,
        deep: deep,
      );
      final info = await engine.startScan(request);
      _asking = info.id;
      if (_givenUp) await engine.stopScan(info.id);
      final answered = await _answer(engine.watchScan(info.id));
      if (!ref.mounted) return false;
      final access = answered.access;
      if (access != null) {
        state = DirectScan(
          drive: drive,
          phase: switch (access) {
            AccessFailure.cancelled => DirectPhase.cancelled,
            AccessFailure.refused => DirectPhase.refused,
            AccessFailure.timedOut => DirectPhase.timedOut,
            AccessFailure.failed => DirectPhase.failed,
          },
          detail: answered.error,
        );
        return false;
      }
      await ref.read(sessionProvider.notifier).follow(info, request);
      if (!ref.mounted) return false;
      state = null;
      return true;
    } on Object catch (error) {
      if (!ref.mounted) return false;
      state = DirectScan(
        drive: drive,
        phase: DirectPhase.failed,
        detail: switch (error) {
          EngineFailure(:final message) => message,
          _ => '$error',
        },
      );
      return false;
    }
  }

  /// The first step after the prompt. Unlike `firstWhere` this does not
  /// wait for the stream to be let go of before it goes on.
  static Future<ScanProgress> _answer(Stream<ScanProgress> steps) {
    final answer = Completer<ScanProgress>();
    late final StreamSubscription<ScanProgress> watch;
    watch = steps.listen(
      (step) {
        if (answer.isCompleted) return;
        if (step.stage == ScanStage.permission && !step.isOver) return;
        answer.complete(step);
        unawaited(watch.cancel());
      },
      onError: (Object error, StackTrace stack) {
        if (!answer.isCompleted) answer.completeError(error, stack);
      },
      onDone: () {
        if (!answer.isCompleted) {
          answer.completeError(const EngineFailure('the scan ended early'));
        }
      },
    );
    return answer.future;
  }

  /// Gives up waiting for the prompt. The engine ends the scan without
  /// reading anything, and [scan] then says that it was cancelled.
  Future<void> cancel() async {
    if (state?.phase != DirectPhase.waiting) return;
    _givenUp = true;
    final id = _asking;
    if (id != null) await ref.read(engineProvider).stopScan(id);
  }

  /// Puts a failure message away.
  void dismiss() {
    if (state?.phase != DirectPhase.waiting) state = null;
  }
}

final directProvider = NotifierProvider<DirectScanController, DirectScan?>(
  DirectScanController.new,
);
