import 'dart:async';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../platform/drives.dart';
import '../../platform/pickers.dart';

/// The external drives connected now. Asked again when the window comes
/// back to the front, or when the user asks.
final drivesProvider = FutureProvider<List<ExternalDrive>>(
  (ref) => ref.watch(driveServiceProvider).list(),
);

/// Why a copy did not start or did not end well.
enum CopyProblem { sameDrive, noSpace, notAllowed, incomplete, writeFailed }

/// The copy of a drive to an image file: running, or how it failed.
class CopyState {
  const CopyState({
    required this.drive,
    this.progress,
    this.problem,
    this.detail,
    this.imagePath,
    this.freeBytes,
  });

  final ExternalDrive drive;

  /// Set while the copy runs.
  final CopyProgress? progress;
  final CopyProblem? problem;

  /// What the system said about the problem.
  final String? detail;

  /// The image file: being written, or what was kept of it.
  final String? imagePath;

  /// For [CopyProblem.noSpace]: what the destination has free.
  final int? freeBytes;

  bool get running => problem == null;
}

/// Whether [folder] lies on a volume mounted at one of [mountPoints].
/// Compared by whole path parts: `/Volumes/SD` holds `/Volumes/SD/x` but
/// not `/Volumes/SD2`.
bool isBelowAny(String folder, List<String> mountPoints) {
  List<String> parts(String path) =>
      path.split('/').where((part) => part.isNotEmpty).toList();
  final target = parts(folder);
  for (final mount in mountPoints) {
    final root = parts(mount);
    // The root volume holds every path; it is never an external drive.
    if (root.isEmpty || root.length > target.length) continue;
    var inside = true;
    for (var i = 0; inside && i < root.length; i++) {
      inside = root[i] == target[i];
    }
    if (inside) return true;
  }
  return false;
}

/// A file name for the image of [drive], safe on every filesystem.
String imageFileName(ExternalDrive drive, DateTime now) {
  String two(int n) => n.toString().padLeft(2, '0');
  final name = (drive.volumeName ?? drive.name)
      .replaceAll(RegExp(r'[/\\:*?"<>|\x00-\x1f]'), '_')
      .trim();
  final stamp =
      '${now.year}-${two(now.month)}-${two(now.day)} '
      '${two(now.hour)}${two(now.minute)}';
  return '${name.isEmpty ? drive.id : name} $stamp.img';
}

/// Copies a drive to an image file, so the scan can read the copy.
class CopyController extends Notifier<CopyState?> {
  StreamSubscription<CopyProgress>? _copy;
  Completer<String?>? _result;

  @override
  CopyState? build() {
    ref.onDispose(() => _copy?.cancel());
    return null;
  }

  /// Asks where to save the image, checks the place, and copies [drive]
  /// there. Returns the image file, or `null` when the user gave up or the
  /// copy failed; then the state says why.
  Future<String?> copy(ExternalDrive drive) async {
    if (state?.running ?? false) return null;
    final service = ref.read(driveServiceProvider);
    final folder = await ref.read(pickersProvider).pickFolder();
    if (folder == null) return null;
    if (isBelowAny(folder, drive.mountPoints)) {
      state = CopyState(drive: drive, problem: CopyProblem.sameDrive);
      return null;
    }
    final free = await service.freeBytes(folder);
    if (free != null && free < drive.sizeBytes) {
      state = CopyState(
        drive: drive,
        problem: CopyProblem.noSpace,
        freeBytes: free,
      );
      return null;
    }
    final path =
        '$folder${Platform.pathSeparator}'
        '${imageFileName(drive, DateTime.now())}';
    final result = _result = Completer<String?>();
    state = CopyState(
      drive: drive,
      imagePath: path,
      progress: CopyProgress(bytesDone: 0, bytesTotal: drive.sizeBytes),
    );
    _copy = service
        .copyToImage(drive, path)
        .listen(
          (progress) {
            final failure = progress.failure;
            if (failure != null) {
              state = CopyState(
                drive: drive,
                imagePath: path,
                progress: progress,
                detail: progress.detail,
                problem: switch (failure) {
                  CopyFailure.notAllowed => CopyProblem.notAllowed,
                  CopyFailure.incomplete => CopyProblem.incomplete,
                  CopyFailure.writeFailed => CopyProblem.writeFailed,
                },
              );
              if (!result.isCompleted) result.complete(null);
            } else if (progress.done) {
              state = null;
              if (!result.isCompleted) result.complete(path);
            } else {
              state = CopyState(
                drive: drive,
                imagePath: path,
                progress: progress,
              );
            }
          },
          onError: (Object error) {
            state = CopyState(
              drive: drive,
              problem: CopyProblem.notAllowed,
              detail: '$error',
            );
            if (!result.isCompleted) result.complete(null);
          },
          onDone: () {
            if (!result.isCompleted) result.complete(null);
          },
        );
    return result.future;
  }

  /// Stops the copy. The service removes the unfinished image.
  Future<void> cancel() async {
    final copy = _copy;
    _copy = null;
    state = null;
    await copy?.cancel();
    final result = _result;
    if (result != null && !result.isCompleted) result.complete(null);
  }

  /// Puts a failure message away.
  void dismiss() {
    if (!(state?.running ?? true)) state = null;
  }
}

final copyProvider = NotifierProvider<CopyController, CopyState?>(
  CopyController.new,
);
