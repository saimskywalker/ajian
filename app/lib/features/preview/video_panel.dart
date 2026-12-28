import 'package:flutter/material.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/hatch.dart';

/// Plays a video, or stops it.
class VideoPanel extends StatelessWidget {
  const VideoPanel({
    super.key,
    required this.playing,
    required this.onPlay,
    required this.onStop,
  });

  final bool playing;
  final VoidCallback onPlay;
  final VoidCallback onStop;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Align(
      alignment: Alignment.centerRight,
      child: playing
          ? _SmallButton(text: l.stopPlaying, onPressed: onStop)
          : _SmallButton(text: l.playVideo, dark: true, onPressed: onPlay),
    );
  }
}

class _SmallButton extends StatelessWidget {
  const _SmallButton({
    required this.text,
    required this.onPressed,
    this.dark = false,
  });

  final String text;
  final VoidCallback onPressed;
  final bool dark;

  @override
  Widget build(BuildContext context) {
    const size = Size(44, 40);
    final shape = RoundedRectangleBorder(
      borderRadius: BorderRadius.circular(10),
    );
    const style = TextStyle(
      fontFamily: AjianFonts.ui,
      fontSize: 13.5,
      fontWeight: FontWeight.w600,
    );
    return dark
        ? FilledButton(
            onPressed: onPressed,
            style: FilledButton.styleFrom(
              backgroundColor: AjianColors.ink,
              minimumSize: size,
              padding: const EdgeInsets.symmetric(horizontal: 14),
              shape: shape,
              textStyle: style,
            ),
            child: Text(text),
          )
        : OutlinedButton(
            onPressed: onPressed,
            style: OutlinedButton.styleFrom(
              minimumSize: size,
              padding: const EdgeInsets.symmetric(horizontal: 14),
              side: const BorderSide(color: AjianColors.lineStrong),
              shape: shape,
              textStyle: style,
            ),
            child: Text(text),
          );
  }
}

/// The timeline of a video with the part that plays marked in green.
class PlayableTrack extends StatelessWidget {
  const PlayableTrack({super.key, required this.item});

  final FoundItem item;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final fmt = context.fmt;
    final total = item.duration;
    final playable = item.playable;
    final share = total == null || playable == null || total == Duration.zero
        ? 0.0
        : playable.inMilliseconds / total.inMilliseconds;
    final String left, right;
    if (playable == null) {
      left = l.trackNotYet;
      right = total == null || item.health == Health.damaged
          ? l.trackUnknownDuration
          : fmt.clock(total);
    } else {
      left = item.health == Health.intact
          ? l.trackFull
          : l.trackPartial(fmt.clock(playable));
      right = fmt.clock(total ?? playable);
    }
    return Column(
      children: [
        ClipRRect(
          borderRadius: BorderRadius.circular(5),
          child: SizedBox(
            height: 10,
            child: Stack(
              fit: StackFit.expand,
              children: [
                const Hatch(
                  a: AjianColors.line,
                  b: AjianColors.sidebar,
                  stripe: 6,
                ),
                FractionallySizedBox(
                  alignment: Alignment.centerLeft,
                  widthFactor: share.clamp(0.0, 1.0),
                  child: const ColoredBox(color: AjianColors.primary),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 6),
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            Text(left, style: AjianText.small),
            Text(right, style: AjianText.small),
          ],
        ),
      ],
    );
  }
}
