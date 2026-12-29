import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'app.dart';
import 'util/log.dart';

void main() {
  quietUncaughtErrors();
  runApp(const ProviderScope(child: AjianApp()));
}
