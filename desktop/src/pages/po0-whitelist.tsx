import DeleteOutlineRounded from '@mui/icons-material/DeleteOutlineRounded'
import RefreshRounded from '@mui/icons-material/RefreshRounded'
import {
  Box,
  Button,
  IconButton,
  List,
  ListItem,
  ListItemText,
  Paper,
  Stack,
  Switch,
  TextField,
  Typography,
} from '@mui/material'
import { useCallback, useEffect, useState } from 'react'

import { BasePage } from '@/components/base'
import { showNotice } from '@/services/notice-service'
import {
  addPo0WhitelistEntry,
  getPo0Whitelist,
  pollPo0WhitelistNow,
  removePo0WhitelistEntry,
  setPo0WhitelistEnabled,
  type WhitelistSnapshot,
} from '@/services/po0'

const Po0WhitelistPage = () => {
  const [snapshot, setSnapshot] = useState<WhitelistSnapshot>({
    enabled: false,
    entries: [],
  })
  const [name, setName] = useState('')
  const [value, setValue] = useState('')
  const [slot, setSlot] = useState('')
  const [intervalSecs, setIntervalSecs] = useState('5')
  const [busy, setBusy] = useState(false)

  const refresh = useCallback(async () => {
    try {
      setSnapshot(await getPo0Whitelist())
    } catch (err) {
      showNotice.error(err)
    }
  }, [])

  useEffect(() => {
    refresh()
    const timer = window.setInterval(refresh, 5000)
    return () => window.clearInterval(timer)
  }, [refresh])

  const handleToggle = async (enabled: boolean) => {
    setBusy(true)
    try {
      setSnapshot(await setPo0WhitelistEnabled(enabled))
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  const handleAdd = async () => {
    if (!value.trim()) return
    setBusy(true)
    try {
      const parsedSlot = slot.trim() === '' ? null : Number.parseInt(slot, 10)
      const parsedInterval = Number.parseInt(intervalSecs, 10)
      const next = await addPo0WhitelistEntry({
        name: name.trim(),
        value: value.trim(),
        slot: Number.isNaN(parsedSlot ?? NaN) ? null : parsedSlot,
        intervalSecs: Number.isNaN(parsedInterval) ? 5 : parsedInterval,
      })
      setSnapshot(next)
      setName('')
      setValue('')
      setSlot('')
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  const handleRemove = async (id: string) => {
    setBusy(true)
    try {
      setSnapshot(await removePo0WhitelistEntry(id))
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  const handlePollNow = async () => {
    setBusy(true)
    try {
      setSnapshot(await pollPo0WhitelistNow())
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  return (
    <BasePage
      title="Whitelist"
      header={
        <Stack direction="row" spacing={1} sx={{ alignItems: 'center' }}>
          <Switch
            checked={snapshot.enabled}
            disabled={busy}
            onChange={(e) => handleToggle(e.target.checked)}
          />
          <Button
            variant="outlined"
            size="small"
            startIcon={<RefreshRounded />}
            disabled={busy || snapshot.entries.length === 0}
            onClick={handlePollNow}
          >
            Refresh
          </Button>
        </Stack>
      }
    >
      <Stack spacing={2}>
        <Paper sx={{ p: 2 }}>
          <Stack spacing={1.5}>
            <TextField
              size="small"
              fullWidth
              label="Token or URL"
              placeholder="pgnfw_... or https://www.guguyun.com/f/whitelist?token=..."
              value={value}
              onChange={(e) => setValue(e.target.value)}
            />
            <Stack direction={{ xs: 'column', sm: 'row' }} spacing={1.5}>
              <TextField
                size="small"
                label="Remark"
                value={name}
                onChange={(e) => setName(e.target.value)}
                sx={{ flex: 2 }}
              />
              <TextField
                size="small"
                label="po0 Slot (0-4)"
                value={slot}
                onChange={(e) => setSlot(e.target.value)}
                sx={{ flex: 1 }}
              />
              <TextField
                size="small"
                label="Interval (s)"
                value={intervalSecs}
                onChange={(e) => setIntervalSecs(e.target.value)}
                sx={{ flex: 1 }}
              />
              <Button
                variant="contained"
                disabled={busy || !value.trim()}
                onClick={handleAdd}
              >
                Add
              </Button>
            </Stack>
          </Stack>
        </Paper>

        <Paper sx={{ p: 1 }}>
          {snapshot.entries.length === 0 ? (
            <Typography color="text.secondary" sx={{ p: 2 }}>
              No whitelist entries configured.
            </Typography>
          ) : (
            <List disablePadding>
              {snapshot.entries.map((entry) => (
                <ListItem
                  key={entry.id}
                  divider
                  secondaryAction={
                    <IconButton
                      size="small"
                      color="error"
                      disabled={busy}
                      onClick={() => handleRemove(entry.id)}
                    >
                      <DeleteOutlineRounded fontSize="small" />
                    </IconButton>
                  }
                >
                  <ListItemText
                    primary={
                      <Box sx={{ display: 'flex', gap: 1, alignItems: 'center' }}>
                        <Typography variant="body1">
                          {entry.name || entry.label}
                        </Typography>
                        <Typography variant="caption" color="text.secondary">
                          {entry.kind.toUpperCase()}
                        </Typography>
                      </Box>
                    }
                    secondary={[
                      entry.label,
                      entry.ip ? `IP: ${entry.ip}` : null,
                      entry.message ?? null,
                    ]
                      .filter(Boolean)
                      .join(' — ')}
                  />
                </ListItem>
              ))}
            </List>
          )}
        </Paper>
      </Stack>
    </BasePage>
  )
}

export default Po0WhitelistPage
