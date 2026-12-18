class PiiRedactor {
  static final RegExp _preservedVersionRe = RegExp(
    r'\b(ro\.build\.version\.security_patch|ro\.build\.version\.incremental|ro\.build\.version\.release|ro\.build\.version\.sdk|android_version|kernel_version|os_version|android|kernel)\s*[=:]\s*(?:"(?:\\.|[^"\\])*"|\x27(?:\\.|[^\x27\\])*\x27|\S+)',
    caseSensitive: false,
  );
  static final RegExp _atResponseRe = RegExp(
    r'(\+(?:CGSN|CIMI|ICCID|CNUM):)\s*([^\r\n]+)',
    caseSensitive: false,
  );
  static final RegExp _kvRe = RegExp(
    r'\b(ro\.boot\.serialno|ro\.serialno|serialno|subscriber_id|line1number|phonenumber|android_id|androidid|device_id|deviceid|wifi_mac|bt_mac|cell_id|cellid|msisdn|iccid|serial|bssid|phone|imei|imsi|meid|ipv4|ipv6|inet|esn|mac|tac|lac|cid|eci|nci|cgi|ip)\b(\s*[=:]\s*["\x27]?)([A-Za-z0-9+\-_.:]+)(["\x27]?)',
    caseSensitive: false,
  );
  static final RegExp _macRe = RegExp(
    r'(?<![A-Za-z0-9_:])(?:[0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}(?![A-Za-z0-9_:])',
  );
  static final RegExp _digitTokenRe = RegExp(r'(?<![A-Za-z0-9_])\d+(?![A-Za-z0-9_])');

  static bool isValidLuhn(String digits) {
    if (digits.length < 2) return false;
    var sum = 0;
    var dbl = false;
    for (var i = digits.length - 1; i >= 0; i--) {
      final code = digits.codeUnitAt(i) - 48;
      if (code < 0 || code > 9) return false;
      var d = code;
      if (dbl) {
        d *= 2;
        if (d > 9) d -= 9;
      }
      sum += d;
      dbl = !dbl;
    }
    return sum % 10 == 0;
  }

  static String redact(String input) {
    final saved = <String>[];
    var out = input.replaceAllMapped(_preservedVersionRe, (m) {
      final idx = saved.length;
      saved.add(m.group(0)!);
      return '\u001EPRESERVED_$idx\u001F';
    });

    out = out.replaceAllMapped(_atResponseRe, (m) {
      return '${m.group(1)} [REDACTED_MODEM_ID]';
    });

    out = out.replaceAllMapped(_kvRe, (m) {
      final rawKey = m.group(1) ?? '';
      final key = rawKey.replaceAll('.', '_').toUpperCase();
      final val = m.group(3) ?? '';
      if (val.startsWith('[REDACTED')) {
        return m.group(0)!;
      }
      var trimmedVal = val;
      var trailing = '';
      while (trimmedVal.isNotEmpty &&
          (trimmedVal.endsWith('.') || trimmedVal.endsWith(':'))) {
        trailing = trimmedVal[trimmedVal.length - 1] + trailing;
        trimmedVal = trimmedVal.substring(0, trimmedVal.length - 1);
      }
      if (trimmedVal.isEmpty) {
        return m.group(0)!;
      }
      return '$rawKey${m.group(2)}[REDACTED_$key]$trailing${m.group(4)}';
    });

    out = out.replaceAll(_macRe, '[REDACTED_MAC]');

    out = out.replaceAllMapped(_digitTokenRe, (m) {
      final token = m.group(0)!;
      if (token.startsWith('89') && token.length >= 18 && token.length <= 22) {
        return '[REDACTED_ICCID]';
      }
      if (token.length == 15 && isValidLuhn(token)) {
        return '[REDACTED_IMEI]';
      }
      return token;
    });

    for (var i = 0; i < saved.length; i++) {
      out = out.replaceAll('\u001EPRESERVED_$i\u001F', saved[i]);
    }

    return out;
  }
}
