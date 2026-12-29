import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// Tells the countdown before an erase, at once, when the person may no longer
/// see it: a dialog opens on top of the page, or something asks the app to
/// close.
///
/// go_router also reports the page changes inside the shell here. They may end
/// the countdown too: it belongs to the page that is left.
class Interruptions extends NavigatorObserver with ChangeNotifier {
  @override
  void didPush(Route<dynamic> route, Route<dynamic>? previousRoute) {
    // The first route is the app itself.
    if (previousRoute != null) notifyListeners();
  }

  void exitRequested() => notifyListeners();
}

/// Watches the outermost navigator, where every dialog opens.
final interruptionsProvider = Provider<Interruptions>((ref) {
  final interruptions = Interruptions();
  ref.onDispose(interruptions.dispose);
  return interruptions;
});
