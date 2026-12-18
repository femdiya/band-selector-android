enum PersistenceKind {
  nvramPersistent,
  volatileDefault,
  efsPersistent,
  firmwareDependent,
  oemManaged,
  readOnly,
}

PersistenceKind persistenceFromWire(String? raw) {
  return switch (raw) {
    'nvram_persistent' => PersistenceKind.nvramPersistent,
    'volatile_default' => PersistenceKind.volatileDefault,
    'efs_persistent' => PersistenceKind.efsPersistent,
    'firmware_dependent' => PersistenceKind.firmwareDependent,
    'oem_managed' => PersistenceKind.oemManaged,
    _ => PersistenceKind.readOnly,
  };
}

enum LogLevel {
  info,
  warn,
  error,
  debug,
}

LogLevel logLevelFromWire(String? raw) {
  return switch ((raw ?? '').toUpperCase()) {
    'WARN' || 'WARNING' => LogLevel.warn,
    'ERROR' || 'ERR' => LogLevel.error,
    'DEBUG' || 'TRACE' => LogLevel.debug,
    _ => LogLevel.info,
  };
}

String logLevelLabel(LogLevel level) {
  return switch (level) {
    LogLevel.info => 'INFO',
    LogLevel.warn => 'WARN',
    LogLevel.error => 'ERROR',
    LogLevel.debug => 'DEBUG',
  };
}

enum LogViewMode {
  info,
  debug,
}

class BandEntry {
  const BandEntry({
    required this.key,
    required this.number,
    required this.code,
    required this.name,
    required this.supported,
    required this.enabled,
  });

  final String key;
  final int number;
  final String code;
  final String name;
  final bool supported;
  final bool enabled;

  factory BandEntry.fromJson(Map<String, dynamic> json) {
    return BandEntry(
      key: json['key'] as String? ?? '',
      number: (json['number'] as num?)?.toInt() ?? 0,
      code: json['code'] as String? ?? '',
      name: json['name'] as String? ?? '',
      supported: json['supported'] as bool? ?? true,
      enabled: json['enabled'] as bool? ?? false,
    );
  }
}

class RatFamilyState {
  const RatFamilyState({
    required this.rat,
    required this.label,
    required this.bands,
  });

  final String rat;
  final String label;
  final List<BandEntry> bands;

  factory RatFamilyState.fromJson(Map<String, dynamic> json) {
    final rawBands = (json['bands'] as List<dynamic>? ?? const [])
        .map((e) => BandEntry.fromJson(Map<String, dynamic>.from(e as Map)))
        .toList();
    return RatFamilyState(
      rat: json['rat'] as String? ?? '',
      label: json['label'] as String? ?? '',
      bands: rawBands,
    );
  }
}

class BandsSnapshot {
  const BandsSnapshot({
    required this.backend,
    required this.transport,
    required this.persistence,
    required this.slot,
    required this.nrSplitSupported,
    required this.families,
    this.rawRestoreCmd,
    this.allowedNetworkTypes,
    this.dryRunPreviewCmd,
  });

  final String backend;
  final String transport;
  final PersistenceKind persistence;
  final int slot;
  final bool nrSplitSupported;
  final String? rawRestoreCmd;
  final int? allowedNetworkTypes;
  final String? dryRunPreviewCmd;
  final List<RatFamilyState> families;

  factory BandsSnapshot.fromJson(Map<String, dynamic> json) {
    final rawFamilies = (json['families'] as List<dynamic>? ?? const [])
        .map(
          (e) => RatFamilyState.fromJson(Map<String, dynamic>.from(e as Map)),
        )
        .toList();
    return BandsSnapshot(
      backend: json['backend'] as String? ?? 'unknown',
      transport: json['transport'] as String? ?? 'unknown',
      persistence: persistenceFromWire(json['persistence'] as String?),
      slot: (json['slot'] as num?)?.toInt() ?? 0,
      nrSplitSupported: json['nr_split_supported'] as bool? ?? false,
      rawRestoreCmd: json['raw_restore_cmd'] as String?,
      allowedNetworkTypes: (json['allowed_network_types'] as num?)?.toInt(),
      dryRunPreviewCmd: json['dry_run_preview_cmd'] as String?,
      families: rawFamilies,
    );
  }

  Map<String, Set<String>> toEnabledSets() {
    final out = <String, Set<String>>{};
    for (final fam in families) {
      out[fam.rat] = fam.bands
          .where((b) => b.enabled)
          .map((b) => b.key)
          .toSet();
    }
    return out;
  }

  Map<String, List<String>> toSelectionMap() {
    final out = <String, List<String>>{};
    for (final fam in families) {
      final enabled = fam.bands
          .where((b) => b.enabled)
          .map((b) => b.key)
          .toList();
      if (enabled.isNotEmpty) {
        out[fam.rat] = enabled;
      }
    }
    return out;
  }
}

class ProbeInfo {
  const ProbeInfo({
    required this.backend,
    required this.socFamily,
    required this.tier,
    required this.transport,
    required this.persistence,
    required this.nrSplitSupported,
    required this.readOnlyBackend,
    required this.selinuxContext,
    this.deviceModel,
    this.basebandVersion,
    this.fallbackTarget,
    this.sepolicyHint,
  });

  final String backend;
  final String socFamily;
  final int tier;
  final String transport;
  final PersistenceKind persistence;
  final bool nrSplitSupported;
  final bool readOnlyBackend;
  final String selinuxContext;
  final String? deviceModel;
  final String? basebandVersion;
  final String? fallbackTarget;
  final String? sepolicyHint;

  factory ProbeInfo.fromJson(Map<String, dynamic> json) {
    return ProbeInfo(
      backend: json['backend'] as String? ?? 'unknown',
      socFamily: json['soc_family'] as String? ?? 'Unknown',
      tier: (json['tier'] as num?)?.toInt() ?? 3,
      transport: json['transport'] as String? ?? 'unknown',
      persistence: persistenceFromWire(json['persistence'] as String?),
      nrSplitSupported: json['nr_split_supported'] as bool? ?? false,
      readOnlyBackend: json['read_only_backend'] as bool? ?? true,
      selinuxContext: json['selinux_context'] as String? ?? 'unknown',
      deviceModel: json['device_model'] as String?,
      basebandVersion: json['baseband_version'] as String?,
      fallbackTarget: json['fallback_target'] as String?,
      sepolicyHint: json['sepolicy_hint'] as String?,
    );
  }
}

class LiveChannelBand {
  const LiveChannelBand({
    required this.rat,
    required this.bandKey,
    required this.code,
    required this.role,
    this.arfcn,
    this.pci,
    this.bandwidthKhz,
    this.rsrpDbm,
    this.rsrqDb,
    this.sinrDb,
  });

  final String rat;
  final String bandKey;
  final String code;
  final String role;
  final int? arfcn;
  final int? pci;
  final int? bandwidthKhz;
  final int? rsrpDbm;
  final int? rsrqDb;
  final int? sinrDb;

  factory LiveChannelBand.fromJson(Map<String, dynamic> json) {
    return LiveChannelBand(
      rat: json['rat'] as String? ?? '',
      bandKey: json['band_key'] as String? ?? '',
      code: json['code'] as String? ?? '',
      role: json['role'] as String? ?? 'primary',
      arfcn: (json['arfcn'] as num?)?.toInt(),
      pci: (json['pci'] as num?)?.toInt(),
      bandwidthKhz: (json['bandwidth_khz'] as num?)?.toInt(),
      rsrpDbm: (json['rsrp_dbm'] as num?)?.toInt(),
      rsrqDb: (json['rsrq_db'] as num?)?.toInt(),
      sinrDb: (json['sinr_db'] as num?)?.toInt(),
    );
  }
}

class PhonePermissionStatus {
  const PhonePermissionStatus({
    this.granted = false,
    this.prompted = false,
    this.permanentlyDenied = false,
    this.bannerDismissed = false,
  });

  final bool granted;
  final bool prompted;
  final bool permanentlyDenied;
  final bool bannerDismissed;

  factory PhonePermissionStatus.fromJson(Map<String, dynamic> json) {
    return PhonePermissionStatus(
      granted: json['granted'] as bool? ?? false,
      prompted: json['prompted'] as bool? ?? false,
      permanentlyDenied: json['permanentlyDenied'] as bool? ?? false,
      bannerDismissed: json['bannerDismissed'] as bool? ?? false,
    );
  }

  PhonePermissionStatus copyWith({
    bool? granted,
    bool? prompted,
    bool? permanentlyDenied,
    bool? bannerDismissed,
  }) {
    return PhonePermissionStatus(
      granted: granted ?? this.granted,
      prompted: prompted ?? this.prompted,
      permanentlyDenied: permanentlyDenied ?? this.permanentlyDenied,
      bannerDismissed: bannerDismissed ?? this.bannerDismissed,
    );
  }
}

class SimSlotInfo {
  const SimSlotInfo({
    required this.slot,
    required this.subscriptionId,
    required this.displayName,
    required this.carrierName,
    required this.mcc,
    required this.mnc,
  });

  final int slot;
  final int subscriptionId;
  final String displayName;
  final String carrierName;
  final String mcc;
  final String mnc;

  factory SimSlotInfo.fromJson(Map<String, dynamic> json) {
    return SimSlotInfo(
      slot: (json['slot'] as num?)?.toInt() ?? 0,
      subscriptionId: (json['subscriptionId'] as num?)?.toInt() ?? -1,
      displayName: json['displayName'] as String? ?? 'SIM',
      carrierName: json['carrierName'] as String? ?? '',
      mcc: json['mcc'] as String? ?? '',
      mnc: json['mnc'] as String? ?? '',
    );
  }
}

class StockSnapshot {
  const StockSnapshot({
    required this.slot,
    required this.backend,
    required this.capturedAt,
    required this.selection,
    this.deviceId,
    this.rawRestoreCmd,
    this.allowedNetworkTypes,
  });

  final int slot;
  final String backend;
  final DateTime capturedAt;
  final Map<String, List<String>> selection;
  final String? deviceId;
  final String? rawRestoreCmd;
  final int? allowedNetworkTypes;

  Map<String, dynamic> toJson() => {
    'slot': slot,
    'backend': backend,
    'captured_at': capturedAt.toUtc().toIso8601String(),
    'selection': selection,
    'device_id': deviceId,
    'raw_restore_cmd': rawRestoreCmd,
    'allowed_network_types': ?allowedNetworkTypes,
  };

  factory StockSnapshot.fromJson(Map<String, dynamic> json) {
    final rawSel = Map<String, dynamic>.from(json['selection'] as Map? ?? {});
    final parsedSel = <String, List<String>>{};
    for (final entry in rawSel.entries) {
      parsedSel[entry.key] = (entry.value as List<dynamic>)
          .map((e) => e.toString())
          .toList();
    }
    final rawDeviceId = (json['device_id'] as String?)?.trim();
    return StockSnapshot(
      slot: (json['slot'] as num?)?.toInt() ?? 0,
      backend: json['backend'] as String? ?? 'unknown',
      capturedAt:
          DateTime.tryParse(json['captured_at'] as String? ?? '')?.toUtc() ??
          DateTime.now().toUtc(),
      selection: parsedSel,
      deviceId: (rawDeviceId == null || rawDeviceId.isEmpty) ? null : rawDeviceId,
      rawRestoreCmd: json['raw_restore_cmd'] as String?,
      allowedNetworkTypes: (json['allowed_network_types'] as num?)?.toInt(),
    );
  }
}

class LogEntry {
  const LogEntry({
    required this.timestamp,
    required this.level,
    required this.source,
    required this.message,
    this.fields = const {},
  });

  final DateTime timestamp;
  final LogLevel level;
  final String source;
  final String message;
  final Map<String, String> fields;

  String formattedLine() {
    final ts = timestamp.toUtc().toIso8601String();
    final lvl = logLevelLabel(level);
    final cleanMsg = _normalizeSingleLine(message);
    if (fields.isEmpty) {
      return '$ts [$lvl] [$source] $cleanMsg';
    }
    final kv = fields.entries
        .map((e) => '${e.key}=${_formatFieldValue(e.value)}')
        .join(' ');
    return '$ts [$lvl] [$source] $cleanMsg | $kv';
  }

  static final RegExp _lineHeaderRe = RegExp(
    r'^(\S+)\s+\[(INFO|WARN|ERROR|DEBUG)\]\s+\[([^\]]+)\]\s?(.*)$',
  );

  static LogEntry? tryParseLine(String rawLine) {
    final line = rawLine.trimRight();
    if (line.trim().isEmpty) return null;

    final match = _lineHeaderRe.firstMatch(line);
    if (match == null) return null;

    final ts = DateTime.tryParse(match.group(1)!)?.toUtc();
    if (ts == null) return null;

    final level = logLevelFromWire(match.group(2));
    final source = match.group(3) ?? 'unknown';
    final rest = match.group(4) ?? '';

    var message = rest;
    var fields = const <String, String>{};
    final sepIdx = rest.lastIndexOf(' | ');
    if (sepIdx >= 0) {
      final candidateKv = rest.substring(sepIdx + 3).trim();
      final parsed = _parseFields(candidateKv);
      if (parsed.isNotEmpty) {
        message = rest.substring(0, sepIdx);
        fields = Map.unmodifiable(parsed);
      }
    }

    return LogEntry(
      timestamp: ts,
      level: level,
      source: source,
      message: message,
      fields: fields,
    );
  }

  static String _normalizeSingleLine(String text) =>
      text.replaceAll('\r\n', ' ').replaceAll('\r', ' ').replaceAll('\n', ' ');

  static String _formatFieldValue(String raw) {
    final v = _normalizeSingleLine(raw);
    final needsQuote =
        v.isEmpty ||
        v.contains(' ') ||
        v.contains('\t') ||
        v.contains('"') ||
        v.contains('=') ||
        v.contains('\\');
    if (!needsQuote) return v;
    final escaped = v.replaceAll('\\', '\\\\').replaceAll('"', '\\"');
    return '"$escaped"';
  }

  static Map<String, String> _parseFields(String input) {
    final out = <String, String>{};
    var i = 0;
    String? lastKey;

    while (i < input.length) {
      while (i < input.length && input[i] == ' ') {
        i++;
      }
      if (i >= input.length) break;

      final eqIdx = input.indexOf('=', i);
      final spaceIdx = input.indexOf(' ', i);
      if (eqIdx == -1 || (spaceIdx != -1 && spaceIdx < eqIdx)) {
        final end = spaceIdx == -1 ? input.length : spaceIdx;
        final token = input.substring(i, end);
        if (lastKey != null && token.isNotEmpty) {
          out[lastKey] = '${out[lastKey]} $token';
        }
        i = end;
        continue;
      }

      final key = input.substring(i, eqIdx);
      if (key.isEmpty || key.contains(' ') || key.contains('"')) {
        return const {};
      }
      i = eqIdx + 1;
      String value;
      if (i < input.length && input[i] == '"') {
        i++;
        final sb = StringBuffer();
        while (i < input.length) {
          final ch = input[i];
          if (ch == '\\' && i + 1 < input.length) {
            sb.write(input[i + 1]);
            i += 2;
            continue;
          }
          if (ch == '"') {
            i++;
            break;
          }
          sb.write(ch);
          i++;
        }
        value = sb.toString();
      } else {
        final nextSpace = input.indexOf(' ', i);
        final end = nextSpace == -1 ? input.length : nextSpace;
        value = input.substring(i, end);
        i = end;
      }
      out[key] = value;
      lastKey = key;
    }
    return out;
  }
}

class DaemonException implements Exception {
  const DaemonException({
    required this.code,
    required this.message,
    this.hint,
    this.details,
  });

  final String code;
  final String message;
  final String? hint;
  final Map<String, dynamic>? details;

  factory DaemonException.fromErrorMap(Map<String, dynamic> map) {
    final rawDetails = map['details'];
    return DaemonException(
      code: map['code'] as String? ?? 'unknown_error',
      message: map['message'] as String? ?? 'Daemon operation failed',
      hint: map['hint'] as String?,
      details: rawDetails is Map
          ? Map<String, dynamic>.from(rawDetails)
          : null,
    );
  }

  @override
  String toString() => 'DaemonException($code): $message';
}
