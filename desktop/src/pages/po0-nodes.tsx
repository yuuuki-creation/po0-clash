import DeleteOutlineRounded from '@mui/icons-material/DeleteOutlineRounded'
import EditRounded from '@mui/icons-material/EditRounded'
import {
  Box,
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  IconButton,
  List,
  ListItem,
  ListItemText,
  Paper,
  Stack,
  TextField,
  Typography,
} from '@mui/material'
import { useCallback, useEffect, useState } from 'react'

import { BasePage } from '@/components/base'
import { showNotice } from '@/services/notice-service'
import {
  deleteManualNode,
  importManualNodes,
  listManualNodes,
  type ManualNodeItem,
  renameManualNode,
} from '@/services/po0'

const Po0NodesPage = () => {
  const [nodes, setNodes] = useState<ManualNodeItem[]>([])
  const [input, setInput] = useState('')
  const [switchAfterImport, setSwitchAfterImport] = useState(true)
  const [busy, setBusy] = useState(false)
  const [editing, setEditing] = useState<ManualNodeItem | null>(null)
  const [editName, setEditName] = useState('')

  const refresh = useCallback(async () => {
    try {
      setNodes(await listManualNodes())
    } catch (err) {
      showNotice.error(err)
    }
  }, [])

  useEffect(() => {
    refresh()
  }, [refresh])

  const handleImport = async () => {
    if (!input.trim()) return
    setBusy(true)
    try {
      const updated = await importManualNodes(input, switchAfterImport)
      setNodes(updated)
      setInput('')
      showNotice.success('Imported manual nodes')
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  const handleDelete = async (index: number) => {
    setBusy(true)
    try {
      setNodes(await deleteManualNode(index))
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  const handleSaveRename = async () => {
    if (!editing || !editName.trim()) return
    setBusy(true)
    try {
      setNodes(await renameManualNode(editing.index, editName.trim()))
      setEditing(null)
    } catch (err) {
      showNotice.error(err)
    } finally {
      setBusy(false)
    }
  }

  return (
    <BasePage title="Manual Nodes">
      <Stack spacing={2}>
        <Paper sx={{ p: 2 }}>
          <Stack spacing={1.5}>
            <TextField
              multiline
              minRows={3}
              maxRows={8}
              fullWidth
              placeholder="Paste vmess://, vless://, ss://, trojan://, hysteria2://, tuic://, anytls:// links (one per line or base64)"
              value={input}
              onChange={(e) => setInput(e.target.value)}
            />
            <Box
              sx={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                flexWrap: 'wrap',
                gap: 1,
              }}
            >
              <FormControlLabel
                control={
                  <Checkbox
                    checked={switchAfterImport}
                    onChange={(e) => setSwitchAfterImport(e.target.checked)}
                  />
                }
                label="Switch active profile to Manual Nodes"
              />
              <Button
                variant="contained"
                disabled={busy || !input.trim()}
                onClick={handleImport}
              >
                Import
              </Button>
            </Box>
          </Stack>
        </Paper>

        <Paper sx={{ p: 1 }}>
          {nodes.length === 0 ? (
            <Typography color="text.secondary" sx={{ p: 2 }}>
              No manual nodes imported yet.
            </Typography>
          ) : (
            <List disablePadding>
              {nodes.map((node) => (
                <ListItem
                  key={`${node.index}-${node.name}`}
                  divider
                  secondaryAction={
                    <Stack direction="row" spacing={0.5}>
                      <IconButton
                        size="small"
                        onClick={() => {
                          setEditing(node)
                          setEditName(node.name)
                        }}
                      >
                        <EditRounded fontSize="small" />
                      </IconButton>
                      <IconButton
                        size="small"
                        color="error"
                        disabled={busy}
                        onClick={() => handleDelete(node.index)}
                      >
                        <DeleteOutlineRounded fontSize="small" />
                      </IconButton>
                    </Stack>
                  }
                >
                  <ListItemText
                    primary={node.name}
                    secondary={node.protocol.toUpperCase()}
                  />
                </ListItem>
              ))}
            </List>
          )}
        </Paper>
      </Stack>

      <Dialog open={editing !== null} onClose={() => setEditing(null)}>
        <DialogTitle>Rename Node</DialogTitle>
        <DialogContent>
          <TextField
            autoFocus
            margin="dense"
            fullWidth
            value={editName}
            onChange={(e) => setEditName(e.target.value)}
          />
        </DialogContent>
        <DialogActions>
          <Button onClick={() => setEditing(null)}>Cancel</Button>
          <Button variant="contained" disabled={busy} onClick={handleSaveRename}>
            Save
          </Button>
        </DialogActions>
      </Dialog>
    </BasePage>
  )
}

export default Po0NodesPage
