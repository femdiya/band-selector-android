import 'dart:io';

import 'package:band_selector/main.dart';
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
}
