// Card layout follows Clash Verge Rev (GPL-3.0): src/pages/home.tsx and src/components/home.
import {
  ChevronRight,
  HelpOutlineRounded,
  Refresh,
  SettingsOutlined,
  SpeedOutlined,
} from '@mui/icons-material';
import {
  alpha,
  Box,
  Button,
  ButtonBase,
  Checkbox,
  CircularProgress,
  FormControlLabel,
  FormGroup,
  Grid,
  IconButton,
  LinearProgress,
  MenuItem,
  Stack,
  TextField,
  Tooltip,
  Typography,
  useTheme,
} from '@mui/material';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { useSnapshot } from 'valtio';
import { BaseDialog, BaseEmpty, BasePage, DialogPresence, EnhancedCard, Switch } from '../base';
import { invoke } from '../ipc';
import { HOME_CARDS, saveHomeCards, shownHomeCards } from '../lib/home-cards.js';
import { formatAgo, formatBytes, formatDate, formatDelay, formatElapsed, formatRate, formatUsage, t } from '../lib/i18n.js';
import { act, app, refreshExitIp, resolvedDelay, setMode, setRouteMode, testDelay, toggleEngine } from '../state/core';
import { engine, loadOptions, settings, updateSettings } from '../state/settings';

const delayColor = (delay: number | null) =>
  delay == null ? 'text.secondary' : delay === 0 ? 'error.main' : delay < 300 ? 'success.main' : delay < 800 ? 'warning.main' : 'error.main';

function useNow(active: boolean) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

function ProfileCard() {
  const { profiles, busy } = useSnapshot(app);
  const profile = profiles.find((p) => p.selected);
  const name = profile ? (profile.kind === 'links' ? t('profiles.links') : profile.name) : t('home.profile');
  const usage = profile?.usage;
  const used = usage ? usage.upload + usage.download : 0;
  const percent = usage?.total ? Math.min(100, (used / usage.total) * 100) : 0;
  return (
    <EnhancedCard
      title={name}
      action={
        <Stack direction="row" spacing={0.5} sx={{ alignItems: 'center' }}>
          {profile?.kind === 'subscription' && (
            <Tooltip title={t('home.update')}>
              <IconButton size="small" disabled={!!busy[`update:${profile.id}`]} onClick={() => act(`update:${profile.id}`, 'update_profile', { id: profile.id })}>
                {busy[`update:${profile.id}`] ? <CircularProgress size={14} /> : <Refresh fontSize="small" />}
              </IconButton>
            </Tooltip>
          )}
          <Button size="small" variant="text" endIcon={<ChevronRight fontSize="small" />} onClick={() => (app.page = 'profiles')}>
            {t('nav.profiles')}
          </Button>
        </Stack>
      }
    >
      {!profile ? (
        <BaseEmpty
          text={t('profiles.empty')}
          extra={
            <Button sx={{ mt: 1 }} variant="contained" onClick={() => (app.page = 'profiles')}>
              {t('profiles.add')}
            </Button>
          }
        />
      ) : (
        <Stack spacing={1.25}>
          {profile.url && <InfoRow label={t('profiles.url')}>{new URL(profile.url).host}</InfoRow>}
          {profile.updatedAt && <InfoRow label={t('home.update')}>{t('home.updated', { ago: formatAgo(profile.updatedAt) })}</InfoRow>}
          {usage && (
            <>
              <Stack direction="row" sx={{ justifyContent: 'space-between', alignItems: 'center', gap: 1 }}>
                <Typography sx={{ fontSize: 13, lineHeight: '19px', color: 'text.secondary', fontVariantNumeric: 'tabular-nums' }} noWrap>
                  {formatUsage(used, usage.total)}
                </Typography>
                {usage.expire && (
                  <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary', fontVariantNumeric: 'tabular-nums' }} noWrap>
                    {t('profiles.expire', { date: formatDate(usage.expire) })}
                  </Typography>
                )}
              </Stack>
              <LinearProgress variant="determinate" value={percent} color={percent > 90 ? 'error' : percent > 70 ? 'warning' : 'primary'} sx={{ height: 4, borderRadius: 2 }} />
            </>
          )}
        </Stack>
      )}
    </EnhancedCard>
  );
}

let chosenGroup: string | null = null;

function CurrentProxyCard() {
  const { groups, status, busy } = useSnapshot(app);
  const [, redraw] = useState(0);
  const running = status?.engine.state === 'running';
  const selectable = groups.filter((g) => g.selectable);
  const group = selectable.find((g) => g.name === chosenGroup) ?? selectable.find((g) => g.now === status?.currentNode) ?? selectable[0];
  const node = group?.nodes.find((n: any) => n.name === group.now);
  const delay = node ? resolvedDelay(node, groups) : null;
  const testing = group && !!busy[`delay:${group.name}`];
  const fieldSx = { '& .MuiInputBase-root': { borderRadius: 1.5 } };
  return (
    <EnhancedCard
      title={t('home.node')}
      action={
        <Stack direction="row" spacing={0.5} sx={{ alignItems: 'center' }}>
          {group && (
            <Tooltip title={t('home.test')}>
              <IconButton size="small" color="inherit" disabled={testing} onClick={() => testDelay(group.name)}>
                {testing ? <CircularProgress size={16} /> : <SpeedOutlined fontSize="small" />}
              </IconButton>
            </Tooltip>
          )}
          <Button size="small" variant="text" endIcon={<ChevronRight fontSize="small" />} onClick={() => (app.page = 'proxies')}>
            {t('nav.proxies')}
          </Button>
        </Stack>
      }
    >
      {!running || !group ? (
        <BaseEmpty text={running ? t('proxies.empty') : t('status.stopped')} />
      ) : (
        <Stack spacing={1.5}>
          <Box sx={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 1.5 }}>
            <Box sx={{ flex: 1, minWidth: 0 }}>
              <Typography sx={{ fontSize: 15, lineHeight: '22px', fontWeight: 600 }} noWrap>
                {node?.name ?? group.now ?? '—'}
              </Typography>
              <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary' }} noWrap>
                {[group.kind, node?.kind].filter(Boolean).join('  ')}
              </Typography>
            </Box>
            {delay != null && (
              <Typography sx={{ color: delayColor(delay), fontSize: 14, lineHeight: '20px', fontWeight: 600, fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }}>
                {formatDelay(delay)}
              </Typography>
            )}
          </Box>
          <TextField
            select
            size="small"
            fullWidth
            label={t('home.group')}
            value={group.name}
            sx={fieldSx}
            onChange={(event) => {
              chosenGroup = event.target.value;
              redraw((n) => n + 1);
            }}
          >
            {selectable.map((g) => (
              <MenuItem key={g.name} value={g.name}>
                {g.name}
              </MenuItem>
            ))}
          </TextField>
          <TextField
            select
            size="small"
            fullWidth
            label={t('home.switchTo')}
            value={group.now ?? ''}
            sx={fieldSx}
            slotProps={{ select: { MenuProps: { slotProps: { paper: { sx: { maxHeight: 360 } } } } } }}
            onChange={(event) => act(`select:${group.name}`, 'select_node', { group: group.name, node: event.target.value })}
          >
            {group.nodes.map((n: any) => {
              const d = resolvedDelay(n, groups);
              return (
                <MenuItem key={n.name} value={n.name} sx={{ justifyContent: 'space-between', gap: 2 }}>
                  <Typography noWrap sx={{ fontSize: 13 }}>
                    {n.name}
                  </Typography>
                  {d != null && <Typography sx={{ color: delayColor(d), fontSize: 12, fontVariantNumeric: 'tabular-nums' }}>{formatDelay(d)}</Typography>}
                </MenuItem>
              );
            })}
          </TextField>
        </Stack>
      )}
    </EnhancedCard>
  );
}

function SegmentedButton({ active, label, onClick }: { active: boolean; label: string; onClick: () => void }) {
  return (
    <ButtonBase
      aria-pressed={active}
      onClick={onClick}
      sx={({ palette }) => ({
        cursor: 'pointer',
        px: 1.5,
        py: 0.75,
        flex: 1,
        borderRadius: 1.25,
        bgcolor: active ? (palette.mode === 'light' ? '#FFFFFF' : 'rgba(255,255,255,0.14)') : 'transparent',
        color: active ? 'text.primary' : 'text.secondary',
        boxShadow: active ? (palette.mode === 'light' ? '0 1px 2px rgba(0,0,0,0.08)' : 'none') : 'none',
        transition: 'background-color 0.15s ease',
      })}
    >
      <Typography sx={{ fontSize: 13, lineHeight: '19px', fontWeight: active ? 600 : 400 }} noWrap>
        {label}
      </Typography>
    </ButtonBase>
  );
}

function NetworkCard() {
  const { status, busy, connectedAt } = useSnapshot(app);
  const state = status?.engine.state ?? 'stopped';
  const running = state === 'running';
  const connecting = state === 'starting' || (!!busy.engine && !running);
  const now = useNow(!!connectedAt);
  const route = status?.routeMode ?? 'systemProxy';
  const statusLabel = running
    ? t('status.running')
    : connecting
      ? t('status.starting')
      : state === 'failed'
        ? `${t('status.failed')}: ${status.engine.message}`
        : t('status.stopped');
  return (
    <EnhancedCard title={t('home.route')}>
      <Stack spacing={1.5}>
        <Box
          sx={({ palette }) => ({
            display: 'flex',
            p: '3px',
            borderRadius: 1.5,
            bgcolor: palette.mode === 'light' ? 'rgba(0,0,0,0.05)' : 'rgba(255,255,255,0.06)',
          })}
        >
          <SegmentedButton active={route === 'systemProxy'} label={t('route.systemProxy')} onClick={() => route !== 'systemProxy' && setRouteMode('systemProxy')} />
          <SegmentedButton active={route === 'tun'} label={t('route.tun')} onClick={() => route !== 'tun' && setRouteMode('tun')} />
        </Box>
        <InfoRow label={statusLabel}>
          <span className="selectable" style={{ fontVariantNumeric: 'tabular-nums' }}>
            {running ? formatElapsed(now - (connectedAt ?? now)) : '—'}
          </span>
        </InfoRow>
        <Box sx={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', pt: 0.5, borderTop: 1, borderColor: 'divider' }}>
          <Typography sx={{ fontSize: 14, lineHeight: '20px' }}>
            {running || connecting ? t('home.disconnect') : state === 'failed' ? t('home.reconnect') : t('home.connect')}
          </Typography>
          <Stack direction="row" spacing={1} sx={{ alignItems: 'center' }}>
            {connecting && <CircularProgress size={14} />}
            <Switch edge="end" slotProps={{ input: { 'aria-label': running ? t('home.disconnect') : t('home.connect') } }} checked={running || connecting} disabled={connecting} onChange={toggleEngine} />
          </Stack>
        </Box>
      </Stack>
    </EnhancedCard>
  );
}

const MODES = ['rule', 'global', 'direct'] as const;

function ModeCard() {
  const { status } = useSnapshot(app);
  const mode = status?.mode ?? 'rule';
  return (
    <EnhancedCard title={t('home.mode')}>
      <Box
        sx={({ palette }) => ({
          display: 'flex',
          p: '3px',
          borderRadius: 1.5,
          bgcolor: palette.mode === 'light' ? 'rgba(0,0,0,0.05)' : 'rgba(255,255,255,0.06)',
        })}
      >
        {MODES.map((id) => (
          <SegmentedButton key={id} active={mode === id} label={t(`mode.${id}`)} onClick={() => mode !== id && setMode(id)} />
        ))}
      </Box>
    </EnhancedCard>
  );
}

function StatBox({ label, value, unit, onClick }: { label: string; value: string; unit: string; onClick?: () => void }) {
  return (
    <Box
      onClick={onClick}
      sx={{
        display: 'flex',
        flexDirection: 'column',
        gap: 0.25,
        px: 1.5,
        py: 1,
        borderRadius: 1.5,
        border: 1,
        borderColor: 'divider',
        cursor: onClick ? 'pointer' : 'default',
        '&:hover': onClick ? { bgcolor: 'action.hover' } : undefined,
      }}
    >
      <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary' }} noWrap>
        {label}
      </Typography>
      <Box sx={{ display: 'flex', alignItems: 'baseline', gap: 0.5 }}>
        <Typography sx={{ fontSize: 16, lineHeight: '22px', fontWeight: 600, fontVariantNumeric: 'tabular-nums' }} noWrap>
          {value}
        </Typography>
        {unit && (
          <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary' }}>
            {unit}
          </Typography>
        )}
      </Box>
    </Box>
  );
}

const CHART_POINTS = 60;

function TrafficChart() {
  const { history } = useSnapshot(app);
  const theme = useTheme();
  const canvas = useRef<HTMLCanvasElement>(null);
  const latest = useRef(history);
  const redraw = useRef(() => {});
  useEffect(() => {
    latest.current = history;
    redraw.current();
  }, [history]);
  useEffect(() => {
    const el = canvas.current!;
    const ctx = el.getContext('2d');
    if (!ctx) return;
    const draw = () => {
      const ratio = window.devicePixelRatio || 1;
      const [width, height] = [el.clientWidth, el.clientHeight];
      if (!width || !height) return;
      const pixelWidth = Math.round(width * ratio);
      const pixelHeight = Math.round(height * ratio);
      if (el.width !== pixelWidth) el.width = pixelWidth;
      if (el.height !== pixelHeight) el.height = pixelHeight;
      ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
      ctx.clearRect(0, 0, width, height);
      const points = latest.current.slice(-CHART_POINTS);
      const peak = Math.max(64 * 1024, ...points.map((p) => Math.max(p.up, p.down))) * 1.15;
      ctx.strokeStyle = theme.palette.divider;
      ctx.lineWidth = 1;
      for (let i = 1; i < 4; i++) {
        const y = Math.round((height * i) / 4) + 0.5;
        ctx.beginPath();
        ctx.moveTo(0, y);
        ctx.lineTo(width, y);
        ctx.stroke();
      }
      ctx.fillStyle = theme.palette.text.secondary;
      ctx.font = `11px ${theme.typography.fontFamily}`;
      ctx.fillText(formatRate(peak), 6, 13);
      const drawSeries = (key: 'up' | 'down', color: string) => {
        const at = (i: number) => {
          const value = points[i - (CHART_POINTS - points.length)]?.[key] ?? 0;
          return [(i / (CHART_POINTS - 1)) * width, height - 1 - (value / peak) * (height - 4)] as const;
        };
        ctx.beginPath();
        for (let i = 0; i < CHART_POINTS; i++) {
          const [x, y] = at(i);
          if (i === 0) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.lineWidth = 2;
        ctx.lineJoin = 'round';
        ctx.strokeStyle = color;
        ctx.stroke();
        ctx.lineTo(width, height);
        ctx.lineTo(0, height);
        ctx.closePath();
        const fill = ctx.createLinearGradient(0, 0, 0, height);
        fill.addColorStop(0, alpha(color, 0.3));
        fill.addColorStop(1, alpha(color, 0.02));
        ctx.fillStyle = fill;
        ctx.fill();
      };
      drawSeries('up', theme.palette.secondary.main);
      drawSeries('down', theme.palette.primary.main);
    };
    redraw.current = draw;
    draw();
    const observer = new ResizeObserver(draw);
    observer.observe(el);
    return () => {
      redraw.current = () => {};
      observer.disconnect();
    };
  }, [theme]);
  return (
    <Box className="traffic-graph" sx={{ height: 130, borderRadius: 2, border: 1, borderColor: 'divider', overflow: 'hidden', bgcolor: 'surface.card' }}>
      <canvas ref={canvas} style={{ width: '100%', height: '100%', display: 'block' }} />
    </Box>
  );
}

function TrafficCard() {
  const { traffic, totals, memory } = useSnapshot(app);
  const split = (text: string) => text.split(' ') as [string, string];
  const [up, upUnit] = split(formatBytes(traffic.up));
  const [down, downUnit] = split(formatBytes(traffic.down));
  const [upTotal, upTotalUnit] = split(formatBytes(totals?.uploadTotal ?? 0));
  const [downTotal, downTotalUnit] = split(formatBytes(totals?.downloadTotal ?? 0));
  const [used, usedUnit] = split(formatBytes(memory));
  return (
    <EnhancedCard title={t('home.traffic')}>
      <Grid container spacing={1.25} columns={12}>
        <Grid size={12}>
          <TrafficChart />
        </Grid>
        <Grid size={{ xs: 6, md: 4 }}>
          <StatBox label={t('traffic.upload')} value={up} unit={`${upUnit}/s`} />
        </Grid>
        <Grid size={{ xs: 6, md: 4 }}>
          <StatBox label={t('traffic.download')} value={down} unit={`${downUnit}/s`} />
        </Grid>
        <Grid size={{ xs: 6, md: 4 }}>
          <StatBox label={t('home.connections')} value={String(totals?.activeCount ?? 0)} unit="" onClick={() => (app.page = 'connections')} />
        </Grid>
        <Grid size={{ xs: 6, md: 4 }}>
          <StatBox label={t('home.uploaded')} value={upTotal} unit={upTotalUnit} />
        </Grid>
        <Grid size={{ xs: 6, md: 4 }}>
          <StatBox label={t('home.downloaded')} value={downTotal} unit={downTotalUnit} />
        </Grid>
        <Grid size={{ xs: 6, md: 4 }}>
          <StatBox label={t('traffic.memory')} value={used} unit={usedUnit} />
        </Grid>
      </Grid>
    </EnhancedCard>
  );
}

function InfoRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <Stack direction="row" sx={{ justifyContent: 'space-between', alignItems: 'center', gap: 2, minHeight: 24 }}>
      <Typography sx={{ fontSize: 13, lineHeight: '19px', color: 'text.secondary' }} noWrap>
        {label}
      </Typography>
      <Typography component="div" className="selectable" noWrap sx={{ fontSize: 13, lineHeight: '19px', fontWeight: 500, minWidth: 0, fontVariantNumeric: 'tabular-nums' }}>
        {children}
      </Typography>
    </Stack>
  );
}

function IpCard() {
  const { exitIp, exitIpLoading, lan } = useSnapshot(app);
  return (
    <EnhancedCard
      title={t('home.exitIp')}
      action={
        <Tooltip title={t('home.refresh')}>
          <IconButton size="small" disabled={exitIpLoading} onClick={() => refreshExitIp()}>
            {exitIpLoading ? <CircularProgress size={16} /> : <Refresh fontSize="small" />}
          </IconButton>
        </Tooltip>
      }
    >
      <Stack spacing={1.25}>
        <Stack direction="row" sx={{ alignItems: 'baseline', justifyContent: 'space-between', gap: 1 }}>
          <Typography className="selectable" sx={{ fontSize: 16, lineHeight: '22px', fontWeight: 600, fontFamily: 'monospace', fontVariantNumeric: 'tabular-nums' }}>
            {exitIp?.ip ?? '—'}
          </Typography>
          {exitIp?.country && (
            <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary' }}>
              {exitIp.country}
            </Typography>
          )}
        </Stack>
        <InfoRow label={t('home.lan')}>{lan ? lan.ip : '—'}</InfoRow>
        {lan?.interface && <InfoRow label={t('home.interface')}>{lan.interface}</InfoRow>}
      </Stack>
    </EnhancedCard>
  );
}

function WhitelistCard() {
  const { whitelist, busy } = useSnapshot(app);
  const checked = whitelist.entries.filter((e) => e.result);
  const applied = checked.filter((e) => e.result.outcome === 'applied').length;
  const issues = checked.length - applied;
  const summary = !whitelist.enabled
    ? t('home.whitelistOff')
    : !whitelist.entries.length
      ? t('home.noEntries')
      : !checked.length
        ? t('home.pending')
        : issues
          ? t('home.issues', { count: issues })
          : t('whitelist.summary', { applied, total: whitelist.entries.length });
  return (
    <EnhancedCard
      title={t('home.whitelist')}
      action={
        <Button size="small" variant="text" endIcon={<ChevronRight fontSize="small" />} onClick={() => (app.page = 'whitelist')}>
          {t('nav.whitelist')}
        </Button>
      }
    >
      <Stack spacing={1.25}>
        <Stack direction="row" sx={{ alignItems: 'center', justifyContent: 'space-between' }}>
          <Typography sx={{ fontSize: 14, lineHeight: '20px' }}>{t('whitelist.enabled')}</Typography>
          <Switch edge="end" checked={whitelist.enabled} disabled={!!busy['wl:enabled']} onChange={(_, enabled) => act('wl:enabled', 'set_whitelist_enabled', { enabled })} />
        </Stack>
        <Typography sx={{ fontSize: 13, lineHeight: '19px', color: whitelist.enabled && issues ? 'warning.main' : 'text.secondary' }}>
          {summary}
        </Typography>
      </Stack>
    </EnhancedCard>
  );
}

function AppInfoCard() {
  const { version, requestCount, connectedAt } = useSnapshot(app);
  const { options } = useSnapshot(engine);
  const now = useNow(!!connectedAt);
  useEffect(() => {
    if (!engine.options) loadOptions().catch(() => {});
  }, []);
  return (
    <EnhancedCard title={t('home.info')}>
      <Stack spacing={1.25}>
        <InfoRow label={t('tools.version')}>{version}</InfoRow>
        <InfoRow label={t('home.mixedPort')}>{options?.mixedPort ?? '—'}</InfoRow>
        <InfoRow label={t('home.uptime')}>{connectedAt ? formatElapsed(now - connectedAt) : '—'}</InfoRow>
        <InfoRow label={t('activity.requests')}>{requestCount}</InfoRow>
      </Stack>
    </EnhancedCard>
  );
}

const homeCardViews: Record<string, () => ReactNode> = {
  profile: ProfileCard,
  proxy: CurrentProxyCard,
  network: NetworkCard,
  mode: ModeCard,
  traffic: TrafficCard,
  whitelist: WhitelistCard,
  ip: IpCard,
  info: AppInfoCard,
};

function HomeSettings({ onClose }: { onClose: () => void }) {
  const saved = useSnapshot(settings).value?.dashboardCards;
  const [cards, setCards] = useState<string[]>(() => shownHomeCards(saved));
  const [saving, setSaving] = useState(false);
  async function save() {
    setSaving(true);
    try {
      if (await updateSettings({ dashboardCards: saveHomeCards(settings.value?.dashboardCards, cards) })) onClose();
    } finally {
      setSaving(false);
    }
  }
  return (
    <BaseDialog open title={t('home.cards')} onCancel={onClose} onOk={save} loading={saving} okBtn={t('common.save')}>
      <FormGroup sx={{ minWidth: 260 }}>
        {HOME_CARDS.map(({ id, label }) => (
          <FormControlLabel key={id} label={t(label)} control={
            <Checkbox checked={cards.includes(id)} onChange={(_, checked) => setCards(checked ? [...cards, id] : cards.filter((card) => card !== id))} />
          } />
        ))}
      </FormGroup>
    </BaseDialog>
  );
}

export default function Home() {
  const s = useSnapshot(settings).value;
  const [editing, setEditing] = useState(false);
  const cards = shownHomeCards(s?.dashboardCards);
  return (
    <BasePage title={t('nav.home')} contentStyle={{ padding: 2 }} header={
      <Box sx={{ display: 'flex', alignItems: 'center' }}>
        <Tooltip title={t('settings.docs')}><IconButton size="small" color="inherit" aria-label={t('settings.docs')} onClick={() => invoke('open_url', { url: 'https://github.com/yuuuki-creation/po0-clash#readme' })}><HelpOutlineRounded /></IconButton></Tooltip>
        <Tooltip title={t('home.cards')}><IconButton size="small" color="inherit" aria-label={t('home.cards')} onClick={() => setEditing(true)}><SettingsOutlined /></IconButton></Tooltip>
      </Box>
    }>
      <Grid container spacing={1.5} columns={12}>
        {cards.map((id) => {
          const Card = homeCardViews[HOME_CARDS.find((card) => card.id === id)!.view];
          return <Grid key={id} size={id === 'traffic' ? 12 : { xs: 12, md: 6 }} sx={{ minWidth: 0 }}><Card /></Grid>;
        })}
      </Grid>
      <DialogPresence>{editing && <HomeSettings onClose={() => setEditing(false)} />}</DialogPresence>
    </BasePage>
  );
}
