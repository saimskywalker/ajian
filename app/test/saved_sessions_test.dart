// When a saved session's scan ended: what the session says, and the file's own
// time only when it says nothing.
import 'dart:io';

import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/engine/rust_engine.dart';
import 'package:flutter_test/flutter_test.dart';

class _Bridge implements NativeBridge {
  _Bridge(this.ended);

  final int? ended;

  @override
  Future<Object?> call(Map<String, Object?> request) async => {
    'name': 'card.img',
    'size': 1000,
    'image': '/card.img',
    'started': 1600000000,
    'ended': ended,
    'items': 0,
    'found': <String, Object?>{},
    'finished': true,
    'deep': true,
    'unsearched': 0,
  };

  @override
  Object? noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  test('the end of a scan is the recorded one, else the file time', () async {
    final folder = Directory.systemTemp.createTempSync('ajian-saved-');
    addTearDown(() => folder.deleteSync(recursive: true));
    final changed = DateTime(2026, 5, 6, 7, 8);
    File('${folder.path}/img-1.ajian')
      ..writeAsStringSync('')
      ..setLastModifiedSync(changed);

    for (final (ended, expected) in [
      (1600000900, DateTime.fromMillisecondsSinceEpoch(1600000900 * 1000)),
      (null, changed),
    ]) {
      final engine = RustEngine(
        bridge: _Bridge(ended),
        sessionsFolder: () async => folder.path,
      );
      final session = (await engine.sessions()).single;
      // In local time, as the screens show it.
      expect(session.finishedAt, expected);
      await engine.dispose();
    }
  });
}
