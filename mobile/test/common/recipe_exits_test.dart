import 'dart:convert';

import 'package:fl_clash/common/recipe.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:flutter_test/flutter_test.dart';

import '../helpers/core_compose.dart';

void main() {
  group('custom exits', () {
    Rule exitRule(String content, String exit) => Rule(
      ruleAction: RuleAction.DOMAIN_SUFFIX,
      content: content,
      ruleTarget: exit,
      customExit: true,
    );

    Future<List<Object?>> addedRulesOf({
      List<String> groups = const [],
      Map<String, String> exitTargets = const {},
      List<Rule>? addedRules,
    }) async {
      final rules =
          (await composedWithPatch(
                {
                  'proxies': [
                    {'name': 'HK', 'type': 'direct'},
                  ],
                  'proxy-groups': [
                    for (final name in ['Proxy', ...groups])
                      {
                        'name': name,
                        'type': 'select',
                        'proxies': ['DIRECT'],
                      },
                  ],
                  'rules': ['DOMAIN,existing.example,DIRECT', 'MATCH,Proxy'],
                },
                addedRules:
                    addedRules ??
                    [
                      exitRule('a.example', 'Media'),
                      exitRule('b.example', 'AI'),
                    ],
                exitTargets: exitTargets,
              ))['rules']
              as List;
      return rules.take(rules.length - 2).toList();
    }

    composedTest('go where each is mapped', () async {
      expect(await addedRulesOf(exitTargets: {'Media': 'HK', 'AI': 'DIRECT'}), [
        'DOMAIN-SUFFIX,a.example,HK',
        'DOMAIN-SUFFIX,b.example,DIRECT',
      ]);
    });

    composedTest('go by default where the last MATCH rule goes', () async {
      expect(await addedRulesOf(exitTargets: {'AI': 'HK'}), [
        'DOMAIN-SUFFIX,a.example,Proxy',
        'DOMAIN-SUFFIX,b.example,HK',
      ]);
    });

    composedTest(
      'take a group of their name only while left on default',
      () async {
        expect(
          await addedRulesOf(
            groups: ['Media', 'AI'],
            exitTargets: {'AI': 'HK'},
          ),
          ['DOMAIN-SUFFIX,a.example,Media', 'DOMAIN-SUFFIX,b.example,HK'],
        );
      },
    );

    composedTest('refuse the profile over a mapped target it lacks', () async {
      await expectLater(
        addedRulesOf(groups: ['Media'], exitTargets: {'Media': 'Gone'}),
        refusedWith(
          'rules[0] [DOMAIN-SUFFIX,a.example,Gone] error: proxy [Gone]',
        ),
      );
    });

    composedTest('go to GLOBAL when mapped there', () async {
      expect(await addedRulesOf(exitTargets: {'Media': 'GLOBAL'}), [
        'DOMAIN-SUFFIX,a.example,GLOBAL',
        'DOMAIN-SUFFIX,b.example,Proxy',
      ]);
    });

    composedTest('drop one mapped to TAILSCALE while it is off', () async {
      final patch = recipePatchOf(
        PatchInputs(
          patchConfig: const PatchClashConfig(),
          appendSystemDns: false,
          defaultUA: 'FlClash-Test',
          addedRules: [exitRule('a.example', 'Media')],
          exitTargets: const {'Media': tailscaleOutbound},
        ),
      );
      expect(jsonEncode(patch), isNot(contains('a.example')));
      expect(await addedRulesOf(exitTargets: {'Media': tailscaleOutbound}), [
        'DOMAIN-SUFFIX,b.example,Proxy',
      ]);
    });

    composedTest('keep their rule options', () async {
      expect(
        await addedRulesOf(
          addedRules: const [
            Rule(
              ruleAction: RuleAction.IP_CIDR,
              content: '10.0.0.0/8',
              ruleTarget: 'Media',
              customExit: true,
              noResolve: true,
            ),
          ],
          exitTargets: {'Media': 'HK'},
        ),
        ['IP-CIDR,10.0.0.0/8,HK,no-resolve'],
      );
    });

    composedTest('leave a rule that names its target alone', () async {
      expect(
        await addedRulesOf(
          groups: ['Media'],
          addedRules: const [
            Rule(
              ruleAction: RuleAction.DOMAIN,
              content: 'c.example',
              ruleTarget: 'Media',
            ),
          ],
          exitTargets: {'Media': 'HK'},
        ),
        ['DOMAIN,c.example,Media'],
      );
    });
  });

  group('module exits', () {
    const module = MitmModuleSource(
      name: '1',
      path: 'modules/1.sgmodule',
      policies: {'Media', 'PROXY', 'AI'},
    );

    Future<Map<String, dynamic>> composed(
      Map<String, Object?> source,
      Map<String, String> exitTargets,
    ) => composedWithPatch(
      source,
      patchConfig: const PatchClashConfig(mitm: Mitm(enable: true)),
      exitTargets: exitTargets,
      mitmModules: const [module],
    );

    Map<String, Object?> subscription(List<String> groups, String match) => {
      'proxies': [
        {'name': 'HK', 'type': 'direct'},
      ],
      'proxy-groups': [
        for (final name in groups)
          {
            'name': name,
            'type': 'select',
            'proxies': ['DIRECT'],
          },
      ],
      'rules': ['MATCH,$match'],
    };

    composedTest(
      'go to a group of their name, then where MATCH goes',
      () async {
        final config = await composed(
          subscription(['Proxy', 'Media'], 'Proxy'),
          {},
        );

        expect(config['mitm']['module-policy'], {
          'Media': 'Media',
          'PROXY': 'Proxy',
          'AI': 'Proxy',
        });
        expect(config['rules'], ['MATCH,Proxy']);
      },
    );

    composedTest(
      'go where the profile maps them, a target it lacks included',
      () async {
        final config = await composed(
          subscription(['Proxy', 'Media'], 'Proxy'),
          {'PROXY': 'HK', 'AI': 'DIRECT', 'Media': 'Gone'},
        );

        expect(config['mitm']['module-policy'], {
          'Media': 'Gone',
          'PROXY': 'HK',
          'AI': 'DIRECT',
        });
      },
    );

    composedTest('in a custom profile go to its own groups', () async {
      final config = await composed(
        subscription(['Media', 'Select'], 'Select'),
        {'AI': 'Media'},
      );

      expect(config['mitm']['module-policy'], {
        'Media': 'Media',
        'PROXY': 'Select',
        'AI': 'Media',
      });
    });
  });
}
