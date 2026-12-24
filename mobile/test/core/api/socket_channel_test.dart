import 'package:fl_clash/core/api/channels/socket_channel.dart';
import 'package:flutter_test/flutter_test.dart';

import '../desktop/fakes.dart';

void main() {
  test(
    'a connection the transport took counts before its events arrive',
    () async {
      final transport = FakeDesktopCoreTransport();
      final channel = SocketFrameChannel(transport);
      addTearDown(channel.close);

      transport.connect(pid: 1, generation: 1);
      expect(channel.generation, 1);
      await pumpEventQueue();

      transport.disconnect(1);
      transport.connect(pid: 1, generation: 2);
      expect(channel.generation, 2);
    },
  );
}
