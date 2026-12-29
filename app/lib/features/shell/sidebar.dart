import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../../widgets/pixel_art.dart';
import '../../platform/drives.dart';
import '../home/copy_controller.dart';
import '../home/home_controller.dart';
import '../lebur_saketi/erase_controller.dart';
import '../rawa_rontek/repair_controller.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';
import 'app_shell.dart';
import 'nav_item.dart';

class Sidebar extends ConsumerWidget {
  const Sidebar({super.key, required this.location, required this.collapsed});

  final String location;
  final bool collapsed;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    return Semantics(
      container: true,
      label: l.navMain,
      child: Container(
        width: collapsed ? 68 : 272,
        decoration: const BoxDecoration(
          color: AjianColors.sidebar,
          border: Border(right: BorderSide(color: AjianColors.line)),
        ),
        padding: EdgeInsets.fromLTRB(
          collapsed ? 10 : 14,
          18,
          collapsed ? 10 : 14,
          18,
        ),
        child: FocusTraversalGroup(
          child: LayoutBuilder(
            builder: (context, box) {
              // In a low window the note scrolls with the rest,
              // so it never covers the devices.
              final pinned = !collapsed && box.maxHeight >= 800;
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _Header(collapsed: collapsed),
                  const SizedBox(height: 14),
                  Expanded(
                    child: SingleChildScrollView(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _MainLinks(location: location, collapsed: collapsed),
                          _Heading(l.appName, collapsed: collapsed),
                          _Modes(location: location, collapsed: collapsed),
                          _Heading(l.sectionDevices, collapsed: collapsed),
                          _Devices(collapsed: collapsed),
                          if (!collapsed && !pinned) ...[
                            const SizedBox(height: 16),
                            const _BuildNote(),
                          ],
                        ],
                      ),
                    ),
                  ),
                  if (pinned) ...[
                    const SizedBox(height: 12),
                    const _BuildNote(),
                  ],
                ],
              );
            },
          ),
        ),
      ),
    );
  }
}

/// The foot of the sidebar: what this build is.
class _BuildNote extends StatelessWidget {
  const _BuildNote();

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: AjianColors.ground,
        border: Border.all(color: AjianColors.line),
        borderRadius: BorderRadius.circular(14),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l.devBuild,
            style: const TextStyle(fontSize: 13.5, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 4),
          Text(l.devBuildNote, style: AjianText.small.copyWith(height: 1.45)),
        ],
      ),
    );
  }
}

class _Header extends ConsumerWidget {
  const _Header({required this.collapsed});

  final bool collapsed;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final toggle = SquareIconButton(
      icon: collapsed ? Icons.chevron_right : Icons.chevron_left,
      label: collapsed ? l.expandPanel : l.collapsePanel,
      size: 36,
      onPressed: () => ref.read(sidebarFoldProvider.notifier).set(!collapsed),
    );
    if (collapsed) {
      return Column(
        children: [
          PixelArt(PixelSprite.gunungan, height: 32, label: l.logoLabel),
          const SizedBox(height: 12),
          toggle,
        ],
      );
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 4, 4, 0),
      child: Row(
        children: [
          PixelArt(PixelSprite.gunungan, height: 32, label: l.logoLabel),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              l.appName,
              style: const TextStyle(
                fontFamily: AjianFonts.serif,
                fontSize: 28,
                height: 1.1,
                fontWeight: FontWeight.w600,
                letterSpacing: -0.28,
              ),
            ),
          ),
          toggle,
        ],
      ),
    );
  }
}

class _Heading extends StatelessWidget {
  const _Heading(this.text, {required this.collapsed});

  final String text;
  final bool collapsed;

  @override
  Widget build(BuildContext context) {
    if (collapsed) {
      return const Padding(
        padding: EdgeInsets.symmetric(vertical: 10),
        child: Divider(),
      );
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 18, 12, 6),
      child: Semantics(
        header: true,
        child: Text(
          text,
          style: const TextStyle(
            fontSize: 13,
            fontWeight: FontWeight.w600,
            color: AjianColors.muted,
          ),
        ),
      ),
    );
  }
}

class _MainLinks extends ConsumerWidget {
  const _MainLinks({required this.location, required this.collapsed});

  final String location;
  final bool collapsed;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final hasSession = ref.watch(sessionProvider.select((s) => s != null));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        NavItem(
          icon: Icons.add,
          label: l.navNewScan,
          active: location == Routes.home,
          collapsed: collapsed,
          onTap: () => context.go(Routes.home),
        ),
        NavItem(
          icon: Icons.search,
          label: l.navSearch,
          active: location == Routes.results,
          collapsed: collapsed,
          // Search works on a session's results; without one, pick one.
          onTap: () =>
              context.go(hasSession ? Routes.results : Routes.sessions),
        ),
        NavItem(
          icon: Icons.history,
          label: l.navSessions,
          active: location == Routes.sessions,
          collapsed: collapsed,
          onTap: () => context.go(Routes.sessions),
        ),
        NavItem(
          icon: Icons.menu_book_outlined,
          label: l.navGuide,
          active: location == Routes.guide,
          collapsed: collapsed,
          onTap: () => context.go(Routes.guide),
        ),
      ],
    );
  }
}

class _Modes extends ConsumerWidget {
  const _Modes({required this.location, required this.collapsed});

  final String location;
  final bool collapsed;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final repairing = ref.watch(
      repairProvider.select((flow) => flow.step == RepairStep.running),
    );
    final erasing = ref.watch(
      eraseProvider.select((flow) => flow.step == EraseStep.erasing),
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        NavItem(
          leading: const PixelArt(PixelSprite.sprout, height: 22),
          label: 'Pancasona',
          subtitle: l.pancasonaSub,
          collapsed: collapsed,
          onTap: () => context.go(Routes.home),
        ),
        NavItem(
          leading: const PixelArt(PixelSprite.pieces, height: 14),
          label: 'Rawa Rontek',
          subtitle: l.rawaRontekSub,
          tag: repairing ? l.lsRunningTag : null,
          active: location == Routes.rawaRontek,
          collapsed: collapsed,
          onTap: () => context.go(Routes.rawaRontek),
        ),
        NavItem(
          leading: const PixelArt(PixelSprite.flame, height: 22),
          label: 'Lebur Saketi',
          subtitle: l.leburSaketiSub,
          tag: erasing ? l.lsRunningTag : null,
          active: location == Routes.leburSaketi,
          collapsed: collapsed,
          onTap: () => context.go(Routes.leburSaketi),
        ),
      ],
    );
  }
}

class _Devices extends ConsumerWidget {
  const _Devices({required this.collapsed});

  final bool collapsed;

  static IconData _icon(Source source) => switch (source.kind) {
    SourceKind.sdCard => Icons.sd_card_outlined,
    SourceKind.flashDrive => Icons.usb,
    SourceKind.externalDrive => Icons.save_outlined,
    SourceKind.internalDrive => Icons.computer,
    SourceKind.imageFile => Icons.insert_drive_file_outlined,
  };

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final sources = ref.watch(sourcesProvider).value ?? const <Source>[];
    final simulated = ref.watch(engineProvider).isSimulated;
    final drives = ref.watch(demoProvider)
        ? const <ExternalDrive>[]
        : ref.watch(drivesProvider).value ?? const <ExternalDrive>[];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (simulated && !collapsed)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 0, 12, 6),
            child: Align(
              alignment: Alignment.centerLeft,
              child: Tag(l.simulatedNote),
            ),
          ),
        if (sources.isEmpty && drives.isEmpty && !collapsed)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
            child: Text(l.noDevices, style: AjianText.small),
          ),
        for (final source in sources)
          NavItem(
            icon: _icon(source),
            label: sourceName(l, source),
            trailing: source.medium == Medium.ssd
                ? l.mediumSsd
                : fmt.bytes(source.sizeBytes),
            minHeight: 40,
            collapsed: collapsed,
            onTap: () {
              ref.read(homeProvider.notifier).select(source.id);
              context.go(Routes.home);
            },
          ),
        for (final drive in drives)
          NavItem(
            icon: switch (drive.kind) {
              DriveKind.sdCard => Icons.sd_card_outlined,
              DriveKind.usbStick => Icons.usb,
              DriveKind.external => Icons.save_outlined,
            },
            label: drive.name,
            trailing: fmt.bytes(drive.sizeBytes),
            minHeight: 40,
            collapsed: collapsed,
            onTap: () => context.go(Routes.home),
          ),
      ],
    );
  }
}
