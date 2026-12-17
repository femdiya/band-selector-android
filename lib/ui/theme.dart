import 'package:dynamic_color/dynamic_color.dart';
import 'package:material_ui/material_ui.dart';

const Color _fallbackSeed = Color(0xFF0061A4);

ThemeData buildAppTheme(Brightness brightness, dynamic dynamicScheme) {
  final base = ColorScheme.fromSeed(
    seedColor: dynamicScheme != null
        ? (dynamicScheme.primary as Color)
        : _fallbackSeed,
    brightness: brightness,
  );
  final scheme = dynamicScheme == null
      ? base
      : base.copyWith(
          primary: dynamicScheme.primary as Color,
          onPrimary: dynamicScheme.onPrimary as Color,
          primaryContainer: dynamicScheme.primaryContainer as Color,
          onPrimaryContainer: dynamicScheme.onPrimaryContainer as Color,
          secondary: dynamicScheme.secondary as Color,
          onSecondary: dynamicScheme.onSecondary as Color,
          secondaryContainer: dynamicScheme.secondaryContainer as Color,
          onSecondaryContainer: dynamicScheme.onSecondaryContainer as Color,
          tertiary: dynamicScheme.tertiary as Color,
          onTertiary: dynamicScheme.onTertiary as Color,
          tertiaryContainer: dynamicScheme.tertiaryContainer as Color,
          onTertiaryContainer: dynamicScheme.onTertiaryContainer as Color,
        );
  return ThemeData(
    useMaterial3: true,
    colorScheme: scheme,
    cardTheme: CardThemeData(
      elevation: 0,
      color: scheme.surfaceContainerLow,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(16)),
    ),
  );
}

class AppThemeWrapper extends StatelessWidget {
  const AppThemeWrapper({super.key, required this.builder});

  final Widget Function(ThemeData light, ThemeData dark) builder;

  @override
  Widget build(BuildContext context) {
    return DynamicColorBuilder(
      builder: (lightDynamic, darkDynamic) {
        return builder(
          buildAppTheme(Brightness.light, lightDynamic),
          buildAppTheme(Brightness.dark, darkDynamic),
        );
      },
    );
  }
}
