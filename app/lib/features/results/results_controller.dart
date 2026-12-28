import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/engine.dart';
import '../../state/providers.dart';
import '../scan/session_controller.dart';

enum ResultsView { grid, list }

enum SidePanel { folders, timeline }

class ResultsState {
  const ResultsState({
    this.sessionId,
    this.query = const ItemQuery(),
    this.counts = ResultCounts.empty,
    this.overall = ResultCounts.empty,
    this.revision = 0,
    this.view = ResultsView.grid,
    this.panel = SidePanel.folders,
    this.loaded = false,
    this.deletedByDefault = false,
  });

  final String? sessionId;
  final ItemQuery query;

  /// Counts for the current query.
  final ResultCounts counts;

  /// Counts for the whole session.
  final ResultCounts overall;

  /// Goes up whenever a page of items arrives or goes stale.
  final int revision;
  final ResultsView view;
  final SidePanel panel;

  /// `false` until the first counts arrive.
  final bool loaded;

  /// A real session starts on its deleted files, so that "every intact
  /// file" does not restore what was never lost.
  final bool deletedByDefault;

  /// The state filter a cleared query has.
  ItemState? get defaultState => deletedByDefault ? ItemState.deleted : null;

  ResultsState copyWith({
    ItemQuery? query,
    ResultCounts? counts,
    ResultCounts? overall,
    int? revision,
    ResultsView? view,
    SidePanel? panel,
    bool? loaded,
  }) => ResultsState(
    sessionId: sessionId,
    query: query ?? this.query,
    counts: counts ?? this.counts,
    overall: overall ?? this.overall,
    revision: revision ?? this.revision,
    view: view ?? this.view,
    panel: panel ?? this.panel,
    loaded: loaded ?? this.loaded,
    deletedByDefault: deletedByDefault,
  );
}

/// The results of the session on screen: the query, its counts, and the
/// items, fetched a page at a time as they scroll into view. Only the
/// pages that were looked at are held, so a session of 100,000 items
/// costs no more than a small one.
class ResultsController extends Notifier<ResultsState> {
  static const pageSize = 120;

  final Map<int, List<FoundItem>> _pages = {};
  final Map<int, int> _pageGeneration = {};
  final Set<int> _loading = {};
  int _generation = 0;

  Engine get _engine => ref.read(engineProvider);

  @override
  ResultsState build() {
    final sessionId = ref.watch(sessionProvider.select((s) => s?.id));
    _pages.clear();
    _pageGeneration.clear();
    _loading.clear();
    _generation++;
    if (sessionId == null) return const ResultsState();
    // While the scan runs, every step may bring new items and badges.
    ref.listen(
      sessionProvider.select(
        (s) => (s?.progress.foundTotal, s?.progress.checked),
      ),
      (previous, next) => refresh(),
    );
    Future.microtask(refresh);
    final real = !ref.watch(engineProvider).isSimulatedSession(sessionId);
    return ResultsState(
      sessionId: sessionId,
      deletedByDefault: real,
      query: ItemQuery(state: real ? ItemState.deleted : null),
    );
  }

  /// Fetches the counts again and marks the loaded pages as stale. Stale
  /// pages stay on screen until their replacement arrives.
  Future<void> refresh() async {
    final sessionId = state.sessionId;
    if (sessionId == null) return;
    final generation = ++_generation;
    final query = state.query;
    final counts = await _engine.counts(sessionId, query);
    final overall = await _engine.counts(sessionId, const ItemQuery());
    if (!ref.mounted || generation != _generation) return;
    state = state.copyWith(
      counts: counts,
      overall: overall,
      revision: state.revision + 1,
      loaded: true,
    );
  }

  /// The item at [index] of the current result, or `null` while its page
  /// is on the way.
  FoundItem? itemAt(int index) {
    final page = index ~/ pageSize;
    if (_pageGeneration[page] != _generation) unawaited(_load(page));
    final items = _pages[page];
    final offset = index % pageSize;
    return items != null && offset < items.length ? items[offset] : null;
  }

  Future<void> _load(int page) async {
    final sessionId = state.sessionId;
    if (sessionId == null || !_loading.add(page)) return;
    final generation = _generation;
    final key = state.query.key;
    try {
      final result = await _engine.items(
        sessionId,
        state.query,
        offset: page * pageSize,
        limit: pageSize,
      );
      if (!ref.mounted ||
          state.sessionId != sessionId ||
          state.query.key != key) {
        return;
      }
      _pages[page] = result.items;
      _pageGeneration[page] = generation;
      state = state.copyWith(revision: state.revision + 1);
    } finally {
      _loading.remove(page);
    }
  }

  void setQuery(ItemQuery query) {
    if (query.key == state.query.key) return;
    _pages.clear();
    _pageGeneration.clear();
    state = state.copyWith(query: query);
    unawaited(refresh());
  }

  void update(ItemQuery Function(ItemQuery query) change) =>
      setQuery(change(state.query));

  void toggleBadge(Badge badge) => update((q) {
    final badges = {...q.badges};
    if (!badges.remove(badge)) badges.add(badge);
    return q.copyWith(badges: badges);
  });

  void toggleKind(Kind kind) => update((q) {
    final kinds = {...q.kinds};
    if (!kinds.remove(kind)) kinds.add(kind);
    return q.copyWith(kinds: kinds);
  });

  void clearFilters() => setQuery(
    ItemQuery(
      state: state.defaultState,
      sort: state.query.sort,
      ascending: state.query.ascending,
    ),
  );

  /// Shows the files that are still on the drive too, or only the deleted
  /// ones again.
  void includeExisting(bool include) =>
      update((q) => q.copyWith(state: include ? null : ItemState.deleted));

  void setView(ResultsView view) => state = state.copyWith(view: view);

  void setPanel(SidePanel panel) => state = state.copyWith(panel: panel);
}

final resultsProvider = NotifierProvider<ResultsController, ResultsState>(
  ResultsController.new,
);

/// Which items are chosen for restore. Starts over with each session.
class SelectionController extends Notifier<Selection> {
  @override
  Selection build() {
    ref.watch(sessionProvider.select((s) => s?.id));
    return const Selection();
  }

  void toggle(FoundItem item) => set(item, !state.contains(item));

  void set(FoundItem item, bool chosen) {
    final added = {...state.added}..remove(item.id);
    final removed = {...state.removed}..remove(item.id);
    final byDefault = item.health == Health.intact;
    if (chosen && !byDefault) added.add(item.id);
    if (!chosen && byDefault) removed.add(item.id);
    state = Selection(added: added, removed: removed);
  }
}

final selectionProvider = NotifierProvider<SelectionController, Selection>(
  SelectionController.new,
);

/// Folders, days and collections of the session on screen. They are
/// fetched again as the scan finds more.
final foldersProvider = FutureProvider<FolderTree?>((ref) async {
  final key = ref.watch(_sessionKey);
  if (key.$1 == null) return null;
  return ref.watch(engineProvider).folders(key.$1!);
});

final timelineProvider = FutureProvider<List<DayBucket>>((ref) async {
  final key = ref.watch(_sessionKey);
  if (key.$1 == null) return const [];
  return ref.watch(engineProvider).timeline(key.$1!);
});

final collectionsProvider = FutureProvider<List<SmartCollection>>((ref) async {
  final key = ref.watch(_sessionKey);
  if (key.$1 == null) return const [];
  return ref.watch(engineProvider).collections(key.$1!);
});

final _sessionKey = Provider<(String?, int?)>(
  (ref) =>
      ref.watch(sessionProvider.select((s) => (s?.id, s?.progress.foundTotal))),
);
