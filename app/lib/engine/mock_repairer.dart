import 'repairer.dart';

/// Rawa Rontek in the demo: touches no file and always comes to the same
/// made-up result. Every poll is one step.
class MockRepairer implements Repairer {
  static const _steps = 8;

  final Map<int, ({int step, bool stop, bool rebuilt})> _jobs = {};
  int _last = 0;

  @override
  bool get isSimulated => true;

  @override
  String shown(String path) => path;

  @override
  int start({
    required String broken,
    String? reference,
    required String output,
  }) {
    _jobs[++_last] = (step: 0, stop: false, rebuilt: reference != null);
    return _last;
  }

  @override
  RepairStatus poll(int job) {
    final (:step, :stop, :rebuilt) = _jobs[job]!;
    if (stop) {
      return const RepairStatus(
        phase: RepairPhase.failed,
        failure: 'cancelled',
      );
    }
    final stage = step ~/ _steps;
    if (stage >= RepairStage.values.length) {
      return RepairStatus(
        phase: RepairPhase.done,
        report: RepairReport(
          rebuilt: rebuilt,
          video: (
            length: const Duration(minutes: 4, seconds: 18),
            width: 3840,
            height: 2160,
          ),
          sound: RepairSound.found,
          soundLength: const Duration(minutes: 4, seconds: 18),
          mediaBytes: 1940000000,
          usedBytes: 1880000000,
          outputBytes: 1881000000,
          lastFrameCut: true,
          guesses: [
            if (rebuilt) ...['constant_frame_rate', 'other_tracks_left_out'],
          ],
        ),
      );
    }
    _jobs[job] = (step: step + 1, stop: false, rebuilt: rebuilt);
    return RepairStatus(
      phase: RepairPhase.running,
      stage: RepairStage.values[stage],
      done: step % _steps,
      total: _steps,
    );
  }

  @override
  void stop(int job) {
    final now = _jobs[job]!;
    _jobs[job] = (step: now.step, stop: true, rebuilt: now.rebuilt);
  }

  @override
  void close(int job) => _jobs.remove(job);
}
