// Follows Clash Verge Rev (GPL-3.0): src/pages/rules.tsx and components/rule/rule-item.tsx.
import { Box, Button, TextField, Typography } from '@mui/material';
import { useEffect, useMemo, useState } from 'react';
import { proxy, useSnapshot } from 'valtio';
import { BaseDialog, BaseEmpty, BasePage } from '../base';
import { emptySearch, SearchBox, useMatcher } from '../base/SearchBox';
import { invoke } from '../ipc';
import { t } from '../lib/i18n.js';
import { app } from '../state/core';
import { ProvidersButton } from './activity/ProvidersButton';
import { pageContentStyle, toolbarSx, VirtualList } from './activity/VirtualList';

const view = proxy({ search: emptySearch() });

const COLORS = ['primary.main', 'secondary.main', 'info.main', 'warning.main', 'success.main'];

/** mihomo / Verge use `type`; older shells may still send `kind`. */
const typeOf = (rule: any) => String(rule?.type ?? rule?.kind ?? '');
const payloadOf = (rule: any) => String(rule?.payload ?? '');
const proxyOf = (rule: any) => String(rule?.proxy ?? '');

function proxyColor(name: string) {
  if (name === 'REJECT' || name === 'REJECT-DROP') return 'error.main';
  if (name === 'DIRECT') return 'text.primary';
  let sum = 0;
  for (let i = 0; i < name.length; i++) sum += name.charCodeAt(i);
  return COLORS[sum % COLORS.length];
}

function RuleItem({ rule, selected }: { rule: any; selected?: boolean }) {
  const kind = typeOf(rule);
  const proxy = proxyOf(rule);
  return (
    <Box
      sx={{
        display: 'flex',
        px: 2,
        py: 0.5,
        borderBottom: '1px solid var(--divider-color)',
        bgcolor: selected ? 'action.selected' : undefined,
      }}
    >
      <Typography color="text.secondary" variant="body2" sx={{ lineHeight: 2, minWidth: 30, mr: 2.25, textAlign: 'center' }}>
        {rule.lineNo}
      </Typography>
      <Box className="selectable" sx={{ minWidth: 0 }}>
        <Typography component="h6" variant="subtitle1" color="text.primary" sx={{ overflowWrap: 'anywhere' }}>
          {payloadOf(rule) || '-'}
        </Typography>
        <Typography component="span" variant="body2" color="text.secondary" sx={{ mr: 3, minWidth: 120, display: 'inline-block' }}>
          {kind}
        </Typography>
        <Typography component="span" variant="body2" sx={{ color: proxyColor(proxy) }}>
          {proxy}
        </Typography>
      </Box>
    </Box>
  );
}

function ruleText(result: any) {
  if (!result?.ruleType) return '';
  return result.rulePayload ? `${result.ruleType}(${result.rulePayload})` : result.ruleType;
}

function MatchDialog({
  open,
  onClose,
  onJump,
}: {
  open: boolean;
  onClose: () => void;
  onJump: (index: number) => void;
}) {
  const [input, setInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [result, setResult] = useState<any>(null);
  const raw = ruleText(result);
  const chain = result ? [...(result.chains ?? [])].reverse().join(' → ') : '';

  const run = () => {
    const query = input.trim();
    if (!query || busy) return;
    setBusy(true);
    setError('');
    invoke<any>('match_rule', { input: query }).then(
      (match) => {
        setResult(match);
        setBusy(false);
      },
      (reason) => {
        setResult(null);
        setError(String(reason));
        setBusy(false);
      },
    );
  };

  return (
    <BaseDialog
      title={t('rules.match')}
      open={open}
      onClose={onClose}
      onCancel={onClose}
      okBtn={t('rules.matchAction')}
      onOk={run}
      loading={busy}
      okDisabled={!input.trim() || busy}
    >
      <TextField
        autoFocus
        fullWidth
        size="small"
        value={input}
        placeholder={t('rules.matchHint')}
        spellCheck={false}
        onChange={(event) => setInput(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter') run();
        }}
      />
      {error && (
        <Typography color="error" variant="body2" sx={{ mt: 1.5 }}>
          {error}
        </Typography>
      )}
      {result && (
        <Box sx={{ mt: 1.5, display: 'flex', flexDirection: 'column', gap: 0.5 }}>
          {result.host && <Typography variant="body2">{result.host}</Typography>}
          {raw && (
            <Typography variant="body2">
              {result.ruleIndex >= 0 ? `${t('rules.matchIndex', { n: result.ruleIndex + 1 })} ` : ''}
              {raw}
            </Typography>
          )}
          <Typography variant="body2" sx={{ color: proxyColor(String(result.proxy ?? '')) }}>
            {t('rules.matchProxy')} {result.proxy}
          </Typography>
          {chain && (
            <Typography variant="body2" sx={{ overflowWrap: 'anywhere' }}>
              {t('rules.matchChain')} {chain}
            </Typography>
          )}
          <Typography variant="body2" color="text.secondary">
            {t('rules.matchMode')} {result.mode}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {result.resolved && result.destinationIp ? result.destinationIp : t('rules.matchUnresolved')}
          </Typography>
          {result.matchFallback && (
            <Typography variant="body2" color="text.secondary">
              {t('rules.matchFallback')}
            </Typography>
          )}
          {Array.isArray(result.dnsAnswers) && (
            <Box>
              <Typography variant="body2" color="text.secondary">
                {t('rules.matchDns')}
              </Typography>
              {result.dnsAnswers.length ? (
                result.dnsAnswers.map((answer: any, index: number) => (
                  <Typography key={`${answer.type}-${answer.data}-${index}`} variant="body2">
                    {answer.type} {answer.data}
                    {answer.fakeIp ? ` (${t('rules.matchFakeIp')})` : ''}
                  </Typography>
                ))
              ) : (
                <Typography variant="body2">-</Typography>
              )}
            </Box>
          )}
          {result.ruleIndex >= 0 && (
            <Button size="small" sx={{ alignSelf: 'flex-start', mt: 0.5 }} onClick={() => onJump(result.ruleIndex)}>
              {t('rules.matchJump')}
            </Button>
          )}
        </Box>
      )}
    </BaseDialog>
  );
}

export default function Rules() {
  const { search } = useSnapshot(view);
  const engineState = useSnapshot(app).status?.engine.state;
  const [rules, setRules] = useState<any[] | null>(null);
  const [matchOpen, setMatchOpen] = useState(false);
  const [jump, setJump] = useState<{ index: number; token: number } | null>(null);
  const match = useMatcher(search);

  useEffect(() => {
    let stale = false;
    invoke<any[]>('rules').then(
      (list) => stale || setRules(list.map((rule, i) => ({ ...rule, lineNo: i + 1 }))),
      () => stale || setRules([]),
    );
    return () => void (stale = true);
  }, [engineState]);

  const shown = useMemo(
    () => (rules ?? []).filter((rule) => match(`${typeOf(rule)} ${payloadOf(rule)} ${proxyOf(rule)}`)),
    [rules, match],
  );
  const jumpIndex = jump != null && shown[jump.index]?.lineNo === jump.index + 1 ? jump.index : null;

  return (
    <BasePage full title={t('nav.rules')} contentStyle={pageContentStyle} header={<ProvidersButton />}>
      <Box sx={toolbarSx}>
        <SearchBox value={search} placeholder={t('rules.search')} onChange={(next) => (view.search = next)} />
        <Button size="small" variant="outlined" sx={{ flexShrink: 0 }} onClick={() => setMatchOpen(true)}>
          {t('rules.match')}
        </Button>
      </Box>
      {shown.length ? (
        <VirtualList
          count={shown.length}
          estimateSize={61}
          getItemKey={(i) => shown[i].lineNo}
          scrollTo={jumpIndex}
          scrollToken={jump?.token}
          renderItem={(i) => <RuleItem rule={shown[i]} selected={shown[i].lineNo === (jump?.index ?? -2) + 1} />}
          style={{ flex: 1 }}
        />
      ) : (
        rules && <BaseEmpty text={rules.length ? undefined : t('rules.empty')} />
      )}
      <MatchDialog
        open={matchOpen}
        onClose={() => setMatchOpen(false)}
        onJump={(index) => {
          view.search = emptySearch();
          setJump({ index, token: Date.now() });
          setMatchOpen(false);
        }}
      />
    </BasePage>
  );
}
