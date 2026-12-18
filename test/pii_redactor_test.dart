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

  test('redacts MACs, serial/android/device IDs, IPs, and cell tower IDs while preserving RF & versions', () {
    const raw =
        'android_id=9f8e7d6c5b4a3210 ro.serialno=ABCD123456 device_id=dev9988 '
        'ip=192.168.1.42 bssid=aa:bb:cc:dd:ee:ff peer=12:34:56:78:9A:BC '
        'tac=12345 cid=98765432 eci=268435455 nci=123456789012 '
        'pci=42 rsrp=-89 rsrq=-11 sinr=18 bw=100000 mcc=262 mnc=01 '
        'android=15 kernel=6.1.75-android14-11-g1a2b3c';

    final clean = PiiRedactor.redact(raw);

    expect(clean, isNot(contains('9f8e7d6c5b4a3210')));
    expect(clean, isNot(contains('ABCD123456')));
    expect(clean, isNot(contains('dev9988')));
    expect(clean, isNot(contains('192.168.1.42')));
    expect(clean, isNot(contains('aa:bb:cc:dd:ee:ff')));
    expect(clean, isNot(contains('12:34:56:78:9A:BC')));
    expect(clean, isNot(contains('12345')));
    expect(clean, isNot(contains('98765432')));
    expect(clean, isNot(contains('268435455')));
    expect(clean, isNot(contains('123456789012')));
    expect(clean, contains('[REDACTED_MAC]'));
    expect(clean, contains('[REDACTED_IP]'));
    expect(clean, contains('pci=42 rsrp=-89 rsrq=-11 sinr=18 bw=100000 mcc=262 mnc=01'));
    expect(clean, contains('android=15 kernel=6.1.75-android14-11-g1a2b3c'));
  });

  test('never redacts Android version or full Android kernel version strings', () {
    const raw =
        'android="15 (API 35)" android_version=15 ro.build.version.release=15 '
        'os_version="15 (AP3A.240905.015.A2)" '
        'kernel="Linux version 6.1.75-android14-11-g1a2b3c4d5e (build-user@build-host) '
        '(Android (10087095, +pgo, +bolt, +lto) clang version 17.0.2) #1 SMP PREEMPT Thu Jan 1 00:00:00 UTC 2026" '
        'kernel_version=6.1.75-android14-11-g1a2b3c4d5e';

    final clean = PiiRedactor.redact(raw);

    expect(clean, raw);
  });
}
