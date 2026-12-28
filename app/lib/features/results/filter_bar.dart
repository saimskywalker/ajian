import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../l10n/gen/app_localizations.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../home/home_controller.dart';
import '../shared/source_text.dart';
import 'results_controller.dart';

/// Search and the filter chips. Ctrl or Cmd+F puts the cursor in the
/// search field.
class FilterBar extends ConsumerStatefulWidget {
  const FilterBar({super.key, required this.session});

  final SessionInfo session;

  @override
  ConsumerState<FilterBar> createState() => _FilterBarState();
}

class _FilterBarState extends ConsumerState<FilterBar> {
  final _search = TextEditingController();
  final _focus = FocusNode();

  @override
  void initState() {
    super.initState();
    _search.text = ref.read(resultsProvider).query.text;
    HardwareKeyboard.instance.addHandler(_onKey);
  }

  @override
  void dispose() {
    HardwareKeyboard.instance.removeHandler(_onKey);
    _search.dispose();
    _focus.dispose();
    super.dispose();
  }

  bool _onKey(KeyEvent event) {
    final keys = HardwareKeyboard.instance;
    if (event is KeyDownEvent &&
        event.logicalKey == LogicalKeyboardKey.keyF &&
        (keys.isControlPressed || keys.isMetaPressed)) {
      _focus.requestFocus();
      return true;
    }
    return false;
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final results = ref.watch(resultsProvider);
    final query = results.query;
    final controller = ref.read(resultsProvider.notifier);
    if (query.text.isEmpty && _search.text.isNotEmpty && !_focus.hasFocus) {
      _search.clear();
    }
    final filtered =
        query.kinds.isNotEmpty ||
        query.badges.isNotEmpty ||
        query.state != results.defaultState ||
        query.folder != null ||
        query.withoutFolder ||
        query.day != null ||
        query.collectionId != null ||
        query.text.isNotEmpty;
    final fs = widget.session.source.filesystem;
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        SizedBox(
          width: 300,
          height: 44,
          child: TextField(
            controller: _search,
            focusNode: _focus,
            onChanged: (text) =>
                controller.update((q) => q.copyWith(text: text)),
            style: const TextStyle(fontSize: 14),
            decoration: InputDecoration(
              hintText: l.searchHint,
              prefixIcon: const Icon(
                Icons.search,
                size: 18,
                color: AjianColors.muted,
              ),
              prefixIconConstraints: const BoxConstraints(minWidth: 40),
            ),
          ),
        ),
        _KindMenu(query: query, counts: results.counts.byKind),
        _StateMenu(query: query),
        if (results.deletedByDefault)
          Tooltip(
            message: l.includeExistingTip,
            child: FilterChip(
              label: Text(l.includeExisting),
              selected: query.state == null,
              onSelected: controller.includeExisting,
            ),
          ),
        if (fs != null && !widget.session.recordsDeletionDate)
          ChipButton(
            label: l.deletedDateUnrecorded(fs),
            tooltip: l.deletedDateUnrecordedTip(fs),
          ),
        _SortMenu(query: query),
        if (filtered)
          TextButton(
            onPressed: () {
              _search.clear();
              controller.clearFilters();
            },
            child: Text(l.clearFilters),
          ),
        _CountAndView(results: results),
      ],
    );
  }
}

class _KindMenu extends ConsumerWidget {
  const _KindMenu({required this.query, required this.counts});

  final ItemQuery query;
  final Map<Kind, int> counts;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final value = query.kinds.isEmpty
        ? l.stateAll
        : scannableKinds
              .where(query.kinds.contains)
              .map((k) => kindName(l, k))
              .join(', ');
    return MenuAnchor(
      builder: (context, menu, _) => ChipButton(
        label: l.filterKind(value),
        trailing: Icons.expand_more,
        selected: query.kinds.isNotEmpty,
        onPressed: () => menu.isOpen ? menu.close() : menu.open(),
      ),
      menuChildren: [
        for (final kind in scannableKinds)
          CheckboxMenuButton(
            value: query.kinds.contains(kind),
            closeOnActivate: false,
            onChanged: (_) =>
                ref.read(resultsProvider.notifier).toggleKind(kind),
            child: Text(
              '${kindName(l, kind)} · ${context.fmt.count(counts[kind] ?? 0)}',
            ),
          ),
      ],
    );
  }
}

class _StateMenu extends ConsumerWidget {
  const _StateMenu({required this.query});

  final ItemQuery query;

  static String _name(AppLocalizations l, ItemState? state) => switch (state) {
    null => l.stateAll,
    ItemState.deleted => l.stateDeleted,
    ItemState.existing => l.stateExisting,
  };

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    return MenuAnchor(
      builder: (context, menu, _) => ChipButton(
        label: l.filterState(_name(l, query.state)),
        trailing: Icons.expand_more,
        selected: query.state != null,
        onPressed: () => menu.isOpen ? menu.close() : menu.open(),
      ),
      menuChildren: [
        for (final state in const [null, ItemState.deleted, ItemState.existing])
          MenuItemButton(
            leadingIcon: Icon(
              query.state == state
                  ? Icons.radio_button_checked
                  : Icons.radio_button_unchecked,
              size: 18,
            ),
            onPressed: () => ref
                .read(resultsProvider.notifier)
                .update((q) => q.copyWith(state: state)),
            child: Text(_name(l, state)),
          ),
      ],
    );
  }
}

class _SortMenu extends ConsumerWidget {
  const _SortMenu({required this.query});

  final ItemQuery query;

  static String _name(AppLocalizations l, SortKey key) => switch (key) {
    SortKey.found => l.sortFound,
    SortKey.name => l.sortName,
    SortKey.date => l.sortDate,
    SortKey.size => l.sortSize,
    SortKey.health => l.sortHealth,
  };

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final controller = ref.read(resultsProvider.notifier);
    return MenuAnchor(
      builder: (context, menu, _) => ChipButton(
        label: l.sortBy(_name(l, query.sort)),
        trailing: query.ascending ? Icons.arrow_upward : Icons.arrow_downward,
        onPressed: () => menu.isOpen ? menu.close() : menu.open(),
      ),
      menuChildren: [
        for (final key in SortKey.values)
          MenuItemButton(
            leadingIcon: Icon(
              query.sort == key
                  ? Icons.radio_button_checked
                  : Icons.radio_button_unchecked,
              size: 18,
            ),
            onPressed: () => controller.update((q) => q.copyWith(sort: key)),
            child: Text(_name(l, key)),
          ),
        const Divider(),
        CheckboxMenuButton(
          value: !query.ascending,
          onChanged: (_) =>
              controller.update((q) => q.copyWith(ascending: !q.ascending)),
          child: Text(l.sortReverse),
        ),
      ],
    );
  }
}

class _CountAndView extends ConsumerWidget {
  const _CountAndView({required this.results});

  final ResultsState results;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final controller = ref.read(resultsProvider.notifier);
    Widget toggle(ResultsView view, IconData icon, String label) {
      final on = results.view == view;
      return Semantics(
        selected: on,
        child: SizedBox(
          width: 36,
          height: 36,
          child: IconButton(
            tooltip: label,
            padding: EdgeInsets.zero,
            onPressed: () => controller.setView(view),
            icon: Icon(icon, size: 18),
            style: IconButton.styleFrom(
              backgroundColor: on ? AjianColors.navActive : AjianColors.white,
              side: const BorderSide(color: AjianColors.line),
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(10),
              ),
            ),
          ),
        ),
      );
    }

    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        // Screen readers hear the new count after every filter change.
        Semantics(
          liveRegion: true,
          child: Text(
            l.resultsAnnounce(context.fmt.count(results.counts.total)),
            style: AjianText.muted,
          ),
        ),
        const SizedBox(width: 10),
        toggle(ResultsView.grid, Icons.grid_view, l.viewGrid),
        const SizedBox(width: 4),
        toggle(ResultsView.list, Icons.view_list, l.viewList),
      ],
    );
  }
}
