import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/engine.dart';
import '../../engine/native_bridge.dart';
import '../../platform/drives.dart';
import '../../state/providers.dart';
import '../../util/log.dart';
import '../scan/session_controller.dart';
import 'copy_controller.dart';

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

  /// Another drive is in its place.
  replaced,

  /// The card reader is empty.
  noCard,

  /// An earlier prompt is still open.
  stillAsking,

  /// The folder of the results may be on the drive itself.
  sessionPlace,

  /// The drive could not be opened.
  failed,
}

/// A drive being opened for a scan, or why it was not.
class DirectScan {
  const DirectScan({required this.drive, required this.phase});

  final ExternalDrive drive;
  final DirectPhase phase;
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
  registryId: drive.registryId,
);

/// One press of the button, from the prompt to its answer.
class _Attempt {
  /// The session whose prompt is up, once the engine has named it.
  String? sessionId;
  bool givenUp = false;
}

/// Scans a drive directly: the system asks for permission once, and the
/// scan screen shows the scan as soon as it was given.
class DirectScanController extends Notifier<DirectScan?> {
  _Attempt? _attempt;

  /// Whether the list of drives is being read for another try.
  bool _looking = false;

  @override
  DirectScan? build() => null;

  /// Starts a scan of [drive] and waits until the system's prompt is
  /// answered. Returns `true` when the scan runs and is the session on
  /// screen; otherwise the state says why not.
  ///
  /// The user may do something else while the prompt is up. When [stillHere]
  /// says they left, or they have asked for another session, the scan runs
  /// among the saved sessions and takes nothing off the screen.
  ///
  /// Another try after a failure first looks which drive is there now: one
  /// that was unplugged and plugged in again is a new one to the system.
  Future<bool> scan(
    ExternalDrive drive, {
    required Set<Kind> kinds,
    required bool deep,
    required bool Function() stillHere,
  }) async {
    if (state?.phase == DirectPhase.waiting || _looking) return false;
    final before = state;
    if (before != null && before.drive.id == drive.id) {
      final ExternalDrive? now;
      _looking = true;
      try {
        now = await _lookAgain(before, drive);
      } finally {
        _looking = false;
      }
      if (now == null || !ref.mounted) return false;
      drive = now;
    }
    final attempt = _attempt = _Attempt();
    final sessions = ref.read(sessionProvider.notifier);
    final turn = sessions.turn;
    void end(DirectPhase phase) {
      state = DirectScan(drive: drive, phase: phase);
      if (phase == DirectPhase.replaced || phase == DirectPhase.noCard) {
        ref.invalidate(drivesProvider);
      }
    }

    end(DirectPhase.waiting);
    try {
      final engine = ref.read(engineProvider);
      final source = await engine.addDrive(driveSource(drive));
      final request = ScanRequest(
        sourceId: source.id,
        kinds: kinds,
        deep: deep,
      );
      final info = await engine.startScan(request);
      attempt.sessionId = info.id;
      if (attempt.givenUp) await engine.cancelScan(info.id);
      final answered = await _answer(engine.watchScan(info.id));
      if (!ref.mounted) return false;
      if (attempt.givenUp) {
        // Permission may have been given at the same moment; giving up wins,
        // and `cancelScan` leaves nothing of the scan.
        end(DirectPhase.cancelled);
        return false;
      }
      final access = answered.access;
      if (access != null) {
        logError(
          'the drive was not opened',
          '${drive.id}: ${answered.error}',
          code: access.name,
        );
        end(switch (access) {
          AccessFailure.cancelled => DirectPhase.cancelled,
          AccessFailure.refused => DirectPhase.refused,
          AccessFailure.timedOut => DirectPhase.timedOut,
          AccessFailure.replaced => DirectPhase.replaced,
          AccessFailure.noCard => DirectPhase.noCard,
          AccessFailure.stillAsking => DirectPhase.stillAsking,
          AccessFailure.sessionPlace => DirectPhase.sessionPlace,
          AccessFailure.failed => DirectPhase.failed,
        });
        return false;
      }
      state = null;
      final shown =
          (stillHere() || ref.read(sessionProvider) == null) &&
          await sessions.follow(info, request, since: turn);
      if (ref.mounted && !shown) ref.invalidate(sessionsProvider);
      return shown;
    } on Object catch (error) {
      logError('the drive was not scanned', error);
      if (ref.mounted) {
        end(attempt.givenUp ? DirectPhase.cancelled : DirectPhase.failed);
      }
      return false;
    }
  }

  /// Takes the "no card" of the last try off the screen: the person asked
  /// for a new list, which says what is there.
  void forgetEmptyReader() {
    if (state?.phase == DirectPhase.noCard) state = null;
  }

  /// The drive that [drive], whose last try ended as [before], is now. `null`
  /// when it is not there, or when another one is: then the state says so.
  Future<ExternalDrive?> _lookAgain(
    DirectScan before,
    ExternalDrive drive,
  ) async {
    // Those the user saw next to it: none of them is this drive, however
    // alike they are.
    final known = {
      for (final other
          in ref.read(drivesProvider).value ?? const <ExternalDrive>[])
        other.registryId,
    };
    List<ExternalDrive> drives;
    try {
      drives = await ref
          .refresh(drivesProvider.future)
          .timeout(const Duration(seconds: 10));
    } on Object catch (error) {
      logError('the drives could not be listed', error);
      return ref.mounted ? drive : null;
    }
    if (!ref.mounted) return null;
    bool same(ExternalDrive other) =>
        other.name == drive.name &&
        other.kind == drive.kind &&
        other.sizeBytes == drive.sizeBytes;
    final here = drives.where((other) => other.id == drive.id).firstOrNull;
    // A reader has the size of the card that was just put in.
    if (here != null && (same(here) || before.phase == DirectPhase.noCard)) {
      return here;
    }
    // Plugged in again, it may have got another place in the list.
    final moved = drives
        .where((other) => other.registryId != null)
        .where((other) => !known.contains(other.registryId) && same(other))
        .toList();
    if (moved.length == 1) return moved.single;
    // The reader is still empty: the row goes on saying so.
    if (here == null && before.phase == DirectPhase.noCard) return null;
    state = here == null
        ? null
        : DirectScan(drive: here, phase: DirectPhase.replaced);
    return null;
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
  /// leaving anything, and [scan] then says that it was cancelled.
  Future<void> cancel() async {
    final attempt = _attempt;
    if (attempt == null || state?.phase != DirectPhase.waiting) return;
    attempt.givenUp = true;
    final id = attempt.sessionId;
    if (id != null) await ref.read(engineProvider).cancelScan(id);
  }

  /// Puts a failure message away.
  void dismiss() {
    if (state?.phase != DirectPhase.waiting) state = null;
  }
}

final directProvider = NotifierProvider<DirectScanController, DirectScan?>(
  DirectScanController.new,
);
