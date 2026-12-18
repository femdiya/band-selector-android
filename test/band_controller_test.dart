import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:band_selector/models/band_models.dart';
import 'package:band_selector/services/daemon_client.dart';
import 'package:band_selector/services/log_store.dart';
import 'package:band_selector/services/stock_snapshot_store.dart';
import 'package:band_selector/state/band_controller.dart';
import 'package:flutter_test/flutter_test.dart';

class FakeBandBackend implements BandBackendClient {
  FakeBandBackend({
    this.nrSplit = false,
    this.deviceId = 'test-device-origin-1',
    this.rootGranted = true,
  });

  final bool nrSplit;
  final bool rootGranted;
  String? deviceId;
  final _events = StreamController<Map<dynamic, dynamic>>.broadcast();
  int setCalls = 0;
  int resetCalls = 0;
  int requestPhonePermissionCalls = 0;
  int dismissBannerCalls = 0;
  int openSettingsCalls = 0;
  final List<String> callOrder = [];
  PhonePermissionStatus phoneStatus = const PhonePermissionStatus(
    granted: true,
    prompted: true,
  );
  PhonePermissionStatus Function()? onRequestPhonePermission;
  int? lastSetSlot;
  String? lastResetRawRestoreCmd;
  int? lastResetAllowedNetworkTypes;
  int? allowedNetworkTypes;
  List<SimSlotInfo> slots = const [];
  Future<void> Function()? customStart;
  Future<BandsSnapshot> Function(int slot)? customGetBands;
  Future<BandsSnapshot> Function(
    int slot,
    Map<String, List<String>> selection,
  )? customSetBands;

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
  Future<Map<String, dynamic>> environmentInfo() async => {
    'packageName': 'io.github.femdiya.bandselector',
    'versionName': '0.1.0',
    'versionCode': 1,
    'targetSdk': 36,
    'minSdk': 28,
    'installerPackage': 'com.android.shell',
    'processPid': 4242,
    'processUid': 10242,
    'appSelinuxContext': 'u:r:untrusted_app:s0',
    'banddExists': true,
    'banddExecutable': true,
    'banddSizeBytes': 1234567,
    'grantedPermissions': {'READ_PHONE_STATE': phoneStatus.granted},
    'manufacturer': 'Xiaomi',
    'brand': 'Xiaomi',
    'model': '2407FPN8EG',
    'device': 'rothko',
    'product': 'rothko_global',
    'board': 'rothko',
    'hardware': 'mt6989',
    'socManufacturer': 'Mediatek',
    'socModel': 'MT6989',
    'supportedAbis': ['arm64-v8a'],
    'androidRelease': '15',
    'sdkInt': 35,
    'securityPatch': '2026-11-05',
    'incremental': 'OS2.0.1.0.VNNMIXM',
    'buildDisplay': 'AP3A.240905.015.A2',
    'fingerprint': 'Xiaomi/rothko_global/rothko:15/AP3A.240905.015.A2/OS2.0.1.0:user/release-keys',
    'buildType': 'user',
    'buildTags': 'release-keys',
    'radioVersion': 'MOLY.NR16.R1.MP5',
    'props': {
      'ro.mi.os.version.name': 'OS2.0',
      'ro.mi.os.version.incremental': 'OS2.0.1.0.VNNMIXM',
      'ro.board.platform': 'mt6989',
      'ro.boot.slot_suffix': '_a',
    },
    'kernelVersion': 'Linux localhost 6.1.75-android14-11 #1 SMP PREEMPT',
    'kernelRelease': '6.1.75-android14-11',
    'osArch': 'aarch64',
    'cpuCores': 8,
    'cpuHardware': 'MT6989',
    'ramTotalMb': 12288,
    'ramAvailMb': 5432,
    'lowMemory': false,
    'storageTotalMb': 256000,
    'storageAvailMb': 120000,
    'uptimeSeconds': 3600,
    'batteryPct': 84,
    'batteryStatus': 'DISCHARGING',
    'batteryTempC': 31.2,
    'batteryVoltageMv': 4120,
    'thermalStatus': 'NONE',
    'locale': 'en-US',
    'timeZone': 'UTC',
    'timeZoneOffsetMinutes': 0,
  };

  @override
  Future<Map<String, dynamic>> telephonyEnvironment() async => {
    'hasReadPhoneState': phoneStatus.granted,
    'airplaneModeOn': false,
    'defaultDataSubId': 1,
    'defaultVoiceSubId': 1,
    'defaultSmsSubId': 1,
    'phoneType': 'GSM',
    'activeModemCount': 2,
    'supportedModemCount': 2,
    'simStates': {'sim1': 'READY', 'sim2': 'ABSENT'},
    'simOperator': '26201',
    'simOperatorName': 'Telekom.de',
    'networkOperator': '26201',
    'networkOperatorName': 'Telekom.de',
    'dataNetworkType': phoneStatus.granted ? 'NR' : 'permission_denied',
    'voiceNetworkType': phoneStatus.granted ? 'LTE' : 'permission_denied',
  };

  @override
  Future<Map<String, dynamic>> rootStatus() async {
    callOrder.add('rootStatus');
    return {
      'granted': rootGranted,
      'manager': rootGranted ? 'Magisk' : 'none',
      'selinux': 'u:r:su:s0',
      'selinuxEnforce': 'Enforcing',
      'rootId': 'uid=0(root) gid=0(root) context=u:r:su:s0',
      if (deviceId != null) 'deviceId': deviceId,
    };
  }

  @override
  Future<void> start() async {
    if (customStart != null) {
      await customStart!();
    }
  }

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
    if (customGetBands != null) {
      return customGetBands!(slot);
    }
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
      allowedNetworkTypes: allowedNetworkTypes,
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
    lastSetSlot = slot;
    if (customSetBands != null) {
      return customSetBands!(slot, selection);
    }
    enabled = Map.from(selection);
    return getBands(slot);
  }

  @override
  Future<BandsSnapshot> resetStock({
    required int slot,
    required Map<String, List<String>> snapshot,
    String? rawRestoreCmd,
    int? allowedNetworkTypes,
    required bool persistent,
    required bool dryRun,
  }) async {
    resetCalls++;
    lastResetRawRestoreCmd = rawRestoreCmd;
    lastResetAllowedNetworkTypes = allowedNetworkTypes;
    enabled = Map.from(snapshot);
    return getBands(slot);
  }

  @override
  Future<List<LiveChannelBand>> liveRf(int slot) async => const [
    LiveChannelBand(rat: 'lte', bandKey: 'b3', code: 'B3', role: 'primary'),
  ];

  @override
  Future<Map<String, dynamic>> diagnostics() async => {
    'uid': 0,
    'gid': 0,
    'pid': 9001,
    'selinux_enforce': 'enforcing',
    'kernel_version': 'Linux localhost 6.1.75',
    'props': {
      'ro.board.platform': 'mt6989',
      'gsm.version.baseband': 'MOLY.NR16.R1.MP5',
    },
    'nodes': {
      '/dev/socket/rild-atci': 'sock mode=0660 owner=1001:1001 ctx=u:object_r:rild_atci_socket:s0',
    },
    'modem_processes': {'1234': 'mtkfusionrild'},
    'radio_services': ['android.hardware.radio.network.IRadioNetwork/slot1'],
  };

  @override
  Future<List<SimSlotInfo>> getSimSlots() async => slots;

  @override
  Future<PhonePermissionStatus> phonePermissionStatus() async {
    callOrder.add('phonePermissionStatus');
    return phoneStatus;
  }

  @override
  Future<PhonePermissionStatus> requestPhonePermission() async {
    callOrder.add('requestPhonePermission');
    requestPhonePermissionCalls++;
    if (onRequestPhonePermission != null) {
      phoneStatus = onRequestPhonePermission!();
    }
    return phoneStatus;
  }

  @override
  Future<void> dismissPhonePermissionBanner() async {
    dismissBannerCalls++;
    phoneStatus = phoneStatus.copyWith(bannerDismissed: true);
  }

  @override
  Future<bool> openAppSettings() async {
    openSettingsCalls++;
    return true;
  }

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

  test('rejects legacy mock and unbound snapshots', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_snap_');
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
    final store = StockSnapshotStore(dirProvider: () async => tmp);
    final ctrl = BandController(backend: backend, logs: logs, snapshots: store);

    // Legacy mock snapshot on disk must be rejected when initializing real backend.
    final snapDir = Directory('${tmp.path}${Platform.pathSeparator}snapshots');
    await snapDir.create(recursive: true);
    final legacyFile = File(
      '${snapDir.path}${Platform.pathSeparator}stock_snapshot_slot_0.json',
    );
    await legacyFile.writeAsString(
      jsonEncode({
        'slot': 0,
        'backend': 'mock_snapdragon',
        'captured_at': DateTime.now().toUtc().toIso8601String(),
        'selection': {
          'lte': ['b1'],
        },
      }),
    );

    await ctrl.initialize();
    expect(ctrl.stockSnapshot?.backend, 'mediatek_at');
    expect(ctrl.stockSnapshot?.selection['lte'], ['b1', 'b3', 'b7']);
    expect(ctrl.stockSnapshot?.deviceId, 'test-device-origin-1');
    expect(
      File(
        '${snapDir.path}${Platform.pathSeparator}stock_snapshot_mediatek_at_slot_0.json',
      ).existsSync(),
      isTrue,
    );

    // Unbound legacy snapshot (missing device_id) must be rejected; device-bound snapshot is honored.
    final tmp2 = Directory.systemTemp.createTempSync('band_ctrl_legacy_');
    addTearDown(() {
      if (tmp2.existsSync()) tmp2.deleteSync(recursive: true);
    });
    final snapDir2 = Directory('${tmp2.path}${Platform.pathSeparator}snapshots');
    await snapDir2.create(recursive: true);
    final legacy2 = File(
      '${snapDir2.path}${Platform.pathSeparator}stock_snapshot_slot_0.json',
    );
    await legacy2.writeAsString(
      jsonEncode({
        'slot': 0,
        'backend': 'mediatek_at',
        'captured_at': DateTime.now().toUtc().toIso8601String(),
        'selection': {
          'lte': ['b1', 'b3'],
        },
        'raw_restore_cmd':
            'AT+EPBSEH="0000009A","00000081","00000045","00000001"',
      }),
    );

    final ctrlUnboundLegacy = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp2),
    );
    await ctrlUnboundLegacy.initialize();
    expect(ctrlUnboundLegacy.stockSnapshot?.selection['lte'], ['b1', 'b3', 'b7']);

    final tmp3 = Directory.systemTemp.createTempSync('band_ctrl_legacy_ok_');
    addTearDown(() {
      if (tmp3.existsSync()) tmp3.deleteSync(recursive: true);
    });
    final snapDir3 = Directory('${tmp3.path}${Platform.pathSeparator}snapshots');
    await snapDir3.create(recursive: true);
    await File(
      '${snapDir3.path}${Platform.pathSeparator}stock_snapshot_slot_0.json',
    ).writeAsString(
      jsonEncode({
        'slot': 0,
        'backend': 'mediatek_at',
        'device_id': 'test-device-origin-1',
        'captured_at': DateTime.now().toUtc().toIso8601String(),
        'selection': {
          'lte': ['b1', 'b3'],
        },
        'raw_restore_cmd':
            'AT+EPBSEH="0000009A","00000081","00000045","00000001"',
      }),
    );
    final ctrlGoodLegacy = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp3),
    );
    await ctrlGoodLegacy.initialize();
    expect(ctrlGoodLegacy.stockSnapshot?.selection['lte'], ['b1', 'b3']);
  });

  test('blocks slot switch and mutations while busy and pins active write slot', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_busy_');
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
    ctrl.setReadOnlyMode(false);
    ctrl.toggleBand('lte', 'b7', false);

    final setCompleter = Completer<BandsSnapshot>();
    backend.customSetBands = (slot, selection) {
      backend.enabled = Map.from(selection);
      return setCompleter.future;
    };

    final applyFuture = ctrl.applyChanges();
    await Future<void>.delayed(Duration.zero);
    expect(ctrl.busy, isTrue);

    await ctrl.selectSlot(1);
    ctrl.toggleBand('lte', 'b3', false);
    expect(ctrl.selectedSlot, 0);
    expect(ctrl.isBandEnabled('lte', 'b3'), isTrue);

    backend.customSetBands = null;
    setCompleter.complete(await backend.getBands(0));
    expect(await applyFuture, isTrue);
    expect(backend.lastSetSlot, 0);
    expect(ctrl.busy, isFalse);

    final refreshCompleter = Completer<BandsSnapshot>();
    final requestedSlots = <int>[];
    backend.customGetBands = (slot) {
      requestedSlots.add(slot);
      return refreshCompleter.future;
    };
    final refreshFuture = ctrl.refreshBands();
    await Future<void>.delayed(Duration.zero);
    await ctrl.selectSlot(1);
    expect(ctrl.selectedSlot, 0);
    expect(requestedSlots, [0]);

    backend.customGetBands = null;
    refreshCompleter.complete(await backend.getBands(0));
    await refreshFuture;
    expect(ctrl.busy, isFalse);
  });

  test('keeps SIM 1 state intact on failed SIM 2 switch and switches once SIM 2 recovers', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_fail_slot_');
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
    ctrl.setReadOnlyMode(false);

    backend.customGetBands = (slot) async {
      if (slot == 1) {
        throw const DaemonException(
          code: 'transport_error',
          message: 'SIM 2 AT channel unavailable',
        );
      }
      backend.customGetBands = null;
      return backend.getBands(slot);
    };

    await ctrl.selectSlot(1);
    expect(ctrl.selectedSlot, 0);
    expect(ctrl.snapshot?.slot, 0);
    expect(ctrl.stockSnapshot?.slot, 0);
    expect(ctrl.liveChannels, isNotEmpty);
    expect(ctrl.lastError, contains('SIM 2 AT channel unavailable'));

    backend.customGetBands = null;
    await ctrl.selectSlot(1);
    expect(ctrl.selectedSlot, 1);
    expect(ctrl.snapshot?.slot, 1);
    expect(ctrl.stockSnapshot?.slot, 1);
    expect(ctrl.lastError, isNull);
  });

  test('rejects cross-device snapshots and fails closed when device origin is missing', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_device_id_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();

    final store = StockSnapshotStore(dirProvider: () async => tmp);
    await store.saveAtomicAndVerify(
      StockSnapshot(
        slot: 0,
        backend: 'mediatek_at',
        capturedAt: DateTime.now().toUtc(),
        selection: {'lte': ['b1']},
        deviceId: 'other-device-origin',
        rawRestoreCmd: 'AT+EPBSEH="0000009A","00000081","00000001","00000001"',
      ),
    );
    // Overwrite existing target via saveAtomicAndVerify without prior delete.
    final overwritten = await store.saveAtomicAndVerify(
      StockSnapshot(
        slot: 0,
        backend: 'mediatek_at',
        capturedAt: DateTime.now().toUtc(),
        selection: {'lte': ['b3']},
        deviceId: 'other-device-origin',
        rawRestoreCmd: 'AT+EPBSEH="0000009A","00000081","00000004","00000001"',
      ),
    );
    expect(overwritten.selection['lte'], ['b3']);

    final backend = FakeBandBackend(nrSplit: false, deviceId: 'test-device-origin-1');
    addTearDown(backend.dispose);
    final ctrl = BandController(backend: backend, logs: logs, snapshots: store);
    await ctrl.initialize();
    // Cross-device snapshot rejected; fresh device-bound snapshot captured.
    expect(ctrl.stockSnapshot?.deviceId, 'test-device-origin-1');
    expect(ctrl.stockSnapshot?.selection['lte'], ['b1', 'b3', 'b7']);

    // Missing deviceId on real backend must fail closed during initialize.
    final noIdBackend = FakeBandBackend(nrSplit: false, deviceId: '');
    addTearDown(noIdBackend.dispose);
    final ctrlNoId = BandController(backend: noIdBackend, logs: logs, snapshots: store);
    await ctrlNoId.initialize();
    expect(ctrlNoId.snapshot, isNull);
    expect(ctrlNoId.hasValidStockSnapshot, isFalse);
    expect(ctrlNoId.lastError, contains('Device origin identity unavailable'));
  });

  test('refuses Reset to Stock without verified snapshot and forwards rawRestoreCmd when valid', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_reset_guard_');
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

    // Snapshot save failure must prevent exposing an unprotected loaded snapshot.
    final failingStore = _FailingSaveSnapshotStore(dirProvider: () async => tmp);
    final ctrlFailSave = BandController(
      backend: backend,
      logs: logs,
      snapshots: failingStore,
    );
    await ctrlFailSave.initialize();
    expect(ctrlFailSave.snapshot, isNull);
    expect(ctrlFailSave.hasValidStockSnapshot, isFalse);
    ctrlFailSave.setReadOnlyMode(false);
    expect(await ctrlFailSave.resetToStock(), isFalse);
    expect(backend.resetCalls, 0);

    // Normal controller forwards rawRestoreCmd and enforces expectedSlot.
    final store = StockSnapshotStore(dirProvider: () async => tmp);
    final ctrl = BandController(backend: backend, logs: logs, snapshots: store);
    await ctrl.initialize();
    ctrl.setReadOnlyMode(false);

    expect(await ctrl.applyChanges(expectedSlot: 1), isFalse);
    expect(ctrl.lastError, contains('expected SIM 2'));
    expect(backend.setCalls, 0);

    expect(await ctrl.resetToStock(expectedSlot: 1), isFalse);
    expect(ctrl.lastError, contains('expected SIM 2'));
    expect(backend.resetCalls, 0);

    expect(await ctrl.resetToStock(expectedSlot: 0), isTrue);
    expect(backend.resetCalls, 1);
    expect(
      backend.lastResetRawRestoreCmd,
      'AT+EPBSEH="0000009A","00000081","00000045","00000001"',
    );
  });

  test('emits rich INFO & DEBUG diagnostics on init (even when root denied) and formats full header', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_diag_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();

    // Even when root is denied, environment/OS/ROM/telephony diagnostics are emitted.
    final deniedBackend = FakeBandBackend(rootGranted: false);
    addTearDown(deniedBackend.dispose);
    final deniedCtrl = BandController(
      backend: deniedBackend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    await deniedCtrl.initialize();

    final infoEntries = logs.entriesFor(LogViewMode.info);
    final infoMsgs = infoEntries.map((e) => e.message).toList();
    expect(infoMsgs, containsAll(['Device & OS', 'App & Runtime', 'Root & SELinux', 'Telephony & SIM']));
    final deviceOs = infoEntries.firstWhere((e) => e.message == 'Device & OS');
    expect(deviceOs.fields['android'], '15 (API 35)');
    expect(deviceOs.fields['kernel'], '6.1.75-android14-11');
    final dbgMsgs = logs.entriesFor(LogViewMode.debug).map((e) => e.message).toList();
    expect(dbgMsgs, containsAll(['Build & ROM details', 'Kernel, CPU & System', 'App & bandd binary', 'TelephonyManager state']));

    // When root is granted, daemon diagnostics + rich header are populated.
    final okBackend = FakeBandBackend(rootGranted: true);
    addTearDown(okBackend.dispose);
    final ctrl = BandController(
      backend: okBackend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    await ctrl.initialize();

    final allDbg = logs.entriesFor(LogViewMode.debug).map((e) => e.message).toList();
    expect(allDbg, contains('Daemon runtime diagnostics'));
    expect(allDbg, contains('Modem device nodes and SELinux labels'));
    expect(allDbg, contains('Running modem/RIL processes'));

    final header = await ctrl.buildDiagnosticsHeader();
    expect(header, contains('[App & Runtime]'));
    expect(header, contains('Band Selector 0.1.0+1'));
    expect(header, contains('[Device & OS]'));
    expect(header, contains('OS2.0 (OS2.0.1.0.VNNMIXM)'));
    expect(header, contains('[Hardware & Kernel]'));
    expect(header, contains('5432/12288 MB'));
    expect(header, contains('[Root & SELinux]'));
    expect(header, contains('[Modem & Daemon]'));
    expect(header, contains('mtkfusionrild(1234)'));
    expect(header, contains('[Telephony & SIM]'));
    expect(header, contains('dataRat=NR'));
    expect(header, contains('[Active State & Snapshot]'));
  });

  test('refreshBands retries initialize when daemon startup failed', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_retry_');
    addTearDown(() {
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await logs.init();
    addTearDown(logs.flush);

    final backend = FakeBandBackend(rootGranted: true);
    addTearDown(backend.dispose);

    var attempts = 0;
    backend.customStart = () async {
      attempts++;
      if (attempts == 1) {
        throw const DaemonException(
          code: 'DAEMON_START_FAILED',
          message: 'Simulated startup failure',
        );
      }
    };

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    addTearDown(ctrl.dispose);

    await ctrl.initialize();
    expect(ctrl.probe, isNull);
    expect(ctrl.lastError, contains('Simulated startup failure'));

    await ctrl.refreshBands();
    expect(attempts, 2);
    expect(ctrl.probe, isNotNull);
    expect(ctrl.lastError, isNull);
    expect(ctrl.snapshot, isNotNull);
  });

  test('captures, persists, forwards, and logs allowedNetworkTypes while keeping legacy snapshots valid', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_rat_mask_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();

    const stockMask = 0x41000 | 0x04384 | 0x08003;
    final backend = FakeBandBackend(nrSplit: false)..allowedNetworkTypes = stockMask;
    addTearDown(backend.dispose);
    final store = StockSnapshotStore(dirProvider: () async => tmp);
    final ctrl = BandController(backend: backend, logs: logs, snapshots: store);
    addTearDown(ctrl.dispose);

    await ctrl.initialize();
    expect(ctrl.stockSnapshot?.allowedNetworkTypes, stockMask);
    expect(ctrl.hasValidStockSnapshot, isTrue);

    final header = await ctrl.buildDiagnosticsHeader();
    expect(header, contains('AllowedNetworkTypes: active=$stockMask stock=$stockMask'));

    ctrl.setReadOnlyMode(false);
    expect(await ctrl.resetToStock(expectedSlot: 0), isTrue);
    expect(backend.lastResetAllowedNetworkTypes, stockMask);

    // Legacy snapshot without allowed_network_types stays valid and forwards null on reset.
    final tmpLegacy = Directory.systemTemp.createTempSync('band_ctrl_rat_legacy_');
    addTearDown(() {
      if (tmpLegacy.existsSync()) tmpLegacy.deleteSync(recursive: true);
    });
    final snapDir = Directory('${tmpLegacy.path}${Platform.pathSeparator}snapshots')
      ..createSync(recursive: true);
    File('${snapDir.path}${Platform.pathSeparator}stock_snapshot_mediatek_at_slot_0.json')
        .writeAsStringSync(
          jsonEncode({
            'slot': 0,
            'backend': 'mediatek_at',
            'device_id': 'test-device-origin-1',
            'captured_at': DateTime.now().toUtc().toIso8601String(),
            'selection': {
              'lte': ['b1', 'b3', 'b7'],
              'umts': ['b1', 'b8'],
            },
            'raw_restore_cmd':
                'AT+EPBSEH="0000009A","00000081","00000045","00000001"',
          }),
        );
    final ctrlLegacy = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmpLegacy),
    );
    addTearDown(ctrlLegacy.dispose);
    await ctrlLegacy.initialize();
    expect(ctrlLegacy.hasValidStockSnapshot, isTrue);
    expect(ctrlLegacy.stockSnapshot?.allowedNetworkTypes, isNull);
    ctrlLegacy.setReadOnlyMode(false);
    expect(await ctrlLegacy.resetToStock(expectedSlot: 0), isTrue);
    expect(backend.lastResetAllowedNetworkTypes, isNull);
  });

  test('prompts for Phone permission once after root grant and refreshes telemetry on grant', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_phone_grant_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();

    final backend = FakeBandBackend(rootGranted: true)
      ..phoneStatus = const PhonePermissionStatus(granted: false, prompted: false);
    backend.onRequestPhonePermission = () {
      backend.slots = const [
        SimSlotInfo(
          slot: 0,
          subscriptionId: 1,
          displayName: 'Carrier A',
          carrierName: 'Carrier A',
          mcc: '262',
          mnc: '01',
        ),
      ];
      return const PhonePermissionStatus(granted: true, prompted: true);
    };
    addTearDown(backend.dispose);

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    addTearDown(ctrl.dispose);

    await ctrl.initialize();
    expect(backend.requestPhonePermissionCalls, 1);
    expect(
      backend.callOrder.indexOf('rootStatus'),
      lessThan(backend.callOrder.indexOf('requestPhonePermission')),
    );
    expect(ctrl.phonePermission.granted, isTrue);
    expect(ctrl.showPhonePermissionBanner, isFalse);
    expect(ctrl.simSlots.single.displayName, 'Carrier A');
    final header = await ctrl.buildDiagnosticsHeader();
    expect(header, contains('READ_PHONE_STATE=true'));
    expect(header, isNot(contains('ACCESS_FINE_LOCATION')));
  });

  test('does not auto-prompt when root is denied', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_phone_noroot_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();

    final backend = FakeBandBackend(rootGranted: false)
      ..phoneStatus = const PhonePermissionStatus(granted: false, prompted: false);
    addTearDown(backend.dispose);

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    addTearDown(ctrl.dispose);

    await ctrl.initialize();
    expect(backend.requestPhonePermissionCalls, 0);
    expect(ctrl.showPhonePermissionBanner, isFalse);
  });

  test('handles denied repeat launch, banner dismissal, settings fallback, and resume refresh', () async {
    final tmp = Directory.systemTemp.createTempSync('band_ctrl_phone_deny_');
    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    addTearDown(() async {
      await logs.flush();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });
    await logs.init();

    final backend = FakeBandBackend(rootGranted: true)
      ..phoneStatus = const PhonePermissionStatus(
        granted: false,
        prompted: true,
        permanentlyDenied: false,
        bannerDismissed: false,
      )
      ..slots = const [
        SimSlotInfo(
          slot: 0,
          subscriptionId: -1,
          displayName: '',
          carrierName: '',
          mcc: '',
          mnc: '',
        ),
        SimSlotInfo(
          slot: 1,
          subscriptionId: -1,
          displayName: '',
          carrierName: '',
          mcc: '',
          mnc: '',
        ),
      ];
    backend.onRequestPhonePermission = () => const PhonePermissionStatus(
      granted: false,
      prompted: true,
      permanentlyDenied: true,
      bannerDismissed: false,
    );
    addTearDown(backend.dispose);

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    addTearDown(ctrl.dispose);

    await ctrl.initialize();
    expect(backend.requestPhonePermissionCalls, 0);
    expect(ctrl.showPhonePermissionBanner, isTrue);

    // First banner action re-prompts; second sees permanentlyDenied and opens Settings.
    await ctrl.requestPhonePermissionFromBanner();
    expect(backend.requestPhonePermissionCalls, 1);
    expect(backend.openSettingsCalls, 0);
    expect(ctrl.phonePermission.permanentlyDenied, isTrue);

    await ctrl.requestPhonePermissionFromBanner();
    expect(backend.requestPhonePermissionCalls, 1);
    expect(backend.openSettingsCalls, 1);

    // User grants permission externally in Android Settings and returns to app.
    backend.phoneStatus = const PhonePermissionStatus(
      granted: true,
      prompted: true,
      permanentlyDenied: false,
      bannerDismissed: false,
    );
    backend.slots = const [
      SimSlotInfo(
        slot: 0,
        subscriptionId: 1,
        displayName: 'Alpha',
        carrierName: 'Alpha',
        mcc: '262',
        mnc: '01',
      ),
      SimSlotInfo(
        slot: 1,
        subscriptionId: 2,
        displayName: 'Beta',
        carrierName: 'Beta',
        mcc: '262',
        mnc: '02',
      ),
    ];
    await ctrl.refreshPhonePermissionOnResume();
    expect(ctrl.phonePermission.granted, isTrue);
    expect(ctrl.showPhonePermissionBanner, isFalse);
    expect(ctrl.simSlots.first.displayName, 'Alpha');

    // Dismissal hides banner and persists via backend.
    backend.phoneStatus = const PhonePermissionStatus(
      granted: false,
      prompted: true,
      permanentlyDenied: false,
      bannerDismissed: false,
    );
    await ctrl.refreshPhonePermissionOnResume();
    expect(ctrl.showPhonePermissionBanner, isTrue);
    await ctrl.dismissPhonePermissionBanner();
    expect(backend.dismissBannerCalls, 1);
    expect(ctrl.showPhonePermissionBanner, isFalse);
  });
}

class _FailingSaveSnapshotStore extends StockSnapshotStore {
  _FailingSaveSnapshotStore({super.dirProvider});

  @override
  Future<StockSnapshot> saveAtomicAndVerify(StockSnapshot snapshot) async {
    throw const DaemonException(
      code: 'stock_snapshot_required',
      message: 'Simulated snapshot write failure',
    );
  }
}
