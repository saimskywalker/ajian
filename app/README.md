# Ajian app

The desktop interface of Ajian, in Flutter, for macOS, Windows and Linux.

The interface talks to the recovery engine through one interface,
`lib/engine/engine.dart`. For the demo and the tests, `MockEngine`
answers with made-up disks, so every screen can be built and tried.

    flutter pub get
    flutter run -d macos        # or -d windows, -d linux
    flutter analyze
    flutter test

Visible text lives in `lib/l10n/app_id.arb` (Indonesian, the template) and
`lib/l10n/app_en.arb`. The fonts in `assets/fonts/` are bundled under the
SIL Open Font License; the license texts are next to them.
