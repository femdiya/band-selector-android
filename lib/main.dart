import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'services/daemon_client.dart';
import 'services/log_store.dart';
import 'services/stock_snapshot_store.dart';
import 'state/band_controller.dart';
import 'ui/home_shell.dart';
import 'ui/theme.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);

  final logs = LogStore();
  await logs.init();
  logs.debug('app', 'App bootstrap started (edge-to-edge enabled)');

  FlutterError.onError = (details) {
    logs.error('flutter', details.exceptionAsString());
  };
  PlatformDispatcher.instance.onError = (error, stack) {
    logs.error('platform', '$error');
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
