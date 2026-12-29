import 'package:flutter/foundation.dart';

import '../util/log.dart';
import 'native_bridge.dart';
import 'repairer.dart';

/// Rawa Rontek in the Rust engine. The engine answers all of these at once;
/// the work is on a thread of its own.
class RustRepairer implements Repairer {
  const RustRepairer({required this.bridge});

  final NativeBridge bridge;

  @override
  bool get isSimulated => false;

  @override
  String shown(String path) =>
      (bridge.callSync({
            'method': 'erase_paths',
            'paths': [path],
          }) as List).single
          as String;

  @override
  int start({
    required String broken,
    String? reference,
    required String output,
  }) {
    final answer = _map(
      bridge.callSync({
        'method': 'repair_start',
        'broken': broken,
        'reference': reference,
        'output': output,
      }),
    );
    return _int(answer['job']);
  }

  @override
  RepairStatus poll(int job) => repairStatus(
    _map(bridge.callSync({'method': 'repair_poll', 'job': job})),
  );

  @override
  void stop(int job) => bridge.callSync({'method': 'repair_stop', 'job': job});

  @override
  void close(int job) => bridge.callSync({'method': 'job_close', 'job': job});
}

Map<String, Object?> _map(Object? value) => value as Map<String, Object?>;

int _int(Object? value) => (value as num).toInt();

Duration _length(Object? value) => Duration(milliseconds: _int(value));

/// The engine's answer to a poll. Its own words go to the log.
@visibleForTesting
RepairStatus repairStatus(Map<String, Object?> state) {
  final failure = state['failure'];
  final report = state['report'];
  if (failure != null) {
    logError('the repair', failure, code: _map(failure)['code'] as String);
  }
  if (report != null) logError('the repair', report, code: 'done');
  return RepairStatus(
    phase: RepairPhase.values.byName(state['phase'] as String),
    stage: RepairStage.values.byName(state['stage'] as String),
    done: _int(state['done']),
    total: _int(state['total']),
    stopping: state['stopping'] == true,
    report: report == null ? null : _report(_map(report)),
    failure: failure == null ? null : _map(failure)['code'] as String,
  );
}

RepairReport _report(Map<String, Object?> report) {
  final sound = _map(report['sound']);
  return RepairReport(
    rebuilt: report['rebuilt'] == true,
    video: switch (report['video']) {
      final Map<String, Object?> video => (
        length: _length(video['duration_ms']),
        width: _int(video['width']),
        height: _int(video['height']),
      ),
      _ => null,
    },
    sound: switch (sound['state']) {
      'found' => RepairSound.found,
      'not_recorded' => RepairSound.notRecorded,
      _ => RepairSound.notFound,
    },
    soundLength: _length(sound['duration_ms'] ?? 0),
    mediaBytes: _int(report['media_bytes']),
    usedBytes: _int(report['used_bytes']),
    damagedPlaces: _int(report['damaged_places']),
    lastFrameCut: report['last_frame_cut'] == true,
    stoppedEarly: report['stopped_early'] == true,
    guesses: (report['guesses'] as List).cast<String>(),
    outputBytes: _int(report['output_bytes']),
  );
}
