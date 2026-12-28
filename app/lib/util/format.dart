import 'package:flutter/widgets.dart';
import 'package:intl/intl.dart';

import '../l10n/gen/app_localizations.dart';

/// Numbers, sizes and dates written the way the language writes them:
/// 1.240 file and 8 Des 2026 in Indonesian, 1,240 files and 8 Dec 2026 in
/// English.
class Fmt {
  Fmt(Locale locale) : _tag = locale.languageCode;

  final String _tag;

  String count(int value) => NumberFormat.decimalPattern(_tag).format(value);

  /// A size in decimal units, as drive makers count them.
  String bytes(int value) {
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    var amount = value.toDouble();
    var unit = 0;
    while (amount >= 1000 && unit < units.length - 1) {
      amount /= 1000;
      unit++;
    }
    // 64 GB and 780 MB, but 24,1 MB and 0,8 GB.
    final whole = (amount * 10).round() % 10 == 0;
    final digits = unit < 2 || amount >= 100 || whole ? 0 : 1;
    final number = NumberFormat.decimalPatternDigits(
      locale: _tag,
      decimalDigits: digits,
    ).format(amount);
    return '$number ${units[unit]}';
  }

  String date(DateTime value) => DateFormat('d MMM y', _tag).format(value);

  String dayMonth(DateTime value) => DateFormat('d MMM', _tag).format(value);

  String dateTime(DateTime value) =>
      '${date(value)}, ${DateFormat.Hm(_tag).format(value)}';

  /// A length of video: 4:18, or 1:02:07.
  String clock(Duration value) {
    final seconds = (value.inSeconds % 60).toString().padLeft(2, '0');
    if (value.inHours == 0) return '${value.inMinutes}:$seconds';
    final minutes = (value.inMinutes % 60).toString().padLeft(2, '0');
    return '${value.inHours}:$minutes:$seconds';
  }

  /// A waiting time in words short enough for a status line.
  String span(Duration value) {
    final id = _tag == 'id';
    if (value.inSeconds < 60) {
      final s = value.inSeconds < 1 ? 1 : value.inSeconds;
      return id ? '$s detik' : '$s s';
    }
    if (value.inMinutes < 60) {
      return id ? '${value.inMinutes} menit' : '${value.inMinutes} min';
    }
    final minutes = value.inMinutes % 60;
    return id
        ? '${value.inHours} jam $minutes menit'
        : '${value.inHours} h $minutes min';
  }
}

extension AjianContext on BuildContext {
  AppLocalizations get l10n => AppLocalizations.of(this);
  Fmt get fmt => Fmt(Localizations.localeOf(this));
}
