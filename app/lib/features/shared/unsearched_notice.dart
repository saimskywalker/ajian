import 'package:flutter/material.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';

/// Says that a part of the drive was not searched, and how to do that.
class UnsearchedNotice extends StatelessWidget {
  const UnsearchedNotice({super.key, required this.bytes});

  final int bytes;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Semantics(
      liveRegion: true,
      child: Text(
        // The names of the controls come from the controls themselves.
        l.scanUnsearched(context.fmt.bytes(bytes), l.navNewScan, l.deepScan),
        style: const TextStyle(
          fontSize: 14,
          height: 1.45,
          color: AjianColors.warning,
        ),
      ),
    );
  }
}
