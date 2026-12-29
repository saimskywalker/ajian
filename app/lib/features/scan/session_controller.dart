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

  /// Completes when the session being opened is on screen (`true`), or when
  /// another one took its place first.
  Completer<bool>? _opening;

  int _turn = 0;

  /// Goes up whenever the user asks for a session. An answer that belongs
  /// to an earlier turn came too late to be shown.
  int get turn => _turn;

  Engine get _engine => ref.read(engineProvider);

  @override
  ActiveSession? build() {
    ref.onDispose(() {
      unawaited(_watch?.cancel());
      _settle(false);
    });
    return null;
  }

  void _settle(bool shown) {
    final opening = _opening;
    if (opening != null && !opening.isCompleted) opening.complete(shown);
  }

  /// Starts a scan and makes it the session on screen, unless the user has
  /// asked for another one by the time it runs.
  Future<void> start(ScanRequest request) async {
    final turn = ++_turn;
    final info = await _engine.startScan(request);
    await _attach(info, request, turn);
  }

  /// Opens a saved session.
  Future<void> open(String sessionId) async {
    final turn = ++_turn;
    if (state?.id == sessionId) return;
    final info = await _engine.session(sessionId);
    await _attach(info, ScanRequest(sourceId: info.source.id), turn);
  }

  /// Makes a scan that already runs the session on screen. A drive's scan
  /// is started elsewhere and shown only once the system gave permission.
  /// Does nothing and returns `false` when the user has asked for another
  /// session after [since], the [turn] in which that scan was started.
  Future<bool> follow(
    SessionInfo info,
    ScanRequest request, {
    required int since,
  }) {
    if (since != _turn) return Future.value(false);
    return _attach(info, request, ++_turn);
  }

  Future<bool> _attach(SessionInfo info, ScanRequest request, int turn) async {
    if (!ref.mounted || turn != _turn) return false;
    unawaited(_watch?.cancel());
    _settle(false);
    final opening = _opening = Completer<bool>();
    var came = 0;
    var shown = 0;
    _watch = _engine
        .watchScan(info.id)
        .listen(
          (progress) async {
            final mine = ++came;
            // Counts in the session's info change while the scan runs.
            final fresh = progress.isOver || state?.id != info.id
                ? await _engine.session(info.id)
                : state!.info;
            // Another session, or a later step of this one, was faster.
            if (!ref.mounted || _opening != opening || mine < shown) return;
            shown = mine;
            state = ActiveSession(
              info: fresh,
              progress: progress,
              request: request,
            );
            if (!opening.isCompleted) opening.complete(true);
          },
          onError: (Object error, StackTrace stack) {
            if (!opening.isCompleted) opening.completeError(error, stack);
          },
        );
    return opening.future;
  }

  /// Asks again about the session on screen, after its drive was released.
  Future<void> refresh() async {
    final before = state;
    if (before == null) return;
    final info = await _engine.session(before.id);
    final now = state;
    if (!ref.mounted || now == null || now.id != before.id) return;
    state = ActiveSession(
      info: info,
      progress: now.progress,
      request: now.request,
    );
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
