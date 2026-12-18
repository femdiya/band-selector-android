import 'dart:async';

import 'package:flutter/services.dart';

import '../models/band_models.dart';
import 'log_store.dart';

abstract class BandBackendClient {
  Stream<Map<dynamic, dynamic>> get logEvents;
  Future<Map<String, dynamic>> environmentInfo();
  Future<Map<String, dynamic>> telephonyEnvironment();
  Future<Map<String, dynamic>> rootStatus();
  Future<void> start();
  Future<void> stop();
  Future<ProbeInfo> probe();
  Future<BandsSnapshot> getBands(int slot);
  Future<BandsSnapshot> setBands({
    required int slot,
    required Map<String, List<String>> selection,
    required bool persistent,
    required bool dryRun,
    required bool stockSnapshotVerified,
  });
  Future<BandsSnapshot> resetStock({
    required int slot,
    required Map<String, List<String>> snapshot,
    String? rawRestoreCmd,
    int? allowedNetworkTypes,
    required bool persistent,
    required bool dryRun,
  });
  Future<List<LiveChannelBand>> liveRf(int slot);
  Future<Map<String, dynamic>> diagnostics();
  Future<List<SimSlotInfo>> getSimSlots();
  Future<PhonePermissionStatus> phonePermissionStatus();
  Future<PhonePermissionStatus> requestPhonePermission();
  Future<void> dismissPhonePermissionBanner();
  Future<bool> openAppSettings();
  Future<void> launchServiceMode(String component);
  Future<Map<String, dynamic>> probeOemMtkService(int slot);
}

abstract class ExportChannelClient {
  Future<bool> saveAsTxt({
    required String suggestedFileName,
    required String sourcePath,
  });

  Future<bool> shareTxt({required String sourcePath});
}

class MethodChannelDaemonClient implements BandBackendClient, ExportChannelClient {
  MethodChannelDaemonClient(this._logs);

  final LogStore _logs;

  static const _daemon = MethodChannel('io.github.femdiya.bandselector/daemon');
  static const _events = EventChannel('io.github.femdiya.bandselector/events');
  static const _oem = MethodChannel('io.github.femdiya.bandselector/oem');
  static const _telemetry = MethodChannel('io.github.femdiya.bandselector/telemetry');
  static const _export = MethodChannel('io.github.femdiya.bandselector/export');

  @override
  Stream<Map<dynamic, dynamic>> get logEvents => _events
      .receiveBroadcastStream()
      .where((e) => e is Map)
      .cast<Map<dynamic, dynamic>>();

  @override
  Future<Map<String, dynamic>> environmentInfo() async {
    try {
      final res = await _daemon.invokeMapMethod<String, dynamic>('environmentInfo');
      return res ?? <String, dynamic>{};
    } catch (e) {
      _logs.debug('telemetry', 'Failed reading device environmentInfo: $e');
      return <String, dynamic>{};
    }
  }

  @override
  Future<Map<String, dynamic>> telephonyEnvironment() async {
    try {
      final res = await _telemetry.invokeMapMethod<String, dynamic>('getTelephonyEnvironment');
      return res ?? <String, dynamic>{};
    } catch (e) {
      _logs.debug('telemetry', 'Failed reading telephonyEnvironment: $e');
      return <String, dynamic>{};
    }
  }

  @override
  Future<Map<String, dynamic>> rootStatus() async {
    final res = await _daemon.invokeMapMethod<String, dynamic>('rootStatus');
    return res ?? <String, dynamic>{};
  }

  @override
  Future<void> start() async {
    await _daemon.invokeMethod('start');
  }

  @override
  Future<void> stop() async {
    await _daemon.invokeMethod('stop');
  }

  @override
  Future<ProbeInfo> probe() async {
    final data = await _rpc({'op': 'probe'});
    return ProbeInfo.fromJson(data);
  }

  @override
  Future<BandsSnapshot> getBands(int slot) async {
    final data = await _rpc({'op': 'get_bands', 'slot': slot});
    return BandsSnapshot.fromJson(data);
  }

  @override
  Future<BandsSnapshot> setBands({
    required int slot,
    required Map<String, List<String>> selection,
    required bool persistent,
    required bool dryRun,
    required bool stockSnapshotVerified,
  }) async {
    final data = await _rpc({
      'op': 'set_bands',
      'slot': slot,
      'selection': selection,
      'persistent': persistent,
      'dry_run': dryRun,
      'stock_snapshot_verified': stockSnapshotVerified,
    });
    return BandsSnapshot.fromJson(data);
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
    final data = await _rpc({
      'op': 'reset_stock',
      'slot': slot,
      'snapshot': snapshot,
      'raw_restore_cmd': ?rawRestoreCmd,
      'allowed_network_types': ?allowedNetworkTypes,
      'persistent': persistent,
      'dry_run': dryRun,
    });
    return BandsSnapshot.fromJson(data);
  }

  @override
  Future<List<LiveChannelBand>> liveRf(int slot) async {
    try {
      final data = await _rpc({'op': 'live_rf', 'slot': slot});
      return (data['channels'] as List<dynamic>? ?? const [])
          .map((e) => LiveChannelBand.fromJson(Map<String, dynamic>.from(e as Map)))
          .toList();
    } catch (e) {
      _logs.debug('telemetry', 'Daemon live_rf failed: $e');
      return const [];
    }
  }

  @override
  Future<Map<String, dynamic>> diagnostics() async {
    return _rpc({'op': 'diagnostics'});
  }

  @override
  Future<List<SimSlotInfo>> getSimSlots() async {
    try {
      final raw = await _telemetry.invokeListMethod<dynamic>('getSimSlots');
      return (raw ?? const [])
          .map((e) => SimSlotInfo.fromJson(Map<String, dynamic>.from(e as Map)))
          .toList();
    } catch (e) {
      _logs.debug('telemetry', 'Failed reading SIM slots: $e');
      return const [];
    }
  }

  @override
  Future<PhonePermissionStatus> phonePermissionStatus() async {
    try {
      final res = await _telemetry.invokeMapMethod<String, dynamic>(
        'getPhonePermissionStatus',
      );
      return res == null
          ? const PhonePermissionStatus()
          : PhonePermissionStatus.fromJson(res);
    } catch (e) {
      _logs.debug('telemetry', 'Failed reading Phone permission status: $e');
      return const PhonePermissionStatus();
    }
  }

  @override
  Future<PhonePermissionStatus> requestPhonePermission() async {
    try {
      final res = await _telemetry.invokeMapMethod<String, dynamic>(
        'requestPhonePermission',
      );
      return res == null
          ? const PhonePermissionStatus()
          : PhonePermissionStatus.fromJson(res);
    } catch (e) {
      _logs.debug('telemetry', 'Failed requesting Phone permission: $e');
      return phonePermissionStatus();
    }
  }

  @override
  Future<void> dismissPhonePermissionBanner() async {
    try {
      await _telemetry.invokeMethod<void>('dismissPhonePermissionBanner');
    } catch (e) {
      _logs.debug('telemetry', 'Failed dismissing Phone permission banner: $e');
    }
  }

  @override
  Future<bool> openAppSettings() async {
    try {
      final opened = await _telemetry.invokeMethod<bool>('openAppSettings');
      return opened ?? false;
    } catch (e) {
      _logs.debug('telemetry', 'Failed opening app settings: $e');
      return false;
    }
  }

  @override
  Future<void> launchServiceMode(String component) async {
    await _oem.invokeMethod('launchServiceMode', {'component': component});
  }

  @override
  Future<Map<String, dynamic>> probeOemMtkService(int slot) async {
    final res = await _oem.invokeMapMethod<String, dynamic>('probeMtkModemService', {
      'slot': slot,
    });
    return res ?? <String, dynamic>{};
  }

  @override
  Future<bool> saveAsTxt({
    required String suggestedFileName,
    required String sourcePath,
  }) async {
    final saved = await _export.invokeMethod<bool>('saveAsTxt', {
      'suggestedFileName': suggestedFileName,
      'sourcePath': sourcePath,
    });
    return saved ?? false;
  }

  @override
  Future<bool> shareTxt({required String sourcePath}) async {
    final shared = await _export.invokeMethod<bool>('shareTxt', {
      'sourcePath': sourcePath,
    });
    return shared ?? false;
  }

  Future<Map<String, dynamic>> _rpc(Map<String, dynamic> payload) async {
    final raw = await _daemon.invokeMapMethod<String, dynamic>('request', payload);
    if (raw == null) {
      throw const DaemonException(
        code: 'protocol_error',
        message: 'Empty response from bandd daemon',
      );
    }
    final ok = raw['ok'] as bool? ?? false;
    if (!ok) {
      final errMap = Map<String, dynamic>.from(raw['error'] as Map? ?? {});
      throw DaemonException.fromErrorMap(errMap);
    }
    final data = raw['data'];
    if (data is Map) {
      return Map<String, dynamic>.from(data);
    }
    return <String, dynamic>{};
  }
}
