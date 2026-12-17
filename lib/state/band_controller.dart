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
  bool _readOnlyMode = true;
  bool _rootGranted = false;
  String _rootManager = 'unknown';
  String _selinuxContext = 'unknown';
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
    if (_busy) return;
    _logSub ??= _backend.logEvents.listen(_logs.logFromEvent);
    _activeMockProfile = mockProfile;
    _probe = null;
    _simSlots = const [];
    _selectedSlot = 0;
    _mockStockSnapshots.clear();
    _clearSlotState();
    _busy = true;
    _lastError = null;
    notifyListeners();

    try {
      final status = await _backend.rootStatus();
      _rootGranted = status['granted'] as bool? ?? false;
      _rootManager = status['manager'] as String? ?? 'none';
      _selinuxContext = status['selinux'] as String? ?? 'unknown';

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
      _probe = await _backend.probe();
      _simSlots = await _backend.getSimSlots();
      _logs.info('controller', 'Connected to ${_probe!.socFamily}', {
        'backend': _probe!.backend,
        'transport': _probe!.transport,
      });

      await _loadBandsForSlot(_selectedSlot, keepStaged: false);
    } on DaemonException catch (e) {
      _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
      _logs.error('controller', 'Init failed (${e.code}): ${e.message}');
    } catch (e) {
      _lastError = e.toString();
      _logs.error('controller', 'Init failed: $e');
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  Future<void> startMockMode(String profile) => initialize(mockProfile: profile);

  void setReadOnlyMode(bool readOnly) {
    if (_busy) return;
    _readOnlyMode = readOnly;
    _logs.info(
      'controller',
      readOnly
          ? 'Read-Only / Dry-Run mode enabled'
          : 'Write access unlocked (Read-Only mode disabled)',
    );
    notifyListeners();
  }

  Future<void> selectSlot(int slot) async {
    if (_busy || _selectedSlot == slot) return;
    _selectedSlot = slot;
    _clearSlotState();
    _logs.info('controller', 'Switched active SIM slot to SIM ${slot + 1}');
    await _runSlotLoad(slot, keepStaged: false);
  }

  Future<void> refreshBands({bool keepStaged = false}) async {
    if (_busy) return;
    await _runSlotLoad(_selectedSlot, keepStaged: keepStaged);
  }

  Future<void> _runSlotLoad(int targetSlot, {required bool keepStaged}) async {
    _busy = true;
    _lastError = null;
    notifyListeners();

    try {
      await _loadBandsForSlot(targetSlot, keepStaged: keepStaged);
    } on DaemonException catch (e) {
      _lastError = e.hint != null ? '${e.message}\n${e.hint}' : e.message;
      _logs.error('controller', 'Band refresh failed (${e.code}): ${e.message}');
    } catch (e) {
      _lastError = e.toString();
      _logs.error('controller', 'Band refresh failed: $e');
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  Future<void> _loadBandsForSlot(
    int targetSlot, {
    required bool keepStaged,
  }) async {
    final snap = await _backend.getBands(targetSlot);
    if (snap.slot != targetSlot) {
      throw DaemonException(
        code: 'protocol_error',
        message:
            'Modem returned slot ${snap.slot} for requested slot $targetSlot.',
      );
    }
    _snapshot = snap;
    if (!keepStaged) {
      _staged = snap.toEnabledSets();
    }
    _liveChannels = await _backend.liveRf(targetSlot);
    await _ensureStockSnapshotSaved(snap);
    _logs.debug('controller', 'Loaded bands for slot $targetSlot', {
      'families': snap.families.length.toString(),
      'live_channels': _liveChannels.length.toString(),
    });
  }

  void toggleBand(String rat, String key, bool enabled) {
    if (_busy) return;
    final next = Set<String>.from(_staged[rat] ?? const <String>{});
    if (enabled) {
      next.add(key);
    } else {
      next.remove(key);
    }
    _staged = Map<String, Set<String>>.from(_staged)..[rat] = next;
    _lastNotice = null;
    notifyListeners();
  }

  void selectAllForFamily(String rat) {
    if (_busy) return;
    final fam = _snapshot?.families.where((f) => f.rat == rat).firstOrNull;
    if (fam == null) return;
    final allSupported = fam.bands
        .where((b) => b.supported)
        .map((b) => b.key)
        .toSet();
    _staged = Map<String, Set<String>>.from(_staged)..[rat] = allSupported;
    _logs.debug('controller', 'Staged Select All for $rat (${allSupported.length})');
    notifyListeners();
  }

  void deselectAllForFamily(String rat) {
    if (_busy) return;
    _staged = Map<String, Set<String>>.from(_staged)..[rat] = <String>{};
    _logs.debug('controller', 'Staged Deselect All for $rat');
    notifyListeners();
  }

  void discardChanges() {
    if (_busy) return;
    final snap = _snapshot;
    if (snap == null) return;
    _staged = snap.toEnabledSets();
    _lastNotice = 'Staged edits discarded.';
    _logs.info('controller', 'Discarded staged band edits');
    notifyListeners();
  }

  Future<bool> applyChanges() async {
    if (_busy) return false;
    final err = validationError;
    if (err != null) {
      _lastError = err;
      notifyListeners();
      return false;
    }
    final snap = _snapshot;
    if (snap == null || snap.slot != _selectedSlot) return false;
    final targetSlot = snap.slot;
    final diff = pendingDiffCounts;

    final selection = <String, List<String>>{};
    for (final fam in snap.families) {
      final keys = fam.bands
          .where((b) => _staged[fam.rat]?.contains(b.key) ?? false)
          .map((b) => b.key)
          .toList();
      if (keys.isNotEmpty) {
        selection[fam.rat] = keys;
      }
    }

    _busy = true;
    _lastError = null;
    _lastNotice = null;
    notifyListeners();

    try {
      if (_readOnlyMode) {
        try {
          await _backend.setBands(
            slot: targetSlot,
            selection: selection,
            persistent: false,
            dryRun: true,
            stockSnapshotVerified:
                _stockSnapshot != null &&
                _isValidStockSnapshot(_stockSnapshot!, snap),
          );
        } on DaemonException catch (e) {
          final preview = e.details?['dry_run_preview_cmd']?.toString();
          _lastNotice = preview != null
              ? 'Read-Only Dry Run: previewed $preview (no modem write).'
              : 'Read-Only Dry Run: write blocked (unlock writes to apply).';
          _logs.info('controller', _lastNotice!);
          return false;
        }
        return false;
      }

      final stock = await _ensureStockSnapshotSaved(snap);
      final updated = await _backend.setBands(
        slot: targetSlot,
        selection: selection,
        persistent: false,
        dryRun: false,
        stockSnapshotVerified: stock.selection.isNotEmpty,
      );
      if (updated.slot != targetSlot) {
        throw DaemonException(
          code: 'protocol_error',
          message:
              'Modem returned slot ${updated.slot} after write to slot $targetSlot.',
        );
      }
      _snapshot = updated;
      _staged = updated.toEnabledSets();
      _liveChannels = await _backend.liveRf(targetSlot);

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
    } finally {
      _busy = false;
      notifyListeners();
    }
  }

  Future<bool> resetToStock() async {
    if (_busy) return false;
    final snap = _snapshot;
    if (snap == null || snap.slot != _selectedSlot) return false;
    if (_readOnlyMode) {
      _lastNotice = 'Unlock Read-Only mode first to restore stock bands.';
      notifyListeners();
      return false;
    }
    final targetSlot = snap.slot;
    final validStock =
        _stockSnapshot != null && _isValidStockSnapshot(_stockSnapshot!, snap)
        ? _stockSnapshot
        : null;

    final targetSelection =
        validStock?.selection ??
        {
          for (final fam in snap.families)
            if (fam.bands.any((b) => b.supported))
              fam.rat: fam.bands
                  .where((b) => b.supported)
                  .map((b) => b.key)
                  .toList(),
        };

    _busy = true;
    _lastError = null;
    _lastNotice = null;
    notifyListeners();

    try {
      final restored = await _backend.resetStock(
        slot: targetSlot,
        snapshot: targetSelection,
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
      _snapshot = restored;
      _staged = restored.toEnabledSets();
      _liveChannels = await _backend.liveRf(targetSlot);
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
    } finally {
      _busy = false;
      notifyListeners();
    }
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

  Future<StockSnapshot> _ensureStockSnapshotSaved(BandsSnapshot snap) async {
    if (_isMockBackend(snap.backend)) {
      final existing = _mockStockSnapshots[snap.slot];
      if (existing != null && _isValidStockSnapshot(existing, snap)) {
        _stockSnapshot = existing;
        return existing;
      }
      final created = StockSnapshot(
        slot: snap.slot,
        backend: snap.backend,
        capturedAt: DateTime.now().toUtc(),
        selection: snap.toSelectionMap(),
        rawRestoreCmd: snap.rawRestoreCmd,
      );
      if (created.selection.isEmpty) {
        throw const DaemonException(
          code: 'stock_snapshot_required',
          message: 'Verified stock snapshot cannot be empty.',
        );
      }
      _mockStockSnapshots[snap.slot] = created;
      _stockSnapshot = created;
      return created;
    }

    final existing = await _snapshots.load(snap.slot, backend: snap.backend);
    if (existing != null && _isValidStockSnapshot(existing, snap)) {
      _stockSnapshot = existing;
      return existing;
    }
    final created = StockSnapshot(
      slot: snap.slot,
      backend: snap.backend,
      capturedAt: DateTime.now().toUtc(),
      selection: snap.toSelectionMap(),
      rawRestoreCmd: snap.rawRestoreCmd,
    );
    final verified = await _snapshots.saveAtomicAndVerify(created);
    _stockSnapshot = verified;
    _logs.info(
      'snapshot',
      'Captured verified stock snapshot for SIM ${snap.slot + 1}'
          '${verified.rawRestoreCmd != null ? " | Restore cmd: ${verified.rawRestoreCmd}" : ""}',
    );
    return verified;
  }

  @override
  void dispose() {
    _logSub?.cancel();
    super.dispose();
  }
}
