import 'package:flutter/material.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';

/// Says how much of the source could not be read, and what to do about it.
class UnreadableNotice extends StatelessWidget {
  const UnreadableNotice({super.key, required this.bytes});

  final int bytes;

  @override
  Widget build(BuildContext context) => Text(
    context.l10n.scanUnreadable(context.fmt.bytes(bytes)),
    style: AjianText.muted.copyWith(height: 1.45),
  );
}
