import 'dart:async';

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
    this.job,
    this.status,
    this.error,
  });

  final EraseStep step;

  /// The paths the person chose, for the engine to look through.
  final List<String> chosen;
  final int? job;

  /// What the engine said last about [job].
  final EraseStatus? status;

  /// Why the last request to the engine failed.
  final String? error;

  ErasePlan? get plan => status?.plan;
}

/// Lebur Saketi from the choice to the result. Kept while the app runs, so
/// another page can be opened during an erase; never saved, so an erase
/// never starts or goes on by itself in a later run.
class EraseController extends Notifier<EraseFlow> {
  static const pollEvery = Duration(milliseconds: 200);

  Timer? _timer;

  Eraser get _eraser => ref.read(eraserProvider)!;

  @override
  EraseFlow build() {
    final eraser = ref.watch(eraserProvider);
    int? job;
    listenSelf((_, next) => job = next.job);
    ref.onDispose(() {
      _timer?.cancel();
      if (job case final job?) eraser?.close(job);
    });
    return const EraseFlow();
  }

  void add(List<String> paths) {
    if (state.step != EraseStep.choose) return;
    state = EraseFlow(chosen: {...state.chosen, ...paths}.toList());
  }

  void remove(String path) {
    if (state.step != EraseStep.choose) return;
    state = EraseFlow(
      chosen: [
        for (final other in state.chosen)
          if (other != path) other,
      ],
    );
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
        eraser.close(job);
        return;
      }
      state = EraseFlow(step: EraseStep.planning, chosen: chosen, job: job);
      _watch();
    } on EngineFailure catch (failure) {
      if (ref.mounted && state == asked) {
        state = EraseFlow(chosen: chosen, error: failure.message);
      }
    }
  }

  /// Drops the plan and goes back to the choice.
  void changeChoice() {
    if (state.step == EraseStep.erasing) return;
    _drop();
    state = EraseFlow(chosen: state.chosen);
  }

  /// Starts over with nothing chosen.
  void reset() {
    if (state.step == EraseStep.erasing) return;
    _drop();
    state = const EraseFlow();
  }

  void toConfirm() {
    if (state.step == EraseStep.review && (state.plan?.items ?? 0) > 0) {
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
    } on EngineFailure catch (failure) {
      // The engine refused to start, so nothing was touched.
      if (ref.mounted) _go(EraseStep.confirm, error: failure.message);
    }
  }

  void stop() {
    final job = state.job;
    if (state.step == EraseStep.erasing && job != null) _eraser.stop(job);
  }

  void _go(EraseStep step, {EraseStatus? status, String? error}) =>
      state = EraseFlow(
        step: step,
        chosen: state.chosen,
        job: state.job,
        status: status ?? state.status,
        error: error,
      );

  void _drop() {
    _timer?.cancel();
    if (state.job case final job?) _eraser.close(job);
  }

  void _watch() {
    _timer?.cancel();
    _timer = Timer.periodic(pollEvery, (_) => _poll());
    _poll();
  }

  void _poll() {
    final EraseStatus status;
    try {
      status = _eraser.poll(state.job!);
    } on EngineFailure catch (failure) {
      _timer?.cancel();
      // Without an answer, an erase that was started may have done anything.
      final code = state.step == EraseStep.erasing ? 'erasing' : 'planning';
      _go(
        EraseStep.failed,
        status: EraseStatus(
          phase: ErasePhase.failed,
          failure: EraseFailure(code, detail: failure.message),
        ),
      );
      return;
    }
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
    _go(step, status: status);
  }
}

final eraseProvider = NotifierProvider<EraseController, EraseFlow>(
  EraseController.new,
);
