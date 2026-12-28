import 'package:flutter/material.dart';

import 'tokens.dart';

/// The light theme. A dark theme with the same tokens follows later.
ThemeData buildAjianTheme() {
  const scheme = ColorScheme.light(
    primary: AjianColors.primary,
    onPrimary: AjianColors.white,
    secondary: AjianColors.primary,
    surface: AjianColors.ground,
    onSurface: AjianColors.ink,
    outline: AjianColors.line,
    error: AjianColors.warning,
  );
  final base = ThemeData(
    useMaterial3: true,
    colorScheme: scheme,
    fontFamily: AjianFonts.ui,
    scaffoldBackgroundColor: AjianColors.ground,
    splashFactory: NoSplash.splashFactory,
    visualDensity: VisualDensity.standard,
  );
  final control = RoundedRectangleBorder(
    borderRadius: BorderRadius.circular(12),
  );
  // A visible ring for keyboard focus on every button.
  final focusRing = WidgetStateProperty.resolveWith<BorderSide?>(
    (states) => states.contains(WidgetState.focused)
        ? const BorderSide(color: AjianColors.ink, width: 2)
        : null,
  );
  return base.copyWith(
    textTheme: base.textTheme
        .apply(
          fontFamily: AjianFonts.ui,
          bodyColor: AjianColors.ink,
          displayColor: AjianColors.ink,
        )
        .copyWith(
          bodyMedium: base.textTheme.bodyMedium?.copyWith(
            fontFamily: AjianFonts.ui,
            fontSize: 14,
            height: 1.4,
            letterSpacing: 0,
            color: AjianColors.ink,
          ),
          bodyLarge: base.textTheme.bodyLarge?.copyWith(
            fontFamily: AjianFonts.ui,
            fontSize: 15,
            height: 1.4,
            letterSpacing: 0,
            color: AjianColors.ink,
          ),
        ),
    focusColor: AjianColors.navHover,
    hoverColor: AjianColors.navHover,
    dividerTheme: const DividerThemeData(
      color: AjianColors.line,
      thickness: 1,
      space: 1,
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: ButtonStyle(
        minimumSize: const WidgetStatePropertyAll(Size(44, 44)),
        padding: const WidgetStatePropertyAll(
          EdgeInsets.symmetric(horizontal: 20),
        ),
        shape: WidgetStatePropertyAll(control),
        side: focusRing,
        textStyle: const WidgetStatePropertyAll(
          TextStyle(
            fontFamily: AjianFonts.ui,
            fontWeight: FontWeight.w600,
            fontSize: 15,
          ),
        ),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: ButtonStyle(
        minimumSize: const WidgetStatePropertyAll(Size(44, 44)),
        padding: const WidgetStatePropertyAll(
          EdgeInsets.symmetric(horizontal: 16),
        ),
        foregroundColor: WidgetStateProperty.resolveWith(
          (states) => states.contains(WidgetState.disabled)
              ? AjianColors.muted
              : AjianColors.ink,
        ),
        backgroundColor: WidgetStateProperty.resolveWith(
          (states) => states.contains(WidgetState.disabled)
              ? AjianColors.sidebar
              : AjianColors.white,
        ),
        shape: WidgetStatePropertyAll(control),
        side: WidgetStateProperty.resolveWith(
          (states) => states.contains(WidgetState.focused)
              ? const BorderSide(color: AjianColors.ink, width: 2)
              : const BorderSide(color: AjianColors.line),
        ),
        textStyle: const WidgetStatePropertyAll(
          TextStyle(fontFamily: AjianFonts.ui, fontSize: 14),
        ),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: ButtonStyle(
        foregroundColor: const WidgetStatePropertyAll(AjianColors.primary),
        shape: WidgetStatePropertyAll(control),
        side: focusRing,
        textStyle: const WidgetStatePropertyAll(
          TextStyle(
            fontFamily: AjianFonts.ui,
            fontWeight: FontWeight.w600,
            fontSize: 13.5,
          ),
        ),
      ),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: ButtonStyle(
        minimumSize: const WidgetStatePropertyAll(Size(44, 44)),
        foregroundColor: const WidgetStatePropertyAll(AjianColors.soft),
        shape: WidgetStatePropertyAll(control),
        side: focusRing,
      ),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: AjianColors.white,
      isDense: true,
      contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 14),
      hintStyle: const TextStyle(color: AjianColors.muted, fontSize: 14),
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(12),
        borderSide: const BorderSide(color: AjianColors.line),
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(12),
        borderSide: const BorderSide(color: AjianColors.line),
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(12),
        borderSide: const BorderSide(color: AjianColors.primary, width: 2),
      ),
    ),
    checkboxTheme: CheckboxThemeData(
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(4)),
      side: const BorderSide(color: AjianColors.lineStrong, width: 1.5),
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: AjianColors.white,
      surfaceTintColor: Colors.transparent,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(22)),
    ),
    popupMenuTheme: PopupMenuThemeData(
      color: AjianColors.white,
      surfaceTintColor: Colors.transparent,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: const BorderSide(color: AjianColors.line),
      ),
      textStyle: const TextStyle(
        fontFamily: AjianFonts.ui,
        fontSize: 14,
        color: AjianColors.ink,
      ),
    ),
    progressIndicatorTheme: const ProgressIndicatorThemeData(
      color: AjianColors.primary,
      linearTrackColor: AjianColors.line,
    ),
    tooltipTheme: TooltipThemeData(
      decoration: BoxDecoration(
        color: AjianColors.ink,
        borderRadius: BorderRadius.circular(8),
      ),
      textStyle: const TextStyle(
        fontFamily: AjianFonts.ui,
        fontSize: 12.5,
        color: AjianColors.white,
      ),
      waitDuration: const Duration(milliseconds: 500),
    ),
  );
}
