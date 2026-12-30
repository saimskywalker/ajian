import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../platform/pickers.dart';
import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';
import 'layout_tree.dart';
import 'restore_controller.dart';

/// Rencana pemulihan: what will be written, where to and in what layout.
class PlanPanel extends ConsumerWidget {
  const PlanPanel({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final plan = ref.watch(restorePlanProvider).value ?? RestorePlan.empty;
    return AjianCard(
      padding: EdgeInsets.zero,
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(18),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Semantics(
              header: true,
              child: Text(
                l.planTitle,
                style: AjianText.dialogTitle.copyWith(fontSize: 22),
              ),
            ),
            const SizedBox(height: 12),
            _Summary(plan: plan),
            const SizedBox(height: 14),
            const _Destination(),
            const SizedBox(height: 14),
            const _Layouts(),
            const SizedBox(height: 12),
            const LayoutTree(),
            if (plan.partialAvailable > 0) ...[
              const SizedBox(height: 10),
              _IncludePartial(count: plan.partialAvailable),
            ],
            const Divider(height: 26),
            _Actions(plan: plan),
          ],
        ),
      ),
    );
  }
}

class _Summary extends StatelessWidget {
  const _Summary({required this.plan});

  final RestorePlan plan;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final fmt = context.fmt;
    if (plan.count == 0) {
      return Text(l.planEmpty, style: AjianText.muted.copyWith(height: 1.5));
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          l.planCount(fmt.count(plan.count), fmt.bytes(plan.bytes)),
          style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
        ),
        const SizedBox(height: 4),
        Text(
          plan.allIntact
              ? l.planAllIntact
              : l.planMixed(
                  fmt.count(plan.intactCount),
                  fmt.count(plan.partialCount),
                ),
          style: TextStyle(
            fontSize: 13,
            fontWeight: FontWeight.w600,
            color: plan.allIntact
                ? AjianColors.intactFg
                : AjianColors.partialFg,
          ),
        ),
        const SizedBox(height: 4),
        Text(
          l.planEstimate(fmt.span(plan.estimate)),
          style: AjianText.small.copyWith(fontSize: 13),
        ),
      ],
    );
  }
}

class _Destination extends ConsumerWidget {
  const _Destination();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final destination = ref.watch(
      restoreOptionsProvider.select((o) => o.destination),
    );
    final onSource = ref.watch(destinationOnSourceProvider);
    final source = ref.watch(sessionProvider.select((s) => s?.info.source));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(l.saveTo, style: AjianText.label),
        const SizedBox(height: 6),
        Row(
          children: [
            Expanded(
              child: Container(
                height: 40,
                alignment: Alignment.centerLeft,
                padding: const EdgeInsets.symmetric(horizontal: 10),
                decoration: BoxDecoration(
                  border: Border.all(
                    color: onSource ? AjianColors.warning : AjianColors.line,
                    width: onSource ? 1.5 : 1,
                  ),
                  borderRadius: BorderRadius.circular(10),
                ),
                child: Text(
                  destination ?? l.noDestination,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: destination == null ? AjianText.small : AjianText.mono,
                ),
              ),
            ),
            const SizedBox(width: 6),
            ChipButton(
              label: destination == null ? l.chooseFolder : l.change,
              height: 40,
              onPressed: () async {
                final path = await ref.read(pickersProvider).pickFolder();
                if (path != null) {
                  ref
                      .read(restoreOptionsProvider.notifier)
                      .setDestination(path);
                }
              },
            ),
          ],
        ),
        const SizedBox(height: 6),
        if (source != null)
          onSource
              ? Semantics(
                  liveRegion: true,
                  child: Text(
                    l.destinationIsSource(sourceRef(l, source)),
                    style: const TextStyle(
                      fontSize: 12.5,
                      fontWeight: FontWeight.w600,
                      color: AjianColors.warning,
                    ),
                  ),
                )
              : Text(
                  l.sourceNotAllowed(sourceName(l, source)),
                  style: AjianText.small.copyWith(fontSize: 12),
                ),
      ],
    );
  }
}

class _Layouts extends ConsumerWidget {
  const _Layouts();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final chosen = ref.watch(restoreOptionsProvider.select((o) => o.layout));
    final options = [
      (RestoreLayout.original, l.layoutOriginal, l.layoutOriginalDesc),
      (RestoreLayout.byKindAndDate, l.layoutByKind, l.layoutByKindDesc),
      (RestoreLayout.flat, l.layoutFlat, l.layoutFlatDesc),
    ];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(l.layoutTitle, style: AjianText.label),
        const SizedBox(height: 6),
        for (final (layout, title, description) in options)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: _LayoutOption(
              title: title,
              description: description,
              on: layout == chosen,
              onTap: () =>
                  ref.read(restoreOptionsProvider.notifier).setLayout(layout),
            ),
          ),
      ],
    );
  }
}

class _LayoutOption extends StatelessWidget {
  const _LayoutOption({
    required this.title,
    required this.description,
    required this.on,
    required this.onTap,
  });

  final String title;
  final String description;
  final bool on;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Semantics(
    inMutuallyExclusiveGroup: true,
    checked: on,
    child: Material(
      color: on ? AjianColors.primaryTint : AjianColors.white,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(10),
        side: BorderSide(color: on ? AjianColors.primary : AjianColors.line),
      ),
      child: InkWell(
        onTap: onTap,
        customBorder: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(10),
        ),
        child: Padding(
          padding: const EdgeInsets.all(10),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(
                on ? Icons.radio_button_checked : Icons.radio_button_unchecked,
                size: 18,
                color: on ? AjianColors.primary : AjianColors.lineStrong,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      title,
                      style: const TextStyle(
                        fontSize: 13.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      description,
                      style: AjianText.small.copyWith(fontSize: 12),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}

class _IncludePartial extends ConsumerWidget {
  const _IncludePartial({required this.count});

  final int count;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final on = ref.watch(
      restoreOptionsProvider.select((o) => o.includePartial),
    );
    final controller = ref.read(restoreOptionsProvider.notifier);
    return MergeSemantics(
      child: InkWell(
        onTap: () => controller.setIncludePartial(!on),
        borderRadius: BorderRadius.circular(8),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SizedBox(
              width: 32,
              height: 32,
              child: Checkbox(
                value: on,
                onChanged: (v) => controller.setIncludePartial(v ?? false),
              ),
            ),
            const SizedBox(width: 4),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.only(top: 6),
                child: Text(
                  context.l10n.includePartial(context.fmt.count(count)),
                  style: const TextStyle(fontSize: 13, color: AjianColors.soft),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _Actions extends ConsumerWidget {
  const _Actions({required this.plan});

  final RestorePlan plan;

  void _restore(BuildContext context, WidgetRef ref) {
    final request = ref.read(restoreRequestProvider);
    final destination = ref.read(restoreOptionsProvider).destination;
    final source = ref.read(sessionProvider)?.info.source;
    if (request == null || destination == null || source == null) return;
    final started = ref
        .read(restoreRunProvider.notifier)
        .start(request.marking(context.l10n.partialMark), destination, source);
    if (started) context.go(Routes.restore);
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final destination = ref.watch(
      restoreOptionsProvider.select((o) => o.destination),
    );
    final onSource = ref.watch(destinationOnSourceProvider);
    final ready = plan.count > 0 && destination != null && !onSource;
    final fragile = ref.watch(
      sessionProvider.select((s) => (s?.progress.unreadableBytes ?? 0) > 0),
    );

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (fragile) ...[
          NoteWithIcon(
            icon: Icons.warning_amber_rounded,
            text: l.fragileDrive,
            style: const TextStyle(
              fontSize: 13,
              height: 1.45,
              color: AjianColors.warning,
            ),
          ),
          const SizedBox(height: 12),
        ],
        FilledButton(
          onPressed: ready ? () => _restore(context, ref) : null,
          child: Text(
            l.restoreCountSize(fmt.count(plan.count), fmt.bytes(plan.bytes)),
            textAlign: TextAlign.center,
          ),
        ),
        if (plan.count > 0 && destination == null) ...[
          const SizedBox(height: 8),
          Text(
            l.chooseDestinationFirst,
            textAlign: TextAlign.center,
            style: AjianText.small,
          ),
        ],
      ],
    );
  }
}
