import 'dart:isolate';
import 'dart:typed_data';

import 'package:fl_clash/core/api/channels/ffi_channel.dart';

/// A Core that opens every session as [session]; 0 refuses it.
class FakeConcordLibrary implements ConcordLibrary {
  final int session;
  final bool refuseSend;

  const FakeConcordLibrary({this.session = 1, this.refuseSend = false});

  @override
  bool initialize() => true;

  @override
  int open(SendPort port) => session;

  @override
  bool send(int session, Uint8List frame) => !refuseSend && session != 0;

  @override
  void close(int session) {}

  @override
  int get vmPostCObjectAddress => 0;

  @override
  bool vmAcceptsNativePost(SendPort port) => true;
}
