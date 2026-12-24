import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/providers.dart';

class TestScripts extends Scripts {
  final List<Script> initial;

  TestScripts([this.initial = const []]);

  @override
  Stream<List<Script>> build() => Stream.value(initial);
}

class TestGlobalRules extends GlobalRules {
  final List<Rule> initial;

  TestGlobalRules([this.initial = const []]);

  @override
  Stream<List<Rule>> build() => Stream.value(initial);
}

class TestIconSets extends IconSets {
  final List<IconSet> initial;

  TestIconSets([this.initial = const []]);

  @override
  Stream<List<IconSet>> build() => Stream.value(initial);
}

class TestClashProviders extends ClashProviders {
  final List<ClashProvider> initial;

  TestClashProviders([this.initial = const []]);

  @override
  Stream<List<ClashProvider>> build() => Stream.value(initial);
}

class TestMitmModules extends MitmModules {
  final List<MitmModule> initial;

  TestMitmModules([this.initial = const []]);

  @override
  Stream<List<MitmModule>> build() => Stream.value(initial);
}

class TestProfileRules extends ProfileRules {
  final List<Rule> initial;
  final saved = <Rule>[];

  TestProfileRules([this.initial = const []]);

  @override
  Stream<List<Rule>> build(int profileId) => Stream.value(initial);

  @override
  void order(int oldIndex, int newIndex) {}

  @override
  void put(Rule rule) => saved.add(rule);
}

class TestProfileDisabledRuleIds extends ProfileDisabledRuleIds {
  final List<int> initial;

  TestProfileDisabledRuleIds([this.initial = const []]);

  @override
  Stream<List<int>> build(int profileId) => Stream.value(initial);
}
