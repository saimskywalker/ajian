import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/engine.dart';
import '../../state/providers.dart';
import '../results/results_controller.dart';
import '../scan/session_controller.dart';
import 'destination_rule.dart';

/// The choices on the restore plan.
class RestoreOptions {
  const RestoreOptions({
    this.destination,
    this.layout = RestoreLayout.original,
    this.includePartial = false,
  });

  final String? destination;
  final RestoreLayout layout;
  final bool includePartial;
}

class RestoreOptionsController extends Notifier<RestoreOptions> {
  @override
  RestoreOptions build() {
    ref.watch(sessionProvider.select((s) => s?.id));
    return const RestoreOptions();
  }

  void setDestination(String? path) => state = RestoreOptions(
    destination: path,
    layout: state.layout,
    includePartial: state.includePartial,
  );

  void setLayout(RestoreLayout layout) => state = RestoreOptions(
    destination: state.destination,
    layout: layout,
    includePartial: state.includePartial,
  );

  void setIncludePartial(bool value) => state = RestoreOptions(
    destination: state.destination,
    layout: state.layout,
    includePartial: value,
  );
}

final restoreOptionsProvider =
    NotifierProvider<RestoreOptionsController, RestoreOptions>(
      RestoreOptionsController.new,
    );

/// `true` when the chosen destination lies on the drive being recovered.
final destinationOnSourceProvider = Provider<bool>((ref) {
  final destination = ref.watch(
    restoreOptionsProvider.select((o) => o.destination),
  );
  final source = ref.watch(sessionProvider.select((s) => s?.info.source));
  if (destination == null || source == null) return false;
  return isOnSource(destination, source);
});

/// The request the plan panel describes.
final restoreRequestProvider = Provider<RestoreRequest?>((ref) {
  final results = ref.watch(resultsProvider);
  final sessionId = results.sessionId;
  if (sessionId == null) return null;
  final options = ref.watch(restoreOptionsProvider);
  return RestoreRequest(
    sessionId: sessionId,
    query: results.query,
    selection: ref.watch(selectionProvider),
    includePartial: options.includePartial,
    layout: options.layout,
  );
});

/// What the restore would do.
final restorePlanProvider = FutureProvider<RestorePlan>((ref) async {
  final request = ref.watch(restoreRequestProvider);
  if (request == null) return RestorePlan.empty;
  // New items and badges change the plan while the scan runs.
  ref.watch(resultsProvider.select((r) => r.counts));
  return ref.watch(engineProvider).planRestore(request);
});

class RestoreRun {
  const RestoreRun({
    required this.destination,
    required this.progress,
    this.summary,
  });

  final String destination;
  final RestoreProgress progress;
  final RestoreSummary? summary;
}

/// The restore that is running, or the one that just ended.
class RestoreRunController extends Notifier<RestoreRun?> {
  StreamSubscription<RestoreProgress>? _watch;

  @override
  RestoreRun? build() {
    ref.onDispose(() => _watch?.cancel());
    return null;
  }

  /// Starts a restore. Refuses a destination on the source, whatever the
  /// screen allowed.
  bool start(RestoreRequest request, String destination, Source source) {
    if (isOnSource(destination, source)) return false;
    unawaited(_watch?.cancel());
    state = null;
    _watch = ref.read(engineProvider).restore(request, destination).listen((
      progress,
    ) {
      state = RestoreRun(
        destination: destination,
        progress: progress,
        summary: progress.summary,
      );
    });
    return true;
  }

  /// Stops the restore. Files already written stay.
  void cancel() {
    unawaited(_watch?.cancel());
    _watch = null;
    state = null;
  }
}

final restoreRunProvider = NotifierProvider<RestoreRunController, RestoreRun?>(
  RestoreRunController.new,
);
