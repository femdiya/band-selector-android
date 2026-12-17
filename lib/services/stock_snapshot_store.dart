import 'dart:convert';
import 'dart:io';

import 'package:path_provider/path_provider.dart';

import '../models/band_models.dart';

class StockSnapshotStore {
  StockSnapshotStore({this._dirProvider});

  final Future<Directory> Function()? _dirProvider;

  Future<File> _slotFile(int slot) async {
    final base = _dirProvider != null
        ? await _dirProvider()
        : await getApplicationSupportDirectory();
    final dir = Directory('${base.path}${Platform.pathSeparator}snapshots');
    await dir.create(recursive: true);
    return File(
      '${dir.path}${Platform.pathSeparator}stock_snapshot_slot_$slot.json',
    );
  }

  Future<StockSnapshot?> load(int slot) async {
    final file = await _slotFile(slot);
    if (!await file.exists()) return null;
    try {
      final raw = await file.readAsString();
      final decoded = jsonDecode(raw) as Map<String, dynamic>;
      return StockSnapshot.fromJson(decoded);
    } catch (_) {
      return null;
    }
  }

  Future<StockSnapshot> saveAtomicAndVerify(StockSnapshot snapshot) async {
    final target = await _slotFile(snapshot.slot);
    final tmp = File('${target.path}.tmp');
    final encoded = const JsonEncoder.withIndent('  ').convert(snapshot.toJson());

    final raf = await tmp.open(mode: FileMode.writeOnly);
    try {
      await raf.writeString(encoded);
      await raf.flush();
    } finally {
      await raf.close();
    }

    if (await target.exists()) {
      await target.delete();
    }
    await tmp.rename(target.path);

    // Readback verification gate before enabling modem writes.
    final verifyRaw = await target.readAsString();
    final verified = StockSnapshot.fromJson(
      jsonDecode(verifyRaw) as Map<String, dynamic>,
    );
    if (verified.selection.isEmpty) {
      throw const DaemonException(
        code: 'stock_snapshot_required',
        message: 'Verified stock snapshot cannot be empty.',
      );
    }
    return verified;
  }
}
