import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/mock_repairer.dart';
import '../../engine/native_bridge.dart';
import '../../engine/repairer.dart';
import '../../engine/rust_repairer.dart';
import '../../state/providers.dart';
import 'repair_place.dart';

/// The engine's repairer, or one that only plays in a demo. `null` where the
/// engine's library cannot be loaded.
final repairerProvider = Provider<Repairer?>((ref) {
  if (ref.watch(demoProvider)) return MockRepairer();
  final bridge = NativeBridge.tryOpen();
  return bridge == null ? null : RustRepairer(bridge: bridge);
});

/// Asks whether a name is taken, so that tests need no disk.
final nameTakenProvider = Provider<Future<bool> Function(String path)>(
  (ref) => nameTaken,
);

/// What the screen shows. [prepare] is the form: the broken video, a healthy
/// one, and where the new file goes.
enum RepairStep { choose, prepare, running, done, failed }

/// Why the last thing the person did had no effect.
enum RepairNotice { notVideo, sameFile, notStarted, pickFailed }

class RepairFlow {
  const RepairFlow({
    this.step = RepairStep.choose,
    this.video,
    this.reference,
    this.folder,
    this.output,
    this.job,
    this.status,
    this.notice,
  });

  final RepairStep step;

  /// The broken video. Set in every step but the first.
  final String? video;

  /// A healthy video of the same camera.
  final String? reference;

  /// Where the new file goes, and its whole path, once a free name is found.
  final String? folder;
  final String? output;
  final int? job;

  /// What the engine said last about [job].
  final RepairStatus? status;
  final RepairNotice? notice;
}

/// Rawa Rontek from the choice to the result. Kept while the app runs, so
/// another page can be opened during a repair.
class RepairController extends Notifier<RepairFlow> {
  static const pollEvery = Duration(milliseconds: 200);

  /// How often in a row the engine may fail to answer.
  static const _maxMisses = 5;

  /// How often in a row a stop may be found still pending before the repair
  /// counts as stuck, for instance on a drive that stopped answering.
  static const _maxStopping = 25;

  Timer? _timer;
  int _misses = 0;
  int _stopping = 0;

  /// Counts the searches for a free name. Only the last one matters.
  int _search = 0;

  /// The last repair the app lost sight of. Never cleared: nothing tells when
  /// it ended.
  int? _lost;

  /// The job of a repair that nobody can wait for: it does not come to its
  /// stop, or the app lost sight of it. It may be writing all the same.
  int? get unattended => switch (state.step) {
    RepairStep.running => _stopping >= _maxStopping ? state.job : null,
    _ => _lost,
  };

  Repairer get _repairer => ref.read(repairerProvider)!;

  @override
  RepairFlow build() {
    final repairer = ref.watch(repairerProvider);
    int? job;
    listenSelf((_, next) => job = next.job);
    ref.onDispose(() {
      _timer?.cancel();
      if (job case final job?) _close(repairer, job);
    });
    return const RepairFlow();
  }

  /// [path] for people to read: nothing in it is hidden.
  String shown(String path) {
    try {
      return _repairer.shown(path);
    } on Object catch (error) {
      debugPrint('Ajian: the path: $error');
      return Uri.encodeFull(path);
    }
  }

  /// Asks the person for a path with [ask] and hands it to [use].
  Future<void> pick(
    Future<String?> Function() ask,
    void Function(String path) use,
  ) async {
    try {
      final path = await ask();
      if (path != null && ref.mounted) use(path);
    } on Object catch (error) {
      debugPrint('Ajian: the file dialog: $error');
      if (!ref.mounted || state.step == RepairStep.running) return;
      _go(
        state.step,
        job: state.job,
        status: state.status,
        notice: RepairNotice.pickFailed,
      );
    }
  }

  /// The broken video.
  void chooseVideo(String path) {
    if (state.step != RepairStep.choose) return;
    state = isVideoFile(path)
        ? RepairFlow(step: RepairStep.prepare, video: path)
        : const RepairFlow(notice: RepairNotice.notVideo);
  }

  /// The healthy video, or none. Also from a repair that ended: everything
  /// else stays chosen.
  Future<void> chooseReference(String? path) {
    final notice = path == null
        ? null
        : !isVideoFile(path)
        ? RepairNotice.notVideo
        : path == state.video
        ? RepairNotice.sameFile
        : null;
    return _prepare(
      reference: notice == null ? path : state.reference,
      folder: state.folder,
      notice: notice,
    );
  }

  Future<void> chooseFolder(String folder) =>
      _prepare(reference: state.reference, folder: folder);

  /// Back to the form after a repair that ended, with the same choices.
  Future<void> again() =>
      _prepare(reference: state.reference, folder: state.folder);

  Future<void> _prepare({
    String? reference,
    String? folder,
    RepairNotice? notice,
  }) async {
    final video = state.video;
    if (state.step == RepairStep.running || video == null) return;
    _drop();
    state = RepairFlow(
      step: RepairStep.prepare,
      video: video,
      reference: reference,
      folder: folder,
      notice: notice,
    );
    final search = ++_search;
    if (folder == null) return;
    // Anew each time: the last name may be taken by now. A slow drive holds
    // up nothing else.
    final output = await newVideoPath(
      folder,
      video,
      taken: ref.read(nameTakenProvider),
    );
    if (!ref.mounted || search != _search || state.step != RepairStep.prepare) {
      return;
    }
    state = RepairFlow(
      step: RepairStep.prepare,
      video: video,
      reference: reference,
      folder: folder,
      output: output,
      notice: state.notice,
    );
  }

  /// Starts over with nothing chosen.
  void reset() {
    if (state.step == RepairStep.running) return;
    _drop();
    _search++;
    state = const RepairFlow();
  }

  /// Repairs what the form says. A second call does nothing.
  void start() {
    final RepairFlow(:step, :video, :reference, :folder, :output) = state;
    if (step != RepairStep.prepare || video == null || output == null) return;
    final int job;
    try {
      job = _repairer.start(
        broken: video,
        reference: reference,
        output: output,
      );
    } on Object catch (error) {
      debugPrint('Ajian: the repair: $error');
      _prepare(
        reference: reference,
        folder: folder,
        notice: RepairNotice.notStarted,
      );
      return;
    }
    _misses = 0;
    _stopping = 0;
    _go(RepairStep.running, job: job);
    _timer = Timer.periodic(pollEvery, (_) => _poll());
    _poll();
  }

  void stop() {
    final job = state.job;
    if (state.step != RepairStep.running || job == null) return;
    try {
      _repairer.stop(job);
      _poll();
    } on Object catch (error) {
      debugPrint('Ajian: the stop: $error');
    }
  }

  void _go(
    RepairStep step, {
    int? job,
    RepairStatus? status,
    RepairNotice? notice,
  }) => state = RepairFlow(
    step: step,
    video: state.video,
    reference: state.reference,
    folder: state.folder,
    output: state.output,
    job: job,
    status: status,
    notice: notice,
  );

  void _drop() {
    _timer?.cancel();
    if (state.job case final job?) _close(_repairer, job);
  }

  static void _close(Repairer? repairer, int job) {
    try {
      repairer?.close(job);
    } on Object catch (error) {
      debugPrint('Ajian: the job $job: $error');
    }
  }

  void _poll() {
    final job = state.job!;
    final RepairStatus status;
    try {
      status = _repairer.poll(job);
      _misses = 0;
    } on Object catch (error) {
      debugPrint('Ajian: the state: $error');
      if (++_misses >= _maxMisses) _giveUp(job);
      return;
    }
    _stopping = status.stopping ? _stopping + 1 : 0;
    final step = switch (status.phase) {
      RepairPhase.running => RepairStep.running,
      RepairPhase.done => RepairStep.done,
      RepairPhase.failed => RepairStep.failed,
    };
    if (step != RepairStep.running) _timer?.cancel();
    _go(step, job: job, status: status);
  }

  /// Lets go of a job whose state cannot be read. Closing it tells it to
  /// stop, but nobody can see whether it does.
  void _giveUp(int job) {
    _lost = job;
    _drop();
    _go(
      RepairStep.failed,
      status: const RepairStatus(
        phase: RepairPhase.failed,
        failure: 'unanswered',
      ),
    );
  }
}

final repairProvider = NotifierProvider<RepairController, RepairFlow>(
  RepairController.new,
);
