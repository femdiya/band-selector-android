import 'dart:async';
import 'dart:io';

import 'package:band_selector/models/band_models.dart';
import 'package:band_selector/services/daemon_client.dart';
import 'package:band_selector/services/log_store.dart';
import 'package:band_selector/services/stock_snapshot_store.dart';
import 'package:band_selector/state/band_controller.dart';
import 'package:flutter_test/flutter_test.dart';

class FakeBandBackend implements BandBackendClient {
  FakeBandBackend({this.nrSplit = false});

  final bool nrSplit;
  final _events = StreamController<Map<dynamic, dynamic>>.broadcast();
  int setCalls = 0;
  int resetCalls = 0;

  Map<String, List<String>> enabled = {
    'lte': ['b1', 'b3', 'b7'],
    'umts': ['b1', 'b8'],
  };

  late final Map<String, List<String>> supported = {
    if (nrSplit) 'nr_nsa': ['n78'],
    'lte': ['b1', 'b3', 'b7'],
    'umts': ['b1', 'b8'],
  };

  @override
  Stream<Map<dynamic, dynamic>> get logEvents => _events.stream;

  @override
  Future<Map<String, dynamic>> rootStatus() async => {
    'granted': true,
    'manager': 'Magisk',
    'selinux': 'u:r:su:s0',
  };

  @override
  Future<void> start({String? mockProfile}) async {}

  @override
  Future<void> stop() async {}

  @override
  Future<ProbeInfo> probe() async => ProbeInfo(
    backend: nrSplit ? 'qualcomm_qmi' : 'mediatek_at',
    socFamily: nrSplit ? 'Qualcomm Snapdragon' : 'MediaTek Dimensity',
    tier: 1,
    transport: 'fake',
    persistence: nrSplit
        ? PersistenceKind.volatileDefault
        : PersistenceKind.nvramPersistent,
    nrSplitSupported: nrSplit,
    readOnlyBackend: false,
    selinuxContext: 'u:r:su:s0',
  );

  @override
  Future<BandsSnapshot> getBands(int slot) async {
    return BandsSnapshot(
      backend: nrSplit ? 'qualcomm_qmi' : 'mediatek_at',
      transport: 'fake',
      persistence: nrSplit
          ? PersistenceKind.volatileDefault
          : PersistenceKind.nvramPersistent,
      slot: slot,
      nrSplitSupported: nrSplit,
      rawRestoreCmd: nrSplit
          ? null
          : 'AT+EPBSEH="0000009A","00000081","00000045","00000001"',
      families: [
        for (final entry in supported.entries)
          RatFamilyState(
            rat: entry.key,
            label: entry.key.toUpperCase(),
            bands: [
              for (final k in entry.value)
                BandEntry(
                  key: k,
                  number: 1,
                  code: k.toUpperCase(),
                  name: k,
                  supported: true,
                  enabled: enabled[entry.key]?.contains(k) ?? false,
                ),
            ],
          ),
      ],
    );
  }

  @override
  Future<BandsSnapshot> setBands({
    required int slot,
    required Map<String, List<String>> selection,
    required bool persistent,
    required bool dryRun,
    required bool stockSnapshotVerified,
  }) async {
    if (dryRun) {
      throw const DaemonException(
        code: 'read_only_mode_blocked',
        message: 'Dry-run active',
        details: {'dry_run_preview_cmd': 'AT+EPBSEH=...'},
      );
    }
    setCalls++;
    enabled = Map.from(selection);
    return getBands(slot);
  }

  @override
  Future<BandsSnapshot> resetStock({
    required int slot,
    required Map<String, List<String>> snapshot,
    required bool persistent,
    required bool dryRun,
  }) async {
    resetCalls++;
    enabled = Map.from(snapshot);
    return getBands(slot);
  }

  @override
  Future<List<LiveChannelBand>> liveRf(int slot) async => const [
    LiveChannelBand(rat: 'lte', bandKey: 'b3', code: 'B3', role: 'primary'),
  ];

  @override
  Future<Map<String, dynamic>> diagnostics() async => const {};

  @override
  Future<List<SimSlotInfo>> getSimSlots() async => const [];

  @override
  Future<void> launchServiceMode(String component) async {}

  @override
  Future<Map<String, dynamic>> probeOemMtkService(int slot) async => const {};

  void dispose() => _events.close();
}

void main() {
  test('enforces Read-Only default, guards, stock snapshot, and Reset to Stock', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_test_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();
    final backend = FakeBandBackend(nrSplit: false);
    addTearDown(backend.dispose);

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    await ctrl.initialize();

    expect(ctrl.readOnlyMode, isTrue);
    expect(ctrl.stockSnapshot?.rawRestoreCmd, contains('AT+EPBSEH='));
    expect(
      logs.entriesFor(LogViewMode.info).any((e) => e.message.contains('AT+EPBSEH=')),
      isTrue,
    );

    // Zero-band guard
    ctrl.deselectAllForFamily('lte');
    ctrl.deselectAllForFamily('umts');
    expect(ctrl.validationError, isNotNull);
    expect(ctrl.removesServingBand, isTrue);

    // Re-enable LTE B1 only (still removes serving B3)
    ctrl.toggleBand('lte', 'b1', true);
    expect(ctrl.validationError, isNull);
    expect(ctrl.removesServingBand, isTrue);

    // Dry-run blocks actual backend write
    expect(await ctrl.applyChanges(), isFalse);
    expect(backend.setCalls, 0);

    // Unlock writes -> applies cleanly -> Reset to Stock restores original bands
    ctrl.setReadOnlyMode(false);
    expect(await ctrl.applyChanges(), isTrue);
    expect(backend.setCalls, 1);
    expect(ctrl.isBandEnabled('lte', 'b3'), isFalse);

    expect(await ctrl.resetToStock(), isTrue);
    expect(backend.resetCalls, 1);
    expect(ctrl.isBandEnabled('lte', 'b3'), isTrue);
    expect(ctrl.isBandEnabled('lte', 'b7'), isTrue);
  });

  test('blocks NR NSA when LTE anchor is empty', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_nsa_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();
    final backend = FakeBandBackend(nrSplit: true);
    backend.enabled = {'lte': ['b3'], 'nr_nsa': ['n78']};
    addTearDown(backend.dispose);

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    await ctrl.initialize();

    ctrl.deselectAllForFamily('lte');
    expect(ctrl.validationError, contains('LTE anchor'));
  });
}
