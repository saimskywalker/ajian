import 'package:flutter/foundation.dart';

/// Writes to the log that [what] went wrong. Everything the app logs goes
/// through here.
///
/// An error's own words may name a file or folder of the person, so they are
/// only for whoever develops the app: without [words], which is every build but
/// a debug build, the log holds [code] or else the type of [error]. [what] and
/// [code] are therefore fixed names, never made from data.
void logError(
  String what,
  Object? error, {
  String? code,
  bool words = kDebugMode,
  void Function(String line)? sink,
}) {
  final line = [
    'Ajian',
    what,
    ?code,
    if (words) '$error' else if (code == null) '${error.runtimeType}',
  ].join(': ');
  sink == null ? debugPrint(line) : sink(line);
}

/// Sends the errors that nobody caught through [logError]. Flutter writes them
/// to the log with all their words, also in a release.
void quietUncaughtErrors({
  bool words = kDebugMode,
  void Function(String line)? sink,
}) {
  if (words) return;
  FlutterError.onError = (details) =>
      logError('not caught', details.exception, words: false, sink: sink);
  PlatformDispatcher.instance.onError = (error, _) {
    logError('not caught', error, words: false, sink: sink);
    return true;
  };
}
