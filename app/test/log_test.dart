// What a release writes to its log: no words of an error, no paths.
import 'dart:io';

import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/util/log.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  const secret = FileSystemException('no', '/home/me/secret.jpg');

  test('a release logs the type or the code, a debug build the words', () {
    final log = <String>[];
    logError('a', secret, words: false, sink: log.add);
    logError('b', '/home/me/x', code: 'refused', words: false, sink: log.add);
    logError('c', const EngineFailure('/x'), words: false, sink: log.add);
    expect(log, [
      'Ajian: a: FileSystemException',
      'Ajian: b: refused',
      'Ajian: c: EngineFailure',
    ]);
    log.clear();
    logError('a', secret, code: 'refused', words: true, sink: log.add);
    expect(log.single, allOf(contains('refused'), contains('secret.jpg')));
  });

  test('errors that nobody caught are logged the same way', () {
    final flutter = FlutterError.onError;
    final platform = PlatformDispatcher.instance.onError;
    addTearDown(() {
      FlutterError.onError = flutter;
      PlatformDispatcher.instance.onError = platform;
    });
    final log = <String>[];
    quietUncaughtErrors(words: true, sink: log.add);
    expect(FlutterError.onError, same(flutter));

    quietUncaughtErrors(words: false, sink: log.add);
    FlutterError.reportError(const FlutterErrorDetails(exception: secret));
    final handled = PlatformDispatcher.instance.onError!(
      secret,
      StackTrace.empty,
    );
    expect(handled, isTrue);
    expect(log, List.filled(2, 'Ajian: not caught: FileSystemException'));
  });

  test('nothing in the app writes to the log by itself', () {
    final raw = RegExp(
      r'(?<![\w.])(print|debugPrint\w*|stdout|stderr)\b(?=\s*[(.,;)])'
      r'|dart:developer|dumpErrorToConsole',
    );
    // Data in the fixed part of a line would reach a release.
    final mixed = RegExp(
      r'''logError\(\s*(['"])(?:(?!\1).)*\$|logError\(\s*[^'"\s]''',
    );
    // Both do find what they look for.
    for (final bad in ["  print('x');", 'x.onError(debugPrint);', 'stderr.x']) {
      expect(raw.hasMatch(bad), isTrue, reason: bad);
    }
    for (final bad in [r"logError('a $b', c)", 'logError(\n  name, c)']) {
      expect(mixed.hasMatch(bad), isTrue, reason: bad);
    }
    var calls = 0;
    for (final file in Directory('lib').listSync(recursive: true)) {
      if (file is! File || !file.path.endsWith('.dart')) continue;
      final path = file.path.replaceAll(r'\', '/');
      if (path == 'lib/util/log.dart' || path.contains('/gen/')) continue;
      final text = file.readAsStringSync();
      expect(raw.stringMatch(text), isNull, reason: '$path: use logError');
      expect(mixed.stringMatch(text), isNull, reason: '$path: a fixed name');
      calls += 'logError('.allMatches(text).length;
    }
    expect(calls, greaterThan(20));
  });
}
