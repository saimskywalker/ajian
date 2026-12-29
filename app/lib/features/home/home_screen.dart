import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../platform/pickers.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../../widgets/pixel_art.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';
import 'drive_card.dart';
import 'home_controller.dart';
import 'kinds_menu.dart';
import 'real_sources.dart';
import 'recent_sessions.dart';

/// Beranda: choose where the files were, and start.
class HomeScreen extends ConsumerWidget {
  const HomeScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final selected = ref.watch(selectedSourceProvider);
    return SingleChildScrollView(
      padding: const EdgeInsets.fromLTRB(32, 20, 32, 48),
      child: Column(
        children: [
          Align(
            alignment: Alignment.centerRight,
            child: SquareIconButton(
              icon: Icons.settings_outlined,
              label: l.settings,
              outlined: false,
              onPressed: () => context.go(Routes.settings),
            ),
          ),
          const SizedBox(height: 40),
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 760),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                const _Greeting(),
                const SizedBox(height: 22),
                const _SourceCard(),
                if (selected != null) ...[
                  const SizedBox(height: 16),
                  Text(
                    selected.chance == Chance.lowTrim
                        ? '${l.chanceLowExplain} '
                              '${l.readOnlyNote(sourceRef(l, selected))}'
                        : l.readOnlyNote(sourceRef(l, selected)),
                    textAlign: TextAlign.center,
                    style: AjianText.muted,
                  ),
                ],
                const SizedBox(height: 40),
                const RecentSessions(),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _Greeting extends StatelessWidget {
  const _Greeting();

  @override
  Widget build(BuildContext context) => Wrap(
    alignment: WrapAlignment.center,
    crossAxisAlignment: WrapCrossAlignment.center,
    spacing: 16,
    runSpacing: 8,
    children: [
      const PixelArt(PixelSprite.gunungan, height: 51),
      Semantics(
        header: true,
        child: Text(
          context.l10n.homeGreeting,
          textAlign: TextAlign.center,
          style: AjianText.greeting,
        ),
      ),
    ],
  );
}

class _SourceCard extends ConsumerWidget {
  const _SourceCard();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final sources = ref.watch(sourcesProvider).value ?? const <Source>[];
    final selected = ref.watch(selectedSourceProvider);
    final demo = ref.watch(demoProvider);
    return AjianCard(
      radius: 22,
      shadow: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
            child: Text(
              l.homeWhere,
              style: const TextStyle(fontSize: 15, color: AjianColors.muted),
            ),
          ),
          const SizedBox(height: 14),
          if (!demo)
            const RealSources()
          else if (sources.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 20, horizontal: 4),
              child: Text(l.homeNoDrives),
            )
          else
            _DriveGrid(sources: sources, selectedId: selected?.id),
          const SizedBox(height: 14),
          _Actions(withImageButton: demo),
        ],
      ),
    );
  }
}

class _DriveGrid extends ConsumerWidget {
  const _DriveGrid({required this.sources, required this.selectedId});

  final List<Source> sources;
  final String? selectedId;

  @override
  Widget build(BuildContext context, WidgetRef ref) => LayoutBuilder(
    builder: (context, box) {
      final width = (box.maxWidth - 10) / 2;
      return Wrap(
        spacing: 10,
        runSpacing: 10,
        children: [
          for (final source in sources)
            SizedBox(
              width: width,
              child: DriveCard(
                source: source,
                selected: source.id == selectedId,
                onTap: () => ref.read(homeProvider.notifier).select(source.id),
              ),
            ),
        ],
      );
    },
  );
}

class _Actions extends ConsumerWidget {
  const _Actions({required this.withImageButton});

  /// In the demo the image button sits in this row; otherwise the image
  /// choice has a place of its own above.
  final bool withImageButton;

  Future<void> _openImage(WidgetRef ref) async {
    final path = await ref.read(pickersProvider).pickImageFile();
    if (path == null) return;
    final source = await ref.read(engineProvider).openImage(path);
    ref.read(homeProvider.notifier).select(source.id);
  }

  Future<void> _start(BuildContext context, WidgetRef ref) async {
    final source = ref.read(selectedSourceProvider);
    if (source == null) return;
    final home = ref.read(homeProvider);
    try {
      await ref
          .read(sessionProvider.notifier)
          .start(
            ScanRequest(
              sourceId: source.id,
              kinds: home.kinds,
              deep: home.deep,
            ),
          );
    } on Object catch (error) {
      // The error's own words may hold a path.
      debugPrint(
        'Ajian: the start of the scan: ${kDebugMode ? error : error.runtimeType}',
      );
      if (!context.mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(context.l10n.scanStartFailed)));
      return;
    }
    if (context.mounted) context.go(Routes.scan);
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final home = ref.watch(homeProvider);
    final canStart = ref.watch(selectedSourceProvider) != null;
    return Wrap(
      alignment: WrapAlignment.spaceBetween,
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 10,
      runSpacing: 10,
      children: [
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          runSpacing: 8,
          children: [
            if (withImageButton)
              SquareIconButton(
                icon: Icons.folder_open_outlined,
                label: l.openImage,
                onPressed: () => _openImage(ref),
              ),
            const KindsMenu(),
            _DeepSwitch(
              value: home.deep,
              onChanged: ref.read(homeProvider.notifier).setDeep,
            ),
          ],
        ),
        FilledButton(
          onPressed: canStart ? () => _start(context, ref) : null,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(l.startScan),
              const SizedBox(width: 8),
              const Icon(Icons.arrow_forward, size: 18),
            ],
          ),
        ),
      ],
    );
  }
}

class _DeepSwitch extends StatelessWidget {
  const _DeepSwitch({required this.value, required this.onChanged});

  final bool value;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) => MergeSemantics(
    child: InkWell(
      onTap: () => onChanged(!value),
      borderRadius: BorderRadius.circular(12),
      child: SizedBox(
        height: 44,
        child: Padding(
          padding: const EdgeInsets.only(left: 4, right: 12),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Checkbox(value: value, onChanged: (v) => onChanged(v ?? false)),
              Text(
                context.l10n.deepScan,
                style: const TextStyle(fontSize: 14, color: AjianColors.soft),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}
