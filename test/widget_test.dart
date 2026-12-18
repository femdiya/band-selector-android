import 'dart:async';
import 'dart:io';

import 'package:band_selector/main.dart';
import 'package:band_selector/models/band_models.dart';
import 'package:band_selector/services/log_store.dart';
import 'package:band_selector/services/stock_snapshot_store.dart';
import 'package:band_selector/state/band_controller.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'band_controller_test.dart';

void main() {
  testWidgets('Bands tab Select/Deselect All and Log tab persistence, INFO/DEBUG toggle, Jump, and Clear work', (
    WidgetTester tester,
  ) async {
    final tmp = Directory.systemTemp.createTempSync('band_widget_test_');
    final logsDir = Directory('${tmp.path}${Platform.pathSeparator}logs')
      ..createSync(recursive: true);
    File('${logsDir.path}${Platform.pathSeparator}band_selector_current.log').writeAsStringSync(
      '2026-12-17T10:00:00.000Z [INFO] [prev] Restored prior session log\n',
    );

    final logs = LogStore(
      logDirProvider: () async => tmp,
      exportDirProvider: () async => tmp,
    );
    await tester.runAsync(() => logs.init());

    final backend = FakeBandBackend();
    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    addTearDown(() {
      ctrl.dispose();
      backend.dispose();
      try {
        if (tmp.existsSync()) tmp.deleteSync(recursive: true);
      } catch (_) {}
    });

    await tester.runAsync(() async {
      await ctrl.initialize();
      logs.debug('bandd.test', 'Silent background DEBUG trace');
      await logs.flush();
    });

    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();

    expect(find.text('Band Selector'), findsOneWidget);
    expect(find.text('Live: B3'), findsOneWidget);
    expect(find.text('3 / 3 enabled'), findsOneWidget);

    void expectDisabledTitle(String label) {
      final rich = tester.widget<RichText>(
        find.text('$label (DISABLED)', findRichText: true),
      );
      final spans = <TextSpan>[];
      void collect(TextSpan span) {
        if (span.text != null) spans.add(span);
        for (final child in span.children ?? const <InlineSpan>[]) {
          if (child is TextSpan) collect(child);
        }
      }
      collect(rich.text as TextSpan);
      expect(spans.length, 2);
      expect(spans[0].text, label);
      expect(spans[0].style?.decoration, TextDecoration.lineThrough);
      expect(spans[1].text, ' (DISABLED)');
      expect(spans[1].style?.decoration, isNot(TextDecoration.lineThrough));
    }

    await tester.tap(find.text('Deselect All').first);
    await tester.pump();
    expect(find.text('0 / 3 enabled'), findsOneWidget);
    expect(find.text('Pending: +0 / -3'), findsOneWidget);
    expectDisabledTitle('LTE');

    await tester.ensureVisible(find.text('Select All').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Select All').first);
    await tester.pump();
    expect(find.text('3 / 3 enabled'), findsOneWidget);
    expect(find.text('LTE (DISABLED)', findRichText: true), findsNothing);
    expect(find.text('LTE'), findsOneWidget);

    // Manually toggling off the last band shows struck-through + (DISABLED); re-enabling clears it.
    for (final code in ['B1', 'B3', 'B7']) {
      final tile = find.widgetWithText(SwitchListTile, code);
      await tester.ensureVisible(tile);
      await tester.pumpAndSettle();
      await tester.tap(tile);
      await tester.pump();
    }
    expect(find.text('0 / 3 enabled'), findsOneWidget);
    expectDisabledTitle('LTE');

    final b1Tile = find.widgetWithText(SwitchListTile, 'B1');
    await tester.ensureVisible(b1Tile);
    await tester.pumpAndSettle();
    await tester.tap(b1Tile);
    await tester.pump();
    expect(find.text('1 / 3 enabled'), findsOneWidget);
    expect(find.text('LTE (DISABLED)', findRichText: true), findsNothing);

    // Switch to Log tab -> search bar & autoscroll gone, prior session log visible, INFO default
    await tester.tap(find.byIcon(Icons.receipt_long_outlined));
    await tester.pumpAndSettle();

    expect(find.byType(TextField), findsNothing);
    expect(find.byTooltip('Auto-scroll enabled'), findsNothing);
    expect(find.byTooltip('Jump to bottom'), findsOneWidget);
    expect(find.byTooltip('Clear logs'), findsOneWidget);
    final expectedLocalTime = DateTime.parse('2026-12-17T10:00:00.000Z')
        .toLocal()
        .toIso8601String()
        .substring(11, 23);
    expect(find.text(expectedLocalTime), findsOneWidget);
    expect(find.textContaining('Restored prior session log'), findsOneWidget);
    expect(find.textContaining('Silent background DEBUG trace'), findsNothing);
    expect(find.textContaining('DEBUG ('), findsNothing);

    final pillFinder = find.byType(SegmentedButton<LogViewMode>);
    final widthBefore = tester.getSize(pillFinder).width;

    await tester.tap(find.text('DEBUG'));
    await tester.pumpAndSettle();
    expect(tester.getSize(pillFinder).width, widthBefore);
    await tester.tap(find.byTooltip('Jump to bottom'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Silent background DEBUG trace'), findsOneWidget);

    // Clear logs with confirmation dialog
    await tester.tap(find.byTooltip('Clear logs'));
    await tester.pumpAndSettle();
    expect(find.text('Clear All Logs?'), findsOneWidget);
    await tester.tap(find.text('Clear'));
    await tester.pump();
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
    await tester.pumpAndSettle();
    expect(find.text('No log entries yet.'), findsOneWidget);
  });

  testWidgets('Dual SIM selector disables while busy and stays visible on failed slot switch', (
    WidgetTester tester,
  ) async {
    final logs = LogStore();
    final backend = FakeBandBackend();
    backend.slots = const [
      SimSlotInfo(
        slot: 0,
        subscriptionId: 1,
        displayName: 'Carrier A',
        carrierName: 'Carrier A',
        mcc: '001',
        mnc: '01',
      ),
      SimSlotInfo(
        slot: 1,
        subscriptionId: 2,
        displayName: 'Carrier B',
        carrierName: 'Carrier B',
        mcc: '001',
        mnc: '02',
      ),
    ];
    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: _MemoryStockSnapshotStore(),
    );
    addTearDown(() {
      ctrl.dispose();
      backend.dispose();
    });

    await ctrl.initialize();
    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();

    expect(find.text('SIM 1 (Carrier A)'), findsOneWidget);
    expect(find.text('SIM 2 (Carrier B)'), findsOneWidget);

    // While busy, SegmentedButton must disable selection changes.
    final completer = Completer<BandsSnapshot>();
    backend.customGetBands = (_) => completer.future;
    final refreshFuture = ctrl.refreshBands();
    await tester.pump();
    final busySeg = tester.widget<SegmentedButton<int>>(
      find.byType(SegmentedButton<int>),
    );
    expect(busySeg.onSelectionChanged, isNull);

    backend.customGetBands = null;
    completer.complete(await backend.getBands(0));
    await refreshFuture;
    await tester.pumpAndSettle();

    // Failing switch to SIM 2 keeps SIM 1 state intact and displays error banner.
    backend.customGetBands = (slot) async {
      if (slot == 1) {
        throw const DaemonException(
          code: 'transport_error',
          message: 'SIM 2 unavailable',
        );
      }
      backend.customGetBands = null;
      return backend.getBands(slot);
    };
    await tester.tap(find.text('SIM 2 (Carrier B)'));
    await tester.pumpAndSettle();

    expect(find.text('SIM 2 unavailable'), findsOneWidget);
    expect(find.text('SIM 1 (Carrier A)'), findsOneWidget);
    expect(ctrl.selectedSlot, 0);
    expect(ctrl.snapshot?.slot, 0);
    expect(find.text('Live: B3'), findsOneWidget);

    backend.customGetBands = null;
    await tester.tap(find.text('SIM 2 (Carrier B)'));
    await tester.pumpAndSettle();
    expect(ctrl.selectedSlot, 1);
    expect(ctrl.snapshot?.slot, 1);
  });

  testWidgets('Standalone Reset button is disabled without valid stock snapshot and opens dialog when ready', (
    WidgetTester tester,
  ) async {
    final logs = LogStore();
    final noIdBackend = FakeBandBackend(deviceId: '');
    final ctrlNoStock = BandController(
      backend: noIdBackend,
      logs: logs,
      snapshots: _MemoryStockSnapshotStore(),
    );
    addTearDown(() {
      ctrlNoStock.dispose();
      noIdBackend.dispose();
    });

    await ctrlNoStock.initialize();
    expect(ctrlNoStock.hasValidStockSnapshot, isFalse);

    await tester.pumpWidget(BandSelectorApp(controller: ctrlNoStock));
    await tester.pumpAndSettle();

    expect(find.byIcon(Icons.more_vert), findsNothing);
    expect(find.byType(PopupMenuButton<String>), findsNothing);
    expect(find.byTooltip('Reset to Stock'), findsOneWidget);
    final disabledReset = tester.widget<FilledButton>(
      find.widgetWithText(FilledButton, 'Reset'),
    );
    expect(disabledReset.onPressed, isNull);
    expect(find.text('Copy Diagnostics'), findsNothing);

    final readyBackend = FakeBandBackend();
    final ctrlReady = BandController(
      backend: readyBackend,
      logs: logs,
      snapshots: _MemoryStockSnapshotStore(),
    );
    addTearDown(() {
      ctrlReady.dispose();
      readyBackend.dispose();
    });

    await ctrlReady.initialize();
    expect(ctrlReady.hasValidStockSnapshot, isTrue);

    await tester.pumpWidget(BandSelectorApp(controller: ctrlReady));
    await tester.pumpAndSettle();

    final enabledReset = tester.widget<FilledButton>(
      find.widgetWithText(FilledButton, 'Reset'),
    );
    expect(enabledReset.onPressed, isNotNull);

    await tester.tap(find.text('Reset'));
    await tester.pumpAndSettle();
    expect(find.text('Reset to Stock Bands?'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
  });

  testWidgets('Shows Daemon Startup Failed and recovers via Retry when root is granted', (
    WidgetTester tester,
  ) async {
    final logs = LogStore();
    final backend = FakeBandBackend(rootGranted: true);
    var attempts = 0;
    backend.customStart = () async {
      attempts++;
      if (attempts == 1) {
        throw const DaemonException(
          code: 'DAEMON_START_FAILED',
          message: 'Unsafe native binary path',
        );
      }
    };

    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: _MemoryStockSnapshotStore(),
    );
    addTearDown(() {
      ctrl.dispose();
      backend.dispose();
    });

    await ctrl.initialize();
    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();

    expect(find.text('Daemon Startup Failed'), findsOneWidget);
    expect(find.text('Initializing daemon...'), findsNothing);
    expect(find.text('Retry'), findsOneWidget);
    expect(find.text('Demo: Dimensity 9300+'), findsNothing);
    expect(find.text('Demo: Snapdragon'), findsNothing);

    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();

    expect(attempts, 2);
    expect(find.text('MediaTek Dimensity'), findsOneWidget);
    expect(find.text('Daemon Startup Failed'), findsNothing);
  });

  testWidgets('Phone permission banner shows Allow/Open Settings, dismisses, and dual SIM falls back to basic labels', (
    WidgetTester tester,
  ) async {
    final logs = LogStore();
    final backend = FakeBandBackend(rootGranted: true)
      ..phoneStatus = const PhonePermissionStatus(
        granted: false,
        prompted: true,
        permanentlyDenied: false,
        bannerDismissed: false,
      )
      ..slots = const [
        SimSlotInfo(
          slot: 0,
          subscriptionId: -1,
          displayName: '',
          carrierName: '',
          mcc: '',
          mnc: '',
        ),
        SimSlotInfo(
          slot: 1,
          subscriptionId: -1,
          displayName: '',
          carrierName: '',
          mcc: '',
          mnc: '',
        ),
      ];
    backend.onRequestPhonePermission = () => const PhonePermissionStatus(
      granted: false,
      prompted: true,
      permanentlyDenied: true,
      bannerDismissed: false,
    );
    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: _MemoryStockSnapshotStore(),
    );
    addTearDown(() {
      ctrl.dispose();
      backend.dispose();
    });

    await ctrl.initialize();
    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();

    expect(find.text('SIM 1'), findsOneWidget);
    expect(find.text('SIM 2'), findsOneWidget);
    expect(find.text('Allow'), findsOneWidget);

    await tester.tap(find.text('Allow'));
    await tester.pumpAndSettle();
    expect(find.text('Open Settings'), findsOneWidget);

    await tester.tap(find.byTooltip('Dismiss'));
    await tester.pumpAndSettle();
    expect(find.text('Open Settings'), findsNothing);
    expect(backend.dismissBannerCalls, 1);
  });

  testWidgets('Live RF banner formats active CA, camped idle, and empty states', (
    WidgetTester tester,
  ) async {
    final logs = LogStore();
    final backend = _LiveRfFakeBackend();
    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: _MemoryStockSnapshotStore(),
    );
    addTearDown(() {
      ctrl.dispose();
      backend.dispose();
    });

    backend.channels = const [
      LiveChannelBand(rat: 'lte', bandKey: 'b3', code: 'B3', role: 'primary'),
      LiveChannelBand(rat: 'lte', bandKey: 'b7', code: 'B7', role: 'ca_secondary'),
      LiveChannelBand(rat: 'lte', bandKey: 'b1', code: 'B1', role: 'ca_secondary'),
    ];
    await ctrl.initialize();
    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();
    expect(find.text('Live: B3 · B7 (CA) · B1 (CA)'), findsOneWidget);

    backend.channels = const [
      LiveChannelBand(rat: 'lte', bandKey: 'b7', code: 'B7', role: 'camped'),
    ];
    await ctrl.refreshBands();
    await tester.pumpAndSettle();
    expect(find.text('Live: B7 (idle)'), findsOneWidget);

    backend.channels = const [];
    await ctrl.refreshBands();
    await tester.pumpAndSettle();
    expect(find.text('Live: idle / no active RF band data'), findsOneWidget);
  });
}

class _LiveRfFakeBackend extends FakeBandBackend {
  List<LiveChannelBand> channels = const [];

  @override
  Future<List<LiveChannelBand>> liveRf(int slot) async => channels;
}

class _MemoryStockSnapshotStore extends StockSnapshotStore {
  final Map<String, StockSnapshot> _store = {};

  @override
  Future<StockSnapshot?> load(
    int slot, {
    required String backend,
    required String deviceId,
  }) async {
    final loaded = _store['$backend:$slot'];
    if (loaded == null || loaded.deviceId != deviceId) return null;
    return loaded;
  }

  @override
  Future<StockSnapshot> saveAtomicAndVerify(StockSnapshot snapshot) async {
    _store['${snapshot.backend}:${snapshot.slot}'] = snapshot;
    return snapshot;
  }
}
