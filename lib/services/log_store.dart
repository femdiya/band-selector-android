import 'dart:collection';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:path_provider/path_provider.dart';

import '../models/band_models.dart';
import 'pii_redactor.dart';

class LogStore extends ChangeNotifier {
  LogStore({
    this.maxInMemoryEntries = 5000,
    this.maxFileBytes = 2 * 1024 * 1024,
    this._logDirProvider,
    this._exportDirProvider,
  });

  final int maxInMemoryEntries;
  final int maxFileBytes;
  final Future<Directory> Function()? _logDirProvider;
  final Future<Directory> Function()? _exportDirProvider;

  final ListQueue<LogEntry> _entries = ListQueue<LogEntry>();
  Future<void> _writeQueue = Future<void>.value();
  File? _currentFile;
  File? _prevFile;
  Directory? _exportDir;
  bool _initialized = false;

  bool get isInitialized => _initialized;

  Future<void> init() async {
    if (_initialized) return;
    final baseLogDir = _logDirProvider != null
        ? await _logDirProvider()
        : await getApplicationSupportDirectory();
    final logsDir = Directory('${baseLogDir.path}${Platform.pathSeparator}logs');
    await logsDir.create(recursive: true);

    _currentFile = File('${logsDir.path}${Platform.pathSeparator}band_selector_current.log');
    _prevFile = File('${logsDir.path}${Platform.pathSeparator}band_selector_prev.log');

    final baseExportDir = _exportDirProvider != null
        ? await _exportDirProvider()
        : await getTemporaryDirectory();
    _exportDir = Directory('${baseExportDir.path}${Platform.pathSeparator}exports');
    await _exportDir!.create(recursive: true);

    final loadedCount = await _loadPersistedFiles();
    _initialized = true;
    info(
      'log_store',
      'New app session started',
      loadedCount > 0 ? {'loaded_previous': loadedCount.toString()} : const {},
    );
  }

  List<LogEntry> entriesFor(LogViewMode mode) {
    return _entries
        .where((e) => mode != LogViewMode.info || e.level != LogLevel.debug)
        .toList(growable: false);
  }

  Future<void> clear() async {
    _entries.clear();
    notifyListeners();
    final op = _writeQueue
        .then((_) async {
          final cur = _currentFile;
          if (cur != null && await cur.exists()) {
            await cur.delete();
          }
          final prev = _prevFile;
          if (prev != null && await prev.exists()) {
            await prev.delete();
          }
        })
        .catchError((Object _) {});
    _writeQueue = op;
    await op;
  }

  int get totalCount => _entries.length;

  int get debugCount =>
      _entries.where((e) => e.level == LogLevel.debug).length;

  void info(String src, String msg, [Map<String, String> fields = const {}]) =>
      log(LogLevel.info, src, msg, fields);

  void warn(String src, String msg, [Map<String, String> fields = const {}]) =>
      log(LogLevel.warn, src, msg, fields);

  void error(String src, String msg, [Map<String, String> fields = const {}]) =>
      log(LogLevel.error, src, msg, fields);

  void debug(String src, String msg, [Map<String, String> fields = const {}]) =>
      log(LogLevel.debug, src, msg, fields);

  void log(
    LogLevel level,
    String src,
    String msg, [
    Map<String, String> fields = const {},
    DateTime? timestamp,
  ]) {
    final entry = _sanitizeEntry(
      LogEntry(
        timestamp: (timestamp ?? DateTime.now()).toUtc(),
        level: level,
        source: src,
        message: msg,
        fields: fields,
      ),
    );

    if (_entries.length >= maxInMemoryEntries) {
      _entries.removeFirst();
    }
    _entries.addLast(entry);
    notifyListeners();

    final line = '${entry.formattedLine()}\n';
    _writeQueue = _writeQueue.then((_) => _appendWithRotation(line)).catchError(
      (Object _) {},
    );
  }

  LogEntry _sanitizeEntry(LogEntry raw) {
    final sanitizedFields = <String, String>{};
    for (final e in raw.fields.entries) {
      final combined = PiiRedactor.redact('${e.key}=${e.value}');
      final idx = combined.indexOf('=');
      sanitizedFields[e.key] = idx >= 0
          ? combined.substring(idx + 1)
          : PiiRedactor.redact(e.value);
    }
    return LogEntry(
      timestamp: raw.timestamp,
      level: raw.level,
      source: raw.source,
      message: PiiRedactor.redact(raw.message),
      fields: Map.unmodifiable(sanitizedFields),
    );
  }

  Future<int> _loadPersistedFiles() async {
    var count = 0;
    for (final file in [_prevFile, _currentFile]) {
      if (file == null) continue;
      try {
        if (!await file.exists()) continue;
        final lines = await file.readAsLines();
        for (final line in lines) {
          final parsed = LogEntry.tryParseLine(line);
          if (parsed == null) continue;
          if (_entries.length >= maxInMemoryEntries) {
            _entries.removeFirst();
          }
          _entries.addLast(_sanitizeEntry(parsed));
          count++;
        }
      } catch (_) {}
    }
    return count;
  }

  void logFromEvent(Map<dynamic, dynamic> rawEvent) {
    final level = logLevelFromWire(rawEvent['level'] as String?);
    final src = rawEvent['src'] as String? ?? 'bandd';
    final msg = rawEvent['msg'] as String? ?? '';
    final ts = DateTime.tryParse(rawEvent['ts'] as String? ?? '');
    final rawFields = rawEvent['fields'];
    final fields = <String, String>{};
    if (rawFields is Map) {
      for (final e in rawFields.entries) {
        fields[e.key.toString()] = e.value?.toString() ?? '';
      }
    }
    log(level, src, msg, fields, ts);
  }

  Future<void> flush() => _writeQueue;

  Future<File> buildExportFile(String diagnosticsHeader) async {
    await flush();
    if (!_initialized) {
      await init();
    }
    final now = DateTime.now().toUtc();
    final stamp =
        '${now.year.toString().padLeft(4, '0')}'
        '${now.month.toString().padLeft(2, '0')}'
        '${now.day.toString().padLeft(2, '0')}_'
        '${now.hour.toString().padLeft(2, '0')}'
        '${now.minute.toString().padLeft(2, '0')}'
        '${now.second.toString().padLeft(2, '0')}';

    final outDir = _exportDir!;
    await outDir.create(recursive: true);
    final outFile = File(
      '${outDir.path}${Platform.pathSeparator}band_selector_debug_$stamp.txt',
    );

    final sink = outFile.openWrite();
    try {
      sink.writeln('=== Band Selector DEBUG Log Export ===');
      sink.writeln('Generated (UTC): ${now.toIso8601String()}');
      sink.writeln(PiiRedactor.redact(diagnosticsHeader.trimRight()));
      sink.writeln('');
      sink.writeln('--- Persisted Logs (Previous + Current) ---');

      var wroteFromDisk = false;
      final prev = _prevFile;
      if (prev != null && await prev.exists()) {
        sink.write(await prev.readAsString());
        wroteFromDisk = true;
      }
      final cur = _currentFile;
      if (cur != null && await cur.exists()) {
        sink.write(await cur.readAsString());
        wroteFromDisk = true;
      }
      if (!wroteFromDisk) {
        for (final entry in _entries) {
          sink.writeln(entry.formattedLine());
        }
      }
      await sink.flush();
    } finally {
      await sink.close();
    }
    return outFile;
  }

  Future<void> _appendWithRotation(String line) async {
    final cur = _currentFile;
    final prev = _prevFile;
    if (cur == null || prev == null) return;

    if (await cur.exists()) {
      final len = await cur.length();
      if (len + line.length > maxFileBytes) {
        if (await prev.exists()) {
          await prev.delete();
        }
        await cur.rename(prev.path);
      }
    }
    await cur.writeAsString(line, mode: FileMode.append, flush: true);
  }
}
