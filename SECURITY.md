# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in Band Selector (such as privilege escalation outside the isolated root daemon, unredacted sensitive identifiers in logs, command injection, or unsafe path handling), please **do not** open a public GitHub issue with exploit details.

Instead, report it privately via GitHub Security Advisories for this repository (`Security -> Advisories -> Report a vulnerability`).

## Log Sharing Safety

- Always use the app's built-in **Export Logs** action, which runs context-aware redaction on IMEI, IMSI, ICCID, and MSISDN values before exporting a `.txt` file.
- Before attaching any exported `.txt` log publicly, manually review it to confirm no device-identifying values remain.
