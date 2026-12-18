import 'dart:convert';
import 'dart:io';

import 'package:path_provider/path_provider.dart';

import '../models/band_models.dart';

class StockSnapshotStore {
  StockSnapshotStore({this._dirProvider});

  static int _tmpSeq = 0;

  final Future<Directory> Function()? _dirProvider;

  String _sanitizeBackend(String backend) {
    final trimmed = backend.trim();
    if (trimmed.isEmpty) {
      throw const DaemonException(
        code: 'stock_snapshot_required',
        message: 'Stock snapshot requires a non-empty backend identifier.',
      );
    }
    return trimmed.replaceAll(RegExp(r'[^a-zA-Z0-9_-]'), '_');
  }

  Future<Directory> _snapshotsDir() async {
    final base = _dirProvider != null
        ? await _dirProvider()
        : await getApplicationSupportDirectory();
    final dir = Directory('${base.path}${Platform.pathSeparator}snapshots');
    await dir.create(recursive: true);
    return dir;
  }

  Future<File> _scopedSlotFile(int slot, String backend) async {
    final dir = await _snapshotsDir();
    final safeBackend = _sanitizeBackend(backend);
    return File(
      '${dir.path}${Platform.pathSeparator}stock_snapshot_${safeBackend}_slot_$slot.json',
    );
  }

  Future<File> _legacySlotFile(int slot) async {
    final dir = await _snapshotsDir();
    return File(
      '${dir.path}${Platform.pathSeparator}stock_snapshot_slot_$slot.json',
    );
  }

  Future<StockSnapshot?> _readSnapshot(File file) async {
    if (!await file.exists()) return null;
    try {
      final raw = await file.readAsString();
      final decoded = jsonDecode(raw) as Map<String, dynamic>;
      return StockSnapshot.fromJson(decoded);
    } catch (_) {
      return null;
    }
  }

  Future<StockSnapshot?> load(
    int slot, {
    required String backend,
    required String deviceId,
  }) async {
    if (backend.trim().isEmpty || deviceId.trim().isEmpty) return null;
    final scoped = await _scopedSlotFile(slot, backend);
    if (await scoped.exists()) {
      final loaded = await _readSnapshot(scoped);
      if (loaded != null &&
          loaded.slot == slot &&
          loaded.backend == backend &&
          loaded.deviceId == deviceId &&
          loaded.selection.isNotEmpty) {
        return loaded;
      }
      return null;
    }
    if (!backend.startsWith('mock_')) {
      final legacy = await _legacySlotFile(slot);
      final loaded = await _readSnapshot(legacy);
      if (loaded != null &&
          loaded.slot == slot &&
          loaded.backend == backend &&
          loaded.deviceId == deviceId &&
          !loaded.backend.startsWith('mock_') &&
          loaded.selection.isNotEmpty) {
        return loaded;
      }
    }
    return null;
  }

  Future<StockSnapshot> saveAtomicAndVerify(StockSnapshot snapshot) async {
    final deviceId = snapshot.deviceId?.trim() ?? '';
    if (deviceId.isEmpty) {
      throw const DaemonException(
        code: 'stock_snapshot_required',
        message: 'Stock snapshot requires a non-empty device origin ID.',
      );
    }
    final target = await _scopedSlotFile(snapshot.slot, snapshot.backend);
    final tmp = File(
      '${target.path}.$pid.${DateTime.now().microsecondsSinceEpoch}.${++_tmpSeq}.tmp',
    );
    final encoded = const JsonEncoder.withIndent('  ').convert(snapshot.toJson());

    try {
      final raf = await tmp.open(mode: FileMode.writeOnly);
      try {
        await raf.writeString(encoded);
        await raf.flush();
      } finally {
        await raf.close();
      }

      await tmp.rename(target.path);
    } catch (_) {
      if (await tmp.exists()) {
        try {
          await tmp.delete();
        } catch (_) {}
      }
      rethrow;
    }

    // Readback verification gate before enabling modem writes.
    final verifyRaw = await target.readAsString();
    final verified = StockSnapshot.fromJson(
      jsonDecode(verifyRaw) as Map<String, dynamic>,
    );
    if (verified.slot != snapshot.slot ||
        verified.backend != snapshot.backend ||
        verified.deviceId != deviceId ||
        verified.rawRestoreCmd != snapshot.rawRestoreCmd ||
        verified.allowedNetworkTypes != snapshot.allowedNetworkTypes ||
        verified.selection.isEmpty) {
      throw const DaemonException(
        code: 'stock_snapshot_required',
        message: 'Verified stock snapshot failed slot/backend/device verification.',
      );
    }
    return verified;
  }
}
