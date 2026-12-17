import 'dart:async';

import 'package:flutter/foundation.dart';

import '../models/band_models.dart';
import '../services/daemon_client.dart';
import '../services/log_store.dart';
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
  bool _disposed = false;
  int _opEpoch = 0;
  bool _readOnlyMode = true;
  bool _rootGranted = false;
  String _rootManager = 'unknown';
  String _selinuxContext = 'unknown';
  String? _deviceId;
  String? _activeMockProfile;
  String? _lastError;
  String? _lastNotice;

  ProbeInfo? _probe;
  BandsSnapshot? _snapshot;
  StockSnapshot? _stockSnapshot;
  List<SimSlotInfo> _simSlots = const [];
  List<LiveChannelBand> _liveChannels = const [];
  int _selectedSlot = 0;

  final Map<int, StockSnapshot> _mockStockSnapshots = {};
  Map<String, Set<String>> _staged = {};

  bool _isMockBackend(String backend) =>
      _activeMockProfile != null || backend.startsWith('mock_');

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
    if (!_isMockBackend(snap.backend)) {
      final currentDeviceId = _deviceId?.trim() ?? '';
      if (currentDeviceId.isEmpty || existing.deviceId != currentDeviceId) {
        return false;
      }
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
  String? get activeMockProfile => _activeMockProfile;
  String? get lastError => _lastError;
  String? get lastNotice => _lastNotice;
  ProbeInfo? get probe => _probe;
  BandsSnapshot? get snapshot => _snapshot;
  StockSnapshot? get stockSnapshot => _stockSnapshot;
  List<SimSlotInfo> get simSlots => _simSlots;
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

  Future<void> initialize({String? mockProfile}) async {
    await _runExclusive((epoch) async {
      _logSub ??= _backend.logEvents.listen(_logs.logFromEvent);
      _activeMockProfile = mockProfile;
      _deviceId = null;
      _probe = null;
      _simSlots = const [];
      _selectedSlot = 0;
      _mockStockSnapshots.clear();
      _clearSlotState();
      _safeNotify();

      try {
        final status = await _backend.rootStatus();
        if (!_isCurrentOp(epoch)) return;
        _rootGranted = status['granted'] as bool? ?? false;
        _rootManager = status['manager'] as String? ?? 'none';
        _selinuxContext = status['selinux'] as String? ?? 'unknown';
        final rawDeviceId = (status['deviceId'] as String?)?.trim();
        _deviceId = (rawDeviceId == null || rawDeviceId.isEmpty)
            ? null
            : rawDeviceId;

        if (!_rootGranted && mockProfile == null) {
          _logs.warn(
            'controller',
            'Root (su) not granted; hardware band control unavailable',
            {'selinux': _selinuxContext},
          );
          _lastError =
              'Root access (su) is required for modem access. Grant su or open Demo Mock from the menu.';
          return;
        }

        await _backend.start(mockProfile: mockProfile);
        if (!_isCurrentOp(epoch)) return;
        final probe = await _backend.probe();
        if (!_isCurrentOp(epoch)) return;
        final slots = await _backend.getSimSlots();
        if (!_isCurrentOp(epoch)) return;

        _probe = probe;
        _simSlots = slots;
        _logs.info('controller', 'Connected to ${probe.socFamily}', {
          'backend': probe.backend,
          'transport': probe.transport,
        });

        const initialSlot = 0;
        final state = await _fetchValidatedSlotState(
          initialSlot,
          keepStaged: false,
        );
        if (!_isCurrentOp(epoch)) return;
        _commitSlotState(state);
      } on DaemonException catch (e) {
        _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
        _logs.error('controller', 'Init failed (${e.code}): ${e.message}');
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Init failed: $e');
      }
    });
  }

  Future<void> startMockMode(String profile) => initialize(mockProfile: profile);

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
        _logs.error('controller', 'Band refresh failed (${e.code}): ${e.message}');
      } catch (e) {
        _lastError = e.toString();
        _logs.error('controller', 'Band refresh failed: $e');
      }
    });
  }

  Future<void> refreshBands({bool keepStaged = false}) async {
    if (_busy || _disposed) return;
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
        _logs.error('controller', 'Band refresh failed (${e.code}): ${e.message}');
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
    if (_isMockBackend(state.snapshot.backend)) {
      _mockStockSnapshots[state.slot] = state.stockSnapshot;
    }
    _logs.debug('controller', 'Loaded bands for slot ${state.slot}', {
      'families': state.snapshot.families.length.toString(),
      'live_channels': state.liveChannels.length.toString(),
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
        if (_isMockBackend(updated.backend)) {
          _mockStockSnapshots[targetSlot] = stock;
        }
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
        _logs.error('controller', 'Apply failed (${e.code}): ${e.message}');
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

    final result = await _runExclusive<bool>((epoch) async {
      _lastNotice = null;
      _safeNotify();

      try {
        final restored = await _backend.resetStock(
          slot: targetSlot,
          snapshot: targetSelection,
          rawRestoreCmd: rawRestoreCmd,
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
        _logs.error('controller', 'Reset to Stock failed (${e.code}): ${e.message}');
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

  Future<String> buildDiagnosticsHeader() async {
    final lines = <String>[
      'App: Band Selector 0.1.0+1',
      'RootGranted: $_rootGranted (manager=$_rootManager, selinux=$_selinuxContext)',
      'SelectedSlot: $_selectedSlot',
      'ReadOnlyMode: $_readOnlyMode',
      if (_probe != null) ...[
        'Backend: ${_probe!.backend} (${_probe!.socFamily}, tier=${_probe!.tier})',
        'Transport: ${_probe!.transport}',
        'Persistence: ${_probe!.persistence.name}',
        if (_probe!.deviceModel != null) 'Model: ${_probe!.deviceModel}',
        if (_probe!.basebandVersion != null)
          'Baseband: ${_probe!.basebandVersion}',
      ],
      if (_stockSnapshot?.rawRestoreCmd != null)
        'StockRestoreCmd: ${_stockSnapshot!.rawRestoreCmd}',
    ];
    return lines.join('\n');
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
    if (_isMockBackend(snap.backend)) {
      final existing = _mockStockSnapshots[snap.slot];
      if (existing != null && _isValidStockSnapshot(existing, snap)) {
        return existing;
      }
      final created = StockSnapshot(
        slot: snap.slot,
        backend: snap.backend,
        capturedAt: DateTime.now().toUtc(),
        selection: snap.toSelectionMap(),
        deviceId: _deviceId,
        rawRestoreCmd: snap.rawRestoreCmd,
      );
      if (!_isValidStockSnapshot(created, snap)) {
        throw const DaemonException(
          code: 'stock_snapshot_required',
          message: 'Verified stock snapshot cannot be empty.',
        );
      }
      return created;
    }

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
