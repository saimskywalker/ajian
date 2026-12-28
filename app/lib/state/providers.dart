import 'dart:ui';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../engine/empty_engine.dart';
import '../engine/engine.dart';
import '../engine/mock_engine.dart';
import '../engine/native_bridge.dart';
import '../engine/rust_engine.dart';

/// Whether the app shows made-up drives and sessions, for demonstrations:
/// `--dart-define=AJIAN_DEMO=true`. Widget tests turn it on to run on the
/// mock. Off, nothing on screen is invented.
final demoProvider = Provider<bool>(
  (ref) => const bool.fromEnvironment('AJIAN_DEMO'),
);

/// The engine every screen uses: the real one, or the mock in a demo.
/// Where the engine's library cannot be loaded, an engine that has nothing
/// and says so.
final engineProvider = Provider<Engine>((ref) {
  final Engine engine;
  if (ref.watch(demoProvider)) {
    engine = MockEngine();
  } else {
    final bridge = NativeBridge.tryOpen();
    engine = bridge == null ? const EmptyEngine() : RustEngine(bridge: bridge);
  }
  ref.onDispose(engine.dispose);
  return engine;
});

final sourcesProvider = StreamProvider<List<Source>>(
  (ref) => ref.watch(engineProvider).watchSources(),
);

/// The language of the interface. Indonesian first.
class LocaleController extends Notifier<Locale> {
  @override
  Locale build() => const Locale('id');

  void set(Locale locale) => state = locale;
}

final localeProvider = NotifierProvider<LocaleController, Locale>(
  LocaleController.new,
);
