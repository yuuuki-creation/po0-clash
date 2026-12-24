import 'package:fl_clash/common/recipe.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/state.dart';

const ApplyKey appliedKey = (
  digest: 'd',
  recipe: Recipe(source: 'profile.yaml'),
  tailscaleInbound: TailscaleInbound(),
  host: <String, Object?>{},
  options: CoreOptions(testUrl: 'https://a.test'),
);
