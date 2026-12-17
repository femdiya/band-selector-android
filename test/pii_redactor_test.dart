import 'package:band_selector/services/pii_redactor.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('redacts IMEI, ICCID, and AT modem IDs while keeping MCC/MNC and timestamps', () {
    const raw =
        '2026-12-17T15:30:01.124Z INFO mcc=262 mnc=01 arfcn=633984\n'
        '+CGSN: 490154203237518\n'
        'imei=490154203237518 imsi="262011234567890" iccid=89490200001234567890\n'
        'epoch=1735689600123 bare_imei=490154203237518\n';

    final clean = PiiRedactor.redact(raw);

    expect(clean, contains('2026-12-17T15:30:01.124Z'));
    expect(clean, contains('mcc=262 mnc=01 arfcn=633984'));
    expect(clean, contains('1735689600123'));
    expect(clean, isNot(contains('490154203237518')));
    expect(clean, isNot(contains('262011234567890')));
    expect(clean, isNot(contains('89490200001234567890')));
    expect(clean, contains('+CGSN: [REDACTED_MODEM_ID]'));
    expect(clean, contains('[REDACTED_IMEI]'));
    expect(clean, contains('[REDACTED_ICCID]'));
  });
}
