class PiiRedactor {
  static final RegExp _atResponseRe = RegExp(
    r'(\+(?:CGSN|CIMI|ICCID|CNUM):)\s*([^\r\n]+)',
    caseSensitive: false,
  );
  static final RegExp _kvRe = RegExp(
    r'\b(imei|imsi|iccid|msisdn|serial|meid|esn)\b(\s*[=:]\s*["\x27]?)([A-Za-z0-9+\-]+)(["\x27]?)',
    caseSensitive: false,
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
    var out = input.replaceAllMapped(_atResponseRe, (m) {
      return '${m.group(1)} [REDACTED_MODEM_ID]';
    });

    out = out.replaceAllMapped(_kvRe, (m) {
      final key = (m.group(1) ?? '').toUpperCase();
      final val = m.group(3) ?? '';
      if (val.startsWith('[REDACTED')) {
        return m.group(0)!;
      }
      return '${m.group(1)}${m.group(2)}[REDACTED_$key]${m.group(4)}';
    });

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

    return out;
  }
}
