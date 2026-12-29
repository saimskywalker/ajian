import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/eraser.dart';
import '../../engine/native_bridge.dart';
import '../../engine/rust_eraser.dart';
import '../../state/providers.dart';

/// The engine's eraser. `null` in a demo, which must never touch a real
/// file, and where the engine's library cannot be loaded.
final eraserProvider = Provider<Eraser?>((ref) {
  if (ref.watch(demoProvider)) return null;
  final bridge = NativeBridge.tryOpen();
  return bridge == null ? null : RustEraser(bridge: bridge);
});

/// What the screen shows. Nothing is erased before [erasing], and only
/// [EraseController.erase] leads there.
enum EraseStep { choose, planning, review, confirm, erasing, result, failed }

class EraseFlow {
  const EraseFlow({
    this.step = EraseStep.choose,
    this.chosen = const [],
    this.shown = const [],
    this.job,
    this.status,
    this.seen = false,
    this.failed = false,
  });

  final EraseStep step;

  /// The paths the person chose, for the engine to look through.
  final List<String> chosen;

  /// The first of [chosen], written for people to read.
  final List<String> shown;
  final int? job;

  /// What the engine said last about [job].
  final EraseStatus? status;

  /// Whether the list of what would be erased has been on screen.
  final bool seen;

  /// Whether the last request did not get through, so that nothing began.
  final bool failed;

  ErasePlan? get plan => status?.plan;
}

/// Lebur Saketi from the choice to the result. Kept while the app runs, so
/// another page can be opened during an erase; never saved, so an erase
/// never starts or goes on by itself in a later run.
class EraseController extends Notifier<EraseFlow> {
  static const pollEvery = Duration(milliseconds: 200);

  /// How many paths of the choice are listed.
  static const maxShown = 100;

  /// How often in a row the engine may fail to answer.
  static const _maxMisses = 5;

  /// How often in a row a stop may be found still pending before the erase
  /// counts as stuck, for instance on a drive that stopped answering.
  static const _maxStopping = 25;

  Timer? _timer;
  int _misses = 0;
  int _stopping = 0;

  /// The last erase the app lost sight of. Never cleared: nothing tells when
  /// it ended.
  int? _lost;

  /// The job of an erase that nobody can wait for: it does not come to its
  /// stop, or the app lost sight of it. It may be writing all the same.
  int? get unattended => switch (state.step) {
    EraseStep.erasing => _stopping >= _maxStopping ? state.job : null,
    _ => _lost,
  };

  Eraser get _eraser => ref.read(eraserProvider)!;

  @override
  EraseFlow build() {
    final eraser = ref.watch(eraserProvider);
    int? job;
    listenSelf((_, next) => job = next.job);
    ref.onDispose(() {
      _timer?.cancel();
      if (job case final job?) _close(eraser, job);
    });
    return const EraseFlow();
  }

  void add(List<String> paths) {
    if (state.step != EraseStep.choose) return;
    _choose({...state.chosen, ...paths}.toList());
  }

  void remove(String path) {
    if (state.step != EraseStep.choose) return;
    _choose([
      for (final other in state.chosen)
        if (other != path) other,
    ]);
  }

  void _choose(List<String> chosen, {bool failed = false}) {
    final first = chosen.take(maxShown).toList();
    List<String> shown;
    try {
      shown = _eraser.shown(first);
    } on Object catch (error) {
      debugPrint('Ajian: the choice: $error');
      // Harder to read, and just as open about what is hidden.
      shown = [for (final path in first) Uri.encodeFull(path)];
    }
    state = EraseFlow(chosen: chosen, shown: shown, failed: failed);
  }

  /// Asks the engine what erasing the choice would do.
  Future<void> check() async {
    final chosen = state.chosen;
    if (state.step != EraseStep.choose || chosen.isEmpty) return;
    final eraser = _eraser;
    final asked = EraseFlow(step: EraseStep.planning, chosen: chosen);
    state = asked;
    try {
      final job = await eraser.plan(chosen);
      if (!ref.mounted || state != asked) {
        // Cancelled in the meantime.
        unawaited(_close(eraser, job));
        return;
      }
      state = EraseFlow(step: EraseStep.planning, chosen: chosen, job: job);
      _watch();
    } on Object catch (error) {
      debugPrint('Ajian: the check: $error');
      if (ref.mounted && state == asked) _choose(chosen, failed: true);
    }
  }

  /// Drops the plan and goes back to the choice.
  void changeChoice() {
    if (state.step == EraseStep.erasing) return;
    _drop();
    _choose(state.chosen);
  }

  /// Starts over with nothing chosen.
  void reset() {
    if (state.step == EraseStep.erasing) return;
    _drop();
    state = const EraseFlow();
  }

  /// The list of what [job] would erase is on screen.
  void planShown(int job) {
    if (state.step == EraseStep.review && state.job == job) {
      _go(EraseStep.review, seen: true);
    }
  }

  void toConfirm() {
    if (state.step == EraseStep.review &&
        state.seen &&
        (state.plan?.items ?? 0) > 0) {
      _go(EraseStep.confirm);
    }
  }

  void toReview() {
    if (state.step == EraseStep.confirm) _go(EraseStep.review);
  }

  /// Hands [typed] to the engine, which erases the plan on screen if it is
  /// the phrase of that plan. A second call does nothing.
  Future<void> erase(String typed) async {
    final job = state.job;
    if (state.step != EraseStep.confirm || job == null) return;
    _go(EraseStep.erasing);
    try {
      await _eraser.erase(job, typed);
      if (ref.mounted) _watch();
    } on Object catch (error) {
      debugPrint('Ajian: the erase: $error');
      // It may have begun all the same. Only the engine knows.
      if (ref.mounted) _watch(failed: true);
    }
  }

  void stop() {
    final job = state.job;
    if (state.step != EraseStep.erasing || job == null) return;
    try {
      _eraser.stop(job);
    } on Object catch (error) {
      debugPrint('Ajian: the stop: $error');
    }
  }

  void _go(
    EraseStep step, {
    EraseStatus? status,
    bool seen = false,
    bool failed = false,
  }) => state = EraseFlow(
    step: step,
    chosen: state.chosen,
    job: state.job,
    status: status ?? state.status,
    seen: seen,
    failed: failed,
  );

  void _drop() {
    _timer?.cancel();
    if (state.job case final job?) _close(_eraser, job);
  }

  static Future<void> _close(Eraser? eraser, int job) async {
    try {
      await eraser?.close(job);
    } on Object catch (error) {
      debugPrint('Ajian: the job $job: $error');
    }
  }

  /// Follows the job. [failed] when the request to erase did not come back
  /// well.
  void _watch({bool failed = false}) {
    _timer?.cancel();
    _misses = 0;
    _stopping = 0;
    _timer = Timer.periodic(pollEvery, (_) => _poll(failed));
    _poll(failed);
  }

  void _poll(bool failed) {
    final EraseStatus status;
    try {
      status = _eraser.poll(state.job!);
      _misses = 0;
    } on Object catch (error) {
      debugPrint('Ajian: the state: $error');
      if (++_misses < _maxMisses) return;
      _giveUp();
      return;
    }
    _stopping = status.stopping ? _stopping + 1 : 0;
    final step = switch (status.phase) {
      ErasePhase.planning => EraseStep.planning,
      // After a refused confirmation the person can type again.
      ErasePhase.planned =>
        state.step == EraseStep.erasing ? EraseStep.confirm : EraseStep.review,
      ErasePhase.erasing => EraseStep.erasing,
      ErasePhase.done => EraseStep.result,
      ErasePhase.failed => EraseStep.failed,
    };
    if (step != EraseStep.planning && step != EraseStep.erasing) {
      _timer?.cancel();
    }
    if (status.failure case final failure?) {
      debugPrint('Ajian: the engine: ${failure.code}: ${failure.detail}');
    }
    _go(step, status: status, failed: failed && step == EraseStep.confirm);
  }

  /// Lets go of a job whose state cannot be read. An erase that was started
  /// may have done anything, and ends only after the piece it is writing.
  void _giveUp() {
    final erasing = state.step == EraseStep.erasing;
    if (erasing) _lost = state.job;
    final code = erasing ? 'unanswered' : 'planning';
    stop();
    _drop();
    state = EraseFlow(
      step: EraseStep.failed,
      chosen: state.chosen,
      status: EraseStatus(
        phase: ErasePhase.failed,
        failure: EraseFailure(code),
      ),
    );
  }
}

final eraseProvider = NotifierProvider<EraseController, EraseFlow>(
  EraseController.new,
);
