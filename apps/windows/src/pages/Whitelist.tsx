import { DeleteRounded, EditRounded } from '@mui/icons-material';
import { Alert, Box, Button, IconButton, MenuItem, Select, TextField, Typography } from '@mui/material';
import { useState } from 'react';
import { useSnapshot } from 'valtio';
import { BaseDialog, BaseEmpty, BasePage, Switch } from '../base';
import { formatAgo, formatTime, t } from '../lib/i18n.js';
import { act, app, notify } from '../state/core';

const outcomeColor: Record<string, string> = {
  applied: 'success.main',
  notApplied: 'warning.main',
  disabled: 'text.secondary',
  rejected: 'error.main',
  error: 'error.main',
};

const UNITS = ['sec', 'min', 'hour'] as const;
type Unit = (typeof UNITS)[number];

function splitInterval(secs: number): { amount: string; unit: Unit } {
  const value = Number.isFinite(secs) && secs > 0 ? Math.round(secs) : 5;
  if (value % 3600 === 0) return { amount: String(value / 3600), unit: 'hour' };
  if (value % 60 === 0) return { amount: String(value / 60), unit: 'min' };
  return { amount: String(value), unit: 'sec' };
}

function secondsOf(amount: string, unit: Unit): number | null {
  if (!/^\d+$/.test(amount)) return null;
  const count = Number(amount);
  const factor = unit === 'hour' ? 3600 : unit === 'min' ? 60 : 1;
  const secs = count * factor;
  if (count < 1 || secs > 3600) return null;
  return secs;
}

/** `null` is empty (FIFO). `undefined` is not 0 to 4. */
function slotOf(text: string): number | null | undefined {
  const trimmed = text.trim();
  if (!trimmed) return null;
  if (!/^[0-4]$/.test(trimmed)) return undefined;
  return Number(trimmed);
}

function formatInterval(secs: number) {
  const { amount, unit } = splitInterval(secs);
  return `${amount} ${t(`whitelist.unit.${unit}`)}`;
}

function Entry({
  entry,
  enabled,
  onEdit,
  onRemove,
}: {
  entry: any;
  enabled: boolean;
  onEdit: (entry: any) => void;
  onRemove: (entry: any) => void;
}) {
  const busy = !!useSnapshot(app).busy[`wl:remove:${entry.id}`];
  const result = entry.result;
  const outcome = !enabled ? 'disabled' : result?.outcome;

  return (
    <Box
      sx={{
        display: 'flex',
        alignItems: 'center',
        gap: 2,
        mb: 1,
        px: 2,
        py: 1.25,
        borderRadius: 2,
        bgcolor: 'surface.card',
        border: 1,
        borderColor: 'divider',
      }}
    >
      <Box sx={{ flex: 1, minWidth: 0 }}>
        <Box sx={{ display: 'flex', alignItems: 'baseline', gap: 1, minWidth: 0 }}>
          <Typography noWrap title={entry.name || entry.label} sx={{ fontSize: 14, lineHeight: '20px', fontWeight: 500, minWidth: 0 }}>
            {entry.name || entry.label}
          </Typography>
          <Typography sx={{ fontSize: 11, lineHeight: '16px', color: 'text.secondary', textTransform: 'uppercase', flexShrink: 0 }}>
            {entry.kind}
          </Typography>
          {entry.kind === 'po0' && entry.slot != null && (
            <Typography title={t('whitelist.slotBadge', { slot: entry.slot })} sx={{ fontSize: 11, lineHeight: '16px', color: 'text.secondary', flexShrink: 0 }}>
              #{entry.slot}
            </Typography>
          )}
        </Box>
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 1.5, mt: 0.25, minWidth: 0 }}>
          {entry.kind === 'po0' && (
            <Typography sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary', flexShrink: 0 }}>
              {formatInterval(entry.intervalSecs ?? 5)}
            </Typography>
          )}
          {entry.name && (
            <Typography noWrap sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary' }}>
              {entry.label}
            </Typography>
          )}
          {enabled && result && (
            <Typography noWrap sx={{ fontSize: 12, lineHeight: '18px', color: 'text.secondary', flexShrink: 0 }}>
              {t('whitelist.checked', { ago: formatAgo(result.at) })}
            </Typography>
          )}
        </Box>
        {result?.message && (
          <Typography
            className="selectable"
            sx={{ fontSize: 12, lineHeight: '18px', color: result.outcome === 'applied' ? 'warning.main' : 'error.main', mt: 0.25, overflowWrap: 'anywhere' }}
          >
            {result.message}
          </Typography>
        )}
      </Box>
      {enabled && result?.ip && (
        <Typography className="selectable" sx={{ fontSize: 13, lineHeight: '19px', flexShrink: 0, fontFamily: 'monospace', fontVariantNumeric: 'tabular-nums' }}>
          {result.ip}
        </Typography>
      )}
      <Typography
        title={enabled && result ? formatTime(result.at) : undefined}
        sx={{
          fontSize: 12,
          lineHeight: '18px',
          fontWeight: 500,
          color: outcome ? outcomeColor[outcome] : 'text.secondary',
          flexShrink: 0,
        }}
      >
        {outcome ? t(`outcome.${outcome}`) : t('whitelist.pending')}
      </Typography>
      <Box sx={{ display: 'flex', alignItems: 'center', gap: 0.25, flexShrink: 0 }}>
        <IconButton size="small" color="inherit" title={t('whitelist.edit')} aria-label={t('whitelist.edit')} onClick={() => onEdit(entry)}>
          <EditRounded fontSize="small" />
        </IconButton>
        <IconButton
          size="small"
          color="inherit"
          disabled={busy}
          title={t('whitelist.remove')}
          aria-label={t('whitelist.remove')}
          onClick={() => onRemove(entry)}
        >
          <DeleteRounded fontSize="small" />
        </IconButton>
      </Box>
    </Box>
  );
}

export default function Whitelist() {
  const snap = useSnapshot(app);
  const { enabled, entries } = snap.whitelist;
  const [form, setForm] = useState<null | { entry: any | null }>(null);
  const [removing, setRemoving] = useState<any | null>(null);
  const [text, setText] = useState('');
  const [name, setName] = useState('');
  const [slot, setSlot] = useState('');
  const [amount, setAmount] = useState('5');
  const [unit, setUnit] = useState<Unit>('sec');

  const applied = entries.filter((entry) => entry.result?.outcome === 'applied').length;
  const editing = form?.entry ?? null;
  const pasteLooksPo0 = /pgnfw_|\/api\/firewall\//i.test(text);
  const showSchedule = editing ? editing.kind === 'po0' : !text.trim() || pasteLooksPo0;
  const chosenSlot = slotOf(slot);
  const seconds = secondsOf(amount, unit);
  const formKey = editing ? 'wl:edit' : 'wl:add';

  function openAdd() {
    setText('');
    setName('');
    setSlot('');
    setAmount('5');
    setUnit('sec');
    setForm({ entry: null });
  }

  function openEdit(entry: any) {
    const split = splitInterval(entry.intervalSecs ?? 5);
    setText('');
    setName(entry.name ?? '');
    setSlot(entry.slot == null ? '' : String(entry.slot));
    setAmount(split.amount);
    setUnit(split.unit);
    setForm({ entry });
  }

  async function save() {
    if (showSchedule && (chosenSlot === undefined || seconds == null)) return;
    if (!editing) {
      const count = await act<number>(formKey, 'add_whitelist_entries', {
        text,
        name,
        slot: chosenSlot,
        intervalSecs: seconds ?? 5,
      });
      if (count === undefined) return;
      setForm(null);
      notify(t('whitelist.added', { count }), '', 'success');
      return;
    }
    const saved = await act(formKey, 'update_whitelist_entry', {
      id: editing.id,
      name,
      text: text.trim() || null,
      slot: showSchedule ? chosenSlot : null,
      intervalSecs: showSchedule ? seconds : 5,
    });
    if (saved === undefined) return;
    setForm(null);
    notify(t('whitelist.saved'), '', 'success');
  }

  function remove() {
    act(`wl:remove:${removing.id}`, 'remove_whitelist_entry', { id: removing.id });
    setRemoving(null);
  }

  return (
    <BasePage
      title={t('nav.whitelist')}
      header={
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 1.5 }}>
          <Switch
            checked={enabled}
            disabled={!!snap.busy['wl:enabled']}
            slotProps={{ input: { 'aria-label': t('whitelist.enabled') } }}
            title={t('whitelist.enabled')}
            onChange={(_, checked) => act('wl:enabled', 'set_whitelist_enabled', { enabled: checked })}
          />
          <Button
            size="small"
            variant="outlined"
            disabled={!entries.length || !enabled}
            loading={!!snap.busy['wl:now']}
            onClick={() => act('wl:now', 'whitelist_now')}
          >
            {t('whitelist.now')}
          </Button>
          <Button size="small" variant="contained" onClick={openAdd}>
            {t('whitelist.add')}
          </Button>
        </Box>
      }
    >
      {entries.length ? (
        <>
          <Box sx={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', px: 1, mb: 1 }}>
            <Typography variant="body2" sx={{ fontWeight: 600 }}>
              {t('whitelist.entries')}
            </Typography>
            <Typography variant="body2" color="text.secondary">
              {enabled ? t('whitelist.summary', { applied, total: entries.length }) : t('outcome.disabled')}
            </Typography>
          </Box>
          {entries.map((entry) => (
            <Entry key={entry.id} entry={entry} enabled={enabled} onEdit={openEdit} onRemove={setRemoving} />
          ))}
        </>
      ) : (
        <BaseEmpty text={t('whitelist.empty')} />
      )}

      <BaseDialog
        open={!!form}
        title={editing ? t('whitelist.editTitle') : t('whitelist.addTitle')}
        okBtn={editing ? t('whitelist.save') : t('whitelist.add')}
        okDisabled={(!editing && !text.trim()) || (showSchedule && (chosenSlot === undefined || seconds == null))}
        loading={!!snap.busy[formKey]}
        contentSx={{ width: 'min(480px, calc(100vw - 112px))' }}
        onOk={save}
        onCancel={() => setForm(null)}
      >
        {editing && (
          <Typography variant="body2" color="text.secondary" sx={{ mb: 1 }}>
            {editing.kind.toUpperCase()} {editing.label}
          </Typography>
        )}
        <TextField
          fullWidth
          multiline
          autoFocus
          size="small"
          rows={editing ? 2 : 4}
          margin="dense"
          spellCheck={false}
          autoComplete="off"
          value={text}
          placeholder={editing ? t('whitelist.secretPlaceholder') : t('whitelist.textPlaceholder')}
          slotProps={{ htmlInput: { 'aria-label': editing ? t('whitelist.secret') : t('whitelist.addTitle') } }}
          onChange={(event) => setText(event.target.value)}
        />
        <TextField
          fullWidth
          size="small"
          margin="dense"
          autoComplete="off"
          value={name}
          placeholder={t('whitelist.namePlaceholder')}
          slotProps={{ htmlInput: { 'aria-label': t('whitelist.namePlaceholder') } }}
          onChange={(event) => setName(event.target.value)}
        />
        {showSchedule ? (
          <>
            <TextField
              fullWidth
              size="small"
              margin="dense"
              autoComplete="off"
              value={slot}
              placeholder={t('whitelist.slotPlaceholder')}
              error={chosenSlot === undefined}
              slotProps={{ htmlInput: { 'aria-label': t('whitelist.slot'), inputMode: 'numeric', maxLength: 1 } }}
              onChange={(event) => setSlot(event.target.value)}
            />
            <Box sx={{ display: 'flex', gap: 1, alignItems: 'center', mt: 1 }}>
              <TextField
                size="small"
                autoComplete="off"
                value={amount}
                error={seconds == null}
                sx={{ width: 120 }}
                slotProps={{ htmlInput: { 'aria-label': t('whitelist.interval'), inputMode: 'numeric' } }}
                onChange={(event) => setAmount(event.target.value)}
              />
              <Select
                size="small"
                value={unit}
                inputProps={{ 'aria-label': t('whitelist.interval') }}
                onChange={(event) => setUnit(event.target.value as Unit)}
              >
                {UNITS.map((value) => (
                  <MenuItem key={value} value={value}>
                    {t(`whitelist.unit.${value}`)}
                  </MenuItem>
                ))}
              </Select>
              <Typography variant="body2" color="text.secondary">
                {t('whitelist.intervalRange')}
              </Typography>
            </Box>
            <Typography variant="body2" color="text.secondary" sx={{ mt: 1 }}>
              {t('whitelist.slotHint')}
            </Typography>
            {typeof chosenSlot === 'number' && (
              <Alert severity="warning" sx={{ mt: 1.5 }}>
                {t('whitelist.slotWarning')}
              </Alert>
            )}
          </>
        ) : (
          <Typography variant="body2" color="text.secondary" sx={{ mt: 1 }}>
            {t('whitelist.ggyFixed')}
          </Typography>
        )}
      </BaseDialog>

      <BaseDialog
        open={!!removing}
        title={removing ? t('whitelist.confirmRemove', { name: removing.name || removing.label }) : ''}
        okBtn={t('whitelist.remove')}
        contentSx={{ display: 'none' }}
        onOk={remove}
        onCancel={() => setRemoving(null)}
      />
    </BasePage>
  );
}
