import 'dart:io';

import 'package:band_selector/models/band_models.dart';
import 'package:band_selector/services/log_store.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('silently captures DEBUG while defaulting view to INFO and rotates + exports', () async {
    final tmp = Directory.systemTemp.createTempSync('band_log_test_');
    addTearDown(() => tmp.deleteSync(recursive: true));

    final store = LogStore(
      maxFileBytes: 420,
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await store.init();

    store.debug('bandd.mtk', 'TX AT+EPBSEH=? imei=490154203237518');
    store.info('controller', 'Loaded bands for slot 0');
    store.debug('bandd.mtk', 'RX +EPBSEH: "0000009A","00000093","00000005","00000001"');

    final infoOnly = store.entriesFor(LogViewMode.info);
    expect(infoOnly.any((e) => e.level == LogLevel.debug), isFalse);
    expect(infoOnly.any((e) => e.message.contains('Loaded bands')), isTrue);

    final withDebug = store.entriesFor(LogViewMode.debug);
    expect(withDebug.any((e) => e.message.contains('TX AT+EPBSEH=?')), isTrue);
    expect(withDebug.any((e) => e.message.contains('490154203237518')), isFalse);
    expect(withDebug.any((e) => e.message.contains('[REDACTED_IMEI]')), isTrue);

    // Trigger 1 rotation across >420 bytes so prev keeps initial DEBUG & current keeps newest
    for (var i = 0; i < 4; i++) {
      store.debug('perf', 'Rotation padding message #$i payload');
    }
    await store.flush();

    final prevFile = File('${tmp.path}/logs/band_selector_prev.log');
    final curFile = File('${tmp.path}/logs/band_selector_current.log');
    expect(prevFile.existsSync(), isTrue);
    expect(curFile.existsSync(), isTrue);

    final exported = await store.buildExportFile('Model: Xiaomi 14T Pro\nimei=490154203237518');
    expect(exported.existsSync(), isTrue);
    final body = await exported.readAsString();
    expect(body, contains('=== Band Selector DEBUG Log Export ==='));
    expect(body, contains('TX AT+EPBSEH=?'));
    expect(body, contains('Loaded bands for slot 0'));
    expect(body, isNot(contains('490154203237518')));
  });
}
