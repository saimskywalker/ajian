import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../platform/drives.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../home/copy_controller.dart';
import '../lebur_saketi/erase_widgets.dart';
import 'repair_controller.dart';
import 'repair_place.dart';
import 'repair_widgets.dart';

/// The broken video, a healthy one, and where the new file goes.
class RepairForm extends ConsumerWidget {
  const RepairForm({super.key, required this.flow});

  final RepairFlow flow;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final control = ref.read(repairProvider.notifier);
    final hint = AjianText.muted.copyWith(height: 1.5);
    final video = flow.video!;
    final folder = flow.folder;
    final sameDrive =
        folder != null &&
        onSameDrive(
          video,
          folder,
          sources: ref.watch(sourcesProvider).value ?? const <Source>[],
          drives: ref.watch(demoProvider)
              ? const []
              : ref.watch(drivesProvider).value ?? const <ExternalDrive>[],
        );
    return ErasePage(
      title: 'Rawa Rontek',
      subtitle: l.rrSubtitle,
      mark: repairMark,
      children: [
        EraseCard(
          children: [
            RepairLabel(l.rrVideo),
            RepairPath(video),
            const Divider(height: 36),
            RepairLabel(l.rrReference),
            Text(l.rrReferenceHint, style: hint),
            const SizedBox(height: 10),
            if (flow.reference case final reference?) ...[
              RepairPath(reference),
              const SizedBox(height: 8),
            ],
            Wrap(
              spacing: 10,
              runSpacing: 10,
              children: [
                OutlinedButton(
                  onPressed: () => pickReference(ref),
                  child: Text(l.rrChooseReference),
                ),
                if (flow.reference != null)
                  TextButton(
                    onPressed: () => control.chooseReference(null),
                    child: Text(l.rrRemoveReference),
                  ),
              ],
            ),
            const Divider(height: 36),
            RepairLabel(l.rrPlace),
            Text(l.rrPlaceHint, style: hint),
            const SizedBox(height: 10),
            if (flow.output case final output?) ...[
              RepairPath(output),
              const SizedBox(height: 8),
            ] else if (flow.folder case final folder?) ...[
              RepairPath(folder),
              const SizedBox(height: 4),
              Text(l.rrFindingName, style: hint),
              const SizedBox(height: 8),
            ],
            OutlinedButton(
              onPressed: () => pickPlace(ref),
              child: Text(l.rrChoosePlace),
            ),
            if (sameDrive) ...[
              const SizedBox(height: 12),
              EraseNotice(l.rrSameDrive),
            ],
            const RepairNoticeText(),
            const Divider(height: 36),
            Wrap(
              spacing: 10,
              runSpacing: 10,
              children: [
                FilledButton(
                  onPressed: flow.output == null ? null : control.start,
                  child: Text(l.rrStart),
                ),
                OutlinedButton(onPressed: control.reset, child: Text(l.cancel)),
              ],
            ),
          ],
        ),
      ],
    );
  }
}
