import 'package:flutter/widgets.dart';

/// The colours of docs/DESIGN.md, section 2.
abstract final class AjianColors {
  static const ground = Color(0xFFFAF8F3);
  static const sidebar = Color(0xFFF3EFE6);
  static const line = Color(0xFFE4DED2);
  static const lineStrong = Color(0xFFB9AE9A);
  static const ink = Color(0xFF1F1D1A);
  static const muted = Color(0xFF6B6459);
  static const soft = Color(0xFF4F483E);
  static const primary = Color(0xFF2F6B4F);
  static const primaryDark = Color(0xFF1F4A36);
  static const primaryTint = Color(0xFFF1F6F3);
  static const selected = Color(0xFFE9F1EC);
  static const navActive = Color(0xFFE6DFD1);
  static const navHover = Color(0xFFECE6DA);
  static const panel = Color(0xFFF6F3EC);
  static const white = Color(0xFFFFFFFF);
  static const warning = Color(0xFF9A4A1F);
  static const iconGround = Color(0xFF2A5240);

  static const intactBg = Color(0xFFE3F0E8);
  static const intactFg = Color(0xFF1F5A3E);
  static const partialBg = Color(0xFFFBF0D9);
  static const partialFg = Color(0xFF7A5208);
  static const repairBg = Color(0xFFE3ECF7);
  static const repairFg = Color(0xFF1F4C80);
  static const brokenBg = Color(0xFFEEEAE4);
  static const brokenFg = Color(0xFF5E574D);
}

abstract final class AjianFonts {
  static const ui = 'Plus Jakarta Sans';
  static const serif = 'Newsreader';
  static const mono = 'JetBrains Mono';
}

/// Text styles that the Material text theme has no slot for.
abstract final class AjianText {
  static const greeting = TextStyle(
    fontFamily: AjianFonts.serif,
    fontWeight: FontWeight.w500,
    fontSize: 44,
    height: 1.15,
    letterSpacing: -0.66,
    color: AjianColors.ink,
  );
  static const pageTitle = TextStyle(
    fontFamily: AjianFonts.serif,
    fontWeight: FontWeight.w500,
    fontSize: 32,
    height: 1.2,
    letterSpacing: -0.32,
    color: AjianColors.ink,
  );
  static const dialogTitle = TextStyle(
    fontFamily: AjianFonts.serif,
    fontWeight: FontWeight.w600,
    fontSize: 24,
    height: 1.2,
    color: AjianColors.ink,
  );
  static const mono = TextStyle(
    fontFamily: AjianFonts.mono,
    fontSize: 12,
    height: 1.6,
    color: AjianColors.ink,
  );
  static const muted = TextStyle(fontSize: 13.5, color: AjianColors.muted);
  static const small = TextStyle(fontSize: 12.5, color: AjianColors.muted);
  static const label = TextStyle(
    fontSize: 13,
    fontWeight: FontWeight.w600,
    color: AjianColors.ink,
  );
}
