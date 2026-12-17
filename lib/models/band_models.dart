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
    this.dryRunPreviewCmd,
  });

  final String backend;
  final String transport;
  final PersistenceKind persistence;
  final int slot;
  final bool nrSplitSupported;
  final String? rawRestoreCmd;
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
  });

  final String rat;
  final String bandKey;
  final String code;
  final String role;
  final int? arfcn;

  factory LiveChannelBand.fromJson(Map<String, dynamic> json) {
    return LiveChannelBand(
      rat: json['rat'] as String? ?? '',
      bandKey: json['band_key'] as String? ?? '',
      code: json['code'] as String? ?? '',
      role: json['role'] as String? ?? 'primary',
      arfcn: (json['arfcn'] as num?)?.toInt(),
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
  });

  final int slot;
  final String backend;
  final DateTime capturedAt;
  final Map<String, List<String>> selection;
  final String? deviceId;
  final String? rawRestoreCmd;

  Map<String, dynamic> toJson() => {
    'slot': slot,
    'backend': backend,
    'captured_at': capturedAt.toUtc().toIso8601String(),
    'selection': selection,
    'device_id': deviceId,
    'raw_restore_cmd': rawRestoreCmd,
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
    if (fields.isEmpty) {
      return '$ts [$lvl] [$source] $message';
    }
    final kv = fields.entries.map((e) => '${e.key}=${e.value}').join(' ');
    return '$ts [$lvl] [$source] $message | $kv';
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
