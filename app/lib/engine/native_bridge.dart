import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

/// The engine said no, or could not do what was asked.
class EngineFailure implements Exception {
  const EngineFailure(this.message);

  final String message;

  @override
  String toString() => 'EngineFailure: $message';
}

typedef _RequestC = Pointer<Uint8> Function(
  Pointer<Uint8>,
  Size,
  Pointer<Size>,
);
typedef _Request = Pointer<Uint8> Function(Pointer<Uint8>, int, Pointer<Size>);
typedef _FreeC = Void Function(Pointer<Uint8>, Size);
typedef _Free = void Function(Pointer<Uint8>, int);

/// The Rust engine (`engine/ajian-ffi`), loaded as a dynamic library.
///
/// A request goes in as JSON and the answer comes back as JSON; see the
/// Rust crate for the requests. [call] and [preview] run on another
/// isolate, so a slow disk never holds up a frame. [callSync] is for the
/// requests that only read a job's state.
class NativeBridge {
  NativeBridge._(this.path, DynamicLibrary library)
    : _call = library.lookupFunction<_RequestC, _Request>('ajian_call'),
      _preview = library.lookupFunction<_RequestC, _Request>('ajian_preview'),
      _free = library.lookupFunction<_FreeC, _Free>('ajian_free');

  /// Where the library was loaded from.
  final String path;
  final _Request _call;
  final _Request _preview;
  final _Free _free;

  /// One bridge per library and isolate.
  static final Map<String, NativeBridge> _opened = {};

  /// The environment variable that names the library, for tests and
  /// development outside the app bundle.
  static const pathVariable = 'AJIAN_FFI_LIB';

  /// Where the build puts the library.
  static String bundledPath() {
    final separator = Platform.pathSeparator;
    final executable = Platform.resolvedExecutable;
    final folder = executable.substring(0, executable.lastIndexOf(separator));
    if (Platform.isMacOS) return '$folder/../Frameworks/libajian_ffi.dylib';
    if (Platform.isWindows) return '$folder\\ajian_ffi.dll';
    return '$folder/lib/libajian_ffi.so';
  }

  /// Loads the library at [path].
  static NativeBridge open(String path) => _opened.putIfAbsent(
    path,
    () => NativeBridge._(path, DynamicLibrary.open(path)),
  );

  /// Loads the library, or returns `null` when it is not there: in widget
  /// tests, and on platforms the engine is not built for yet.
  static NativeBridge? tryOpen() {
    final path = Platform.environment[pathVariable] ?? bundledPath();
    try {
      return open(path);
    } on ArgumentError {
      return null;
    }
  }

  /// Sends [request] on this isolate and returns what the engine answers.
  /// Throws [EngineFailure] when the engine answers with an error.
  Object? callSync(Map<String, Object?> request) =>
      _decode(_send(_call, jsonEncode(request)));

  /// Sends [request] on another isolate.
  Future<Object?> call(Map<String, Object?> request) =>
      _callOn(path, jsonEncode(request));

  /// The bytes of a found picture, or `null` when there is none to show.
  Future<Uint8List?> preview(Map<String, Object?> request) =>
      _previewOn(path, jsonEncode(request));

  // Static, so that the closures sent to the other isolate hold two
  // strings and nothing of this object. The other isolate opens the
  // library again, which gives it the same loaded library.
  static Future<Object?> _callOn(String library, String request) =>
      Isolate.run(() {
        final bridge = open(library);
        return bridge._decode(bridge._send(bridge._call, request));
      });

  static Future<Uint8List?> _previewOn(String library, String request) =>
      Isolate.run(() {
        final bridge = open(library);
        return bridge._send(bridge._preview, request);
      });

  Object? _decode(Uint8List? answer) {
    if (answer == null) throw const EngineFailure('no answer');
    final decoded = jsonDecode(utf8.decode(answer));
    if (decoded is Map<String, Object?>) {
      if (decoded.containsKey('ok')) return decoded['ok'];
      final error = decoded['error'];
      if (error is String) throw EngineFailure(error);
    }
    throw const EngineFailure('the answer cannot be read');
  }

  /// Calls [function] with [request] and copies what it returns. The
  /// engine's buffer is given back before this returns.
  Uint8List? _send(_Request function, String request) {
    final bytes = utf8.encode(request);
    final input = malloc<Uint8>(bytes.isEmpty ? 1 : bytes.length);
    final length = malloc<Size>();
    try {
      input.asTypedList(bytes.length).setAll(0, bytes);
      final output = function(input, bytes.length, length);
      if (output == nullptr) return null;
      try {
        return Uint8List.fromList(output.asTypedList(length.value));
      } finally {
        _free(output, length.value);
      }
    } finally {
      malloc
        ..free(input)
        ..free(length);
    }
  }
}
