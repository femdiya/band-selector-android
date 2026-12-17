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
  testWidgets('Bands tab Select/Deselect All and Log tab INFO/DEBUG toggle work', (
    WidgetTester tester,
  ) async {
    final tmp = Directory.systemTemp.createTempSync('band_widget_test_');
    final logs = LogStore();
    logs.debug('bandd.test', 'Silent background DEBUG trace');

    final backend = FakeBandBackend();
    final ctrl = BandController(
      backend: backend,
      logs: logs,
      snapshots: StockSnapshotStore(dirProvider: () async => tmp),
    );
    addTearDown(() {
      ctrl.dispose();
      backend.dispose();
      if (tmp.existsSync()) tmp.deleteSync(recursive: true);
    });

    await tester.runAsync(() => ctrl.initialize());

    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();

    expect(find.text('Band Selector'), findsOneWidget);
    expect(find.text('Live: B3'), findsOneWidget);
    expect(find.text('3 / 3 enabled'), findsOneWidget);

    await tester.tap(find.text('Deselect All').first);
    await tester.pump();
    expect(find.text('0 / 3 enabled'), findsOneWidget);
    expect(find.text('Pending: +0 / -3'), findsOneWidget);

    await tester.ensureVisible(find.text('Select All').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Select All').first);
    await tester.pump();
    expect(find.text('3 / 3 enabled'), findsOneWidget);

    // Switch to Log tab -> INFO shown by default, DEBUG hidden until toggled
    await tester.tap(find.byIcon(Icons.receipt_long_outlined));
    await tester.pumpAndSettle();

    expect(find.textContaining('Silent background DEBUG trace'), findsNothing);
    await tester.tap(find.textContaining('DEBUG ('));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'Silent background');
    await tester.pumpAndSettle();
    expect(find.textContaining('Silent background DEBUG trace'), findsOneWidget);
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

  testWidgets('Reset to Stock menu item is disabled without valid stock snapshot', (
    WidgetTester tester,
  ) async {
    final logs = LogStore();
    final backend = FakeBandBackend(deviceId: '');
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
    expect(ctrl.hasValidStockSnapshot, isFalse);

    await tester.pumpWidget(BandSelectorApp(controller: ctrl));
    await tester.pumpAndSettle();

    await tester.tap(find.byIcon(Icons.more_vert));
    await tester.pumpAndSettle();
    final resetItem = tester.widget<PopupMenuItem<String>>(
      find.ancestor(
        of: find.text('Reset to Stock'),
        matching: find.byType(PopupMenuItem<String>),
      ),
    );
    expect(resetItem.enabled, isFalse);
  });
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
