import 'package:material_ui/material_ui.dart';

import '../models/band_models.dart';
import '../state/band_controller.dart';

class BandsScreen extends StatelessWidget {
  const BandsScreen({super.key, required this.controller});

  final BandController controller;

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: controller,
      builder: (context, _) {
        final snap = controller.snapshot;
        final scheme = Theme.of(context).colorScheme;
        final diff = controller.pendingDiffCounts;
        final validationErr = controller.validationError;

        return Column(
          children: [
            Expanded(
              child: CustomScrollView(
                slivers: [
                  SliverAppBar(
                    title: const Text('Band Selector'),
                    pinned: true,
                    actions: [
                      IconButton(
                        tooltip: 'Refresh bands',
                        onPressed: controller.busy
                            ? null
                            : () => controller.refreshBands(keepStaged: false),
                        icon: const Icon(Icons.refresh),
                      ),
                      Padding(
                        padding: const EdgeInsets.only(right: 8),
                        child: Tooltip(
                          message: 'Reset to Stock',
                          child: FilledButton.tonalIcon(
                            onPressed:
                                controller.busy ||
                                    !controller.hasValidStockSnapshot
                                ? null
                                : () => _confirmAndResetToStock(context),
                            icon: const Icon(Icons.restore),
                            label: const Text('Reset'),
                          ),
                        ),
                      ),
                    ],
                  ),
                  if (controller.busy)
                    const SliverToBoxAdapter(
                      child: LinearProgressIndicator(minHeight: 2),
                    ),
                  SliverPadding(
                    padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
                    sliver: SliverToBoxAdapter(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          _BackendStatusCard(controller: controller),
                          if (controller.showPhonePermissionBanner) ...[
                            const SizedBox(height: 8),
                            _PhonePermissionBanner(controller: controller),
                          ],
                          if (controller.lastError != null) ...[
                            const SizedBox(height: 8),
                            _AlertBanner(
                              icon: Icons.error_outline,
                              color: scheme.errorContainer,
                              onColor: scheme.onErrorContainer,
                              text: controller.lastError!,
                            ),
                          ],
                          if (controller.lastNotice != null) ...[
                            const SizedBox(height: 8),
                            _AlertBanner(
                              icon: Icons.info_outline,
                              color: scheme.secondaryContainer,
                              onColor: scheme.onSecondaryContainer,
                              text: controller.lastNotice!,
                            ),
                          ],
                          if (snap != null &&
                              (snap.persistence ==
                                      PersistenceKind.nvramPersistent ||
                                  snap.persistence ==
                                      PersistenceKind.efsPersistent)) ...[
                            const SizedBox(height: 8),
                            _AlertBanner(
                              icon: Icons.warning_amber_rounded,
                              color: scheme.tertiaryContainer,
                              onColor: scheme.onTertiaryContainer,
                              text:
                                  'NVRAM persistent: band changes can survive reboots. Always tap Reset to Stock before installing HyperOS or Android OTAs.',
                            ),
                          ],
                          if (snap != null) ...[
                            const SizedBox(height: 8),
                            _ReadOnlyCard(controller: controller),
                          ],
                          if (controller.probe != null) ...[
                            const SizedBox(height: 8),
                            _DualSimSelector(controller: controller),
                          ],
                          if (snap != null)
                            _LiveRfBanner(channels: controller.liveChannels),
                        ],
                      ),
                    ),
                  ),
                  if (snap != null)
                    SliverPadding(
                      padding: const EdgeInsets.fromLTRB(16, 0, 16, 24),
                      sliver: SliverList.separated(
                        itemCount: snap.families.length,
                        separatorBuilder: (_, _) => const SizedBox(height: 10),
                        itemBuilder: (context, idx) => _RatFamilyCard(
                          family: snap.families[idx],
                          controller: controller,
                        ),
                      ),
                    ),
                ],
              ),
            ),
            if (controller.hasPendingChanges)
              _StickyApplyBar(
                added: diff.added,
                removed: diff.removed,
                busy: controller.busy,
                validationError: validationErr,
                onDiscard: controller.discardChanges,
                onApply: () => _confirmAndApply(context),
              ),
          ],
        );
      },
    );
  }

  Future<void> _confirmAndResetToStock(BuildContext context) async {
    if (!controller.hasValidStockSnapshot) return;
    final slotAtDialogOpen = controller.selectedSlot;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Reset to Stock Bands?'),
        content: const Text(
          'Restores the pre-write stock band mask captured for this SIM slot.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('Reset to Stock'),
          ),
        ],
      ),
    );
    if (confirmed == true && context.mounted) {
      await controller.resetToStock(expectedSlot: slotAtDialogOpen);
    }
  }

  Future<void> _confirmAndApply(BuildContext context) async {
    final slotAtDialogOpen = controller.selectedSlot;
    if (!controller.readOnlyMode && controller.removesServingBand) {
      final proceed = await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('Serving Band Disabled'),
          content: const Text(
            'Your selection disables every currently active serving/CA band. Cellular connectivity may drop immediately. Apply anyway?',
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx, false),
              child: const Text('Cancel'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(ctx, true),
              child: const Text('Apply Anyway'),
            ),
          ],
        ),
      );
      if (proceed != true || !context.mounted) return;
    }
    await controller.applyChanges(expectedSlot: slotAtDialogOpen);
  }
}

class _BackendStatusCard extends StatelessWidget {
  const _BackendStatusCard({required this.controller});

  final BandController controller;

  @override
  Widget build(BuildContext context) {
    final probe = controller.probe;
    final scheme = Theme.of(context).colorScheme;
    final missingRoot = !controller.rootGranted;
    final startupFailed =
        probe == null && !controller.busy && controller.lastError != null;
    final showRecoveryActions =
        probe == null && !controller.busy && (missingRoot || startupFailed);
    final title = probe != null
        ? probe.socFamily
        : controller.busy
        ? 'Initializing daemon...'
        : missingRoot
        ? 'Root Required'
        : startupFailed
        ? 'Daemon Startup Failed'
        : 'Initializing daemon...';
    final subtitle = probe != null
        ? '${probe.transport} · SELinux: ${probe.selinuxContext}'
        : 'Manager: ${controller.rootManager} · SELinux: ${controller.selinuxContext}';

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(
                  probe != null
                      ? Icons.verified_user_outlined
                      : Icons.admin_panel_settings_outlined,
                  color: probe != null ? scheme.primary : scheme.error,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        title,
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      const SizedBox(height: 2),
                      Text(
                        subtitle,
                        style: Theme.of(context).textTheme.bodySmall,
                      ),
                    ],
                  ),
                ),
              ],
            ),
            if (showRecoveryActions) ...[
              const SizedBox(height: 10),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  FilledButton.tonal(
                    onPressed: controller.busy
                        ? null
                        : () => controller.initialize(),
                    child: Text(missingRoot ? 'Retry Root' : 'Retry'),
                  ),
                ],
              ),
            ],
            if (probe?.backend == 'oem_ui_fallback') ...[
              const SizedBox(height: 10),
              FilledButton.tonalIcon(
                onPressed: controller.launchServiceMode,
                icon: const Icon(Icons.open_in_new),
                label: const Text('Open ServiceMode (*#2263#)'),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class _ReadOnlyCard extends StatelessWidget {
  const _ReadOnlyCard({required this.controller});

  final BandController controller;

  @override
  Widget build(BuildContext context) {
    return Card(
      child: SwitchListTile(
        title: const Text('Read-Only / Dry-Run Mode'),
        subtitle: Text(
          controller.readOnlyMode
              ? 'Safe inspection ON — Apply previews command without writing modem'
              : 'Write access UNLOCKED — Apply writes directly to modem',
        ),
        value: controller.readOnlyMode,
        onChanged: controller.busy
            ? null
            : (nextReadOnly) async {
          if (!nextReadOnly) {
            final confirm = await showDialog<bool>(
              context: context,
              builder: (ctx) => AlertDialog(
                title: const Text('Unlock Modem Writes?'),
                content: const Text(
                  'Writing invalid masks or losing temporary root before resetting to stock can interrupt cellular connectivity. A verified stock snapshot will be saved automatically before any write.',
                ),
                actions: [
                  TextButton(
                    onPressed: () => Navigator.pop(ctx, false),
                    child: const Text('Keep Read-Only'),
                  ),
                  FilledButton(
                    onPressed: () => Navigator.pop(ctx, true),
                    child: const Text('Unlock Writes'),
                  ),
                ],
              ),
            );
            if (confirm == true && context.mounted) {
              controller.setReadOnlyMode(false);
            }
          } else {
            controller.setReadOnlyMode(true);
          }
        },
      ),
    );
  }
}

class _DualSimSelector extends StatelessWidget {
  const _DualSimSelector({required this.controller});

  final BandController controller;

  String _simLabel(int index, SimSlotInfo slot) {
    final base = 'SIM ${index + 1}';
    final name = slot.displayName.trim();
    if (name.isEmpty || name.toUpperCase() == base) {
      return base;
    }
    return '$base ($name)';
  }

  @override
  Widget build(BuildContext context) {
    final slots = controller.simSlots;
    if (slots.length < 2) return const SizedBox.shrink();

    final sim1Label = _simLabel(0, slots[0]);
    final sim2Label = _simLabel(1, slots[1]);

    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: SegmentedButton<int>(
        segments: [
          ButtonSegment(value: 0, label: Text(sim1Label)),
          ButtonSegment(value: 1, label: Text(sim2Label)),
        ],
        selected: {controller.selectedSlot},
        onSelectionChanged: controller.busy
            ? null
            : (sel) {
                if (sel.isNotEmpty) {
                  controller.selectSlot(sel.first);
                }
              },
      ),
    );
  }
}

class _LiveRfBanner extends StatelessWidget {
  const _LiveRfBanner({required this.channels});

  final List<LiveChannelBand> channels;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final summary = channels.isEmpty
        ? 'Live: idle / no active RF band data'
        : 'Live: ${channels.map((c) => switch (c.role) {
            'ca_secondary' => '${c.code} (CA)',
            'camped' => '${c.code} (idle)',
            _ => c.code,
          }).join(' · ')}';
    return Card(
      color: scheme.primaryContainer,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
        child: Row(
          children: [
            Icon(Icons.sensors, color: scheme.onPrimaryContainer, size: 20),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                summary,
                style: Theme.of(context).textTheme.labelLarge?.copyWith(
                  color: scheme.onPrimaryContainer,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _RatFamilyCard extends StatelessWidget {
  const _RatFamilyCard({required this.family, required this.controller});

  final RatFamilyState family;
  final BandController controller;

  @override
  Widget build(BuildContext context) {
    final enabledCount = controller.enabledCountForFamily(family.rat);
    final total = family.bands.length;
    final isDisabled = enabledCount == 0;
    final titleStyle = Theme.of(context).textTheme.titleMedium;
    final scheme = Theme.of(context).colorScheme;
    final liveKeys = controller.liveChannels
        .where(
          (c) =>
              c.rat == family.rat ||
              (c.rat == 'nr' &&
                  (family.rat == 'nr_sa' || family.rat == 'nr_nsa')),
        )
        .map((c) => c.bandKey)
        .toSet();

    return Card(
      clipBehavior: Clip.antiAlias,
      child: ExpansionTile(
        initiallyExpanded: family.rat.startsWith('nr') || family.rat == 'lte',
        title: isDisabled
            ? Text.rich(
                TextSpan(
                  style: titleStyle,
                  children: [
                    TextSpan(
                      text: family.label,
                      style: titleStyle?.copyWith(
                        decoration: TextDecoration.lineThrough,
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                    TextSpan(
                      text: ' (DISABLED)',
                      style: titleStyle?.copyWith(
                        color: scheme.error,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ],
                ),
              )
            : Text(family.label, style: titleStyle),
        subtitle: Text('$enabledCount / $total enabled'),
        children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 4),
            child: Row(
              children: [
                TextButton(
                  onPressed: controller.busy
                      ? null
                      : () => controller.selectAllForFamily(family.rat),
                  child: const Text('Select All'),
                ),
                const SizedBox(width: 8),
                TextButton(
                  onPressed: controller.busy
                      ? null
                      : () => controller.deselectAllForFamily(family.rat),
                  child: const Text('Deselect All'),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          for (final band in family.bands)
            SwitchListTile(
              dense: true,
              title: Row(
                children: [
                  Text(band.code),
                  if (liveKeys.contains(band.key)) ...[
                    const SizedBox(width: 8),
                    Container(
                      width: 8,
                      height: 8,
                      decoration: BoxDecoration(
                        color: Theme.of(context).colorScheme.primary,
                        shape: BoxShape.circle,
                      ),
                    ),
                  ],
                ],
              ),
              subtitle: Text(band.name),
              value: controller.isBandEnabled(family.rat, band.key),
              onChanged: controller.busy
                  ? null
                  : (v) => controller.toggleBand(family.rat, band.key, v),
            ),
        ],
      ),
    );
  }
}

class _StickyApplyBar extends StatelessWidget {
  const _StickyApplyBar({
    required this.added,
    required this.removed,
    required this.busy,
    required this.validationError,
    required this.onDiscard,
    required this.onApply,
  });

  final int added;
  final int removed;
  final bool busy;
  final String? validationError;
  final VoidCallback onDiscard;
  final VoidCallback onApply;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Material(
      elevation: 4,
      color: scheme.surfaceContainerHigh,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (validationError != null)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(
                  validationError!,
                  style: Theme.of(
                    context,
                  ).textTheme.bodySmall?.copyWith(color: scheme.error),
                ),
              ),
            Row(
              children: [
                Expanded(
                  child: Text(
                    'Pending: +$added / -$removed',
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                ),
                TextButton(
                  onPressed: busy ? null : onDiscard,
                  child: const Text('Discard'),
                ),
                const SizedBox(width: 8),
                FilledButton(
                  onPressed: (busy || validationError != null) ? null : onApply,
                  child: const Text('Apply'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _PhonePermissionBanner extends StatelessWidget {
  const _PhonePermissionBanner({required this.controller});

  final BandController controller;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final permanentlyDenied = controller.phonePermission.permanentlyDenied;
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 10, 6, 6),
      decoration: BoxDecoration(
        color: scheme.secondaryContainer,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(
                Icons.phone_outlined,
                color: scheme.onSecondaryContainer,
                size: 20,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Padding(
                  padding: const EdgeInsets.only(top: 1),
                  child: Text(
                    'Allow Phone permission to show SIM names, carrier details, and network type in logs.',
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: scheme.onSecondaryContainer,
                    ),
                  ),
                ),
              ),
              IconButton(
                tooltip: 'Dismiss',
                visualDensity: VisualDensity.compact,
                onPressed: controller.dismissPhonePermissionBanner,
                icon: Icon(
                  Icons.close,
                  size: 18,
                  color: scheme.onSecondaryContainer,
                ),
              ),
            ],
          ),
          Align(
            alignment: Alignment.centerRight,
            child: TextButton(
              onPressed: controller.requestPhonePermissionFromBanner,
              child: Text(permanentlyDenied ? 'Open Settings' : 'Allow'),
            ),
          ),
        ],
      ),
    );
  }
}

class _AlertBanner extends StatelessWidget {
  const _AlertBanner({
    required this.icon,
    required this.color,
    required this.onColor,
    required this.text,
  });

  final IconData icon;
  final Color color;
  final Color onColor;
  final String text;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: color,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Icon(icon, color: onColor, size: 20),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              text,
              style: Theme.of(
                context,
              ).textTheme.bodySmall?.copyWith(color: onColor),
            ),
          ),
        ],
      ),
    );
  }
}
