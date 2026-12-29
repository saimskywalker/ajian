import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../router.dart';
import '../../theme/tokens.dart';
import '../lebur_saketi/erase_exit_guard.dart';
import '../rawa_rontek/repair_exit_guard.dart';
import 'sidebar.dart';

/// Whether the user folded the sidebar. `null` until they choose; then
/// the window width decides.
class SidebarFold extends Notifier<bool?> {
  @override
  bool? build() => null;

  void set(bool collapsed) => state = collapsed;
}

final sidebarFoldProvider = NotifierProvider<SidebarFold, bool?>(
  SidebarFold.new,
);

/// The frame around every page: the sidebar on the left, the page beside
/// it.
class AppShell extends ConsumerWidget {
  const AppShell({super.key, required this.location, required this.child});

  final String location;
  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final width = MediaQuery.sizeOf(context).width;
    // The results need the room: three panels side by side.
    final tight = location == Routes.results && width < 1240;
    final collapsed = ref.watch(sidebarFoldProvider) ?? tight;
    return Scaffold(
      backgroundColor: AjianColors.ground,
      body: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Sidebar(location: location, collapsed: collapsed),
          Expanded(
            child: EraseExitGuard(child: RepairExitGuard(child: child)),
          ),
        ],
      ),
    );
  }
}
