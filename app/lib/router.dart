import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'features/guide/guide_screen.dart';
import 'features/home/home_screen.dart';
import 'features/lebur_saketi/interruptions.dart';
import 'features/lebur_saketi/lebur_saketi_screen.dart';
import 'features/rawa_rontek/rawa_rontek_screen.dart';
import 'features/restore/restore_screen.dart';
import 'features/results/results_screen.dart';
import 'features/scan/scan_screen.dart';
import 'features/sessions/sessions_screen.dart';
import 'features/settings/settings_screen.dart';
import 'features/shell/app_shell.dart';

abstract final class Routes {
  static const home = '/';
  static const scan = '/scan';
  static const results = '/results';
  static const restore = '/restore';
  static const sessions = '/sessions';
  static const guide = '/guide';
  static const settings = '/settings';
  static const rawaRontek = '/rawa-rontek';
  static const leburSaketi = '/lebur-saketi';
}

GoRoute _page(String path, Widget Function() build) => GoRoute(
  path: path,
  // Desktop pages change at once, without a slide.
  pageBuilder: (context, state) =>
      NoTransitionPage<void>(key: state.pageKey, child: build()),
);

final routerProvider = Provider<GoRouter>((ref) {
  final router = GoRouter(
    initialLocation: Routes.home,
    observers: [ref.watch(interruptionsProvider)],
    routes: [
      ShellRoute(
        builder: (context, state, child) =>
            AppShell(location: state.uri.path, child: child),
        routes: [
          _page(Routes.home, HomeScreen.new),
          _page(Routes.scan, ScanScreen.new),
          _page(Routes.results, ResultsScreen.new),
          _page(Routes.restore, RestoreScreen.new),
          _page(Routes.sessions, SessionsScreen.new),
          _page(Routes.guide, GuideScreen.new),
          _page(Routes.settings, SettingsScreen.new),
          _page(Routes.rawaRontek, RawaRontekScreen.new),
          _page(Routes.leburSaketi, LeburSaketiScreen.new),
        ],
      ),
    ],
  );
  ref.onDispose(router.dispose);
  return router;
});
