import 'dart:convert';

import 'package:fl_clash/core/api/dto.dart';
import 'package:fl_clash/core/api/mapping.dart';
import 'package:fl_clash/core/api/model_api.dart';
import 'package:fl_clash/core/api/rpc_core_api.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart'
    show MitmCheck, MitmLineView, MitmRules;
import 'package:flutter_test/flutter_test.dart';

import 'schema_core.dart';

typedef _Vocabulary = ({Set<String> known, String? Function(String wire) read});

/// [values] as Dart reads them from the wire, by name unless [parse] says
/// otherwise: [known] leaves out [fallback], the value of a string this build
/// does not know.
_Vocabulary _enum<T extends Enum>(
  List<T> values, {
  T? Function(String wire)? parse,
  String Function(T value)? wire,
  T? fallback,
}) {
  String wireOf(T value) => wire?.call(value) ?? value.name;
  final byName = values.asNameMap();
  return (
    known: {
      for (final value in values)
        if (value != fallback) wireOf(value),
    },
    read: (name) => switch (parse?.call(name) ?? byName[name]) {
      final T value => wireOf(value),
      null => null,
    },
  );
}

/// Each closed set of strings of the schema that Dart reads into an enum, by
/// its name in `$defs`.
final Map<String, _Vocabulary> _vocabularies = {
  'StatsView': _enum(StatsView.values),
  'EngineState': _enum(
    EngineState.values,
    parse: EngineState.parse,
    fallback: EngineState.unknown,
  ),
  'FaultService': _enum(
    FaultService.values,
    parse: FaultService.parse,
    fallback: FaultService.unknown,
  ),
  'FaultReason': _enum(
    FaultReason.values,
    parse: FaultReason.parse,
    wire: (reason) => reason.wire,
  ),
  'LogLevel': _enum(
    LogLevel.values,
    parse: (name) => logOf(LogEntry(level: name, time: 0, text: '')).logLevel,
  ),
  'ProviderKind': _enum(ProviderKindDto.values, parse: ProviderKindDto.parse),
  'TunnelMode': _enum(Mode.values),
  'ConnectionFailureKind': _enum(ConnectionFailureKind.values),
  'ConnectionEndReason': _enum(ConnectionEndReason.values),
  'ResourceKind': _enum(ResourceKind.values),
  'ResourcePhase': _enum(ResourcePhase.values),
  'ChangeOrigin': _enum(ChangeOrigin.values),
  'MitmResourceState': _enum(
    MitmResourceState.values,
    parse: MitmResourceState.parse,
  ),
  'MitmStatus': _enum(
    MitmStatus.values,
    parse: MitmStatus.parse,
    wire: (status) => status.wire,
    fallback: MitmStatus.unknown,
  ),
  'MitmKind': _enum(MitmKind.values, parse: MitmKind.parse),
};

/// Each union of the schema whose branches Dart tells apart, and whether it
/// read a branch as the one it is.
final Map<String, bool Function(Json branch)> _unions = {
  'CoreEvent': (branch) => CoreEventDto.fromJson(branch) is! UnknownCoreEvent,
  'StateChangeKind': (branch) => switch (StateChangedEvent.fromJson({
    'seq': 1,
    'origin': 'host',
    'change': branch,
  })) {
    StateChangedEvent(:final change) => change is! UnknownStateChange,
    _ => false,
  },
  'MitmLineView': (branch) {
    try {
      MitmLineView.fromJson(branch);
      return true;
    } on Object {
      return false;
    }
  },
  'MitmArgumentKind': (branch) =>
      _argumentTypes[MitmModuleArgumentView.fromJson({
        'name': 'a',
        'kind': branch,
      }).type] ==
      branch['type'],
  'MitmModulePolicy': (branch) =>
      MitmModulePolicy.fromJson(branch) ==
      MitmModulePolicy('x', builtin: branch.containsKey('builtin')),
  'MeshLogin': (branch) =>
      branch['state'] ==
      switch (MeshLogin.fromJson(branch)) {
        MeshLoginIdle() => 'idle',
        MeshLoginFetching() => 'fetching',
        MeshLoginReady(:final url) when url == branch['url'] => 'ready',
        MeshLoginFailed(:final error) when error == branch['error'] => 'failed',
        _ => null,
      },
};

const _argumentTypes = {
  MitmArgumentType.text: 'text',
  MitmArgumentType.switcher: 'switch',
  MitmArgumentType.select: 'select',
};

/// Closed sets and unions Dart keeps as the wire's own string or never reads:
/// a value it does not know reaches the views as text, not as a decode.
const _keptAsText = {
  'DelayRunEvent',
  'FindProcessMode',
  'Network',
  'MeshState',
  'MeshPath',
  'MitmIssueKind',
  'MitmUrlAction',
  'MitmPhase',
  'MitmHeaderAction',
  'MitmDataType',
  'MitmScriptKind',
  'MitmModuleFormat',
  'MitmResourceKind',
  'MitmIgnoreReason',
  'MitmFetchFailureReason',
  'MitmAnswer',
  'MitmModuleOff',
  'MitmModuleProblem',
  'MitmRuleSetSource',
  'ErrorData',
  'Output',
  'TunSource',
  'ApplySource',
};

/// Compares what Dart read, in the answer's own keys, with the answers it was
/// read from, and keeps which keys the answers had.
class _Reads {
  _Reads({required this.full});

  final bool full;
  final Set<String> _read = {};
  final Set<String> _answered = {};

  void expectRead(Object? read, Object? answer, [String path = r'$']) {
    if (answer == null) {
      return;
    }
    switch (read) {
      case Map():
        expect(answer, isA<Map>(), reason: path);
        for (final MapEntry(:key, :value) in read.entries) {
          final at = '$path.$key';
          _read.add(at);
          if ((answer as Map).containsKey(key)) {
            _answered.add(at);
            expectRead(value, answer[key], at);
          }
        }
      case List():
        expect(answer, hasLength(read.length), reason: path);
        for (var index = 0; index < read.length; index++) {
          expectRead(read[index], (answer as List)[index], '$path[]');
        }
      case final String text when answer is String && text != answer:
        expect(
          DateTime.tryParse(text),
          DateTime.tryParse(answer),
          reason: path,
        );
        expect(DateTime.tryParse(text), isNotNull, reason: '$path: $text');
      default:
        expect(read, answer, reason: path);
    }
  }

  /// A full answer holds every key Dart reads, in one round or another.
  void expectAllAnswered() {
    if (full) {
      expect(_read, isNotEmpty);
      expect(_read.difference(_answered), isEmpty);
    }
  }
}

Object? _wire(Object? model) => json.decode(json.encode(model));

/// [check] under the keys Concord's `MitmIssue` and `MitmLineEntry` use.
Json _checkJson(MitmCheck check) => {
  'issues': {
    for (final MapEntry(key: list, value: lines) in check.issues.entries)
      list.key: [
        for (final MapEntry(key: index, value: message) in lines.entries)
          {'index': index, 'message': message},
      ],
  },
  'views': {
    for (final MapEntry(key: list, value: lines) in check.views.entries)
      list.key: [
        for (final MapEntry(key: index, value: view) in lines.entries)
          {'index': index, 'view': _wire(view)},
      ],
  },
};

/// The schema leaves a list's key to Dart's own [MitmList].
Object? _underList(Object? answer) {
  final result = {...answer! as Map};
  for (final field in ['issues', 'views']) {
    if (result[field] case final Map lists) {
      result[field] = {
        for (final value in lists.values) MitmList.urlRewrite.key: value,
      };
    }
  }
  return result;
}

Json _moduleReadJson(MitmModuleRead read, MitmCheck check) => {
  'format': read.format,
  'meta': {
    'name': read.meta.name,
    'desc': read.meta.desc,
    'author': read.meta.author,
    'icon': read.meta.icon,
    'homepage': read.meta.homepage,
    'category': read.meta.category,
    'system': read.meta.system,
    'requirement': read.meta.requirement,
    'argumentsDesc': read.meta.argumentsDesc,
  },
  'off': read.off == null ? null : {'reason': read.off},
  'arguments': [
    for (final argument in read.arguments)
      {
        'name': argument.name,
        'kind': {
          'type': _argumentTypes[argument.type],
          if (argument.type == MitmArgumentType.select)
            'options': argument.options,
        },
        'number': argument.number,
        'default': argument.defaultValue,
        'label': argument.label,
        'desc': argument.desc,
        'line': argument.line,
      },
  ],
  'resources': [
    for (final resource in read.resources)
      {'url': resource.url, 'kind': resource.kind, 'lines': resource.lines},
  ],
  'declaredScripts': read.declaredScripts,
  'asksConsent': read.asksConsent,
  'rules': [
    for (final rule in read.rules)
      {
        'line': rule.line,
        'rule': rule.rule,
        'policy': {rule.policy.builtin ? 'builtin' : 'named': rule.policy.name},
        'noResolve': rule.noResolve,
        'extendedMatching': rule.extendedMatching,
        'requiresResolve': rule.requiresResolve,
      },
  ],
  'ruleSets': [
    for (final ruleSet in read.ruleSets)
      {
        'name': ruleSet.name,
        'domain': ruleSet.domain,
        'source': {
          'type': ruleSet.type,
          'url': ?ruleSet.url,
          'interval': ?ruleSet.interval,
          'file': ?ruleSet.file,
          if (ruleSet.url == null && ruleSet.file == null)
            'rules': [
              for (final rule in ruleSet.rules)
                ruleSet.type == 'inline' ? {'rule': rule} : rule,
            ],
        },
      },
  ],
  'network': read.network,
  'ignored': [
    for (final line in read.ignored)
      {
        'line': line.line,
        'text': line.text,
        'reason': line.reason,
        'detail': line.detail,
      },
  ],
  ..._checkJson(check),
};

Json _moduleStatusJson(MitmModuleStatus status) => {
  'name': status.name,
  'inForce': status.inForce,
  'problem': status.problem == null
      ? null
      : {'reason': status.problem, 'detail': ?status.problemDetail},
  'off': status.off == null ? null : {'reason': status.off},
  'resources': [
    for (final resource in status.resources)
      {
        'url': resource.url,
        'kind': resource.kind,
        'lines': resource.lines,
        'file': resource.file,
        'state': resource.state.name,
        'error': switch (resource.error) {
          final error? => {
            'reason': error.reason,
            'status': error.status,
            'detail': error.detail,
          },
          null => null,
        },
      },
  ],
  'refusedRules': [
    for (final rule in status.refusedRules)
      {'line': rule.line, 'detail': rule.detail},
  ],
  'hostNetwork': status.hostNetwork,
};

typedef _ModelRead = ({
  String method,
  Future<Object?> Function(RpcCoreApi api) call,
  Object? Function(Object? answer) answerOf,
});

/// Each `ModelApi` read of an answer that has no wire DTO of its own, or whose
/// model parses what the DTO keeps as text: what Dart read, in the answer's
/// own keys, and the part of the answer it was read from.
final List<_ModelRead> _modelReads = [
  (
    method: 'mitm.certificate',
    call: (api) async => _wire(await api.getMitmCertificate()),
    answerOf: (answer) => (answer! as Map)['certificate'],
  ),
  (
    method: 'mitm.generateCertificate',
    call: (api) async => _wire(await api.createMitmCertificate()),
    answerOf: (answer) => (answer! as Map)['certificate'],
  ),
  (
    method: 'mitm.validate',
    call: (api) async =>
        _checkJson(await api.checkMitmRules(const MitmRules())),
    answerOf: (answer) => answer,
  ),
  (
    method: 'mitm.readModule',
    call: (api) => api.getMitmModuleRead('', map: _moduleReadJson),
    answerOf: (answer) => answer,
  ),
  (
    method: 'mitm.moduleStatus',
    call: (api) async => {
      'modules': [
        for (final status in await api.getMitmModuleStatus())
          _moduleStatusJson(status),
      ],
    },
    answerOf: (answer) => answer,
  ),
  (
    method: 'mitm.exchanges',
    call: (api) async => _wire(await api.getMitmExchanges(1)),
    answerOf: (answer) => (answer! as Map)['result'],
  ),
  (
    method: 'mitm.exchange',
    call: (api) async => _wire(await api.getMitmExchange(1)),
    answerOf: (answer) => (answer! as Map)['result'],
  ),
  (
    method: 'mitm.body',
    call: (api) async => _wire(await api.getMitmBody(1, response: true)),
    answerOf: (answer) => (answer! as Map)['result'],
  ),
  (
    method: 'mitm.runScript',
    call: (api) async => _wire(await api.runMitmModule('m')),
    answerOf: (answer) => (answer! as Map)['result'],
  ),
  (
    method: 'mitm.query',
    call: (api) async => _wire(await api.queryMitmExchanges(limit: 1)),
    answerOf: (answer) => answer,
  ),
];

void main() {
  final schema = ApiSchema.load();
  final definitions = schema.choiceDefinitions;

  test('every closed set and union of the schema is read here or named', () {
    expect(
      {
        ...definitions.closed,
        ...definitions.unions,
      }.difference({..._vocabularies.keys, ..._unions.keys, ..._keptAsText}),
      isEmpty,
      reason: 'a closed set or union the schema gained that nothing reads',
    );
    expect(_vocabularies.keys.toSet().difference(definitions.closed), isEmpty);
    expect(_unions.keys.toSet().difference(definitions.unions), isEmpty);
    expect(
      _keptAsText.difference({...definitions.closed, ...definitions.unions}),
      isEmpty,
    );
  });

  group('Dart knows every value of', () {
    for (final MapEntry(key: name, value: vocabulary)
        in _vocabularies.entries) {
      test(name, () {
        final values = schema.closedStrings({r'$ref': '#/\$defs/$name'})!;
        expect(vocabulary.known, values);
        for (final value in values) {
          expect(vocabulary.read(value), value);
        }
      });
    }
  });

  group('Dart tells apart every branch of', () {
    for (final MapEntry(key: name, value: reads) in _unions.entries) {
      test(name, () {
        final alternatives = schema.alternativesOf(name);
        for (final (index, alternative) in alternatives.indexed) {
          final branch =
              schema.generate(alternative, full: true, rotation: Rotation())!
                  as Json;
          expect(reads(branch), isTrue, reason: 'branch $index: $branch');
        }
      });
    }
  });

  final adjust = {
    ...coreFills(schema),
    'mitm.validate': _underList,
    'mitm.readModule': _underList,
  };

  for (final full in [true, false]) {
    group(
      full ? 'models read full answers to' : 'models read minimal answers to',
      () {
        for (final read in _modelReads) {
          test(read.method, () async {
            final reads = _Reads(full: full);
            await answerEveryChoice(
              schema,
              read.call,
              full: full,
              adjust: adjust,
              check: (result, core) {
                expect(core.problems, isEmpty);
                reads.expectRead(
                  result,
                  read.answerOf(core.answers[read.method]),
                );
              },
            );
            reads.expectAllAnswered();
          });
        }
        test('rule.list', () async {
          await answerEveryChoice(
            schema,
            (api) => api.getRules(),
            full: full,
            check: (table, core) {
              final rules =
                  (core.answers['rule.list']! as Map)['rules'] as List;
              expect(table.length, rules.length);
              for (final (index, rule as Map) in rules.indexed) {
                expect(
                  table.holds(
                    index,
                    type: rule['type'] as String,
                    payload: rule['payload'] as String,
                  ),
                  isTrue,
                );
              }
            },
          );
        });
      },
    );
  }
}
