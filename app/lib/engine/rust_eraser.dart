import 'package:path_provider/path_provider.dart';

import 'eraser.dart';
import 'native_bridge.dart';

/// Lebur Saketi in the Rust engine.
class RustEraser implements Eraser {
  RustEraser({required this.bridge, Future<List<String>> Function()? appData})
    : _appData = appData ?? _defaultAppData;

  final NativeBridge bridge;
  final Future<List<String>> Function() _appData;

  /// Where the app keeps its sessions and everything else of its own.
  static Future<List<String>> _defaultAppData() async => [
    (await getApplicationSupportDirectory()).path,
  ];

  @override
  List<String> shown(List<String> paths) =>
      (bridge.callSync({'method': 'erase_paths', 'paths': paths}) as List)
          .cast<String>();

  @override
  Future<int> plan(List<String> paths) async {
    final answer = _map(
      await bridge.call({
        'method': 'erase_plan',
        'paths': paths,
        'app_data': await _appData(),
      }),
    );
    return _int(answer['job']);
  }

  @override
  EraseStatus poll(int job) {
    final state = _map(bridge.callSync({'method': 'erase_poll', 'job': job}));
    return EraseStatus(
      phase: ErasePhase.values.byName(state['phase'] as String),
      plan: _plan(state['plan']),
      refused: state['refused'] == true,
      itemsDone: _int(state['items_done']),
      bytesDone: _int(state['bytes_done']),
      stopping: state['stopping'] == true,
      result: _result(state['result']),
      failure: switch (state['failure']) {
        final Map<String, Object?> failure => EraseFailure(
          failure['code'] as String,
          path: failure['path'] as String?,
          detail: failure['detail'] as String?,
        ),
        _ => null,
      },
    );
  }

  @override
  Future<List<EraseEntry>> page(
    int job,
    ErasePart part, {
    required int offset,
    required int limit,
  }) async {
    final page = _map(
      await bridge.call({
        'method': 'erase_page',
        'job': job,
        'part': part.name,
        'offset': offset,
        'limit': limit,
      }),
    );
    return [for (final row in page['items'] as List) _entry(_map(row))];
  }

  @override
  Future<void> erase(int job, String confirmation) => bridge.call({
    'method': 'erase_start',
    'job': job,
    'confirmation': confirmation,
  });

  @override
  void stop(int job) => bridge.callSync({'method': 'erase_stop', 'job': job});

  /// On another isolate: a large plan takes a while to let go.
  @override
  Future<void> close(int job) =>
      bridge.call({'method': 'job_close', 'job': job});
}

Map<String, Object?> _map(Object? value) => value as Map<String, Object?>;

int _int(Object? value) => (value as num).toInt();

List<EraseDoubt> _doubts(Object? value) => [
  for (final doubt in (value as List).map(_map))
    (remains: doubt['remains'] as String, files: _int(doubt['files'])),
];

ErasePlan? _plan(Object? value) {
  if (value == null) return null;
  final plan = _map(value);
  return ErasePlan(
    items: _int(plan['items']),
    files: _int(plan['files']),
    folders: _int(plan['folders']),
    links: _int(plan['links']),
    bytes: _int(plan['bytes']),
    skipped: _int(plan['skipped']),
    warnings: _doubts(plan['warnings']),
    phrase: plan['phrase'] as String,
  );
}

EraseResult? _result(Object? value) {
  if (value == null) return null;
  final result = _map(value);
  return EraseResult(
    overwritten: _int(result['overwritten']),
    mayRemain: _int(result['may_remain']),
    deletedOnly: _int(result['deleted_only']),
    foldersRemoved: _int(result['folders_removed']),
    linksRemoved: _int(result['links_removed']),
    kept: _int(result['kept']),
    contentsLost: _int(result['contents_lost']),
    stopped: result['stopped'] == true,
    untouched: result['untouched'] == true,
    doubts: _doubts(result['doubts']),
  );
}

EraseEntry _entry(Map<String, Object?> row) => EraseEntry(
  path: row['path'] as String,
  kind: switch (row['kind']) {
    final String kind => EraseKind.values.byName(kind),
    _ => null,
  },
  size: _int(row['size']),
  outcome: row['outcome'] as String?,
  why: switch (row['why']) {
    final Map<String, Object?> why => EraseReason(
      why['code'] as String,
      names: why['names'] as int?,
      detail: why['detail'] as String?,
    ),
    _ => null,
  },
  remains: (row['remains'] as List).cast<String>(),
  contentsLost: row['contents_lost'] == true,
  leftAs: row['left_as'] as String?,
);
