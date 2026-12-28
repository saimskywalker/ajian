import 'package:flutter/material.dart';

import '../../theme/tokens.dart';
import '../../widgets/controls.dart';

/// One row of the sidebar. Folded, it shows only its icon and keeps its
/// label for the tooltip and the screen reader.
class NavItem extends StatelessWidget {
  const NavItem({
    super.key,
    required this.label,
    required this.onTap,
    this.icon,
    this.leading,
    this.subtitle,
    this.trailing,
    this.tag,
    this.active = false,
    this.collapsed = false,
    this.minHeight = 44,
  });

  final String label;
  final VoidCallback onTap;
  final IconData? icon;
  final Widget? leading;
  final String? subtitle;
  final String? trailing;
  final String? tag;
  final bool active;
  final bool collapsed;
  final double minHeight;

  @override
  Widget build(BuildContext context) {
    final mark = SizedBox(
      width: 24,
      child: Center(
        child: leading ?? Icon(icon, size: 20, color: AjianColors.ink),
      ),
    );
    final row = collapsed
        ? Center(child: mark)
        : Row(
            children: [
              mark,
              const SizedBox(width: 12),
              Expanded(child: _texts()),
              if (trailing != null) Text(trailing!, style: AjianText.small),
            ],
          );
    final item = Padding(
      padding: const EdgeInsets.symmetric(vertical: 1),
      child: Material(
        color: active ? AjianColors.navActive : Colors.transparent,
        borderRadius: BorderRadius.circular(12),
        child: InkWell(
          onTap: onTap,
          borderRadius: BorderRadius.circular(12),
          hoverColor: AjianColors.navHover,
          focusColor: AjianColors.navHover,
          child: Container(
            constraints: BoxConstraints(minHeight: minHeight),
            padding: EdgeInsets.symmetric(
              horizontal: collapsed ? 0 : 12,
              vertical: subtitle == null ? 0 : 5,
            ),
            alignment: Alignment.centerLeft,
            child: row,
          ),
        ),
      ),
    );
    return Semantics(
      button: true,
      selected: active,
      label: collapsed ? label : null,
      child: collapsed ? Tooltip(message: label, child: item) : item,
    );
  }

  Widget _texts() {
    final title = Text(
      label,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: TextStyle(
        fontSize: 15,
        height: 1.25,
        fontWeight: active || subtitle != null
            ? FontWeight.w600
            : FontWeight.w400,
      ),
    );
    if (subtitle == null) return title;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          children: [
            Flexible(child: title),
            if (tag != null) ...[const SizedBox(width: 6), Tag(tag!)],
          ],
        ),
        Text(
          subtitle!,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: AjianText.small.copyWith(height: 1.25),
        ),
      ],
    );
  }
}
