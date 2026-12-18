import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'services/daemon_client.dart';
import 'services/log_store.dart';
import 'services/stock_snapshot_store.dart';
import 'state/band_controller.dart';
import 'ui/home_shell.dart';
import 'ui/theme.dart';

String _formatTzOffset(Duration d) {
  final sign = d.isNegative ? '-' : '+';
  final absMins = d.inMinutes.abs();
  final h = (absMins ~/ 60).toString().padLeft(2, '0');
  final m = (absMins % 60).toString().padLeft(2, '0');
  return '$sign$h:$m';
}

String _truncateStack(StackTrace stack) {
  final lines = stack.toString().trimRight().split('\n').take(8).join(' | ');
  return lines.length > 800 ? '${lines.substring(0, 800)}...' : lines;
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);

  final logs = LogStore();
  await logs.init();
  final now = DateTime.now();
  final dispatcher = PlatformDispatcher.instance;
  final view = dispatcher.views.isNotEmpty ? dispatcher.views.first : null;
  final dpr = view?.devicePixelRatio;
  final physicalSize = view?.physicalSize;
  final logicalSize = (physicalSize != null && dpr != null && dpr > 0)
      ? physicalSize / dpr
      : null;

  logs.debug('app', 'App runtime initialized', {
    'build_mode': kReleaseMode ? 'release' : (kProfileMode ? 'profile' : 'debug'),
    'dart_version': Platform.version.split(' ').first,
    'os': Platform.operatingSystem,
    'os_version': Platform.operatingSystemVersion,
    'locale': Platform.localeName,
    'timezone': '${now.timeZoneName} (UTC${_formatTzOffset(now.timeZoneOffset)})',
    if (dpr != null) 'dpr': dpr.toStringAsFixed(2),
    if (physicalSize != null)
      'physical_px': '${physicalSize.width.round()}x${physicalSize.height.round()}',
    if (logicalSize != null)
      'logical_dp': '${logicalSize.width.round()}x${logicalSize.height.round()}',
    'brightness': dispatcher.platformBrightness.name,
  });

  FlutterError.onError = (details) {
    logs.error('flutter', details.exceptionAsString());
    if (details.stack != null) {
      logs.debug('flutter.trace', 'Flutter error stack trace', {
        'stack': _truncateStack(details.stack!),
      });
    }
  };
  PlatformDispatcher.instance.onError = (error, stack) {
    logs.error('platform', '$error');
    logs.debug('platform.trace', 'Platform error stack trace', {
      'stack': _truncateStack(stack),
    });
    return true;
  };

  final client = MethodChannelDaemonClient(logs);
  final snapshots = StockSnapshotStore();
  final controller = BandController(
    backend: client,
    logs: logs,
    snapshots: snapshots,
    exporter: client,
  );
  controller.initialize();

  runApp(BandSelectorApp(controller: controller));
}

class BandSelectorApp extends StatelessWidget {
  const BandSelectorApp({super.key, required this.controller});

  final BandController controller;

  @override
  Widget build(BuildContext context) {
    return AppThemeWrapper(
      builder: (light, dark) => MaterialApp(
        title: 'Band Selector',
        theme: light,
        darkTheme: dark,
        themeMode: ThemeMode.system,
        home: HomeShell(controller: controller),
      ),
    );
  }
}
