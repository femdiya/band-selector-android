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

  test('loads persisted prev + current logs on init without duplicating disk lines and supports clear()', () async {
    final tmp = Directory.systemTemp.createTempSync('band_log_persist_');
    addTearDown(() => tmp.deleteSync(recursive: true));

    final store1 = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await store1.init();
    store1.info('env', 'Device & OS', {
      'device': 'Xiaomi 14T Pro (rothko)',
      'rom': 'HyperOS "2.0" test=1',
    });
    store1.debug('bandd.mtk', 'AT probe ok', {'channel': '/dev/socket/rild-atci'});
    await store1.flush();

    final curFile = File('${tmp.path}/logs/band_selector_current.log');
    final prevFile = File('${tmp.path}/logs/band_selector_prev.log');
    final linesBeforeReinit = (await curFile.readAsLines()).length;

    // Seed prev log with an older session entry.
    await prevFile.writeAsString(
      '2026-12-17T10:00:00.000Z [INFO] [env] Earlier session | android=15 imei=490154203237518\n',
    );

    final store2 = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await store2.init();
    await store2.flush();

    // Only the new session marker should be appended on disk (no re-append of loaded lines).
    final linesAfterReinit = (await curFile.readAsLines()).length;
    expect(linesAfterReinit, linesBeforeReinit + 1);

    final infoEntries = store2.entriesFor(LogViewMode.info);
    expect(infoEntries.any((e) => e.message == 'Earlier session'), isTrue);
    final earlier = infoEntries.firstWhere((e) => e.message == 'Earlier session');
    expect(earlier.fields['imei'], '[REDACTED_IMEI]');
    final devEntry = infoEntries.firstWhere((e) => e.message == 'Device & OS');
    expect(devEntry.fields['device'], 'Xiaomi 14T Pro (rothko)');
    expect(devEntry.fields['rom'], 'HyperOS "2.0" test=1');

    final debugEntries = store2.entriesFor(LogViewMode.debug);
    expect(debugEntries.any((e) => e.message == 'AT probe ok'), isTrue);
    expect(infoEntries.any((e) => e.message == 'AT probe ok'), isFalse);

    // Clear removes both in-memory entries and persisted files.
    await store2.clear();
    expect(store2.totalCount, 0);
    expect(curFile.existsSync(), isFalse);
    expect(prevFile.existsSync(), isFalse);

    final store3 = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await store3.init();
    expect(store3.entriesFor(LogViewMode.debug).any((e) => e.message == 'Earlier session'), isFalse);
    expect(store3.entriesFor(LogViewMode.debug).any((e) => e.message == 'AT probe ok'), isFalse);

    final exported = await store3.buildExportFile('Header');
    final exportedBody = await exported.readAsString();
    expect(exportedBody, isNot(contains('Earlier session')));
    expect(exportedBody, isNot(contains('AT probe ok')));
  });

  test('caps persisted load to newest maxInMemoryEntries', () async {
    final tmp = Directory.systemTemp.createTempSync('band_log_cap_');
    addTearDown(() => tmp.deleteSync(recursive: true));
    final logsDir = Directory('${tmp.path}/logs')..createSync(recursive: true);
    final curFile = File('${logsDir.path}/band_selector_current.log');
    final lines = List.generate(
      10,
      (i) => '2026-12-17T10:00:0$i.000Z [INFO] [test] Entry #$i\n',
    ).join();
    await curFile.writeAsString(lines);

    final store = LogStore(
      maxInMemoryEntries: 4,
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await store.init();
    // 4 slots total, last slot taken by 'New app session started'
    final msgs = store.entriesFor(LogViewMode.info).map((e) => e.message).toList();
    expect(msgs.length, 4);
    expect(msgs, contains('Entry #7'));
    expect(msgs, contains('Entry #8'));
    expect(msgs, contains('Entry #9'));
    expect(msgs, contains('New app session started'));
    expect(msgs, isNot(contains('Entry #0')));
  });
}
