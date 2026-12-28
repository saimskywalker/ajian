import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../state/providers.dart';

/// The file kinds version 1 can look for.
const scannableKinds = {Kind.photo, Kind.video, Kind.document};

class HomeState {
  const HomeState({
    this.sourceId,
    this.kinds = scannableKinds,
    this.deep = true,
  });

  final String? sourceId;
  final Set<Kind> kinds;
  final bool deep;

  HomeState copyWith({String? sourceId, Set<Kind>? kinds, bool? deep}) =>
      HomeState(
        sourceId: sourceId ?? this.sourceId,
        kinds: kinds ?? this.kinds,
        deep: deep ?? this.deep,
      );
}

class HomeController extends Notifier<HomeState> {
  @override
  HomeState build() => const HomeState();

  void select(String sourceId) => state = state.copyWith(sourceId: sourceId);

  void setDeep(bool deep) => state = state.copyWith(deep: deep);

  /// Turns a kind on or off. At least one stays on.
  void toggleKind(Kind kind) {
    final kinds = {...state.kinds};
    if (!kinds.remove(kind)) kinds.add(kind);
    if (kinds.isNotEmpty) state = state.copyWith(kinds: kinds);
  }
}

final homeProvider = NotifierProvider<HomeController, HomeState>(
  HomeController.new,
);

/// The source the scan will read: the chosen one, or the first drive.
final selectedSourceProvider = Provider<Source?>((ref) {
  final sources = ref.watch(sourcesProvider).value ?? const <Source>[];
  if (sources.isEmpty) return null;
  final id = ref.watch(homeProvider.select((h) => h.sourceId));
  return sources.firstWhere((s) => s.id == id, orElse: () => sources.first);
});
