import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../models/band_models.dart';
import '../state/band_controller.dart';

class LogScreen extends StatefulWidget {
  const LogScreen({super.key, required this.controller});

  final BandController controller;

  @override
  State<LogScreen> createState() => _LogScreenState();
}

class _LogScreenState extends State<LogScreen> {
  LogViewMode _mode = LogViewMode.info;
  String _query = '';
  bool _autoScroll = true;
  final ScrollController _scrollController = ScrollController();

  @override
  void dispose() {
    _scrollController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final logs = widget.controller.logs;
    return AnimatedBuilder(
      animation: logs,
      builder: (context, _) {
        final entries = logs.entriesFor(_mode, query: _query);
        if (_autoScroll && _scrollController.hasClients) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (_scrollController.hasClients) {
              _scrollController.jumpTo(
                _scrollController.position.maxScrollExtent,
              );
            }
          });
        }

        return Column(
          children: [
            AppBar(
              title: const Text('Logs'),
              actions: [
                IconButton(
                  tooltip: _autoScroll
                      ? 'Auto-scroll enabled'
                      : 'Auto-scroll paused',
                  icon: Icon(
                    _autoScroll
                        ? Icons.vertical_align_bottom
                        : Icons.pause_circle_outline,
                  ),
                  onPressed: () => setState(() => _autoScroll = !_autoScroll),
                ),
                Padding(
                  padding: const EdgeInsets.only(right: 8),
                  child: FilledButton.tonalIcon(
                    onPressed: () => _openExportSheet(context),
                    icon: const Icon(Icons.download),
                    label: const Text('Export Logs'),
                  ),
                ),
              ],
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 4, 16, 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  SegmentedButton<LogViewMode>(
                    segments: [
                      const ButtonSegment(
                        value: LogViewMode.info,
                        label: Text('INFO'),
                      ),
                      ButtonSegment(
                        value: LogViewMode.debug,
                        label: Text('DEBUG (${logs.debugCount})'),
                      ),
                    ],
                    selected: {_mode},
                    onSelectionChanged: (sel) {
                      if (sel.isNotEmpty) {
                        setState(() => _mode = sel.first);
                      }
                    },
                  ),
                  const SizedBox(height: 8),
                  TextField(
                    decoration: const InputDecoration(
                      prefixIcon: Icon(Icons.search),
                      hintText: 'Filter logs (band, AT, error, source...)',
                      isDense: true,
                      border: OutlineInputBorder(),
                    ),
                    onChanged: (v) => setState(() => _query = v),
                  ),
                ],
              ),
            ),
            Expanded(
              child: entries.isEmpty
                  ? const Center(child: Text('No log entries match filter.'))
                  : ListView.separated(
                      controller: _scrollController,
                      padding: const EdgeInsets.fromLTRB(16, 4, 16, 16),
                      itemCount: entries.length,
                      separatorBuilder: (_, _) => const SizedBox(height: 4),
                      itemBuilder: (context, idx) =>
                          _LogEntryTile(entry: entries[idx]),
                    ),
            ),
          ],
        );
      },
    );
  }

  Future<void> _openExportSheet(BuildContext context) async {
    await showModalBottomSheet<void>(
      context: context,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Text(
                'Export Full DEBUG Logs (.txt)',
                style: Theme.of(ctx).textTheme.titleMedium,
              ),
              const SizedBox(height: 4),
              Text(
                'Includes silent background DEBUG diagnostics and sanitized device info (IMEI/IMSI/ICCID redacted).',
                style: Theme.of(ctx).textTheme.bodySmall,
              ),
              const SizedBox(height: 12),
              ListTile(
                leading: const Icon(Icons.save_alt),
                title: const Text('Save As (.txt)'),
                subtitle: const Text('Choose folder with Android file picker'),
                onTap: () async {
                  Navigator.pop(ctx);
                  final ok = await widget.controller.exportLogsSaveAs();
                  if (context.mounted) {
                    ScaffoldMessenger.of(context).showSnackBar(
                      SnackBar(
                        content: Text(
                          ok ? 'Saved DEBUG logs (.txt).' : 'Save canceled.',
                        ),
                      ),
                    );
                  }
                },
              ),
              ListTile(
                leading: const Icon(Icons.share),
                title: const Text('Share (.txt)'),
                subtitle: const Text('Open Android Share sheet'),
                onTap: () async {
                  Navigator.pop(ctx);
                  await widget.controller.exportLogsShare();
                },
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _LogEntryTile extends StatelessWidget {
  const _LogEntryTile({required this.entry});

  final LogEntry entry;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final (bg, fg) = switch (entry.level) {
      LogLevel.error => (scheme.errorContainer, scheme.onErrorContainer),
      LogLevel.warn => (scheme.tertiaryContainer, scheme.onTertiaryContainer),
      LogLevel.debug => (
        scheme.surfaceContainerHighest,
        scheme.onSurfaceVariant,
      ),
      LogLevel.info => (scheme.primaryContainer, scheme.onPrimaryContainer),
    };

    final timeOnly = entry.timestamp.toIso8601String().substring(11, 23);

    return Card(
      child: InkWell(
        onLongPress: () {
          Clipboard.setData(ClipboardData(text: entry.formattedLine()));
          ScaffoldMessenger.of(context).showSnackBar(
            const SnackBar(content: Text('Log line copied.')),
          );
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 6,
                      vertical: 2,
                    ),
                    decoration: BoxDecoration(
                      color: bg,
                      borderRadius: BorderRadius.circular(6),
                    ),
                    child: Text(
                      logLevelLabel(entry.level),
                      style: Theme.of(
                        context,
                      ).textTheme.labelSmall?.copyWith(color: fg),
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    timeOnly,
                    style: Theme.of(context).textTheme.labelSmall,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      entry.source,
                      overflow: TextOverflow.ellipsis,
                      style: Theme.of(context).textTheme.labelSmall?.copyWith(
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 4),
              Text(
                entry.message,
                style: Theme.of(context).textTheme.bodySmall,
              ),
              if (entry.fields.isNotEmpty) ...[
                const SizedBox(height: 2),
                Text(
                  entry.fields.entries
                      .map((e) => '${e.key}=${e.value}')
                      .join(' · '),
                  style: Theme.of(context).textTheme.labelSmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
