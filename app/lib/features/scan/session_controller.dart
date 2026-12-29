import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/engine.dart';
import '../../state/providers.dart';

/// The session on screen: a scan that is running, or a saved one.
class ActiveSession {
  const ActiveSession({
    required this.info,
    required this.progress,
    required this.request,
  });

  final SessionInfo info;
  final ScanProgress progress;

  /// What was asked for, so "Pindai ulang" can ask again.
  final ScanRequest request;

  String get id => info.id;
}

class SessionController extends Notifier<ActiveSession?> {
  StreamSubscription<ScanProgress>? _watch;

  Engine get _engine => ref.read(engineProvider);

  @override
  ActiveSession? build() {
    ref.onDispose(() => _watch?.cancel());
    return null;
  }

  /// Starts a scan and makes it the session on screen.
  Future<void> start(ScanRequest request) async {
    final info = await _engine.startScan(request);
    await _attach(info, request);
  }

  /// Opens a saved session.
  Future<void> open(String sessionId) async {
    if (state?.id == sessionId) return;
    final info = await _engine.session(sessionId);
    await _attach(info, ScanRequest(sourceId: info.source.id));
  }

  /// Makes a scan that already runs the session on screen. A drive's scan
  /// is started elsewhere and shown only once the system gave permission.
  Future<void> follow(SessionInfo info, ScanRequest request) =>
      _attach(info, request);

  Future<void> _attach(SessionInfo info, ScanRequest request) async {
    await _watch?.cancel();
    final first = Completer<void>();
    _watch = _engine.watchScan(info.id).listen((progress) async {
      // Counts in the session's info change while the scan runs.
      final fresh = progress.isOver || state?.id != info.id
          ? await _engine.session(info.id)
          : state!.info;
      if (!ref.mounted) return;
      state = ActiveSession(info: fresh, progress: progress, request: request);
      if (!first.isCompleted) first.complete();
    });
    await first.future;
  }

  Future<void> pause() async {
    final id = state?.id;
    if (id != null) await _engine.pauseScan(id);
  }

  Future<void> resume() async {
    final id = state?.id;
    if (id != null) await _engine.resumeScan(id);
  }

  Future<void> stop() async {
    final id = state?.id;
    if (id != null) await _engine.stopScan(id);
  }

  /// Scans the same source again with the same request.
  Future<void> rescan() async {
    final request = state?.request;
    if (request != null) await start(request);
  }
}

final sessionProvider = NotifierProvider<SessionController, ActiveSession?>(
  SessionController.new,
);

/// Saved sessions, newest first. Refreshed whenever a scan ends.
final sessionsProvider = FutureProvider<List<SessionInfo>>((ref) {
  ref.watch(sessionProvider.select((s) => (s?.id, s?.progress.status)));
  return ref.watch(engineProvider).sessions();
});
