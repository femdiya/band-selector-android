import 'dart:async';

import 'package:flutter/foundation.dart';

import '../models/band_models.dart';
import '../services/daemon_client.dart';
import '../services/log_store.dart';
import '../services/pii_redactor.dart';
import '../services/stock_snapshot_store.dart';

class BandController extends ChangeNotifier {
  BandController({
    required this._backend,
    required this._logs,
    required this._snapshots,
    this._exporter,
  });

  final BandBackendClient _backend;
  final LogStore _logs;
  final StockSnapshotStore _snapshots;
  final ExportChannelClient? _exporter;

  StreamSubscription<Map<dynamic, dynamic>>? _logSub;

  bool _busy = false;
  bool _phonePermissionBusy = false;
  bool _disposed = false;
  int _opEpoch = 0;
  bool _readOnlyMode = true;
  bool _rootGranted = false;
  String _rootManager = 'unknown';
  String _selinuxContext = 'unknown';
  String _selinuxEnforce = 'unknown';
  String _rootIdLine = 'unknown';
  String? _deviceId;
  String? _lastError;
  String? _lastNotice;

  ProbeInfo? _probe;
  BandsSnapshot? _snapshot;
  StockSnapshot? _stockSnapshot;
  List<SimSlotInfo> _simSlots = const [];
  PhonePermissionStatus _phonePermission = const PhonePermissionStatus();
  List<LiveChannelBand> _liveChannels = const [];
  Map<String, dynamic> _envInfo = const {};
  Map<String, dynamic> _telephonyEnv = const {};
  Map<String, dynamic> _daemonDiagnostics = const {};
  Map<String, dynamic> _mtkServiceProbe = const {};
  int _selectedSlot = 0;

  Map<String, Set<String>> _staged = {};

  bool _isCurrentOp(int epoch) => !_disposed && _opEpoch == epoch;

  void _safeNotify() {
    if (!_disposed) {
      notifyListeners();
    }
  }

  Future<T?> _runExclusive<T>(Future<T> Function(int epoch) action) async {
    if (_busy || _disposed) return null;
    final epoch = ++_opEpoch;
    _busy = true;
    _lastError = null;
    _safeNotify();
    try {
      return await action(epoch);
    } finally {
      _busy = false;
      _safeNotify();
    }
  }

  void _clearSlotState() {
    _snapshot = null;
    _staged = {};
    _stockSnapshot = null;
    _liveChannels = const [];
    _lastNotice = null;
  }

  bool _isValidStockSnapshot(StockSnapshot existing, BandsSnapshot snap) {
    if (existing.slot != snap.slot ||
        existing.backend != snap.backend ||
        existing.selection.isEmpty) {
      return false;
    }
    final currentDeviceId = _deviceId?.trim() ?? '';
    if (currentDeviceId.isEmpty || existing.deviceId != currentDeviceId) {
      return false;
    }
    if (snap.rawRestoreCmd != null &&
        (existing.rawRestoreCmd?.trim().isEmpty ?? true)) {
      return false;
    }
    final supportedByRat = <String, Set<String>>{
      for (final fam in snap.families)
        fam.rat: fam.bands
            .where((b) => b.supported)
            .map((b) => b.key)
            .toSet(),
    };
    var bandCount = 0;
    for (final entry in existing.selection.entries) {
      final supported = supportedByRat[entry.key];
      if (supported == null) return false;
      for (final key in entry.value) {
        if (!supported.contains(key)) return false;
        bandCount++;
      }
    }
    return bandCount > 0;
  }

  bool get hasValidStockSnapshot {
    final snap = _snapshot;
    final stock = _stockSnapshot;
    return snap != null &&
        snap.slot == _selectedSlot &&
        stock != null &&
        _isValidStockSnapshot(stock, snap);
  }

  bool get busy => _busy;
  bool get readOnlyMode => _readOnlyMode;
  bool get rootGranted => _rootGranted;
  String get rootManager => _rootManager;
  String get selinuxContext => _selinuxContext;
  String? get lastError => _lastError;
  String? get lastNotice => _lastNotice;
  ProbeInfo? get probe => _probe;
  BandsSnapshot? get snapshot => _snapshot;
  StockSnapshot? get stockSnapshot => _stockSnapshot;
  List<SimSlotInfo> get simSlots => _simSlots;
  PhonePermissionStatus get phonePermission => _phonePermission;
  bool get showPhonePermissionBanner =>
      _rootGranted &&
      !_phonePermission.granted &&
      _phonePermission.prompted &&
      !_phonePermission.bannerDismissed;
  List<LiveChannelBand> get liveChannels => _liveChannels;
  int get selectedSlot => _selectedSlot;
  LogStore get logs => _logs;

  bool isBandEnabled(String rat, String key) =>
      _staged[rat]?.contains(key) ?? false;

  int enabledCountForFamily(String rat) => _staged[rat]?.length ?? 0;

  bool get hasPendingChanges {
    final snap = _snapshot;
    if (snap == null) return false;
    final active = snap.toEnabledSets();
    for (final fam in snap.families) {
      final a = active[fam.rat] ?? const <String>{};
      final s = _staged[fam.rat] ?? const <String>{};
      if (a.length != s.length || !a.containsAll(s)) {
        return true;
      }
    }
    return false;
  }

  ({int added, int removed}) get pendingDiffCounts {
    final snap = _snapshot;
    if (snap == null) return (added: 0, removed: 0);
    final active = snap.toEnabledSets();
    var added = 0;
    var removed = 0;
    for (final fam in snap.families) {
      final a = active[fam.rat] ?? const <String>{};
      final s = _staged[fam.rat] ?? const <String>{};
      added += s.difference(a).length;
      removed += a.difference(s).length;
    }
    return (added: added, removed: removed);
  }

  String? get validationError {
    final snap = _snapshot;
    if (snap == null) return null;
    var total = 0;
    for (final fam in snap.families) {
      total += (_staged[fam.rat]?.length ?? 0);
    }
    if (total == 0) {
      return 'At least 1 band must stay enabled across all families.';
    }
    final hasNrNsa = (_staged['nr_nsa']?.isNotEmpty ?? false);
    final hasLte = (_staged['lte']?.isNotEmpty ?? false);
    if (hasNrNsa && !hasLte) {
      return '5G NR NSA requires at least 1 LTE anchor band.';
    }
    return null;
  }

  bool get removesServingBand {
    if (_liveChannels.isEmpty) return false;
    for (final ch in _liveChannels) {
      if (ch.rat == 'nr') {
        if ((_staged['nr']?.contains(ch.bandKey) ?? false) ||
            (_staged['nr_sa']?.contains(ch.bandKey) ?? false) ||
            (_staged['nr_nsa']?.contains(ch.bandKey) ?? false)) {
          return false;
        }
      } else if (_staged[ch.rat]?.contains(ch.bandKey) ?? false) {
        return false;
      }
    }
    return true;
  }

  Future<void> initialize() async {
    await _runExclusive((epoch) async {
      _logSub ??= _backend.logEvents.listen(_logs.logFromEvent);
      _deviceId = null;
      _probe = null;
      _simSlots = const [];
      _phonePermission = const PhonePermissionStatus();
      _envInfo = const {};
      _telephonyEnv = const {};
      _daemonDiagnostics = const {};
      _mtkServiceProbe = const {};
      _selinuxEnforce = 'unknown';
      _rootIdLine = 'unknown';
      _selectedSlot = 0;
      _clearSlotState();
      _safeNotify();

      try {
        _envInfo = await _backend.environmentInfo();
        if (!_isCurrentOp(epoch)) return;

        final status = await _backend.rootStatus();
        if (!_isCurrentOp(epoch)) return;
        _rootGranted = status['granted'] as bool? ?? false;
        _rootManager = status['manager'] as String? ?? 'none';
        _selinuxContext = status['selinux'] as String? ?? 'unknown';
        _selinuxEnforce = status['selinuxEnforce'] as String? ?? 'unknown';
        _rootIdLine = status['rootId'] as String? ?? 'unknown';
        final rawDeviceId = (status['deviceId'] as String?)?.trim();
        _deviceId = (rawDeviceId == null || rawDeviceId.isEmpty)
            ? null
            : rawDeviceId;

        _phonePermission = await _backend.phonePermissionStatus();
        if (!_isCurrentOp(epoch)) return;

        if (_rootGranted &&
            !_phonePermission.granted &&
            !_phonePermission.prompted) {
          _phonePermission = await _backend.requestPhonePermission();
          if (!_isCurrentOp(epoch)) return;
          _logs.info(
            'controller',
            _phonePermission.granted
                ? 'Phone permission granted'
                : 'Phone permission denied',
          );
          if (_phonePermission.granted) {
            _envInfo = await _backend.environmentInfo();
            if (!_isCurrentOp(epoch)) return;
          }
        }

        _telephonyEnv = await _backend.telephonyEnvironment();
        if (!_isCurrentOp(epoch)) return;
        _simSlots = await _backend.getSimSlots();
        if (!_isCurrentOp(epoch)) return;

        _emitEnvironmentDiagnostics();

        if (!_rootGranted) {
          _logs.warn(
            'controller',
            'Root (su) not granted; hardware band control unavailable',
            {'selinux': _selinuxContext, 'enforce': _selinuxEnforce},
          );
          _lastError = 'Root access (su) is required for modem access.';
          return;
        }

        await _backend.start();
        if (!_isCurrentOp(epoch)) return;
        final probe = await _backend.probe();
        if (!_isCurrentOp(epoch)) return;

        _probe = probe;
        _logs.info('controller', 'Connected to ${probe.socFamily}', {
          'backend': probe.backend,
          'tier': probe.tier.toString(),
          'transport': probe.transport,
          'persistence': probe.persistence.name,
        });

        await _collectAndLogDaemonDiagnostics(probe);
        if (!_isCurrentOp(epoch)) return;

        const initialSlot = 0;
        final state = await _fetchValidatedSlotState(
          initialSlot,
          keepStaged: false,
        );
        if (!_isCurrentOp(epoch)) return;
        _commitSlotState(state);
      } on DaemonException catch (e) {
        _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
        _logDaemonException('Init failed', e);
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Init failed: $e');
      }
    });
  }

  Future<void> _refreshTelemetryData({required bool refreshEnv}) async {
    if (refreshEnv) {
      final env = await _backend.environmentInfo();
      if (_disposed) return;
      _envInfo = env;
    }
    final tel = await _backend.telephonyEnvironment();
    if (_disposed) return;
    _telephonyEnv = tel;
    final slots = await _backend.getSimSlots();
    if (_disposed) return;
    _simSlots = slots;
  }

  Future<void> requestPhonePermissionFromBanner() async {
    if (_disposed || !_rootGranted || _phonePermissionBusy) return;
    if (_phonePermission.permanentlyDenied) {
      await _backend.openAppSettings();
      return;
    }
    _phonePermissionBusy = true;
    try {
      final next = await _backend.requestPhonePermission();
      if (_disposed) return;
      _phonePermission = next;
      _logs.info(
        'controller',
        next.granted ? 'Phone permission granted' : 'Phone permission denied',
      );
      if (next.granted) {
        await _refreshTelemetryData(refreshEnv: true);
      }
      _safeNotify();
    } finally {
      _phonePermissionBusy = false;
    }
  }

  Future<void> dismissPhonePermissionBanner() async {
    if (_disposed) return;
    _phonePermission = _phonePermission.copyWith(bannerDismissed: true);
    _safeNotify();
    await _backend.dismissPhonePermissionBanner();
  }

  Future<void> refreshPhonePermissionOnResume() async {
    if (_disposed || _busy || !_rootGranted || _phonePermissionBusy) return;
    final next = await _backend.phonePermissionStatus();
    if (_disposed) return;
    final changed =
        next.granted != _phonePermission.granted ||
        next.prompted != _phonePermission.prompted ||
        next.permanentlyDenied != _phonePermission.permanentlyDenied ||
        next.bannerDismissed != _phonePermission.bannerDismissed;
    if (!changed) return;
    final grantChanged = next.granted != _phonePermission.granted;
    _phonePermission = next;
    if (grantChanged) {
      await _refreshTelemetryData(refreshEnv: true);
      if (_disposed) return;
    }
    _safeNotify();
  }

  void setReadOnlyMode(bool readOnly) {
    if (_busy || _disposed) return;
    _readOnlyMode = readOnly;
    _logs.info(
      'controller',
      readOnly
          ? 'Read-Only / Dry-Run mode enabled'
          : 'Write access unlocked (Read-Only mode disabled)',
    );
    _safeNotify();
  }

  Future<void> selectSlot(int slot) async {
    if (_busy || _disposed || _selectedSlot == slot) return;
    await _runExclusive((epoch) async {
      try {
        final state = await _fetchValidatedSlotState(slot, keepStaged: false);
        if (!_isCurrentOp(epoch)) return;
        _commitSlotState(state);
        _lastNotice = null;
        _logs.info('controller', 'Switched active SIM slot to SIM ${slot + 1}');
      } on DaemonException catch (e) {
        _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
        _logDaemonException('Band refresh failed', e);
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Band refresh failed: $e');
      }
    });
  }

  Future<void> refreshBands({bool keepStaged = false}) async {
    if (_busy || _disposed) return;
    if (_probe == null) {
      await initialize();
      return;
    }
    final targetSlot = _selectedSlot;
    await _runExclusive((epoch) async {
      try {
        final state = await _fetchValidatedSlotState(
          targetSlot,
          keepStaged: keepStaged,
        );
        if (!_isCurrentOp(epoch) || _selectedSlot != targetSlot) return;
        _commitSlotState(state);
      } on DaemonException catch (e) {
        _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
        _logDaemonException('Band refresh failed', e);
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Band refresh failed: $e');
      }
    });
  }

  void _commitSlotState(
    ({
      int slot,
      BandsSnapshot snapshot,
      Map<String, Set<String>> staged,
      List<LiveChannelBand> liveChannels,
      StockSnapshot stockSnapshot,
    })
    state,
  ) {
    _selectedSlot = state.slot;
    _snapshot = state.snapshot;
    _staged = state.staged;
    _liveChannels = state.liveChannels;
    _stockSnapshot = state.stockSnapshot;
    final famSummary = state.snapshot.families
        .map(
          (f) =>
              '${f.rat}:${f.bands.where((b) => b.enabled).length}/${f.bands.where((b) => b.supported).length}',
        )
        .join(',');
    final liveSummary = state.liveChannels
        .map((c) {
          final parts = <String>[c.code];
          if (c.arfcn != null) parts.add('arfcn=${c.arfcn}');
          if (c.pci != null) parts.add('pci=${c.pci}');
          if (c.bandwidthKhz != null) parts.add('bw=${c.bandwidthKhz}k');
          if (c.rsrpDbm != null) parts.add('rsrp=${c.rsrpDbm}');
          if (c.rsrqDb != null) parts.add('rsrq=${c.rsrqDb}');
          if (c.sinrDb != null) parts.add('sinr=${c.sinrDb}');
          return parts.join('/');
        })
        .join('; ');
    _logs.debug('controller', 'Loaded bands for slot ${state.slot}', {
      'families': famSummary,
      'live_channels': state.liveChannels.length.toString(),
      if (liveSummary.isNotEmpty) 'live_rf': liveSummary,
      'stock_verified': _isValidStockSnapshot(state.stockSnapshot, state.snapshot).toString(),
      'has_raw_restore': (state.stockSnapshot.rawRestoreCmd != null).toString(),
    });
  }

  Future<
    ({
      int slot,
      BandsSnapshot snapshot,
      Map<String, Set<String>> staged,
      List<LiveChannelBand> liveChannels,
      StockSnapshot stockSnapshot,
    })
  >
  _fetchValidatedSlotState(int targetSlot, {required bool keepStaged}) async {
    final snap = await _backend.getBands(targetSlot);
    if (snap.slot != targetSlot) {
      throw DaemonException(
        code: 'protocol_error',
        message:
            'Modem returned slot ${snap.slot} for requested slot $targetSlot.',
      );
    }
    final live = await _backend.liveRf(targetSlot);
    final stock = await _resolveOrCaptureStockSnapshot(snap);
    final nextStaged = keepStaged && _snapshot?.slot == targetSlot
        ? {
            for (final e in _staged.entries) e.key: Set<String>.of(e.value),
          }
        : snap.toEnabledSets();
    return (
      slot: targetSlot,
      snapshot: snap,
      staged: nextStaged,
      liveChannels: live,
      stockSnapshot: stock,
    );
  }

  void toggleBand(String rat, String key, bool enabled) {
    final snap = _snapshot;
    if (_busy || _disposed || snap == null || snap.slot != _selectedSlot) {
      return;
    }
    final fam = snap.families.where((f) => f.rat == rat).firstOrNull;
    if (fam == null || !fam.bands.any((b) => b.supported && b.key == key)) {
      return;
    }
    final next = Set<String>.from(_staged[rat] ?? const <String>{});
    if (enabled) {
      next.add(key);
    } else {
      next.remove(key);
    }
    _staged = Map<String, Set<String>>.from(_staged)..[rat] = next;
    _lastNotice = null;
    _safeNotify();
  }

  void selectAllForFamily(String rat) {
    final snap = _snapshot;
    if (_busy || _disposed || snap == null || snap.slot != _selectedSlot) {
      return;
    }
    final fam = snap.families.where((f) => f.rat == rat).firstOrNull;
    if (fam == null) return;
    final allSupported = fam.bands
        .where((b) => b.supported)
        .map((b) => b.key)
        .toSet();
    _staged = Map<String, Set<String>>.from(_staged)..[rat] = allSupported;
    _logs.debug('controller', 'Staged Select All for $rat (${allSupported.length})');
    _safeNotify();
  }

  void deselectAllForFamily(String rat) {
    final snap = _snapshot;
    if (_busy || _disposed || snap == null || snap.slot != _selectedSlot) {
      return;
    }
    _staged = Map<String, Set<String>>.from(_staged)..[rat] = <String>{};
    _logs.debug('controller', 'Staged Deselect All for $rat');
    _safeNotify();
  }

  void discardChanges() {
    final snap = _snapshot;
    if (_busy || _disposed || snap == null || snap.slot != _selectedSlot) {
      return;
    }
    _staged = snap.toEnabledSets();
    _lastNotice = 'Staged edits discarded.';
    _logs.info('controller', 'Discarded staged band edits');
    _safeNotify();
  }

  Future<bool> applyChanges({int? expectedSlot}) async {
    if (_busy || _disposed) return false;
    final snap = _snapshot;
    if (snap == null || snap.slot != _selectedSlot) return false;
    if (expectedSlot != null && expectedSlot != _selectedSlot) {
      _lastError =
          'Active SIM slot changed before applying changes (expected SIM ${expectedSlot + 1}).';
      _safeNotify();
      return false;
    }
    final err = validationError;
    if (err != null) {
      _lastError = err;
      _safeNotify();
      return false;
    }
    final targetSlot = snap.slot;
    final diff = pendingDiffCounts;

    final selection = <String, List<String>>{};
    for (final fam in snap.families) {
      final keys = fam.bands
          .where((b) => _staged[fam.rat]?.contains(b.key) ?? false)
          .map((b) => b.key)
          .toList();
      if (keys.isNotEmpty) {
        selection[fam.rat] = List<String>.unmodifiable(keys);
      }
    }

    final result = await _runExclusive<bool>((epoch) async {
      _lastNotice = null;
      _safeNotify();

      try {
        if (_readOnlyMode) {
          try {
            await _backend.setBands(
              slot: targetSlot,
              selection: selection,
              persistent: false,
              dryRun: true,
              stockSnapshotVerified: hasValidStockSnapshot,
            );
          } on DaemonException catch (e) {
            if (!_isCurrentOp(epoch) || _selectedSlot != targetSlot) {
              return false;
            }
            final preview = e.details?['dry_run_preview_cmd']?.toString();
            _lastNotice = preview != null
                ? 'Read-Only Dry Run: previewed $preview (no modem write).'
                : 'Read-Only Dry Run: write blocked (unlock writes to apply).';
            _logs.info('controller', _lastNotice!);
            return false;
          }
          return false;
        }

        final stock = await _resolveOrCaptureStockSnapshot(snap);
        if (!_isCurrentOp(epoch) ||
            _selectedSlot != targetSlot ||
            !_isValidStockSnapshot(stock, snap)) {
          return false;
        }
        final updated = await _backend.setBands(
          slot: targetSlot,
          selection: selection,
          persistent: false,
          dryRun: false,
          stockSnapshotVerified: true,
        );
        if (updated.slot != targetSlot) {
          throw DaemonException(
            code: 'protocol_error',
            message:
                'Modem returned slot ${updated.slot} after write to slot $targetSlot.',
          );
        }
        final live = await _backend.liveRf(targetSlot);
        if (!_isCurrentOp(epoch) || _selectedSlot != targetSlot) {
          return false;
        }
        _stockSnapshot = stock;
        _snapshot = updated;
        _staged = updated.toEnabledSets();
        _liveChannels = live;

        _logs.info(
          'controller',
          'Applied band changes on SIM ${targetSlot + 1} (+${diff.added} / -${diff.removed})',
        );
        _logs.debug('controller', 'Applied band payload', {
          'slot': targetSlot.toString(),
          'selection': selection.toString(),
        });
        _lastNotice =
            'Applied (+${diff.added} / -${diff.removed}) on SIM ${targetSlot + 1}.';
        return true;
      } on DaemonException catch (e) {
        _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
        _logDaemonException('Apply failed', e);
        return false;
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Apply failed: $e');
        return false;
      }
    });
    return result ?? false;
  }

  Future<bool> resetToStock({int? expectedSlot}) async {
    if (_busy || _disposed) return false;
    final snap = _snapshot;
    if (snap == null || snap.slot != _selectedSlot) return false;
    if (expectedSlot != null && expectedSlot != _selectedSlot) {
      _lastError =
          'Active SIM slot changed before Reset to Stock (expected SIM ${expectedSlot + 1}).';
      _safeNotify();
      return false;
    }
    if (_readOnlyMode) {
      _lastNotice = 'Unlock Read-Only mode first to restore stock bands.';
      _safeNotify();
      return false;
    }
    final stock = _stockSnapshot;
    if (stock == null || !_isValidStockSnapshot(stock, snap)) {
      _lastError =
          'No verified stock snapshot is available for SIM ${_selectedSlot + 1}; refusing Reset to Stock.';
      _logs.error('controller', _lastError!);
      _safeNotify();
      return false;
    }

    final targetSlot = snap.slot;
    final targetSelection = <String, List<String>>{
      for (final entry in stock.selection.entries)
        entry.key: List<String>.unmodifiable(entry.value),
    };
    final rawRestoreCmd = stock.rawRestoreCmd;
    final allowedNetworkTypes = stock.allowedNetworkTypes;

    final result = await _runExclusive<bool>((epoch) async {
      _lastNotice = null;
      _safeNotify();

      try {
        final restored = await _backend.resetStock(
          slot: targetSlot,
          snapshot: targetSelection,
          rawRestoreCmd: rawRestoreCmd,
          allowedNetworkTypes: allowedNetworkTypes,
          persistent: false,
          dryRun: false,
        );
        if (restored.slot != targetSlot) {
          throw DaemonException(
            code: 'protocol_error',
            message:
                'Modem returned slot ${restored.slot} after reset on slot $targetSlot.',
          );
        }
        final live = await _backend.liveRf(targetSlot);
        if (!_isCurrentOp(epoch) || _selectedSlot != targetSlot) {
          return false;
        }
        _snapshot = restored;
        _staged = restored.toEnabledSets();
        _liveChannels = live;
        _logs.info('controller', 'Restored stock bands on SIM ${targetSlot + 1}');
        _lastNotice = 'Restored stock bands on SIM ${targetSlot + 1}.';
        return true;
      } on DaemonException catch (e) {
        _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
        _logDaemonException('Reset to Stock failed', e);
        return false;
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Reset to Stock failed: $e');
        return false;
      }
    });
    return result ?? false;
  }

  Future<void> launchServiceMode() async {
    final component =
        _probe?.fallbackTarget ??
        'com.samsung.android.app.telephonyui/.hiddennetworksetting.MainActivity';
    try {
      await _backend.launchServiceMode(component);
      _logs.info('controller', 'Launched OEM band UI: $component');
    } catch (e) {
      _lastError = 'Failed launching OEM ServiceMode: $e';
      _logs.error('controller', _lastError!);
      notifyListeners();
    }
  }

  void _logDaemonException(String action, DaemonException e) {
    _logs.error('controller', '$action (${e.code}): ${e.message}');
    _logs.debug('controller.error', '$action details', {
      'code': e.code,
      if (e.hint != null) 'hint': e.hint!,
      if (e.details != null && e.details!.isNotEmpty) 'details': e.details.toString(),
    });
  }

  Map<String, dynamic> _asStringMap(Object? raw) {
    if (raw is Map) {
      return Map<String, dynamic>.from(raw);
    }
    return const {};
  }

  String _oemRomVersion(Map<String, dynamic> props) {
    const candidates = [
      'ro.mi.os.version.name',
      'ro.miui.ui.version.name',
      'ro.build.version.oneui',
      'ro.build.version.oplusrom',
      'ro.lineage.version',
    ];
    for (final key in candidates) {
      final v = props[key]?.toString().trim();
      if (v != null && v.isNotEmpty) {
        final inc = props['ro.mi.os.version.incremental']?.toString().trim();
        return inc != null && inc.isNotEmpty && key == 'ro.mi.os.version.name'
            ? '$v ($inc)'
            : '$v ($key)';
      }
    }
    return 'stock/aosp';
  }

  void _emitEnvironmentDiagnostics() {
    final env = _envInfo;
    final props = _asStringMap(env['props']);
    final perms = _asStringMap(env['grantedPermissions']);
    final abis = (env['supportedAbis'] as List?)?.join(',') ?? 'unknown';
    final primaryAbi = (env['supportedAbis'] as List?)?.firstOrNull?.toString() ?? 'unknown';
    final manufacturer = env['manufacturer']?.toString() ?? 'unknown';
    final model = env['model']?.toString() ?? _probe?.deviceModel ?? 'unknown';
    final device = env['device']?.toString() ?? 'unknown';
    final androidRel = env['androidRelease']?.toString() ?? 'unknown';
    final sdkInt = env['sdkInt']?.toString() ?? 'unknown';
    final secPatch = env['securityPatch']?.toString() ?? 'unknown';
    final baseband = env['radioVersion']?.toString() ?? _probe?.basebandVersion ?? 'unknown';
    final romVersion = _oemRomVersion(props);
    final kernelSummary =
        env['kernelRelease']?.toString() ??
        env['kernelVersion']?.toString() ??
        _daemonDiagnostics['kernel_version']?.toString() ??
        'unknown';

    _logs.info('env', 'Device & OS', {
      'device': '$manufacturer $model ($device)',
      'android': '$androidRel (API $sdkInt)',
      'kernel': kernelSummary,
      'rom': romVersion,
      'patch': secPatch,
      'abi': primaryAbi,
      'baseband': baseband,
    });

    final versionName = env['versionName']?.toString() ?? 'unknown';
    final versionCode = env['versionCode']?.toString() ?? '0';
    final buildMode = kReleaseMode ? 'release' : (kProfileMode ? 'profile' : 'debug');
    final hasPhonePerm =
        perms['READ_PHONE_STATE'] ?? _telephonyEnv['hasReadPhoneState'] ?? false;

    _logs.info('env', 'App & Runtime', {
      'version': '$versionName+$versionCode',
      'mode': buildMode,
      'target_sdk': '${env['targetSdk'] ?? 'unknown'}',
      'read_phone_state': hasPhonePerm.toString(),
    });

    _logs.info('env', 'Root & SELinux', {
      'granted': _rootGranted.toString(),
      'manager': _rootManager,
      'enforce': _selinuxEnforce,
      'app_ctx': env['appSelinuxContext']?.toString() ?? 'unknown',
      'root_ctx': _selinuxContext,
    });

    final simSummary = _simSlots.isEmpty
        ? 'none'
        : _simSlots
              .map(
                (s) =>
                    'SIM${s.slot + 1}:${s.mcc}-${s.mnc}(${s.carrierName.isNotEmpty ? s.carrierName : s.displayName})',
              )
              .join(';');

    _logs.info('env', 'Telephony & SIM', {
      'modems':
          '${_telephonyEnv['activeModemCount'] ?? 'unknown'}/${_telephonyEnv['supportedModemCount'] ?? 'unknown'}',
      'airplane': '${_telephonyEnv['airplaneModeOn'] ?? 'unknown'}',
      'sims': _simSlots.length.toString(),
      'carriers': simSummary,
    });

    _logs.debug('env.build', 'Build & ROM details', {
      if (env['fingerprint'] != null) 'fingerprint': '${env['fingerprint']}',
      if (env['buildDisplay'] != null) 'display': '${env['buildDisplay']}',
      if (env['buildType'] != null) 'type': '${env['buildType']}',
      if (env['buildTags'] != null) 'tags': '${env['buildTags']}',
      if (env['incremental'] != null) 'incremental': '${env['incremental']}',
      'abis': abis,
      if (env['socManufacturer'] != null) 'soc_mfg': '${env['socManufacturer']}',
      if (env['socModel'] != null) 'soc_model': '${env['socModel']}',
      if (env['sku'] != null) 'sku': '${env['sku']}',
      for (final k in const [
        'ro.boot.slot_suffix',
        'ro.boot.verifiedbootstate',
        'ro.boot.flash.locked',
        'ro.treble.enabled',
        'ro.vndk.version',
        'ro.board.platform',
      ])
        if (props[k] != null) k: '${props[k]}',
    });

    _logs.debug('env.hw', 'Kernel, CPU & System', {
      if (env['kernelVersion'] != null) 'kernel': '${env['kernelVersion']}',
      if (env['osArch'] != null) 'arch': '${env['osArch']}',
      if (env['cpuCores'] != null) 'cores': '${env['cpuCores']}',
      if (env['cpuHardware'] != null) 'cpu_hw': '${env['cpuHardware']}',
      if (env['ramTotalMb'] != null)
        'ram_mb': '${env['ramAvailMb'] ?? '?'}/${env['ramTotalMb']}',
      if (env['lowMemory'] != null) 'low_mem': '${env['lowMemory']}',
      if (env['storageTotalMb'] != null)
        'storage_mb': '${env['storageAvailMb'] ?? '?'}/${env['storageTotalMb']}',
      if (env['uptimeSeconds'] != null) 'uptime_s': '${env['uptimeSeconds']}',
      if (env['batteryPct'] != null)
        'battery':
            '${env['batteryPct']}% (${env['batteryStatus'] ?? '?'}, ${env['batteryTempC'] ?? '?'}C, ${env['batteryVoltageMv'] ?? '?'}mV)',
      if (env['thermalStatus'] != null) 'thermal': '${env['thermalStatus']}',
      if (env['locale'] != null) 'locale': '${env['locale']}',
      if (env['timeZone'] != null)
        'tz': '${env['timeZone']} (${env['timeZoneOffsetMinutes'] ?? 0}m)',
    });

    _logs.debug('env.app', 'App & bandd binary', {
      if (env['packageName'] != null) 'pkg': '${env['packageName']}',
      if (env['minSdk'] != null) 'min_sdk': '${env['minSdk']}',
      if (env['targetSdk'] != null) 'target_sdk': '${env['targetSdk']}',
      if (env['installerPackage'] != null) 'installer': '${env['installerPackage']}',
      if (env['processPid'] != null) 'pid': '${env['processPid']}',
      if (env['processUid'] != null) 'uid': '${env['processUid']}',
      if (env['banddExists'] != null) 'bandd_exists': '${env['banddExists']}',
      if (env['banddExecutable'] != null) 'bandd_exec': '${env['banddExecutable']}',
      if (env['banddSizeBytes'] != null) 'bandd_bytes': '${env['banddSizeBytes']}',
      if (env['firstInstallTimeUtc'] != null)
        'installed': '${env['firstInstallTimeUtc']}',
      if (env['lastUpdateTimeUtc'] != null) 'updated': '${env['lastUpdateTimeUtc']}',
      if (_rootIdLine != 'unknown') 'root_id': _rootIdLine,
    });

    _logs.debug('env.telephony', 'TelephonyManager state', {
      if (_telephonyEnv['phoneType'] != null) 'phone_type': '${_telephonyEnv['phoneType']}',
      if (_telephonyEnv['dataNetworkType'] != null)
        'data_rat': '${_telephonyEnv['dataNetworkType']}',
      if (_telephonyEnv['voiceNetworkType'] != null)
        'voice_rat': '${_telephonyEnv['voiceNetworkType']}',
      if (_telephonyEnv['defaultDataSubId'] != null)
        'data_sub': '${_telephonyEnv['defaultDataSubId']}',
      if (_telephonyEnv['defaultVoiceSubId'] != null)
        'voice_sub': '${_telephonyEnv['defaultVoiceSubId']}',
      if (_telephonyEnv['defaultSmsSubId'] != null)
        'sms_sub': '${_telephonyEnv['defaultSmsSubId']}',
      if (_telephonyEnv['simStates'] != null) 'sim_states': '${_telephonyEnv['simStates']}',
      if ((_telephonyEnv['simOperator']?.toString() ?? '').isNotEmpty)
        'sim_op': '${_telephonyEnv['simOperator']} (${_telephonyEnv['simOperatorName'] ?? ''})',
      if ((_telephonyEnv['networkOperator']?.toString() ?? '').isNotEmpty)
        'net_op':
            '${_telephonyEnv['networkOperator']} (${_telephonyEnv['networkOperatorName'] ?? ''})',
    });

    for (final s in _simSlots) {
      _logs.debug('env.sim', 'SIM ${s.slot + 1} metadata', {
        'slot': s.slot.toString(),
        'sub_id': s.subscriptionId.toString(),
        'display': s.displayName,
        'carrier': s.carrierName,
        'mcc': s.mcc,
        'mnc': s.mnc,
      });
    }
  }

  Future<void> _collectAndLogDaemonDiagnostics(ProbeInfo probe) async {
    try {
      final diag = await _backend.diagnostics();
      _daemonDiagnostics = diag;
      if (diag.isNotEmpty) {
        _logs.debug('daemon.diag', 'Daemon runtime diagnostics', {
          if (diag['uid'] != null) 'uid': '${diag['uid']}',
          if (diag['gid'] != null) 'gid': '${diag['gid']}',
          if (diag['pid'] != null) 'pid': '${diag['pid']}',
          if (diag['selinux_enforce'] != null) 'enforce': '${diag['selinux_enforce']}',
          if (diag['kernel_version'] != null) 'kernel': '${diag['kernel_version']}',
        });

        final props = _asStringMap(diag['props']);
        if (props.isNotEmpty) {
          _logs.debug(
            'daemon.props',
            'Daemon allowlisted Android properties',
            props.map((k, v) => MapEntry(k, v.toString())),
          );
        }
        final nodes = _asStringMap(diag['nodes']);
        if (nodes.isNotEmpty) {
          _logs.debug(
            'daemon.nodes',
            'Modem device nodes and SELinux labels',
            nodes.map((k, v) => MapEntry(k, v.toString())),
          );
        }
        final procs = _asStringMap(diag['modem_processes']);
        if (procs.isNotEmpty) {
          _logs.debug(
            'daemon.procs',
            'Running modem/RIL processes',
            procs.map((k, v) => MapEntry('pid_$k', v.toString())),
          );
        }
        final services = diag['radio_services'];
        if (services is List && services.isNotEmpty) {
          _logs.debug('daemon.services', 'Registered radio Binder services', {
            'count': services.length.toString(),
            'services': services.take(15).join(' ; '),
          });
        }
      }
    } catch (e) {
      _logs.debug('daemon.diag', 'Daemon diagnostics RPC failed: $e');
    }

    if (probe.backend == 'mediatek_at') {
      try {
        final mtk = await _backend.probeOemMtkService(0);
        _mtkServiceProbe = mtk;
        if (mtk.isNotEmpty) {
          _logs.debug(
            'daemon.mtk_oem',
            'OEM MTK RootService probe',
            mtk.map((k, v) => MapEntry(k, v.toString())),
          );
        }
      } catch (e) {
        _logs.debug('daemon.mtk_oem', 'OEM MTK RootService probe failed: $e');
      }
    }
  }

  Future<String> buildDiagnosticsHeader() async {
    final env = _envInfo;
    final envProps = _asStringMap(env['props']);
    final perms = _asStringMap(env['grantedPermissions']);
    final diag = _daemonDiagnostics;
    final diagProps = _asStringMap(diag['props']);
    final diagNodes = _asStringMap(diag['nodes']);
    final diagProcs = _asStringMap(diag['modem_processes']);
    final diagServices = diag['radio_services'];
    final buildMode = kReleaseMode ? 'release' : (kProfileMode ? 'profile' : 'debug');
    final versionName = env['versionName']?.toString() ?? 'unknown';
    final versionCode = env['versionCode']?.toString() ?? '0';

    final lines = <String>[
      '[App & Runtime]',
      'App: Band Selector $versionName+$versionCode ($buildMode)',
      'Package: ${env['packageName'] ?? 'io.github.femdiya.bandselector'} (minSdk=${env['minSdk'] ?? '?'}, targetSdk=${env['targetSdk'] ?? '?'})',
      'Installer: ${env['installerPackage'] ?? 'unknown'}',
      'Process: pid=${env['processPid'] ?? '?'} uid=${env['processUid'] ?? '?'} appCtx=${env['appSelinuxContext'] ?? 'unknown'}',
      'Permissions: READ_PHONE_STATE=${perms['READ_PHONE_STATE'] ?? _telephonyEnv['hasReadPhoneState'] ?? '?'}',
      'bandd Binary: exists=${env['banddExists'] ?? '?'} exec=${env['banddExecutable'] ?? '?'} bytes=${env['banddSizeBytes'] ?? '?'}',
      '',
      '[Device & OS]',
      'Device: ${env['manufacturer'] ?? '?'} ${env['brand'] ?? ''} ${env['model'] ?? _probe?.deviceModel ?? '?'} (${env['device'] ?? '?'}/${env['product'] ?? '?'})',
      'Android: ${env['androidRelease'] ?? '?'} (API ${env['sdkInt'] ?? '?'}, patch=${env['securityPatch'] ?? '?'}, inc=${env['incremental'] ?? '?'})',
      'OEM ROM: ${_oemRomVersion(envProps)}',
      'Build: display=${env['buildDisplay'] ?? '?'} type=${env['buildType'] ?? '?'} tags=${env['buildTags'] ?? '?'}',
      'Fingerprint: ${env['fingerprint'] ?? 'unknown'}',
      'SoC Props: board=${env['board'] ?? '?'} hw=${env['hardware'] ?? '?'} platform=${envProps['ro.board.platform'] ?? diagProps['ro.board.platform'] ?? '?'} soc=${env['socManufacturer'] ?? '?'}/${env['socModel'] ?? '?'}',
      'ABIs: ${(env['supportedAbis'] as List?)?.join(', ') ?? 'unknown'}',
      'Boot: slot=${envProps['ro.boot.slot_suffix'] ?? diagProps['ro.boot.slot_suffix'] ?? '?'} verified=${envProps['ro.boot.verifiedbootstate'] ?? '?'} locked=${envProps['ro.boot.flash.locked'] ?? '?'} treble=${envProps['ro.treble.enabled'] ?? '?'} vndk=${envProps['ro.vndk.version'] ?? '?'}',
      'Baseband: ${env['radioVersion'] ?? _probe?.basebandVersion ?? 'unknown'}',
      '',
      '[Hardware & Kernel]',
      'Kernel: ${env['kernelVersion'] ?? diag['kernel_version'] ?? 'unknown'}',
      'CPU: arch=${env['osArch'] ?? '?'} cores=${env['cpuCores'] ?? '?'} hw=${env['cpuHardware'] ?? '?'}',
      'Memory: RAM ${env['ramAvailMb'] ?? '?'}/${env['ramTotalMb'] ?? '?'} MB (lowMem=${env['lowMemory'] ?? '?'})',
      'Storage: ${env['storageAvailMb'] ?? '?'}/${env['storageTotalMb'] ?? '?'} MB free',
      'Power & Thermal: uptime=${env['uptimeSeconds'] ?? '?'}s battery=${env['batteryPct'] ?? '?'}% (${env['batteryStatus'] ?? '?'}, ${env['batteryTempC'] ?? '?'}C, ${env['batteryVoltageMv'] ?? '?'}mV) thermal=${env['thermalStatus'] ?? '?'}',
      'Locale & TZ: ${env['locale'] ?? '?'} / ${env['timeZone'] ?? '?'} (offset=${env['timeZoneOffsetMinutes'] ?? '?'}m)',
      '',
      '[Root & SELinux]',
      'RootGranted: $_rootGranted (manager=$_rootManager, rootCtx=$_selinuxContext, enforce=$_selinuxEnforce)',
      if (_rootIdLine != 'unknown') 'RootId: $_rootIdLine',
      if (diag.isNotEmpty)
        'Daemon: uid=${diag['uid'] ?? '?'} gid=${diag['gid'] ?? '?'} pid=${diag['pid'] ?? '?'} enforce=${diag['selinux_enforce'] ?? '?'}',
      '',
      '[Modem & Daemon]',
      if (_probe != null) ...[
        'Backend: ${_probe!.backend} (${_probe!.socFamily}, tier=${_probe!.tier}, readOnly=${_probe!.readOnlyBackend})',
        'Transport: ${_probe!.transport}',
        'Persistence: ${_probe!.persistence.name} (nrSplit=${_probe!.nrSplitSupported})',
        if (_probe!.fallbackTarget != null) 'FallbackTarget: ${_probe!.fallbackTarget}',
        if (_probe!.sepolicyHint != null) 'SepolicyHint: ${_probe!.sepolicyHint}',
      ] else
        'Backend: not initialized',
      if (_mtkServiceProbe.isNotEmpty) 'OEM MTK Probe: $_mtkServiceProbe',
      if (diagNodes.isNotEmpty) ...[
        'Device Nodes:',
        for (final entry in diagNodes.entries) '  ${entry.key}: ${entry.value}',
      ],
      if (diagProcs.isNotEmpty)
        'Modem Processes: ${diagProcs.entries.map((e) => '${e.value}(${e.key})').join(', ')}',
      if (diagServices is List && diagServices.isNotEmpty)
        'Radio Services (${diagServices.length}): ${diagServices.take(15).join('; ')}',
      if (diagProps.isNotEmpty) ...[
        'Daemon Props:',
        for (final entry in diagProps.entries) '  ${entry.key}=${entry.value}',
      ],
      '',
      '[Telephony & SIM]',
      'Modems: active=${_telephonyEnv['activeModemCount'] ?? '?'} supported=${_telephonyEnv['supportedModemCount'] ?? '?'} phoneType=${_telephonyEnv['phoneType'] ?? '?'} airplane=${_telephonyEnv['airplaneModeOn'] ?? '?'}',
      'Network: dataRat=${_telephonyEnv['dataNetworkType'] ?? '?'} voiceRat=${_telephonyEnv['voiceNetworkType'] ?? '?'} simOp=${_telephonyEnv['simOperator'] ?? ''} netOp=${_telephonyEnv['networkOperator'] ?? ''}',
      'SIM States: ${_telephonyEnv['simStates'] ?? '{}'} (defaultDataSub=${_telephonyEnv['defaultDataSubId'] ?? '?'})',
      for (final s in _simSlots)
        'SIM ${s.slot + 1}: sub=${s.subscriptionId} display=${s.displayName} carrier=${s.carrierName} mcc=${s.mcc} mnc=${s.mnc}',
      '',
      '[Active State & Snapshot]',
      'SelectedSlot: $_selectedSlot | ReadOnlyMode: $_readOnlyMode',
      'StockSnapshotVerified: $hasValidStockSnapshot',
      if (_stockSnapshot?.rawRestoreCmd != null)
        'StockRestoreCmd: ${_stockSnapshot!.rawRestoreCmd}',
      if (_snapshot?.allowedNetworkTypes != null || _stockSnapshot?.allowedNetworkTypes != null)
        'AllowedNetworkTypes: active=${_snapshot?.allowedNetworkTypes ?? '?'} stock=${_stockSnapshot?.allowedNetworkTypes ?? '?'}',
      if (_liveChannels.isNotEmpty)
        'LiveRF: ${_liveChannels.map((c) => '${c.code}(${c.role},arfcn=${c.arfcn ?? '?'},pci=${c.pci ?? '?'},bw=${c.bandwidthKhz ?? '?'},rsrp=${c.rsrpDbm ?? '?'},rsrq=${c.rsrqDb ?? '?'},sinr=${c.sinrDb ?? '?'})').join('; ')}',
    ];
    return PiiRedactor.redact(lines.join('\n'));
  }

  Future<bool> exportLogsSaveAs() async {
    final exporter = _exporter;
    if (exporter == null) return false;
    final header = await buildDiagnosticsHeader();
    final file = await _logs.buildExportFile(header);
    final name = file.uri.pathSegments.last;
    return exporter.saveAsTxt(suggestedFileName: name, sourcePath: file.path);
  }

  Future<bool> exportLogsShare() async {
    final exporter = _exporter;
    if (exporter == null) return false;
    final header = await buildDiagnosticsHeader();
    final file = await _logs.buildExportFile(header);
    return exporter.shareTxt(sourcePath: file.path);
  }

  Future<StockSnapshot> _resolveOrCaptureStockSnapshot(BandsSnapshot snap) async {
    final deviceId = _deviceId?.trim() ?? '';
    if (deviceId.isEmpty) {
      throw const DaemonException(
        code: 'stock_snapshot_required',
        message: 'Device origin identity unavailable; refusing unverified stock snapshot.',
      );
    }

    final existing = await _snapshots.load(
      snap.slot,
      backend: snap.backend,
      deviceId: deviceId,
    );
    if (existing != null && _isValidStockSnapshot(existing, snap)) {
      return existing;
    }
    final created = StockSnapshot(
      slot: snap.slot,
      backend: snap.backend,
      capturedAt: DateTime.now().toUtc(),
      selection: snap.toSelectionMap(),
      deviceId: deviceId,
      rawRestoreCmd: snap.rawRestoreCmd,
      allowedNetworkTypes: snap.allowedNetworkTypes,
    );
    final verified = await _snapshots.saveAtomicAndVerify(created);
    if (!_isValidStockSnapshot(verified, snap)) {
      throw const DaemonException(
        code: 'stock_snapshot_required',
        message: 'Captured stock snapshot failed validation.',
      );
    }
    _logs.info(
      'snapshot',
      'Captured verified stock snapshot for SIM ${snap.slot + 1}'
          '${verified.rawRestoreCmd != null ? " | Restore cmd: ${verified.rawRestoreCmd}" : ""}',
    );
    return verified;
  }

  @override
  void dispose() {
    _disposed = true;
    _opEpoch++;
    _logSub?.cancel();
    super.dispose();
  }
}
