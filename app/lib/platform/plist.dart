/// A reader for Apple's XML property lists, as `diskutil -plist` prints
/// them. It knows dictionaries, arrays, strings, numbers and booleans;
/// dates and data come out as their text.
library;

/// The value of the list: a `Map<String, Object?>`, a `List<Object?>`, a
/// `String`, an `int`, a `double` or a `bool`. Throws [FormatException]
/// when [xml] is not a property list.
Object? parsePlist(String xml) {
  final start = xml.indexOf('<plist');
  if (start < 0) throw const FormatException('not a property list');
  final reader = _Reader(xml, xml.indexOf('>', start) + 1);
  final value = reader.value(0);
  return value;
}

final _tag = RegExp(r'<(/?)([A-Za-z]+)\s*(/?)>');

class _Reader {
  _Reader(this.text, this.at);

  final String text;
  int at;

  /// Deeper nesting than any real list has is refused, not followed.
  static const _maxDepth = 64;

  RegExpMatch _next() {
    final match = _tag.matchAsPrefix(text, _skipSpace()) as RegExpMatch?;
    if (match == null) throw FormatException('a tag was expected', text, at);
    at = match.end;
    return match;
  }

  int _skipSpace() {
    while (at < text.length && text.codeUnitAt(at) <= 0x20) {
      at++;
    }
    return at;
  }

  /// The text up to the closing tag of [name].
  String _text(String name) {
    final end = text.indexOf('</$name>', at);
    if (end < 0) throw FormatException('<$name> is not closed', text, at);
    final raw = text.substring(at, end);
    at = end + name.length + 3;
    return raw
        .replaceAll('&lt;', '<')
        .replaceAll('&gt;', '>')
        .replaceAll('&quot;', '"')
        .replaceAll('&apos;', "'")
        .replaceAll('&amp;', '&');
  }

  Object? value(int depth, [RegExpMatch? opened]) {
    if (depth > _maxDepth) throw const FormatException('nested too deep');
    final tag = opened ?? _next();
    if (tag[1] == '/') throw FormatException('unexpected end', text, at);
    final name = tag[2]!;
    final empty = tag[3] == '/';
    switch (name) {
      case 'true':
        return true;
      case 'false':
        return false;
      case 'dict':
        final dict = <String, Object?>{};
        if (empty) return dict;
        while (true) {
          final next = _next();
          if (next[1] == '/' && next[2] == 'dict') return dict;
          if (next[2] != 'key' || next[1] == '/') {
            throw FormatException('a key was expected', text, at);
          }
          final key = next[3] == '/' ? '' : _text('key');
          dict[key] = value(depth + 1);
        }
      case 'array':
        final list = <Object?>[];
        if (empty) return list;
        while (true) {
          final next = _next();
          if (next[1] == '/' && next[2] == 'array') return list;
          list.add(value(depth + 1, next));
        }
      case 'integer':
        return empty ? 0 : int.tryParse(_text(name).trim()) ?? 0;
      case 'real':
        return empty ? 0.0 : double.tryParse(_text(name).trim()) ?? 0.0;
      default:
        // string, date, data and anything newer: kept as text.
        return empty ? '' : _text(name);
    }
  }
}
